//! Getting from the saved browser session to a Brightspace API token.
//!
//! Brightspace's own web pages call its API with a short-lived bearer token. We open the home
//! page in the saved browser profile, watch its outgoing API requests and keep the token they
//! carry. The profile's cookies are what keep you logged in between runs.
//!
//! When the profile is no longer logged in: with a display, a visible browser window opens so
//! you can log in; headless-only (no display, or HTTP mode), the call fails with SessionExpired,
//! so the caller can tell you.
use std::{
  collections::HashSet,
  io::Write,
  path::PathBuf,
  sync::{LazyLock, Mutex, MutexGuard},
  time::{Duration, Instant},
};

use futures::{
  FutureExt,
  future::{BoxFuture, Shared},
};
use serde_json::Value;

use crate::{
  bail,
  browser::{Browser, wait},
  cache::create_private_dir,
  config,
  error::{Error, Result},
  js::{Json, iso, now_ms},
  login_page::{is_login_page, try_auto_login},
  saved_cookies,
  session::{self, Cookie, session_expired},
};

/// Brightspace tokens last about an hour.
const TOKEN_TTL_MS: i64 = 60 * 60 * 1000;
const TOKEN_REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;

const PASSWORD_LOGIN_MS: u64 = 90_000;
const TOKEN_AFTER_SIGN_IN_MS: u64 = 30_000;
const MANUAL_LOGIN_MS: u64 = 120_000;

/// How long to wait for the single-sign-on redirect and the token. Shorter when nobody is
/// there to log in.
fn waits(unattended: bool) -> (u64, u64) {
  if unattended {
    (15_000, 10_000)
  } else {
    (60_000, 120_000)
  }
}

type Attempt = Shared<BoxFuture<'static, Result<String>>>;

#[derive(Default)]
struct Tokens {
  token: String,
  expires_at: i64,
  in_flight: Option<Attempt>,
}

fn tokens() -> MutexGuard<'static, Tokens> {
  static TOKENS: LazyLock<Mutex<Tokens>> = LazyLock::new(Mutex::default);
  TOKENS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Chrome can only have the saved profile open once at a time. Every use of it (token refresh,
/// cookie-based download, session import) waits its turn here.
pub async fn profile_turn() -> tokio::sync::MutexGuard<'static, ()> {
  static QUEUE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
  QUEUE.lock().await
}

/// Each Chrome launch and close is written down, to find what keeps the profile busy.
fn log_launch(line: &str) {
  let path: PathBuf = config::var("D2L_LAUNCH_LOG").map_or_else(
    || config::home().join(".d2l-mcp-launches.log"),
    PathBuf::from,
  );
  let log = std::fs::OpenOptions::new()
    .append(true)
    .create(true)
    .open(path);
  // Logging must never break a launch.
  if let Ok(mut log) = log {
    let _ = writeln!(log, "{} pid={} {line}", iso(now_ms()), std::process::id());
  }
}

/// Open a browser on the saved profile, putting back the login cookies Chrome dropped when it
/// was last closed. `via` says who asked, for the launch log. Close it when done.
pub async fn launch(headless: bool, restore: bool, size: &str, via: &str) -> Result<Browser> {
  let started: Instant = Instant::now();
  log_launch(&format!("LAUNCH headless={headless} via {via}"));
  let browser: Browser = match Browser::launch(&config::session_path(), headless, size).await {
    Ok(browser) => browser,
    Err(error) => {
      log_launch(&format!(
        "LAUNCH FAILED after {}ms: {error}",
        started.elapsed().as_millis()
      ));
      return Err(error);
    }
  };
  if restore && let Err(error) = saved_cookies::restore(&browser).await {
    eprintln!("Could not restore saved cookies: {error}");
  }
  Ok(browser)
}

pub async fn close(browser: Browser, via: &str) {
  log_launch(&format!("CLOSE (launched via {via})"));
  browser.close().await;
}

fn expired() -> Error {
  session::mark_expired();
  session_expired()
}

/// The token in a request's Authorization header.
fn bearer(headers: &Value) -> Option<String> {
  headers.as_object()?.iter().find_map(|(name, value)| {
    name
      .eq_ignore_ascii_case("authorization")
      .then(|| value.as_str()?.strip_prefix("Bearer "))?
      .map(str::to_owned)
  })
}

/// Finds the token in network events. Its request and headers can arrive as two events.
#[derive(Default)]
struct TokenScan {
  api_requests: HashSet<String>,
  token: Option<String>,
}

