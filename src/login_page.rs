//! Getting past a sign-in page without a person.
//!
//!  1. The school's single-sign-on button, if it has one (a still-valid SSO session then
//!     redirects straight back).
//!  2. With D2L_USERNAME and D2L_PASSWORD (or D2L_PASSWORD_FILE) set: follow the page's Microsoft
//!     sign-in link (Brightspace's `saml/initiate-login`), fill in Microsoft's email and password
//!     pages, answer "Stay signed in?", and come back to D2L.
//!
//! It stops, with a message, at anything it can't do: a wrong password, two-step verification,
//! or a page it doesn't recognise. A rejected password is not tried again in the same process,
//! so repeated tool calls can't lock the account.
use std::{
  sync::{LazyLock, Mutex, MutexGuard},
  time::{Duration, Instant},
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
  browser::{Browser, Selector, css, text, wait},
  cache::hex,
  config::{self, Credentials},
  error::{Error, Kind, Result},
  js::{self, squash, trim},
  re,
  session::{self, google_sign_in_needed},
};

/// Links and buttons, for matching by their text.
const CLICKABLE: &str =
  "a, button, input[type=\"button\"], input[type=\"submit\"], [role=\"button\"], [role=\"link\"]";

/// Microsoft sign-in page (login.microsoftonline.com). Old and new page designs both covered.
struct Microsoft {
  email: Selector,
  password: Selector,
  submit: Selector,
  error: Selector,
  /// "Stay signed in?"
  stay_signed_in: Selector,
  /// Two-step verification, or a prompt to set it up.
  two_step: Selector,
  /// Prompts that can be put off: "Sign in faster with a passkey", "Let's keep your account
  /// secure", security-info reminders.
  skip: Selector,
  /// When Microsoft offers a phone approval or emailed code first, the way back to the password.
  use_password: Selector,
  other_ways: Selector,
  /// The page's title, to say in a message where sign-in got stuck.
  heading: Selector,
}

static MS: LazyLock<Microsoft> = LazyLock::new(|| Microsoft {
  email: css(&["input[name=\"loginfmt\"]"]),
  password: css(&["input[name=\"passwd\"]", "input[type=\"password\"]"]),
  submit: css(&[
    "#idSIButton9",
    "button[type=\"submit\"]",
    "input[type=\"submit\"]",
  ]),
  error: css(&[
    "#usernameError",
    "#passwordError",
    "#errorText",
    "[role=\"alert\"]",
  ]),
  stay_signed_in: css(&["#KmsiDescription"]).or_text("*", r"Stay signed in\?", "i"),
  two_step: css(&["input[name=\"otc\"]", "#idDiv_SAOTCS_Proofs"]).or_text(
    "*",
    "Approve sign.in request|Enter code|Verify your identity|More information required",
    "i",
  ),
  skip: css(&["#btnAskLater"]).or_text(
    CLICKABLE,
    r"^\s*(Skip for now|Skip setup|Ask later|Not now|Maybe later|Remind me later)",
    "i",
  ),
  use_password: css(&["#idA_PWD_SwitchToPassword"]).or_text(
    CLICKABLE,
    r"^\s*Use (your|my|a) password",
    "i",
  ),
  other_ways: css(&["#idA_PWD_SwitchToCredPicker", "#signInAnotherWay"]).or_text(
    CLICKABLE,
    r"^\s*(Other ways to sign in|Sign in another way|Sign-in options)",
    "i",
  ),
  heading: css(&[
    "#loginHeader",
    "[data-testid=\"title\"]",
    "[role=\"heading\"]",
    "h1",
  ]),
});

pub fn is_login_page(url: &str) -> bool {
  ["login", "microsoftonline", "sso", "adfs"]
    .iter()
    .any(|part| url.contains(part))
}

pub fn is_microsoft_login(url: &str) -> bool {
  re!(r"^https://login\.(microsoftonline|microsoft|live)\.com/").is_match(url)
}

/// Which sign-in is under way: D2L's, or the school Google account's (for Drive).
#[derive(Clone, Copy, PartialEq)]
enum Service {
  D2l,
  Google,
}

