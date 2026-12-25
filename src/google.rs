//! Google Drive through the school Google account, with the same saved browser profile as D2L.
//!
//! Nothing here uses the Google Drive API (that needs a Google Cloud project and, for school
//! accounts, an administrator's approval). Instead the profile is signed into Google like a
//! person would be, and files are fetched from the same export/download addresses Drive's own
//! "Download" menu uses, with the profile's cookies.
//!
//! Sign-in is automatic: when Google asks for it, the school email is typed on Google's page,
//! Google hands over to the school's Microsoft sign-in, and that is filled in with D2L_USERNAME
//! / D2L_PASSWORD (see login_page.rs). The Microsoft session D2L already uses is often still
//! valid, in which case no password is typed at all.
use std::{
  collections::{HashMap, HashSet, VecDeque},
  sync::{LazyLock, Mutex, MutexGuard},
  time::Duration,
};

use futures::{
  FutureExt,
  future::{BoxFuture, Shared},
};
use serde_json::Value;
use url::Url;

use crate::{
  auth, bail,
  browser::{Browser, Fetched as Got, wait},
  client::Fetched,
  config::{self, Credentials},
  drive_url::{
    DriveRef, Purpose, export_url, parse_drive_url, parse_folder_view, parse_search_response,
    view_url,
  },
  error::{Error, Kind, Result},
  js::{self, Json, Obj, show, trim},
  login_page::{
    google_sign_in_url, is_google_login, is_microsoft_login, is_signed_in_google_page,
    try_google_login,
  },
  obj, re, saved_cookies,
  session::{google_sign_in_needed, mark_google_signed_in, mark_google_signed_out},
};

const AUTO_SIGN_IN_MS: u64 = 90_000;
const MANUAL_SIGN_IN_MS: u64 = 180_000;
const SEARCH_WAIT_MS: u64 = 15_000;
const VIA: &str = "withGoogle";
const MY_DRIVE: &str = "https://drive.google.com/drive/my-drive";

async fn open_profile(headless: bool) -> Result<Browser> {
  auth::launch(headless, true, "1280,800", VIA).await
}

pub fn on_sign_in_page(url: &str) -> bool {
  is_google_login(url) || is_microsoft_login(url)
}

/// Sign the profile into Google. With the school login configured this needs no person and no
/// window. Without it, a window opens for a person if there is a screen. Returns the browser to
/// carry on with (a new, visible one in that last case); the one given is closed otherwise.
/// `visible`: the browser given already has a window.
async fn sign_in(browser: Browser, visible: bool) -> Result<Browser> {
  let credentials = match config::login_credentials() {
    Ok(credentials) => credentials,
    Err(error) => {
      auth::close(browser, VIA).await;
      return Err(error);
    }
  };
  let email: Option<String> = config::google_email();
  let (Some(credentials), Some(email)) = (credentials, email.as_deref()) else {
    auth::close(browser, VIA).await;
    return sign_in_by_hand(email.as_deref()).await;
  };
  if visible {
    return finish_in_window(browser, &credentials, email).await;
  }
  let refused: Error = match try_google_login(&browser, &credentials, email, AUTO_SIGN_IN_MS).await
  {
    Ok(()) => {
      eprintln!("Signed in to Google Drive.");
      return Ok(browser);
    }
    Err(error) => error,
  };
  auth::close(browser, VIA).await;
  // Google turns some background browsers away at sign-in. With a screen, do the same automatic
  // sign-in in a normal window instead; nobody has to type anything.
  let another_way: bool = refused.kind
    == Kind::GoogleSignIn {
      browser_refused: true,
    };
  if !another_way || config::is_headless_only() {
    return Err(refused);
  }
  eprintln!("Google refused the background browser; signing in again in a window...");
  finish_in_window(open_profile(false).await?, &credentials, email).await
}

