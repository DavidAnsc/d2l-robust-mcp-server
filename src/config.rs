//! Every environment-driven setting. Read when used, not once at start, so a `.env` file loaded
//! by main is still picked up. The settings and their defaults are documented in README.md.
use std::{
  env,
  path::{Path, PathBuf},
};

use crate::{
  bail,
  error::{Error, Result},
  js::{Json, parse_json, trim},
  re,
};

/// Kept for compatibility with the original project's default. Set D2L_HOST for your school.
const DEFAULT_HOST: &str = "learn.ul.ie";
const MB: u64 = 1024 * 1024;

/// Brightspace API versions: Learning Environment (content, grades…) and Learning Platform (users).
pub const LE_VERSION: &str = "1.57";
pub const LP_VERSION: &str = "1.43";

/// A setting, or None when it is unset or empty.
pub fn var(name: &str) -> Option<String> {
  env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn home() -> PathBuf {
  env::home_dir().unwrap_or_default()
}

/// D2L_HOST, else the host the saved login was made for, else the default.
pub fn d2l_host() -> String {
  let host: String = var("D2L_HOST")
    .or_else(saved_login_host)
    .unwrap_or_else(|| DEFAULT_HOST.into());
  re!("^https?://")
    .replace(&host, "")
    .trim_end_matches('/')
    .into()
}

pub fn d2l_base_url() -> String {
  format!("https://{}", d2l_host())
}

/// A whole number above zero, as JavaScript's `Number()` would read it.
fn positive(text: &str) -> Option<i64> {
  trim(text)
    .parse::<f64>()
    .ok()
    .filter(|n| n.fract() == 0.0 && *n > 0.0)
    .map(|n| n as i64)
}

/// The course to query: the one the caller gave, else D2L_COURSE_ID.
pub fn resolve_course_id(provided: Option<i64>) -> Result<i64> {
  if let Some(id) = provided {
    return Ok(id);
  }
  match var("D2L_COURSE_ID") {
    Some(raw) => positive(&raw).ok_or_else(|| {
      Error::new(format!(
        "D2L_COURSE_ID must be a positive whole number, got \"{raw}\"."
      ))
    }),
    None => bail!(
      "orgUnitId is required. Pass it (get_my_courses lists them) or set the D2L_COURSE_ID environment variable."
    ),
  }
}

/// IANA time zone for dates in answers. None means the machine's own.
pub fn display_time_zone() -> Option<String> {
  var("D2L_TIMEZONE")
}

/// Where the browser profile (cookies, SSO state) lives.
pub fn session_path() -> PathBuf {
  var("D2L_SESSION_PATH").map_or_else(|| home().join(".d2l-session"), Into::into)
}

/// The copy of the login cookies kept beside the profile (see saved_cookies.rs).
pub fn saved_cookies_path() -> PathBuf {
  session_path().join("d2l-mcp-cookies.json")
}

fn saved_login_host() -> Option<String> {
  let text: String = std::fs::read_to_string(saved_cookies_path()).ok()?;
  parse_json(&text).ok()?.text("host").map(str::to_owned)
}

#[derive(Clone)]
pub struct Credentials {
  pub username: String,
  pub password: String,
}

/// The school account to sign in with automatically: D2L_USERNAME plus D2L_PASSWORD, or
/// D2L_PASSWORD_FILE (which keeps the password out of the process environment).
pub fn login_credentials() -> Result<Option<Credentials>> {
  let username: Option<String> = var("D2L_USERNAME")
    .map(|u| trim(&u).to_owned())
    .filter(|u| !u.is_empty());
  let mut password: Option<String> = var("D2L_PASSWORD");
  if password.is_none()
    && let Some(file) = var("D2L_PASSWORD_FILE")
  {
    let text: String = std::fs::read_to_string(&file)
      .map_err(|e| Error::new(format!("Cannot read D2L_PASSWORD_FILE ({file}): {e}")))?;
    password = Some(re!(r"\r?\n$").replace(&text, "").into_owned()).filter(|p| !p.is_empty());
  }
  match (username, password) {
    (None, None) => Ok(None),
    (Some(username), Some(password)) => Ok(Some(Credentials { username, password })),
    _ => bail!(
      "Automatic login needs both D2L_USERNAME and D2L_PASSWORD (or D2L_PASSWORD_FILE); only one is set."
    ),
  }
}

/// The school Google account: D2L_GOOGLE_EMAIL, else D2L_USERNAME (usually the same address).
pub fn google_email() -> Option<String> {
  ["D2L_GOOGLE_EMAIL", "D2L_USERNAME"]
    .iter()
    .filter_map(|name| var(name))
    .map(|v| trim(&v).to_owned())
    .find(|v| !v.is_empty())
}

/// An on/off setting; None when unset or anything else.
fn flag(name: &str) -> Option<bool> {
  match var(name)?.to_lowercase().as_str() {
    "true" | "1" => Some(true),
    "false" | "0" => Some(false),
    _ => None,
  }
}

/// True when the server must never open a visible browser window: it was asked not to, or there
/// is no display to show one on (a headless Raspberry Pi).
pub fn is_headless_only() -> bool {
  flag("D2L_HEADLESS").unwrap_or_else(|| {
    cfg!(target_os = "linux") && var("DISPLAY").is_none() && var("WAYLAND_DISPLAY").is_none()
  })
}

#[derive(Clone)]
pub struct HttpConfig {
  pub host: String,
  pub port: u16,
  /// Shared secret clients must send.
  pub token: Option<String>,
  /// Run without a token, for when something in front already authenticates.
  pub allow_no_auth: bool,
  /// Offer download_file, which writes to this machine's disk.
  pub enable_download: bool,
  /// Accept a fresh login at POST /session (from `d2l-mcp-auth --push`).
  pub allow_session_push: bool,
  pub oauth: bool,
  /// The address clients reach this server at. Needed for OAuth.
  pub public_url: Option<String>,
  pub oauth_state_path: PathBuf,
}

pub fn http_config() -> Result<HttpConfig> {
  let raw: String = var("D2L_HTTP_PORT").unwrap_or_else(|| "3000".into());
  let Ok(port) = trim(&raw).parse::<u16>() else {
    bail!("Invalid D2L_HTTP_PORT: {raw}");
  };
  Ok(HttpConfig {
    host: var("D2L_HTTP_HOST").unwrap_or_else(|| "127.0.0.1".into()),
    port,
    token: var("D2L_HTTP_TOKEN"),
    allow_no_auth: var("D2L_HTTP_ALLOW_NO_AUTH").as_deref() == Some("true"),
    enable_download: flag("D2L_HTTP_ENABLE_DOWNLOAD") == Some(true),
    allow_session_push: flag("D2L_HTTP_ALLOW_SESSION_PUSH") != Some(false),
    oauth: flag("D2L_OAUTH") == Some(true),
    public_url: var("D2L_PUBLIC_URL")
      .map(|u| u.trim_end_matches('/').to_owned())
      .filter(|u| !u.is_empty()),
    oauth_state_path: var("D2L_OAUTH_STATE")
      .map_or_else(|| session_path().join("oauth.json"), Into::into),
  })
}

/// Where to POST a message when the login expires, e.g. an ntfy.sh topic.
pub fn notify_url() -> Option<String> {
  var("D2L_NOTIFY_URL")
}

/// Which browser to launch, or None to let the driver manager find Chrome.
pub fn browser_path() -> Option<String> {
  // "playwright" meant Playwright's own Chromium, which is gone: treat it as unset.
  if let Some(path) = var("D2L_BROWSER_PATH").filter(|p| p.to_lowercase() != "playwright") {
    return Some(path);
  }
  let chrome: &str = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
  (cfg!(target_os = "macos") && Path::new(chrome).exists()).then(|| chrome.into())
}

/// Extra Chrome flags from D2L_BROWSER_ARGS, separated by spaces; a value with spaces goes in
/// double quotes.
pub fn browser_args() -> Vec<String> {
  re!(r#"(?:[^\s"]+|"[^"]*")+"#)
    .find_iter(&var("D2L_BROWSER_ARGS").unwrap_or_default())
    .map(|m| m.as_str().replace('"', ""))
    .collect()
}

/// Which chromedriver to use, or None to fetch the matching one. There are no downloads for
/// Linux on ARM, so a Raspberry Pi uses the system's.
pub fn chromedriver_path() -> Option<PathBuf> {
  let system: &str = "/usr/bin/chromedriver";
  var("D2L_CHROMEDRIVER_PATH")
    .or_else(|| {
      let arm: bool = cfg!(all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "arm")
      ));
      (arm && Path::new(system).exists()).then(|| system.into())
    })
    .map(Into::into)
}