impl TokenScan {
  fn scan(&mut self, events: &[Value]) {
    for event in events {
      let params: &Value = event.at("params");
      let id: &str = params.str("requestId");
      let request: &Value = params.at("request");
      let found: Option<String> = match event.str("method") {
        "Network.requestWillBeSent" if request.str("url").contains("/d2l/api/") => {
          self.api_requests.insert(id.into());
          bearer(request.at("headers"))
        }
        "Network.requestWillBeSentExtraInfo" if self.api_requests.contains(id) => {
          bearer(params.at("headers"))
        }
        _ => None,
      };
      self.token = found.or(self.token.take());
    }
  }
}

fn home_page() -> String {
  format!("{}/d2l/home", config::d2l_base_url())
}

/// Open the home page and capture the bearer token from its API calls. `unattended`: nobody is
/// watching, so give up quickly if a login is needed; the answer is then None.
async fn capture_token(browser: &Browser, unattended: bool) -> Result<Option<String>> {
  let (sso_wait, mut token_wait) = waits(unattended);
  let mut scan: TokenScan = TokenScan::default();
  browser.goto(&home_page()).await?;
  scan.scan(&browser.network_events().await);
  if is_login_page(&browser.url().await?) {
    if try_auto_login(browser, sso_wait, PASSWORD_LOGIN_MS).await? {
      // Right after a sign-in the session is known good, so allow longer than usual.
      token_wait = token_wait.max(TOKEN_AFTER_SIGN_IN_MS);
      // Sign-in can land on a page that makes no API calls; load home again so one carries a
      // token.
      scan.scan(&browser.network_events().await);
      if scan.token.is_none() {
        browser.goto(&home_page()).await?;
        scan.scan(&browser.network_events().await);
      }
    } else if unattended {
      return Ok(None);
    }
  }
  let deadline: Instant = Instant::now() + Duration::from_millis(token_wait);
  while scan.token.is_none() && Instant::now() < deadline {
    if is_login_page(&browser.url().await?) {
      if unattended {
        return Ok(None);
      }
      wait(2000).await; // a person is logging in
    } else {
      // Logged in; nudge the page into making API calls if it hasn't yet.
      wait(2000).await;
      let _ = browser.evaluate("window.scrollBy(0, 100)", &[]).await;
      wait(1000).await;
    }
    scan.scan(&browser.network_events().await);
  }
  if scan.token.is_none() && !unattended {
    bail!("Failed to capture authentication token. Please try again.");
  }
  Ok(scan.token)
}

/// Whether to start in the background, or None when no login is possible at all: with a saved
/// session or automatic-login credentials, try quietly first; only show a window if that fails
/// and there is a screen to show it on.
fn try_quietly() -> Result<bool> {
  let quiet: bool = config::session_path().exists() || config::login_credentials()?.is_some();
  if !quiet && config::is_headless_only() {
    return Err(expired());
  }
  Ok(quiet)
}

const TOKEN_SIZE: &str = "1280,720";

async fn fetch_token() -> Result<String> {
  const VIA: &str = "getToken";
  let _turn = profile_turn().await;
  let quiet: bool = try_quietly()?;
  let mut browser: Browser = launch(quiet, true, TOKEN_SIZE, VIA).await?;
  let mut captured: Result<Option<String>> = capture_token(&browser, quiet).await;
  if matches!(captured, Ok(None)) {
    close(browser, VIA).await;
    if config::is_headless_only() {
      return Err(expired());
    }
    eprintln!("Session expired, opening browser for login...");
    browser = launch(false, true, TOKEN_SIZE, VIA).await?;
    captured = capture_token(&browser, false).await;
  }
  let result: Result<String> = async {
    let token: String = captured?.ok_or_else(expired)?;
    saved_cookies::save(&browser).await?;
    let expires_at: i64 = now_ms() + TOKEN_TTL_MS;
    let mut tokens = tokens();
    tokens.token = token.clone();
    tokens.expires_at = expires_at;
    drop(tokens);
    session::mark_valid(Some(expires_at));
    Ok(token)
  }
  .await;
  close(browser, VIA).await;
  result
}

/// Several tool calls can need a token at once; launch at most one browser for them. It runs on
/// its own, so it carries on when its callers stop waiting.
fn attempt() -> Attempt {
  let mut state = tokens();
  if let Some(attempt) = &state.in_flight {
    return attempt.clone();
  }
  let task = tokio::task::spawn_local(async {
    let result: Result<String> = fetch_token().await;
    tokens().in_flight = None;
    result
  });
  let attempt: Attempt = async move {
    task
      .await
      .unwrap_or_else(|e| Err(Error::new(format!("Signing in failed: {e}"))))
  }
  .boxed()
  .shared();
  state.in_flight = Some(attempt.clone());
  attempt
}