/// The automatic sign-in in a visible window, where a person can finish it if it gets stuck.
async fn finish_in_window(
  window: Browser,
  credentials: &Credentials,
  email: &str,
) -> Result<Browser> {
  if let Err(error) = try_google_login(&window, credentials, email, AUTO_SIGN_IN_MS).await {
    // There is a window and maybe a person: rather than closing it, let them finish.
    eprintln!(
      "Automatic Google sign-in got stuck: {error}\nFinish signing in in the browser window; waiting up to {} minutes...",
      MANUAL_SIGN_IN_MS / 60_000
    );
    if window
      .wait_for_url(is_signed_in_google_page, MANUAL_SIGN_IN_MS)
      .await
      .is_err()
    {
      auth::close(window, VIA).await;
      return Err(error);
    }
  } else {
    eprintln!("Signed in to Google Drive.");
  }
  Ok(window)
}

/// Open a window where a person signs in.
async fn sign_in_by_hand(email: Option<&str>) -> Result<Browser> {
  if config::is_headless_only() {
    mark_google_signed_out();
    return Err(google_sign_in_needed(""));
  }
  eprintln!("Not signed in to Google: opening a window to sign in...");
  let window: Browser = open_profile(false).await?;
  let done: Result<()> = async {
    window.goto(&google_sign_in_url(email)).await?;
    window
      .wait_for_url(is_signed_in_google_page, MANUAL_SIGN_IN_MS)
      .await
  }
  .await;
  if done.is_err() {
    auth::close(window, VIA).await;
    mark_google_signed_out();
    return Err(google_sign_in_needed(
      "Google sign-in was not finished in the window in time.",
    ));
  }
  Ok(window)
}

/// Run `step` with the signed-in profile. `step` answers None when Google asks for a sign-in:
/// then sign in (automatically when the school login is set) and run it once more. Waits its
/// turn with every other use of the profile.
pub async fn with_google<T>(step: impl AsyncFn(&Browser) -> Result<Option<T>>) -> Result<T> {
  let _turn = auth::profile_turn().await;
  let mut browser: Browser = open_profile(true).await?;
  let mut result: Result<Option<T>> = step(&browser).await;
  if matches!(result, Ok(None)) {
    browser = sign_in(browser, false).await?;
    result = step(&browser).await;
  }
  let result: Result<T> = match result {
    Ok(Some(value)) => {
      mark_google_signed_in();
      let _ = saved_cookies::save(&browser).await;
      Ok(value)
    }
    Ok(None) => {
      mark_google_signed_out();
      Err(google_sign_in_needed(
        "Signed in to Google, but Google still asks for a sign-in. Run `d2l-mcp-auth --google` and check the account.",
      ))
    }
    Err(error) => Err(error),
  };
  auth::close(browser, VIA).await;
  result
}

/// GET with the profile's cookies; None when Google redirects to its sign-in page, as it does
/// for a signed-out request.
async fn get(browser: &Browser, url: &str) -> Result<Option<Got>> {
  let got: Got = browser.get(url, 10).await?;
  Ok(Some(got).filter(|g| !on_sign_in_page(&g.url)))
}

fn check_status(got: &Got, what: &str) -> Result<()> {
  match got.status {
    401 | 403 => bail!(
      "The school Google account cannot open this {what}: no access, or its owner turned off downloading."
    ),
    404 => {
      bail!("This {what} was not found on Google Drive (deleted, or the link is wrong).")
    }
    status if status >= 400 => bail!("Google Drive answered {status} for this {what}."),
    _ => Ok(()),
  }
}

/// What a bare id or an open?id= link is, by following Drive's redirect to the real page.
async fn resolve(browser: &Browser, link: &str) -> Result<Option<DriveRef>> {
  let start: DriveRef = parse_drive_url(link)?;
  if start.kind != "unknown" {
    return Ok(Some(start));
  }
  let url: String = format!("https://drive.google.com/open?id={}", start.id);
  let Some(got) = get(browser, &url).await? else {
    return Ok(None);
  };
  check_status(&got, "file")?;
  Ok(Some(match parse_drive_url(&got.url) {
    Ok(mut found) if found.kind != "unknown" => {
      if found.id.is_empty() {
        found.id = start.id;
      }
      found
    }
    _ => DriveRef::new("file", &start.id),
  }))
}