/// A size setting in megabytes, as bytes.
fn megabytes(name: &str, fallback: f64) -> u64 {
  let mb: f64 = var(name)
    .and_then(|v| trim(&v).parse::<f64>().ok())
    .filter(|mb| mb.is_finite() && *mb > 0.0)
    .unwrap_or(fallback);
  (mb * MB as f64) as u64
}

/// Largest file read_file will fetch, in bytes.
pub fn max_file_bytes() -> u64 {
  megabytes("D2L_MAX_FILE_MB", 50.0)
}

/// The file limit in megabytes, as messages show it.
pub fn max_file_mb() -> String {
  (max_file_bytes() as f64 / MB as f64).to_string()
}

/// The error for a file over D2L_MAX_FILE_MB. `name` says which file, when there are several.
pub fn file_too_large(name: &str) -> Error {
  Error::new(format!(
    "{name} is over the {} MB limit (D2L_MAX_FILE_MB).",
    max_file_mb()
  ))
}

/// Key used by Gmail's contacts autocomplete endpoint.
pub fn gmail_api_key() -> Result<String> {
  match var("D2L_GMAIL_API_KEY").map(|k| trim(&k).to_owned()) {
    Some(key) if !key.is_empty() => Ok(key),
    _ => bail!("Set D2L_GMAIL_API_KEY to look up contacts, or provide the full email address."),
  }
}

