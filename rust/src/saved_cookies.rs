//! A copy of the login cookies kept next to the browser profile.
//!
//! Chrome drops session cookies (ones with no expiry date) when the profile is closed, and
//! Brightspace's login cookies are session cookies on many sites. So the cookies are saved after
//! every successful login check, and any that Chrome dropped are put back when the profile is
//! opened again. The file also records which D2L_HOST the login was for (see config.rs). The
//! TypeScript tools read and write the same file.
use std::collections::HashSet;

use serde_json::Value;

use crate::{
  browser::Browser,
  cache::write_private,
  config,
  error::Result,
  js::{self, Json, iso, now_ms},
  obj,
  session::Cookie,
};

pub fn write(cookies: &[Cookie]) -> Result<()> {
  let cookies: Vec<Value> = cookies.iter().map(Cookie::to_json).collect();
  let data: Value =
    obj! { "host": config::d2l_host(), "savedAt": iso(now_ms()), "cookies": cookies }.into();
  // As sensitive as the profile itself: owner-only.
  write_private(&config::saved_cookies_path(), data.to_string().as_bytes())?;
  Ok(())
}

/// Save the browser's current cookies. Call only when it is known to be logged in.
pub async fn save(browser: &Browser) -> Result<()> {
  write(&browser.cookies().await?)
}

fn read() -> Option<(String, Vec<Cookie>)> {
  let text: String = std::fs::read_to_string(config::saved_cookies_path()).ok()?;
  let data: Value = js::parse_json(&text).ok()?;
  let cookies: &Vec<Value> = data.at("cookies").as_array()?;
  Some((
    data.str("host").into(),
    cookies.iter().map(Cookie::from_json).collect(),
  ))
}

/// Which saved cookies to put back: unexpired ones the profile no longer has.
fn to_restore(saved: Vec<Cookie>, present: &[Cookie], now: i64) -> Vec<Cookie> {
  let have: HashSet<(&str, &str, &str)> = present.iter().map(Cookie::key).collect();
  saved
    .into_iter()
    .filter(|c| !have.contains(&c.key()))
    .filter(|c| !(c.expires > 0.0 && c.expires * 1000.0 < now as f64))
    .collect()
}

/// Put back cookies Chrome dropped when the profile was last closed.
pub async fn restore(browser: &Browser) -> Result<()> {
  let Some((host, saved)) = read() else {
    return Ok(());
  };
  if host != config::d2l_host() {
    return Ok(());
  }
  let missing: Vec<Cookie> = to_restore(saved, &browser.cookies().await?, now_ms());
  browser.add_cookies(&missing).await
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn restores_only_dropped_unexpired_cookies() {
    let cookie = |name: &str, expires: i64| {
      Cookie::from_json(
        &json!({ "name": name, "domain": "school.test", "path": "/", "expires": expires }),
      )
    };
    let now: i64 = 1_767_225_600;
    let saved: Vec<Cookie> = vec![
      cookie("session", -1),
      cookie("kept", now + 3600),
      cookie("old", now - 10),
    ];
    let present: Vec<Cookie> = vec![cookie("kept", now + 7200)];
    let names: Vec<String> = to_restore(saved, &present, now * 1000)
      .into_iter()
      .map(|c| c.name)
      .collect();
    assert_eq!(names, ["session"]);
  }
}