/// A valid API token, from memory or from the saved session.
pub async fn get_token() -> Result<String> {
  let now: i64 = now_ms();
  let (token, expires_at): (String, i64) = {
    let state = tokens();
    (state.token.clone(), state.expires_at)
  };
  if !token.is_empty() && now < expires_at - TOKEN_REFRESH_MARGIN_MS {
    return Ok(token);
  }
  let attempt: Attempt = attempt();
  // Close to expiry but not past it: keep using the current token while a new one is fetched in
  // the background. A 401 still forces a refresh.
  if !token.is_empty() && now < expires_at {
    return Ok(token);
  }
  attempt.await
}

/// Get a fresh token now (signing in again if the session has ended), but wait at most
/// `wait_ms`: MCP clients give up on long tool calls. True when signed in; false when it is
/// still running in the background, and asking again joins that same attempt. Fails with the
/// sign-in's own error when it fails in time.
pub async fn sign_in_again(wait_ms: u64) -> Result<bool> {
  if tokens().in_flight.is_none() {
    clear_token_cache();
  }
  match tokio::time::timeout(Duration::from_millis(wait_ms), get_token()).await {
    Ok(result) => result.map(|_| true),
    Err(_) => Ok(false),
  }
}

pub fn clear_token_cache() {
  let mut state = tokens();
  state.token.clear();
  state.expires_at = 0;
}

pub fn token_expiry() -> i64 {
  tokens().expires_at
}

/// Run `f` with a logged-in browser, for requests that need the session's cookies rather than
/// the API token (files under /content/). The browser is closed afterwards.
pub async fn with_authenticated_browser<T>(
  f: impl AsyncFnOnce(&Browser) -> Result<T>,
) -> Result<T> {
  const VIA: &str = "withAuthenticatedContext";
  let _turn = profile_turn().await;
  let quiet: bool = try_quietly()?;
  let mut browser: Browser = launch(quiet, true, TOKEN_SIZE, VIA).await?;
  let mut signed_in: Result<bool> = open_home(&browser, quiet).await;
  if quiet && matches!(signed_in, Ok(false)) {
    close(browser, VIA).await;
    if config::is_headless_only() {
      return Err(expired());
    }
    eprintln!("Session expired, opening browser for login...");
    browser = launch(false, true, TOKEN_SIZE, VIA).await?;
    signed_in = browser.goto(&home_page()).await.map(|()| false);
  }
  let result: Result<T> = async {
    if !signed_in? {
      // A person is at the window: wait for them to finish logging in.
      browser
        .wait_for_url(|url| !is_login_page(url), MANUAL_LOGIN_MS)
        .await?;
    }
    saved_cookies::save(&browser).await?;
    session::mark_valid(None);
    f(&browser).await
  }
  .await;
  close(browser, VIA).await;
  result
}

/// Open the home page, logging in without a person if needed. Whether we are logged in.
async fn open_home(browser: &Browser, unattended: bool) -> Result<bool> {
  browser.goto(&home_page()).await?;
  if !is_login_page(&browser.url().await?) {
    return Ok(true);
  }
  try_auto_login(browser, waits(unattended).0, PASSWORD_LOGIN_MS).await
}

/// Replace the saved session's cookies (pushed over HTTP), then check that they work. Returns
/// the new token's expiry.
pub async fn import_cookies(cookies: &[Cookie]) -> Result<i64> {
  const VIA: &str = "importCookies";
  {
    let _turn = profile_turn().await;
    create_private_dir(&config::session_path())?;
    let browser: Browser = launch(true, false, TOKEN_SIZE, VIA).await?;
    let replaced: Result<()> = async {
      browser.clear_cookies().await?;
      browser.add_cookies(cookies).await?;
      // Keep the imported set as the saved copy too, so an older copy can't be restored over it.
      saved_cookies::save(&browser).await
    }
    .await;
    close(browser, VIA).await;
    replaced?;
  }
  clear_token_cache();
  get_token().await?;
  Ok(token_expiry())
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn finds_the_token_split_over_two_events() {
    let request = |id: &str, url: &str| {
      json!({ "method": "Network.requestWillBeSent",
        "params": { "requestId": id, "request": { "url": url, "headers": {} } } })
    };
    let extra = |id: &str, token: &str| {
      json!({ "method": "Network.requestWillBeSentExtraInfo",
        "params": { "requestId": id, "headers": { "authorization": token } } })
    };
    let mut scan: TokenScan = TokenScan::default();
    scan.scan(&[
      request("1", "https://ads.example/x"),
      extra("1", "Bearer wrong"),
      request("2", "https://school.example/d2l/api/lp/1.43/users/whoami"),
      extra("2", "Basic wrong"),
    ]);
    assert_eq!(scan.token, None);
    scan.scan(&[extra("2", "Bearer right")]);
    scan.scan(&[]);
    assert_eq!(scan.token.as_deref(), Some("right"));
  }
}