/// Credentials turned down since the server started: by Microsoft for D2L, and for Google.
#[derive(Default)]
struct Rejected {
  d2l: Option<String>,
  google: Option<String>,
}

fn rejected() -> MutexGuard<'static, Rejected> {
  static REJECTED: LazyLock<Mutex<Rejected>> = LazyLock::new(Mutex::default);
  REJECTED.lock().unwrap_or_else(|e| e.into_inner())
}

fn fingerprint(c: &Credentials) -> String {
  hex(Sha256::digest(format!("{}\0{}", c.username, c.password)))
}

fn failure(message: &str, service: Service) -> Error {
  match service {
    Service::Google => {
      session::mark_google_signed_out();
      google_sign_in_needed(message)
    }
    Service::D2l => {
      session::mark_expired();
      Error::with_kind(Kind::SessionExpired, message)
    }
  }
}

/// The Microsoft sign-in link on a D2L login page, as an absolute URL.
fn find_saml_link(html: &str, base: &str) -> Option<String> {
  // The link sits inside an HTML-encoded attribute (sometimes encoded twice): decode it first.
  let mut text: String = html.into();
  for _ in 0..3 {
    text = text
      .replace("&amp;", "&")
      .replace("&quot;", "\"")
      .replace("&lt;", "<")
      .replace("&gt;", ">");
  }
  let link = re!(r#"/d2l/lp/auth/saml/initiate-login\?entityId=[^"'<>\s]+"#).find(&text)?;
  let url: Url = Url::parse(base).ok()?.join(link.as_str()).ok()?;
  Some(url.into())
}

/// On a login page, press the school's single-sign-on button if there is one. Whether we left
/// the login page.
async fn try_sso_login(page: &Browser, timeout_ms: u64) -> bool {
  let button: Selector =
    css(&["button.d2l-button-sso-1"]).or_text("button", "Student & Staff Login", "");
  page.is_visible(&button).await
    && page.click(&button).await.is_ok()
    && page
      .wait_for_url(|url| !is_login_page(url), timeout_ms)
      .await
      .is_ok()
}

/// The error Microsoft shows under a field (wrong email or password), or "".
async fn error_text(page: &Browser) -> String {
  let texts: Vec<String> = page.texts(&MS.error).await;
  let texts = texts.iter().map(|t| trim(t)).filter(|t| !t.is_empty());
  // The same message often sits in two elements (the field's error and an alert): say it once.
  js::unique(texts).join(" ")
}

/// Type into a field and press the page's submit button. The page can still be setting itself
/// up and clear a value typed too early, so check the value stuck before submitting.
async fn fill_and_submit(
  page: &Browser,
  field: &Selector,
  value: &str,
  submit: &Selector,
  service: Service,
) -> Result<()> {
  page.wait_for_load().await;
  for _ in 0..5 {
    let _ = page.fill(field, value).await;
    wait(500).await;
    if page.value(field).await == value {
      return page.click(submit).await;
    }
  }
  Err(failure(
    "Could not type into the sign-in page (it kept clearing the field). Run `d2l-mcp-auth` to log in yourself.",
    service,
  ))
}

/// The title of the page showing, e.g. "Enter password", or "".
async fn heading(page: &Browser) -> String {
  let texts: Vec<String> = page.texts(&MS.heading).await;
  let title: String = texts
    .iter()
    .map(|t| squash(t))
    .find(|t| !t.is_empty())
    .unwrap_or_default();
  js::slice(&title, 0, 80).into()
}

/// The steps passed through, so a failure says where it went wrong.
struct Trail {
  name: &'static str,
  steps: Vec<String>,
}

impl Trail {
  fn note(&mut self, step: String) {
    if step.is_empty() || self.steps.last() == Some(&step) {
      return;
    }
    if config::var("D2L_DEBUG_LOGIN").is_some() {
      eprintln!("[{}] {step}", self.name);
    }
    self.steps.push(step);
  }

  fn last(&self, count: usize) -> String {
    self.steps[self.steps.len().saturating_sub(count)..].join(" → ")
  }

  fn failure(&self, message: &str, service: Service) -> Error {
    let steps: String = if self.steps.is_empty() {
      String::new()
    } else {
      format!(" Steps: {}", self.last(8))
    };
    failure(&format!("{message}{steps}"), service)
  }
}

/// `text` with every character that means something in a pattern escaped.
fn escaped(text: &str) -> String {
  re!(r"[.*+?^${}()|\[\]\\]")
    .replace_all(text, r"\$0")
    .into_owned()
}

/// Work through Microsoft's sign-in pages until we are back on D2L (or Google). Each pass looks
/// at which page is showing and does that page's one step.
async fn microsoft_login(
  page: &Browser,
  credentials: &Credentials,
  timeout_ms: u64,
  service: Service,
) -> Result<()> {
  let deadline: Instant = Instant::now() + Duration::from_millis(timeout_ms);
  let mut sent_email: Option<Instant> = None;
  let mut resent_email: bool = false;
  let mut sent_password: bool = false;
  let mut tried_other_ways: bool = false;
  let mut trail: Trail = Trail {
    name: "microsoft sign-in",
    steps: Vec::new(),
  };
  let username: &str = &credentials.username;
  let quoted = |text: &str| format!("[data-test-id={}]", Value::from(text));
  let account: Selector = css(&[&quoted(&username.to_lowercase()), &quoted(username)]).or_text(
    "[role=\"button\"]",
    &escaped(username),
    "i",
  );

  while Instant::now() < deadline {
    let url: String = page.url().await?;
    if !is_login_page(&url) {
      return Ok(()); // back on D2L
    }
    if !is_microsoft_login(&url) {
      trail.note(page_label(&url));
      wait(500).await; // a redirect in between
      continue;
    }
    let title: String = heading(page).await;
    trail.note(format!(
      "\"{}\"",
      if title.is_empty() {
        page_label(&url)
      } else {
        title.clone()
      }
    ));

    let said: String = if sent_email.is_some() || sent_password {
      error_text(page).await
    } else {
      String::new()
    };
    if !said.is_empty() {
      // Only a message about what was typed counts as a rejection. "Please enter your password"
      // with nothing sent yet is this program's own mistake, not a wrong password.
      let empty: bool = re!(r"(?i)enter (your|a) (password|email|phone|valid)").is_match(&said);
      if !empty {
        rejected().d2l = Some(fingerprint(credentials));
      }
      let message: String = if empty {
        format!(
          "Microsoft sign-in went wrong: \"{said}\". This is a fault in automatic login, not your password. Run `d2l-mcp-auth` to log in yourself."
        )
      } else {
        format!(
          "Microsoft did not accept D2L_USERNAME / D2L_PASSWORD: \"{said}\". Fix them and restart; they will not be retried until then (to avoid locking the account)."
        )
      };
      return Err(trail.failure(&message, service));
    }

    // Which page is this? The email page also holds a password box (for browser autofill) that
    // counts as visible, and the password page can keep the email box visible too. So a password
    // box means the password page when the email box is gone, or when the title says so.
    let email_box: bool = page.is_visible(&MS.email).await;
    let password_page: bool = page.is_visible(&MS.password).await
      && (!email_box || title.to_lowercase().contains("password"));
    let email_shown: bool = email_box && !password_page;
    let before_password: bool = !sent_password && !email_shown;
    let step: Option<(&Selector, &str)> = if page.is_visible(&MS.stay_signed_in).await {
      Some((&MS.submit, "\"Yes\"")) // keeps the Microsoft login for next time
    } else if page.is_visible(&MS.skip).await {
      Some((&MS.skip, "\"Skip for now\""))
    } else if before_password && page.is_visible(&MS.use_password).await {
      Some((&MS.use_password, "\"Use your password\""))
    } else if page.is_visible(&MS.two_step).await {
      // A phone approval offered first, before any password: ask for the password instead.
      if before_password && !tried_other_ways && page.is_visible(&MS.other_ways).await {
        tried_other_ways = true;
        Some((&MS.other_ways, "\"Other ways to sign in\""))
      } else {
        return Err(trail.failure(
          "Microsoft asked for two-step verification, which automatic login cannot do. Run `d2l-mcp-auth` to log in yourself.",
          service,
        ));
      }
    } else if email_shown && sent_email.is_none() {
      fill_and_submit(page, &MS.email, username, &MS.submit, service).await?;
      sent_email = Some(Instant::now());
      trail.note("sent email".into());
      None
    } else if email_shown
      && !resent_email
      && sent_email.is_some_and(|at| at.elapsed() > Duration::from_secs(10))
    {
      // Still on the email page with no error: the click went nowhere. Press Next once more.
      resent_email = true;
      Some((&MS.submit, "\"Next\" again"))
    } else if password_page && !sent_password {
      fill_and_submit(
        page,
        &MS.password,
        &credentials.password,
        &MS.submit,
        service,
      )
      .await?;
      sent_password = true;
      trail.note("sent password".into());
      None
    } else if page.is_visible(&account).await {
      Some((&account, "the account")) // "Pick an account"
    } else {
      None
    };
    if let Some((selector, what)) = step {
      page.click(selector).await?;
      trail.note(format!("clicked {what}"));
    }
    wait(1000).await;
  }
  let last: String = page.url().await?;
  let title: String = heading(page).await;
  let now: String = if title.is_empty() {
    page_label(&last)
  } else {
    title
  };
  let host: String = Url::parse(&last)?.host_str().unwrap_or_default().into();
  Err(trail.failure(
    &format!(
      "Microsoft sign-in did not finish within {}s (stuck on \"{now}\" at {host}). Run `d2l-mcp-auth` to log in yourself.",
      (timeout_ms + 500) / 1000
    ),
    service,
  ))
}

/// From a D2L login page, sign in with Microsoft. False when the page offers no Microsoft
/// sign-in; fails when sign-in fails.
async fn try_microsoft_login(
  page: &Browser,
  credentials: &Credentials,
  timeout_ms: u64,
) -> Result<bool> {
  if !is_microsoft_login(&page.url().await?) {
    let Some(link) = find_saml_link(&page.content().await?, &config::d2l_base_url()) else {
      return Ok(false);
    };
    if rejected().d2l.as_ref() == Some(&fingerprint(credentials)) {
      return Err(failure(
        "Microsoft already rejected D2L_USERNAME / D2L_PASSWORD since this server started, so they were not tried again (to avoid locking the account). Fix them and restart, or run `d2l-mcp-auth`.",
        Service::D2l,
      ));
    }
    // Microsoft's page redirects to itself a few times while loading; let that settle.
    page.goto(&link).await?;
  }
  microsoft_login(page, credentials, timeout_ms, Service::D2l).await?;
  page.wait_for_load().await;
  Ok(true)
}

/// Try every way of logging in that needs no person. Whether we left the login page.
pub async fn try_auto_login(page: &Browser, sso_ms: u64, password_ms: u64) -> Result<bool> {
  if try_sso_login(page, sso_ms).await {
    return Ok(true);
  }
  let Some(credentials) = config::login_credentials()? else {
    return Ok(false);
  };
  let signed_in: bool = try_microsoft_login(page, &credentials, password_ms).await?;
  if signed_in {
    eprintln!("D2L session had ended; signed in again as D2L_USERNAME.");
  }
  Ok(signed_in)
}

// The school Google account (for Google Drive) -------------------------------------------------

/// Google sign-in page (accounts.google.com).
struct Google {
  /// The field is type="text" on Google's current page, type="email" on older ones.
  email: Selector,
  password: Selector,
  next: Selector,
  /// Only the message boxes under the fields: Google's aria-live region also carries transient
  /// text (e.g. while loading) that is not an error.
  error: Selector,
  /// Google refuses some automated browsers outright.
  blocked: Selector,
  two_step: Selector,
  /// The Continue / I understand / Accept button on confirm-only pages. Google puts the word in
  /// a <span> inside the button; matching on the button's whole text covers that.
  speedbump: Selector,
}

static GOOGLE: LazyLock<Google> = LazyLock::new(|| Google {
  email: css(&[
    "input#identifierId",
    "input[name=\"identifier\"]",
    "input[type=\"email\"]",
  ]),
  password: css(&[
    "input[name=\"Passwd\"]",
    "input[type=\"password\"]:not([aria-hidden=\"true\"])",
  ]),
  next: css(&["#identifierNext", "#passwordNext"]).or_text("button", r"\bNext\b", "i"),
  error: css(&[".o6cuMc", "[jsname=\"B34EJ\"]", "#i0116Error"]),
  blocked: text(
    "*",
    "browser or app may not be secure|Couldn.t sign you in",
    "i",
  ),
  two_step: text(
    "*",
    "2-Step Verification|Verify it.s you|Check your phone",
    "i",
  ),
  speedbump: text(
    "button, [role=\"button\"]",
    r"^\s*(Continue|I understand|Accept)\s*$",
    "i",
  )
  .or_text(
    "input[type=\"submit\"]",
    "^(Continue|I understand|Accept)$",
    "i",
  ),
});

/// A Google page that only asks to confirm something.
fn is_google_speedbump(url: &str) -> bool {
  re!(r"^https://accounts\.google\.com/(v3/)?speedbump/").is_match(url)
}

pub fn is_google_login(url: &str) -> bool {
  url.starts_with("https://accounts.google.com/")
}

/// Signed in: on Drive or Docs itself. Other google.com pages are steps of the hand-over to the
/// school's sign-in.
pub fn is_signed_in_google_page(url: &str) -> bool {
  Url::parse(url).is_ok_and(|u| {
    u.scheme() == "https"
      && matches!(u.host_str(), Some("drive.google.com" | "docs.google.com"))
      && !re!(r"(?i)ServiceLogin|/signin").is_match(u.path())
  })
}

/// A page's place without its query (which can hold tokens), for messages.
fn page_label(url: &str) -> String {
  Url::parse(url).map_or_else(
    |_| js::slice(url, 0, 80).into(),
    |u| format!("{}{}", u.host_str().unwrap_or_default(), u.path()),
  )
}

/// Where to send a browser so Google asks it to sign in, then lands on Drive.
pub fn google_sign_in_url(email: Option<&str>) -> String {
  let mut url: Url =
    Url::parse("https://accounts.google.com/ServiceLogin").expect("a fixed address");
  url
    .query_pairs_mut()
    .append_pair("continue", "https://drive.google.com/drive/my-drive")
    .append_pair("service", "wise")
    .extend_pairs(email.map(|e| ("Email", e)));
  url.into()
}

/// Sign the browser into the school Google account with no person: type the school email on
/// Google's page, let Google hand over to the school's Microsoft sign-in, and fill that in with
/// the same credentials (if Google asks for a password itself, it gets the same one). Returns
/// once the page is a signed-in Google page.
pub async fn try_google_login(
  page: &Browser,
  credentials: &Credentials,
  email: &str,
  timeout_ms: u64,
) -> Result<()> {
  let service: Service = Service::Google;
  if rejected().google.as_ref() == Some(&fingerprint(credentials)) {
    return Err(failure(
      "The school sign-in already rejected these credentials since this server started, so they were not tried again (to avoid locking the account). Fix D2L_USERNAME / D2L_PASSWORD and restart.",
      service,
    ));
  }
  let deadline: Instant = Instant::now() + Duration::from_millis(timeout_ms);
  let mut sent_email: bool = false;
  let mut sent_password: bool = false;
  let mut last_error: String = String::new();
  let mut trail: Trail = Trail {
    name: "google sign-in",
    steps: Vec::new(),
  };
  let stop = |message: String, trail: &Trail| {
    failure(&format!("{message} Pages: {}", trail.last(6)), service)
  };
  let chooser: Selector = css(&[&format!("[data-identifier={}]", Value::from(email))]);

  let first: String = page.url().await?;
  if !is_google_login(&first) && !is_microsoft_login(&first) {
    page.goto(&google_sign_in_url(Some(email))).await?;
  }
  while Instant::now() < deadline {
    let url: String = page.url().await?;
    trail.note(page_label(&url));
    if is_microsoft_login(&url) {
      let left: u64 = deadline.duration_since(Instant::now()).as_millis() as u64;
      let done: Result<()> = microsoft_login(page, credentials, left.max(5000), service).await;
      if let Err(error) = &done
        && error.is_google()
        && error.message.contains("did not accept")
      {
        rejected().google = Some(fingerprint(credentials));
      }
      done?;
      continue;
    }
    if is_signed_in_google_page(&url) {
      return Ok(());
    }
    if !is_google_login(&url) {
      wait(500).await; // a step of the hand-over to the school's sign-in
      continue;
    }

    if url.contains("/signin/rejected") || page.is_visible(&GOOGLE.blocked).await {
      let error: Error = stop(
        "Google refused to sign in from this browser (\"This browser or app may not be secure\"). Sign in once with a window: run `d2l-mcp-auth --google` (it fills everything in), with D2L_BROWSER_PATH set to a real Google Chrome if needed.".into(),
        &trail,
      );
      return Err(Error::with_kind(
        Kind::GoogleSignIn {
          browser_refused: true,
        },
        error.message,
      ));
    }
    // The /speedbump/ pages only ask to confirm, e.g. "Verify it's you ... you're signing in
    // through your school" with a Continue button. Their title reads like two-step verification
    // but they need one click, so click before checking for that.
    if is_google_speedbump(&url) && page.is_visible(&GOOGLE.speedbump).await {
      page.click(&GOOGLE.speedbump).await?;
      trail.note(format!("{} (clicked Continue)", page_label(&url)));
      wait(1000).await;
      continue;
    }
    if page.is_visible(&GOOGLE.two_step).await {
      return Err(stop(
        "Google asked for two-step verification, which automatic sign-in cannot do. Run `d2l-mcp-auth --google` to sign in yourself once.".into(),
        &trail,
      ));
    }
    if sent_email || sent_password {
      // An error counts only if it is still there a second later, on the same step.
      let texts: Vec<String> = page.texts(&GOOGLE.error).await;
      let texts: Vec<&str> = texts
        .iter()
        .map(|t| trim(t))
        .filter(|t| !t.is_empty())
        .collect();
      let said: String = texts.join(" ");
      if !said.is_empty() && said == last_error {
        if sent_password {
          rejected().google = Some(fingerprint(credentials));
        }
        return Err(stop(
          format!(
            "Google did not accept the sign-in: \"{said}\". Check D2L_GOOGLE_EMAIL / D2L_USERNAME and D2L_PASSWORD."
          ),
          &trail,
        ));
      }
      last_error = said;
    }

    if page.is_visible(&chooser).await {
      page.click(&chooser).await?; // "Choose an account"
    } else if !sent_email && page.is_visible(&GOOGLE.email).await {
      fill_and_submit(page, &GOOGLE.email, email, &GOOGLE.next, service).await?;
      sent_email = true;
    } else if !sent_password && page.is_visible(&GOOGLE.password).await {
      let password: &str = &credentials.password;
      fill_and_submit(page, &GOOGLE.password, password, &GOOGLE.next, service).await?;
      sent_password = true;
    } else if page.is_visible(&GOOGLE.speedbump).await {
      page.click(&GOOGLE.speedbump).await?;
    }
    wait(1000).await;
  }
  Err(stop(
    format!(
      "Google sign-in did not finish within {}s.",
      (timeout_ms + 500) / 1000
    ),
    &trail,
  ))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_the_sign_in_link_however_encoded() {
    let html: &str = "<a data-x=\"{&amp;quot;/d2l/lp/auth/saml/initiate-login?entityId=https://sts.test/1/&amp;quot;}\">";
    assert_eq!(
      find_saml_link(html, "https://school.test").as_deref(),
      Some("https://school.test/d2l/lp/auth/saml/initiate-login?entityId=https://sts.test/1/")
    );
    assert_eq!(find_saml_link("<a href=/x>", "https://school.test"), None);
  }

  #[test]
  fn knows_the_pages() {
    assert!(is_microsoft_login("https://login.microsoftonline.com/x"));
    assert!(!is_microsoft_login(
      "https://login.microsoftonline.com.evil.test/x"
    ));
    assert!(is_signed_in_google_page(
      "https://drive.google.com/drive/my-drive"
    ));
    assert!(!is_signed_in_google_page(
      "https://drive.google.com/ServiceLogin"
    ));
    assert_eq!(page_label("https://a.test/b?token=1"), "a.test/b");
  }
}
