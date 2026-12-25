//! `d2l-mcp-auth`: manage the saved D2L login.
//!
//! Export, import and push exist for machines without a screen (e.g. a Raspberry Pi): log in on
//! a laptop, then move the login over. Copying the ~/.d2l-session folder itself is not reliable
//! across operating systems, because the browser encrypts its cookie store with a key of its own.
//!
//! Exit codes: 0 done, 1 error, 2 the saved (or imported) login no longer works.
use std::process::ExitCode;

use serde_json::Value;
use url::Url;

use crate::{
  auth, bail,
  browser::Browser,
  cache::write_private,
  config,
  error::{Error, Kind, Result},
  google,
  js::{self, Json, iso, now_ms, to_json},
  marshal::format_date,
  net, obj, re, runtime,
  session::{Cookie, parse_export_file},
  set_var,
};

const USAGE: &str = "Usage:
  d2l-mcp-auth                  Log in and save the session
  d2l-mcp-auth --export <file>  Export session cookies to <file>
  d2l-mcp-auth --import <file>  Import session cookies from <file>
  d2l-mcp-auth --status         Check whether the saved session still works
  d2l-mcp-auth --google         Sign in to the school Google account (for Google Drive)
  d2l-mcp-auth --push [url]     Send this machine's login to a d2l-mcp --http server
                                (url defaults to D2L_PUSH_URL; token from D2L_HTTP_TOKEN)";

const LOGIN_ENDED: u8 = 2;

pub fn run(args: &[String]) -> ExitCode {
  let command: Option<&str> = args.first().map(String::as_str);
  let argument: Option<&str> = args.get(1).map(String::as_str);
  if matches!(command, Some("--status" | "--import")) {
    set_var("D2L_HEADLESS", "true");
  }
  let work = async {
    match (command, argument) {
      (None, _) => login().await,
      (Some("--status"), _) => status().await,
      (Some("--google"), _) => google_login().await,
      (Some("--push"), url) => push_session(url).await,
      (Some("--export"), Some(file)) => export_session(file).await,
      (Some("--import"), Some(file)) => import_session(file).await,
      _ => {
        eprintln!("{USAGE}");
        let help: bool = matches!(command, Some("--help" | "-h"));
        Ok(ExitCode::from(u8::from(!help)))
      }
    }
  };
  match runtime().and_then(|runtime| runtime.block_on(work)) {
    Ok(code) => code,
    Err(error) => {
      eprintln!("Authentication failed: {error}");
      ExitCode::FAILURE
    }
  }
}

/// A time as a person reads it.
fn when(ms: i64) -> String {
  format_date(&iso(ms)).unwrap_or_default()
}

async fn login() -> Result<ExitCode> {
  let host: String = config::d2l_host();
  if let Some(credentials) = config::login_credentials()? {
    println!(
      "Signing in to {host} as {} (from D2L_USERNAME)...",
      credentials.username
    );
    auth::get_token().await?;
    println!(
      "Signed in. Token cached until {}.",
      when(auth::token_expiry())
    );
    return Ok(ExitCode::SUCCESS);
  }
  if config::is_headless_only() {
    eprintln!(
      "No display available, so a login window cannot open here.
Log in on a machine with a screen, then:
  there:  d2l-mcp-auth --export d2l-session.json
  here:   d2l-mcp-auth --import d2l-session.json
(Or set D2L_HEADLESS=false if you have a display, e.g. over VNC.)"
    );
    return Ok(ExitCode::FAILURE);
  }
  println!("Starting D2L authentication...");
  println!("A browser window will open. Please log in to Brightspace.\n");
  auth::get_token().await?;
  println!("\nAuthentication successful!");
  println!("Token expires at: {}\n", when(auth::token_expiry()));
  println!("Your session for {host} has been saved. The MCP server will use it automatically.");
  Ok(ExitCode::SUCCESS)
}