/// Big files get a "can't scan for viruses" page first; its form leads to the real download.
fn confirm_url(html: &str) -> Option<String> {
  let form =
    re!(r#"(?s)<form[^>]+id="download-form"[^>]+action="([^"]+)".*?</form>"#).captures(html)?;
  let mut url: Url = Url::parse(&form[1].replace("&amp;", "&")).ok()?;
  let fields = re!(r#"<input[^>]+name="([^"]+)"[^>]+value="([^"]*)""#);
  let mut query: Vec<(String, String)> = url.query_pairs().into_owned().collect();
  for m in fields.captures_iter(&form[0]) {
    query.retain(|(name, _)| *name != m[1]);
    query.push((m[1].into(), m[2].into()));
  }
  url.query_pairs_mut().clear().extend_pairs(query);
  Some(url.into())
}

pub async fn resolve_drive_link(link: &str) -> Result<DriveRef> {
  let start: DriveRef = parse_drive_url(link)?;
  if start.kind != "unknown" {
    return Ok(start);
  }
  with_google(async |browser: &Browser| resolve(browser, link).await).await
}

/// Download a Google Drive file's contents: Docs as Word, Sheets as Excel, Slides as PowerPoint
/// (or each as PDF for pictures of pages), other files as they are. A folder comes back as a
/// text listing of what's in it.
pub async fn fetch_drive_file(link: &str, purpose: Purpose) -> Result<Fetched> {
  parse_drive_url(link)?;
  with_google(async |browser: &Browser| {
    let Some(found) = resolve(browser, link).await? else {
      return Ok(None);
    };
    let Some((target, ext)) = export_url(&found, purpose) else {
      let folder: Option<Folder> = load_folder(browser, &found.id).await?;
      return Ok(folder.map(|f| Fetched::Note(folder_text(&f))));
    };
    let Some(mut got) = get(browser, &target).await? else {
      return Ok(None);
    };
    check_status(&got, &found.kind)?;
    if found.kind == "file"
      && got.content_type.contains("text/html")
      && let Some(next) = confirm_url(&String::from_utf8_lossy(&got.body))
    {
      let Some(confirmed) = get(browser, &next).await? else {
        return Ok(None);
      };
      check_status(&confirmed, "file")?;
      got = confirmed;
    }
    let mut file = got.into_download(&format!("{}{ext}", found.id));
    if !file.filename.to_lowercase().ends_with(ext) {
      file.filename += ext;
    }
    Ok(Some(Fetched::File(file)))
  })
  .await
}

pub struct Folder {
  pub title: String,
  pub url: String,
  pub entries: Vec<Obj>,
  pub warnings: Vec<String>,
}

/// Walk Drive folders breadth first, opening one level unless asked for more.
pub async fn list_drive_folder(link: &str, depth: i64) -> Result<Folder> {
  const MAX_FOLDERS: usize = 20;
  let start: DriveRef = parse_drive_url(link)?;
  if start.kind != "folder" && start.kind != "unknown" {
    bail!("That link is a file, not a folder: read it with read_file (source \"google_drive\").");
  }
  let id: &str = &start.id;
  with_google(async |browser: &Browser| {
    let Some(mut root) = load_folder(browser, id).await? else {
      return Ok(None);
    };
    if depth <= 1 {
      return Ok(Some(root));
    }
    let mut seen: HashSet<String> = HashSet::from([id.to_owned()]);
    let mut entries: Vec<Obj> = Vec::new();
    let mut queue: VecDeque<(String, Vec<Obj>, i64)> =
      VecDeque::from([(root.url.clone(), std::mem::take(&mut root.entries), 1)]);
    let mut attempted: usize = 1;
    while let Some((parent, items, level)) = queue.pop_front() {
      for entry in items {
        let id: String = entry.str("id").into();
        if !seen.insert(id.clone()) {
          continue;
        }
        let folder: bool = entry.str("kind") == "folder" && level < depth;
        let title: String = entry.str("title").into();
        entries.push(obj! { ..entry, "parent": parent });
        if !folder {
          continue;
        }
        if attempted >= MAX_FOLDERS {
          let stopped: String = format!("Stopped at {MAX_FOLDERS} folders.");
          if !root.warnings.contains(&stopped) {
            root.warnings.push(stopped);
          }
          continue;
        }
        attempted += 1;
        match load_folder(browser, &id).await {
          Ok(Some(child)) => queue.push_back((child.url, child.entries, level + 1)),
          Ok(None) => return Ok(None),
          Err(error) => root.warnings.push(format!("{title}: {error}")),
        }
      }
    }
    root.entries = entries;
    Ok(Some(root))
  })
  .await
}

async fn load_folder(browser: &Browser, id: &str) -> Result<Option<Folder>> {
  let url: String = format!("https://drive.google.com/embeddedfolderview?id={id}");
  let Some(got) = get(browser, &url).await? else {
    return Ok(None);
  };
  check_status(&got, "folder")?;
  let (title, entries) = parse_folder_view(&String::from_utf8_lossy(&got.body));
  Ok(Some(Folder {
    title: if title.is_empty() { id.into() } else { title },
    url: view_url("folder", id),
    entries,
    warnings: Vec::new(),
  }))
}

fn folder_text(folder: &Folder) -> String {
  let mut lines: Vec<String> = vec![format!(
    "Google Drive folder \"{}\" ({} items): {}",
    folder.title,
    folder.entries.len(),
    folder.url
  )];
  for e in &folder.entries {
    let modified: String = e
      .text("modified")
      .map_or(String::new(), |m| format!(" (modified {m})"));
    lines.push(format!(
      "- [{}] {}{modified}: {}",
      e.str("kind"),
      e.str("title"),
      e.str("url")
    ));
  }
  lines.push(String::new());
  lines
    .push("Read a file with read_file {\"source\":\"google_drive\",\"url\":\"<its url>\"}.".into());
  lines.join("\n")
}

/// The file lists Drive's search page downloads, found in the network events Chrome logs.
#[derive(Default)]
struct SearchScan {
  /// Request id → URL and POST body.
  sent: HashMap<String, String>,
  found: Vec<Obj>,
}

impl SearchScan {
  fn add(&mut self, entry: Obj) {
    if !self.found.iter().any(|e| e.at("id") == entry.at("id")) {
      self.found.push(entry);
    }
  }

  async fn collect(&mut self, browser: &Browser) {
    for event in browser.network_events().await {
      let params: &Value = event.at("params");
      let id: &str = params.str("requestId");
      let request: &Value = params.at("request");
      match event.str("method") {
        "Network.requestWillBeSent" => {
          let url: &str = request.str("url");
          let list =
            re!(r"clients6\.google\.com/(batch/)?drive|/drive/v[23](internal|beta)?/files");
          if !list.is_match(url) {
            continue;
          }
          let mut body: String = request.str("postData").into();
          if body.is_empty() && request.is_true("hasPostData") {
            body = browser.request_post_data(id).await;
          }
          self.sent.insert(id.into(), format!("{url} {body}"));
        }
        // A response's body can be read once it has finished loading.
        "Network.loadingFinished" => {
          let Some(sent) = self.sent.get(id) else {
            continue;
          };
          let sent: String = js::decode_uri_component(sent)
            .unwrap_or_else(|| sent.clone())
            .replace('+', " ");
          // Other lists on the page: recent files, the sidebar.
          if !re!(r"(?i)fullText|title contains|name contains").is_match(&sent) {
            continue;
          }
          if let Ok(body) = browser.response_body(id).await {
            for entry in parse_search_response(&body) {
              self.add(entry);
            }
          }
        }
        _ => {}
      }
    }
  }
}

/// Search the school Drive the way a person would: open Drive's search page and collect the
/// file lists the page itself downloads, falling back to the rows it shows. This leans on how
/// Drive's web page works today, so it is the part most likely to need fixing later.
pub async fn search_drive(query: &str, limit: usize) -> Result<Vec<Obj>> {
  let query: &str = trim(query);
  if query.is_empty() {
    bail!("query is empty.");
  }
  with_google(async |browser: &Browser| {
    let mut scan: SearchScan = SearchScan::default();
    browser.network_events().await; // start from this search's requests
    let encoded: String = js::encode_uri_component(query);
    browser
      .goto(&format!("https://drive.google.com/drive/search?q={encoded}"))
      .await?;
    if on_sign_in_page(&browser.url().await?) {
      return Ok(None);
    }
    let mut waited: u64 = 0;
    while scan.found.is_empty() && waited < SEARCH_WAIT_MS {
      scan.collect(browser).await;
      if scan.found.is_empty() {
        wait(500).await;
      }
      waited += 500;
    }
    if on_sign_in_page(&browser.url().await?) {
      return Ok(None);
    }
    if scan.found.is_empty() {
      // Fallback: the rows on the page (title only; the kind is worked out when read).
      let rows: Value = browser
        .evaluate(
          r"return [...document.querySelectorAll('[data-id]')].map((e) => ({ id: e.getAttribute('data-id') || '', label: e.getAttribute('aria-label') || (e.textContent || '').trim().split('\n')[0] }))",
          &[],
        )
        .await
        .unwrap_or_default();
      for row in rows.as_array().into_iter().flatten() {
        let (id, label): (&str, String) = (row.str("id"), show(row.at("label")));
        if re!(r"^[A-Za-z0-9_-]{20,}$").is_match(id) && !label.is_empty() {
          scan.add(obj! {
            "title": js::slice(&label, 0, 200), "id": id, "kind": "unknown",
            "url": view_url("unknown", id),
          });
        }
      }
    }
    scan.found.truncate(limit);
    Ok(Some(scan.found))
  })
  .await
}

/// Check (and, if needed, make) the Google sign-in.
pub async fn ensure_signed_in() -> Result<()> {
  with_google(async |browser: &Browser| Ok(get(browser, MY_DRIVE).await?.map(drop))).await
}

/// The same in a window from the start, for `d2l-mcp-auth --google`.
pub async fn sign_in_with_window() -> Result<()> {
  let _turn = auth::profile_turn().await;
  let mut browser: Browser = open_profile(false).await?;
  let mut page: Result<Option<Got>> = get(&browser, MY_DRIVE).await;
  if matches!(page, Ok(None)) {
    browser = sign_in(browser, true).await?;
    page = get(&browser, MY_DRIVE).await;
  }
  let result: Result<()> = match page {
    Ok(Some(_)) => {
      mark_google_signed_in();
      saved_cookies::save(&browser).await
    }
    Ok(None) => Err(google_sign_in_needed("Google sign-in did not finish.")),
    Err(error) => Err(error),
  };
  auth::close(browser, VIA).await;
  result
}

/// Sign in to Google now, but wait at most `wait_ms` (MCP clients give up on long tool calls).
/// True when signed in; false when it is still running in the background, and asking again
/// joins it.
pub async fn google_sign_in(wait_ms: u64) -> Result<bool> {
  type Attempt = Shared<BoxFuture<'static, Result<()>>>;
  static IN_FLIGHT: LazyLock<Mutex<Option<Attempt>>> = LazyLock::new(Mutex::default);
  fn in_flight() -> MutexGuard<'static, Option<Attempt>> {
    IN_FLIGHT.lock().unwrap_or_else(|e| e.into_inner())
  }
  let attempt: Attempt = in_flight()
    .get_or_insert_with(|| {
      let task = tokio::task::spawn_local(async {
        let result: Result<()> = ensure_signed_in().await;
        *in_flight() = None;
        result
      });
      async move {
        task
          .await
          .unwrap_or_else(|e| Err(Error::new(format!("Signing in failed: {e}"))))
      }
      .boxed()
      .shared()
    })
    .clone();
  match tokio::time::timeout(Duration::from_millis(wait_ms), attempt).await {
    Ok(result) => result.map(|()| true),
    Err(_) => Ok(false),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn follows_the_virus_scan_page() {
    let html: &str = r#"<form id="download-form" x action="https://drive.usercontent.google.com/download?id=1&amp;a=2" method="get"><input type="hidden" name="confirm" value="t"><input type="hidden" name="id" value="abc"></form>"#;
    assert_eq!(
      confirm_url(html).as_deref(),
      Some("https://drive.usercontent.google.com/download?a=2&confirm=t&id=abc")
    );
    assert_eq!(confirm_url("<form>"), None);
  }
}