/// Whether the email tools are offered (D2L_EMAIL=off leaves them out).
pub fn email_enabled() -> bool {
  flag("D2L_EMAIL") != Some(false)
    && var("D2L_EMAIL").is_none_or(|v| !v.eq_ignore_ascii_case("off"))
}

/// When set, download_file only writes inside this folder.
pub fn download_root() -> Option<PathBuf> {
  var("D2L_DOWNLOAD_DIR").map(Into::into)
}

/// Where extracted file text is kept between runs; None when the cache is off.
pub fn cache_dir() -> Option<PathBuf> {
  let off: bool =
    var("D2L_CACHE").is_some_and(|v| ["off", "false", "0"].contains(&v.to_lowercase().as_str()));
  (!off).then(|| var("D2L_CACHE_DIR").map_or_else(|| home().join(".d2l-mcp-cache"), Into::into))
}

/// Where d2l-mcp-sync writes its Markdown copy of each course.
pub fn sync_dir() -> PathBuf {
  var("D2L_SYNC_DIR").map_or_else(|| home().join("d2l-courses"), Into::into)
}

pub fn cache_max_bytes() -> u64 {
  megabytes("D2L_CACHE_MAX_MB", 200.0)
}

/// OCR for scanned PDFs runs when its programs are installed, unless D2L_OCR=off.
pub fn ocr_enabled() -> bool {
  var("D2L_OCR").is_none_or(|v| !["off", "false", "0"].contains(&v.to_lowercase().as_str()))
}

/// Most pages OCR reads from one PDF.
pub fn ocr_max_pages() -> usize {
  var("D2L_OCR_MAX_PAGES")
    .and_then(|v| positive(&v))
    .map_or(40, |n| n as usize)
}

/// D2L_ACTIVE_COURSES: the courses that count as active when D2L's own dates can't be trusted.
pub fn active_course_override() -> Result<Option<Vec<i64>>> {
  let Some(raw) = var("D2L_ACTIVE_COURSES")
    .map(|r| trim(&r).to_owned())
    .filter(|r| !r.is_empty())
  else {
    return Ok(None);
  };
  let ids: Option<Vec<i64>> = raw.split(',').map(positive).collect();
  match ids {
    Some(ids) => Ok(Some(ids)),
    None => bail!("D2L_ACTIVE_COURSES must be comma-separated course IDs, got \"{raw}\"."),
  }
}