/// The saved session's cookies, including the ones the browser dropped on close.
async fn read_session() -> Result<Vec<Cookie>> {
  const VIA: &str = "readSession";
  let profile = config::session_path();
  if !profile.exists() {
    bail!(
      "No saved session at {}. Run d2l-mcp-auth first.",
      profile.display()
    );
  }
  let _turn = auth::profile_turn().await;
  let browser: Browser = auth::launch(true, true, "1280,720", VIA).await?;
  let cookies: Result<Vec<Cookie>> = browser.cookies().await;
  auth::close(browser, VIA).await;
  cookies
}

/// Cookies in the form `--import` and a server's /session read.
fn export_file(cookies: &[Cookie]) -> Value {
  let cookies: Vec<Value> = cookies.iter().map(Cookie::to_json).collect();
  obj! {
    "format": "d2l-mcp-session", "version": 1, "host": config::d2l_host(),
    "exportedAt": iso(now_ms()), "cookies": cookies,
  }
  .into()
}

async fn export_session(file: &str) -> Result<ExitCode> {
  let cookies: Vec<Cookie> = read_session().await?;
  // The file is as good as your password while the session lasts: owner-only permissions.
  write_private(file.as_ref(), to_json(export_file(&cookies)).as_bytes())?;
  println!(
    "Exported {} cookies to {file} (readable only by you).",
    cookies.len()
  );
  println!(
    "Copy it to the other machine (e.g. with scp), run --import there, then delete both copies."
  );
  Ok(ExitCode::SUCCESS)
}

/// "https://pi.example.com/mcp/abc" → "https://pi.example.com/session". Refuses to send a login
/// unencrypted to another machine.
fn session_endpoint(server: &str) -> Result<Url> {
  let mut url: Url = Url::parse(server)?;
  let base: String = re!(r"/mcp(/[^/]*)?/?$").replace(url.path(), "").into();
  url.set_path(&format!("{}/session", base.trim_end_matches('/')));
  url.set_query(None);
  url.set_fragment(None);
  let local: bool = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
  if url.scheme() != "https" && !(url.scheme() == "http" && local) {
    bail!("Refusing to send your login over plain HTTP to {url}. Use the https:// address.");
  }
  Ok(url)
}

async fn push_session(server: Option<&str>) -> Result<ExitCode> {
  let Some(target) = server
    .map(str::to_owned)
    .or_else(|| config::var("D2L_PUSH_URL"))
  else {
    bail!(
      "Give the server URL (d2l-mcp-auth --push https://your-pi.example.com) or set D2L_PUSH_URL."
    );
  };
  let Some(token) = config::var("D2L_PUSH_TOKEN").or_else(|| config::var("D2L_HTTP_TOKEN")) else {
    bail!("Set D2L_HTTP_TOKEN (or D2L_PUSH_TOKEN) to the server's token.");
  };
  let endpoint: Url = session_endpoint(&target)?;

  // Make sure the login here works first; opens a window if it has expired.
  println!("Checking the login on this machine...");
  auth::get_token().await?;
  let cookies: Vec<Cookie> = read_session().await?;

  println!("Sending {} cookies to {endpoint}...", cookies.len());
  let response = net::client()
    .post(endpoint)
    .header("Authorization", format!("Bearer {token}"))
    .header("Content-Type", "application/json")
    .body(export_file(&cookies).to_string())
    .send()
    .await?;
  let status = response.status();
  let answer: Value = js::parse_json(&response.text().await?).unwrap_or_default();
  if !status.is_success() {
    let reason: &str = answer
      .text("error")
      .or(status.canonical_reason())
      .unwrap_or_default();
    bail!("Server said {}: {reason}", status.as_u16());
  }
  println!(
    "Done: the server is logged in (API token good until {}).",
    format_date(answer.str("tokenExpiresAt")).unwrap_or_default()
  );
  Ok(ExitCode::SUCCESS)
}

