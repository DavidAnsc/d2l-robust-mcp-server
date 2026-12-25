//! Whether the saved logins (D2L's and Google's) last worked, the errors raised when they
//! haven't, and the shape of a cookie as export files and the saved copy store it.
use std::sync::{LazyLock, Mutex, MutexGuard};

use serde_json::Value;

use crate::{
  bail, config,
  error::{Error, Kind, Result},
  js::{self, Json, Obj},
  net, obj,
};

const EXPIRED: &str = "D2L session expired or missing. Log in again by running `d2l-mcp-auth` on this machine, or on your laptop run `d2l-mcp-auth --push <server URL>` to send it a fresh login.";
const GOOGLE_SIGN_IN: &str = "Not signed in to the school Google account, and automatic sign-in could not run. Set D2L_USERNAME and D2L_PASSWORD (the school login) so the server signs in by itself, or run `d2l-mcp-auth --google` once.";

pub fn session_expired() -> Error {
  Error::with_kind(Kind::SessionExpired, EXPIRED)
}

/// Google needs a sign-in that can't happen now. An empty message means the usual advice.
pub fn google_sign_in_needed(message: &str) -> Error {
  let message: &str = if message.is_empty() {
    GOOGLE_SIGN_IN
  } else {
    message
  };
  Error::with_kind(
    Kind::GoogleSignIn {
      browser_refused: false,
    },
    message,
  )
}

#[derive(Default)]
struct Status {
  state: State,
  last_success: Option<i64>,
  last_failure: Option<i64>,
  token_expires: Option<i64>,
  google: State,
  google_last_success: Option<i64>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
  #[default]
  Unknown,
  Valid,
  Expired,
}

impl State {
  fn word(self) -> &'static str {
    match self {
      Self::Unknown => "unknown",
      Self::Valid => "valid",
      Self::Expired => "expired",
    }
  }
}

fn status() -> MutexGuard<'static, Status> {
  static STATUS: LazyLock<Mutex<Status>> = LazyLock::new(Mutex::default);
  STATUS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn mark_google_signed_in() {
  let mut s = status();
  s.google = State::Valid;
  s.google_last_success = Some(js::now_ms());
}

pub fn mark_google_signed_out() {
  status().google = State::Expired;
}

pub fn google_status() -> Obj {
  let s = status();
  obj! { "state": s.google.word(), "lastSuccessAt": s.google_last_success.map(js::iso) }
}

pub fn mark_valid(token_expires: Option<i64>) {
  let mut s = status();
  s.state = State::Valid;
  s.last_success = Some(js::now_ms());
  if token_expires.is_some() {
    s.token_expires = token_expires;
  }
}

pub fn mark_expired() {
  let mut s = status();
  if s.state != State::Expired {
    notify_expired();
  }
  s.state = State::Expired;
  s.last_failure = Some(js::now_ms());
  s.token_expires = None;
}

/// Tell the owner the login ran out (once per expiry), if D2L_NOTIFY_URL is set.
fn notify_expired() {
  let Some(url) = config::notify_url() else {
    return;
  };
  let body: String = format!(
    "D2L login on {} has expired. On your laptop run: d2l-mcp-auth --push <server URL>",
    hostname()
  );
  tokio::spawn(async move {
    let sent = net::client()
      .post(url)
      .header("Title", "D2L MCP: log in again")
      .header("Tags", "warning")
      .body(body)
      .send()
      .await;
    if let Err(error) = sent {
      eprintln!(
        "Could not send expiry notification: {}",
        error.without_url()
      );
    }
  });
}

#[cfg(windows)]
fn hostname() -> String {
  config::var("COMPUTERNAME").unwrap_or_else(|| "this machine".into())
}

#[cfg(unix)]
fn hostname() -> String {
  let mut buffer: [u8; 256] = [0; 256];
  // SAFETY: gethostname writes at most the length given into a buffer of that length.
  let failed: i32 = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
  let end: usize = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
  if failed == 0 {
    String::from_utf8_lossy(&buffer[..end]).into_owned()
  } else {
    "this machine".into()
  }
}

pub fn session_status() -> Obj {
  let s = status();
  let message: &str = match s.state {
    State::Valid => "Session is valid.",
    State::Expired => EXPIRED,
    State::Unknown => "Session has not been checked yet since the server started.",
  };
  obj! {
    "state": s.state.word(),
    "lastSuccessAt": s.last_success.map(js::iso),
    "lastFailureAt": s.last_failure.map(js::iso),
    "tokenExpiresAt": s.token_expires.map(js::iso),
    "message": message,
  }
}

/// A cookie as the browser reports it, and as session export files store it.
#[derive(Clone, Debug, PartialEq)]
pub struct Cookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  /// Unix seconds; -1 for a session cookie.
  pub expires: f64,
  pub http_only: bool,
  pub secure: bool,
  pub same_site: String,
}

impl Cookie {
  pub fn from_json(c: &Value) -> Self {
    Self {
      name: c.str("name").into(),
      value: c.str("value").into(),
      domain: c.str("domain").into(),
      path: c.str("path").into(),
      expires: if c.is_true("session") {
        -1.0
      } else {
        c.at("expires").as_f64().unwrap_or(-1.0)
      },
      http_only: c.is_true("httpOnly"),
      secure: c.is_true("secure"),
      same_site: c.text("sameSite").unwrap_or("Lax").into(),
    }
  }

  pub fn to_json(&self) -> Value {
    obj! {
      "name": self.name, "value": self.value, "domain": self.domain, "path": self.path,
      "expires": js::number(self.expires), "httpOnly": self.http_only, "secure": self.secure,
      "sameSite": self.same_site,
    }
    .into()
  }

  /// What makes two cookies the same one.
  pub fn key(&self) -> (&str, &str, &str) {
    (&self.name, &self.domain, &self.path)
  }
}

/// The host and cookies in a `d2l-mcp-auth --export` file.
pub fn parse_export_file(text: &str) -> Result<(String, Vec<Cookie>)> {
  let data: Value = js::parse_json(text)?;
  match data.at("cookies").as_array() {
    Some(cookies) if data.str("format") == "d2l-mcp-session" && data.int("version") == Some(1) => {
      Ok((
        data.str("host").into(),
        cookies.iter().map(Cookie::from_json).collect(),
      ))
    }
    _ => bail!("Not a d2l-mcp-auth --export file."),
  }
}