async fn import_session(file: &str) -> Result<ExitCode> {
  let text: String =
    std::fs::read_to_string(file).map_err(|e| Error::new(format!("Cannot read {file}: {e}")))?;
  let (host, cookies) = parse_export_file(&text)?;
  let ours: String = config::d2l_host();
  if host != ours {
    eprintln!("Warning: file was exported for {host}, but D2L_HOST here is {ours}.");
  }
  let count: usize = cookies.len();
  match auth::import_cookies(&cookies).await {
    Ok(expires) => {
      println!(
        "Imported {count} cookies into {}.",
        config::session_path().display()
      );
      println!("Session is valid. Token cached until {}.", when(expires));
      Ok(ExitCode::SUCCESS)
    }
    Err(error) if error.kind == Kind::SessionExpired => {
      eprintln!("Imported {count} cookies, but they don't log in: {error}");
      Ok(LOGIN_ENDED.into())
    }
    Err(error) => Err(error),
  }
}

async fn google_login() -> Result<ExitCode> {
  let email: Option<String> = config::google_email();
  let account: String = email.map_or(String::new(), |e| format!(" as {e}"));
  if config::is_headless_only() {
    println!("Signing in to Google{account} in the background...");
    google::ensure_signed_in().await?;
  } else {
    if config::login_credentials()?.is_some() {
      println!(
        "A browser window will open and sign in to Google{account} by itself (school email, then the Microsoft page)."
      );
    } else {
      println!("A browser window will open. Sign in to your school Google account there.");
    }
    google::sign_in_with_window().await?;
  }
  println!(
    "Signed in to Google. Drive files can now be read; the sign-in is saved with the D2L session (and included in --export/--push)."
  );
  Ok(ExitCode::SUCCESS)
}

async fn status() -> Result<ExitCode> {
  println!(
    "Checking the saved login for {} (profile {})...",
    config::d2l_host(),
    config::session_path().display()
  );
  match auth::get_token().await {
    Ok(_) => println!(
      "Session is valid. Token cached until {}.",
      when(auth::token_expiry())
    ),
    Err(error) if error.kind == Kind::SessionExpired => {
      eprintln!("{error}");
      return Ok(LOGIN_ENDED.into());
    }
    Err(error) => return Err(error),
  }
  match google::ensure_signed_in().await {
    Ok(()) => println!("Google (Drive): signed in."),
    // Google is optional: report it without failing the D2L check.
    Err(error) => println!("Google (Drive): not signed in. {error}"),
  }
  Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_the_session_address_from_any_form_of_the_url() {
    for (server, endpoint) in [
      ("https://pi.example.com", "https://pi.example.com/session"),
      (
        "https://pi.example.com/mcp",
        "https://pi.example.com/session",
      ),
      (
        "https://pi.example.com/mcp/secret-token",
        "https://pi.example.com/session",
      ),
      (
        "https://example.com/d2l/mcp/?x=1",
        "https://example.com/d2l/session",
      ),
      ("http://127.0.0.1:3000", "http://127.0.0.1:3000/session"),
      ("http://[::1]:3000/mcp", "http://[::1]:3000/session"),
    ] {
      assert_eq!(session_endpoint(server).unwrap().as_str(), endpoint);
    }
  }

  #[test]
  fn never_sends_a_login_unencrypted() {
    for server in [
      "http://pi.example.com",
      "http://localhost.example.com",
      "http://127.0.0.1@example.com",
      "ftp://localhost",
    ] {
      assert!(session_endpoint(server).is_err(), "{server}");
    }
  }

  #[test]
  fn an_export_can_be_imported() {
    let cookie: Cookie = Cookie::from_json(&obj! { "name": "a", "value": "b" }.into());
    let text: String = export_file(std::slice::from_ref(&cookie)).to_string();
    assert_eq!(parse_export_file(&text).unwrap().1, [cookie]);
    assert!(parse_export_file(r#"{"cookies":[]}"#).is_err());
  }
}
