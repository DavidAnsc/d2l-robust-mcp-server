//! The browser, driven over WebDriver (Chrome or Chromium through chromedriver). Everything
//! else talks to the browser through this file:
//!  - Browser: one Chrome on the saved profile folder. Its cookies (all domains, through the
//!    Chrome DevTools Protocol), the network requests its pages made (from Chrome's performance
//!    log), and GET requests sent with its cookies.
//!  - Its page: finding, clicking and typing into elements by Selector, a CSS selector
//!    optionally narrowed by the element's text. Only visible elements count.
use std::{
  path::{Path, PathBuf},
  sync::{Arc, Mutex},
  time::{Duration, Instant},
};

use serde_json::{Value, json};
use thirtyfour::{
  ChromeCapabilities, ChromiumLikeCapabilities, DesiredCapabilities, Key, TimeoutConfiguration,
  TypingData, WebDriver, WebElement,
  common::command::{Command, ExtensionCommand},
  error::WebDriverResult,
  manager::BrowserKind,
};
use url::Url;

use crate::{
  bail,
  client::Downloaded,
  config,
  error::{Error, Result},
  js::{self, Json, Obj, trim},
  net, obj,
  session::Cookie,
  tools::decode_base64,
  tools::files::filename_or,
};

/// Elements matching any of its parts. Texts are JavaScript patterns: the page tests them.
#[derive(Clone)]
pub struct Selector(Vec<Value>);

/// Elements matching any of these CSS selectors.
pub fn css(parts: &[&str]) -> Selector {
  Selector(
    parts
      .iter()
      .map(|css| json!({ "css": css, "text": null, "flags": "" }))
      .collect(),
  )
}

impl Selector {
  /// Or elements matching a CSS selector.
  pub fn or_css(mut self, selector: &str) -> Self {
    self.0.extend(css(&[selector]).0);
    self
  }

  /// Or elements matching `css` whose text matches `pattern`.
  pub fn or_text(mut self, css: &str, pattern: &str, flags: &str) -> Self {
    self
      .0
      .push(json!({ "css": css, "text": pattern, "flags": flags }));
    self
  }
}

/// Elements matching `css` whose text matches a pattern.
pub fn text(css: &str, pattern: &str, flags: &str) -> Selector {
  Selector(Vec::new()).or_text(css, pattern, flags)
}

/// Runs in the page: the visible elements matching any part. A text part keeps only the
/// innermost elements whose text matches (not every element around them).
const FIND_SCRIPT: &str = r"
const parts = arguments[0];
const visible = (el) => {
  if (el instanceof HTMLInputElement && el.type === 'hidden') return false;
  const style = getComputedStyle(el);
  if (style.visibility === 'hidden' || style.display === 'none') return false;
  return el.getClientRects().length > 0;
};
const text = (el) => ((el instanceof HTMLInputElement ? el.value : el.innerText) || '').replace(/\s+/g, ' ').trim();
const found = [];
for (const p of parts) {
  let els;
  try { els = [...document.querySelectorAll(p.css)]; } catch { continue; }
  if (p.text !== null) {
    const re = new RegExp(p.text, p.flags);
    els = els.filter((el) => re.test(text(el)));
    els = els.filter((el) => !els.some((other) => other !== el && el.contains(other)));
  }
  for (const el of els) if (visible(el) && !found.includes(el)) found.push(el);
}
return found;
";

/// chromedriver's log endpoint, which the WebDriver library has no method for.
#[derive(Debug)]
struct PerformanceLog;

impl ExtensionCommand for PerformanceLog {
  fn parameters_json(&self) -> Option<Value> {
    Some(json!({ "type": "performance" }))
  }

  fn method(&self) -> reqwest::Method {
    reqwest::Method::POST
  }

  fn endpoint(&self) -> Arc<str> {
    "/se/log".into()
  }
}

pub async fn wait(ms: u64) {
  tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// An answer to a GET sent with the profile's cookies.
pub struct Fetched {
  pub status: u16,
  /// The last address, after redirects.
  pub url: String,
  pub content_type: String,
  pub disposition: String,
  pub body: Vec<u8>,
}

impl Fetched {
  /// As a download, named `fallback` when the server gives no name.
  pub fn into_download(self, fallback: &str) -> Downloaded {
    Downloaded {
      filename: filename_or(&self.disposition, fallback),
      content_type: if self.content_type.is_empty() {
        "application/octet-stream".into()
      } else {
        self.content_type
      },
      data: self.body,
    }
  }
}

/// Chrome on the saved profile, showing one page. Close it when done: only one can use a
/// profile at a time.
pub struct Browser {
  driver: WebDriver,
  user_agent: Mutex<Option<String>>,
}

fn capabilities(profile: &Path, headless: bool, size: &str) -> WebDriverResult<ChromeCapabilities> {
  let mut caps: ChromeCapabilities = DesiredCapabilities::chrome();
  let mut args: Vec<String> = vec![
    format!("--user-data-dir={}", profile.display()),
    format!("--window-size={size}"),
    "--no-first-run".into(),
    "--no-default-browser-check".into(),
    // Without these, sites can tell the browser is automated (Google refuses some sign-ins).
    "--disable-blink-features=AutomationControlled".into(),
  ];
  args.extend(config::browser_args());
  if headless {
    args.push("--headless=new".into());
  }
  // Chrome's sandbox can't start as root (containers, some Pi setups).
  // SAFETY: getuid only reads this process's user id.
  #[cfg(target_os = "linux")]
  if unsafe { libc::getuid() } == 0 {
    args.push("--no-sandbox".into());
  }
  for arg in args {
    caps.add_arg(&arg)?;
  }
  caps.add_exclude_switch("enable-automation")?;
  if let Some(binary) = config::browser_path() {
    caps.set_binary(&binary)?;
  }
  caps
    .as_mut()
    .set("goog:loggingPrefs", json!({ "performance": "ALL" }))?;
  Ok(caps)
}

impl Browser {
  pub async fn launch(profile: &Path, headless: bool, size: &str) -> Result<Self> {
    let driver_path: Option<PathBuf> = config::chromedriver_path();
    let started = async {
      let mut manager = WebDriver::managed(capabilities(profile, headless, size)?);
      if let Some(path) = &driver_path {
        manager = manager.driver_binary(BrowserKind::Chrome, path.clone());
      }
      let driver: WebDriver = manager.await?;
      let timeouts = TimeoutConfiguration::new(
        Some(Duration::from_secs(30)),
        Some(Duration::from_secs(60)),
        None,
      );
      driver.update_timeouts(timeouts).await?;
      Ok::<WebDriver, thirtyfour::error::WebDriverError>(driver)
    };
    match started.await {
      Ok(driver) => Ok(Self {
        driver,
        user_agent: Mutex::default(),
      }),
      Err(error) => Err(launch_failure(&error.to_string(), driver_path.is_some())),
    }
  }

  pub async fn close(self) {
    let _ = self.driver.quit().await;
  }

  // The page -----------------------------------------------------------------------------------

  pub async fn url(&self) -> Result<String> {
    Ok(self.driver.current_url().await?.into())
  }

  /// Open a URL and wait for the page to finish loading.
  pub async fn goto(&self, url: &str) -> Result<()> {
    self.driver.goto(url).await?;
    self.wait_for_load().await;
    Ok(())
  }

  pub async fn content(&self) -> Result<String> {
    Ok(self.driver.source().await?)
  }

  /// Wait for the page's document to finish loading, then a moment for its scripts to settle.
  pub async fn wait_for_load(&self) {
    let deadline: Instant = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
      let state: Result<Value> = self.evaluate("return document.readyState", &[]).await;
      if state.is_ok_and(|s| s == "complete") {
        break;
      }
      wait(200).await;
    }
    wait(500).await;
  }

  /// Wait until the page's URL passes `test`; fails after `timeout_ms`.
  pub async fn wait_for_url(&self, test: fn(&str) -> bool, timeout_ms: u64) -> Result<()> {
    let deadline: Instant = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
      if test(&self.url().await.unwrap_or_default()) {
        return Ok(());
      }
      wait(500).await;
    }
    bail!(
      "Timed out after {}s waiting for the page to move on.",
      timeout_ms / 1000
    )
  }

  /// Run a script in the page (or the frame switched to) and give back what it returns.
  pub async fn evaluate(&self, script: &str, args: &[Value]) -> Result<Value> {
    let answer = self.driver.execute(script, args.to_vec()).await?;
    Ok(answer.json().clone())
  }

  /// The same for a script that calls its last argument when it is done.
  pub async fn evaluate_async(&self, script: &str, args: &[Value]) -> Result<Value> {
    let answer = self.driver.execute_async(script, args.to_vec()).await?;
    Ok(answer.json().clone())
  }

  /// The elements a script returns.
  pub async fn elements(&self, script: &str, args: &[Value]) -> Vec<WebElement> {
    match self.driver.execute(script, args.to_vec()).await {
      Ok(answer) => answer.elements().unwrap_or_default(),
      Err(_) => Vec::new(),
    }
  }

  /// The visible elements matching `selector`, in document order per part.
  pub async fn find(&self, selector: &Selector) -> Vec<WebElement> {
    self
      .elements(FIND_SCRIPT, &[selector.0.clone().into()])
      .await
  }

  async fn first(&self, selector: &Selector) -> Option<WebElement> {
    self.find(selector).await.into_iter().next()
  }

  pub async fn is_visible(&self, selector: &Selector) -> bool {
    !self.find(selector).await.is_empty()
  }

  /// Click the first visible match. Fails when there is none.
  pub async fn click(&self, selector: &Selector) -> Result<()> {
    let Some(element) = self.first(selector).await else {
      bail!("Nothing to click on the page.");
    };
    if element.click().await.is_err() {
      // Covered by another element (an overlay that is fading out): click it from the page.
      self
        .evaluate("arguments[0].click()", &[element.to_json()?])
        .await?;
    }
    Ok(())
  }

  /// Replace the text in the first visible match by typing `value`.
  pub async fn fill(&self, selector: &Selector, value: &str) -> Result<()> {
    let Some(element) = self.first(selector).await else {
      bail!("No field to type into on the page.");
    };
    element.clear().await?;
    element.send_keys(value).await?;
    Ok(())
  }

  /// The current value of the first visible match, or "".
  pub async fn value(&self, selector: &Selector) -> String {
    match self.first(selector).await {
      Some(element) => element.value().await.ok().flatten().unwrap_or_default(),
      None => String::new(),
    }
  }

  /// The text of each visible match.
  pub async fn texts(&self, selector: &Selector) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for element in self.find(selector).await {
      out.push(element.text().await.unwrap_or_default());
    }
    out
  }

  /// Put files into the first file input matching `css`, visible or not: sites usually hide
  /// theirs behind a button.
  pub async fn set_files(&self, css: &str, paths: &[PathBuf]) -> Result<()> {
    let found = "return [...document.querySelectorAll(arguments[0])]";
    let Some(input) = self.elements(found, &[css.into()]).await.into_iter().next() else {
      bail!("No file upload field on the page.");
    };
    let names: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    input.send_keys(names.join("\n")).await?;
    Ok(())
  }

  /// Press Control+Enter with the focus in the first visible match.
  pub async fn press_control_enter(&self, selector: &Selector) -> Result<()> {
    let Some(element) = self.first(selector).await else {
      bail!("Nothing on the page to press keys in.");
    };
    let keys: TypingData = Key::Control + Key::Enter;
    element.send_keys(keys).await?;
    Ok(())
  }

  /// Work inside a frame until `parent_frame` or `top_frame`.
  pub async fn enter_frame(&self, frame: WebElement) -> Result<()> {
    Ok(frame.enter_frame().await?)
  }

  pub async fn parent_frame(&self) {
    let _ = self.driver.enter_parent_frame().await;
  }

  pub async fn top_frame(&self) -> Result<()> {
    Ok(self.driver.enter_default_frame().await?)
  }

  /// A picture of the page, as base64 PNG.
  pub async fn screenshot(&self) -> Option<String> {
    self
      .driver
      .screenshot_as_png_base64()
      .await
      .ok()
      .filter(|data| !data.is_empty())
  }

  // The browser --------------------------------------------------------------------------------

  async fn cdp(&self, command: &str, params: Value) -> Result<Value> {
    Ok(self.driver.cdp().send_raw(command, params).await?)
  }

  async fn page_user_agent(&self) -> Option<String> {
    let agent: Value = self
      .evaluate("return navigator.userAgent", &[])
      .await
      .ok()?;
    agent.as_str().map(str::to_owned)
  }

  fn agent(&self) -> std::sync::MutexGuard<'_, Option<String>> {
    self.user_agent.lock().unwrap_or_else(|e| e.into_inner())
  }

  /// A background (headless) Chrome says "HeadlessChrome" in its user agent, and some sites
  /// (Gmail among them) then serve a different page or none. Say "Chrome" instead.
  pub async fn use_normal_user_agent(&self) {
    let agent: String = self.page_user_agent().await.unwrap_or_default();
    if !agent.contains("HeadlessChrome") {
      return;
    }
    let agent: String = agent.replace("HeadlessChrome", "Chrome");
    *self.agent() = Some(agent.clone());
    let _ = self
      .cdp(
        "Network.setUserAgentOverride",
        json!({ "userAgent": agent }),
      )
      .await;
  }

  /// Every cookie in the profile, on every domain.
  pub async fn cookies(&self) -> Result<Vec<Cookie>> {
    let answer: Value = self.cdp("Network.getAllCookies", json!({})).await?;
    Ok(
      answer
        .list("cookies")
        .iter()
        .map(Cookie::from_json)
        .collect(),
    )
  }

  pub async fn add_cookies(&self, cookies: &[Cookie]) -> Result<()> {
    if cookies.is_empty() {
      return Ok(());
    }
    let cookies: Vec<Obj> = cookies
      .iter()
      .map(|c| {
        obj! {
          "name": c.name, "value": c.value, "domain": c.domain,
          "path": if c.path.is_empty() { "/" } else { &c.path },
          "httpOnly": c.http_only, "secure": c.secure || c.same_site == "None",
          "sameSite": c.same_site,
          "expires" ?: (c.expires > 0.0).then_some(c.expires),
        }
      })
      .collect();
    self
      .cdp("Network.setCookies", json!({ "cookies": cookies }))
      .await?;
    Ok(())
  }

  pub async fn clear_cookies(&self) -> Result<()> {
    self
      .cdp("Network.clearBrowserCookies", json!({}))
      .await
      .map(drop)
  }

  /// Network events since the last call (Chrome's performance log, which this empties).
  pub async fn network_events(&self) -> Vec<Value> {
    let entries: Vec<Value> = match self
      .driver
      .handle()
      .cmd(Command::ExtensionCommand(Box::new(PerformanceLog)))
      .await
    {
      Ok(answer) => answer.value().unwrap_or_default(),
      Err(_) => Vec::new(),
    };
    entries
      .iter()
      .filter_map(|e| serde_json::from_str::<Value>(e.str("message")).ok())
      .map(|mut e| e["message"].take())
      .filter(|e| e.str("method").starts_with("Network."))
      .collect()
  }

  /// The body of a response the page received (from a Network event's request id).
  pub async fn response_body(&self, request: &str) -> Result<String> {
    let answer: Value = self
      .cdp("Network.getResponseBody", json!({ "requestId": request }))
      .await?;
    let body: &str = answer.str("body");
    Ok(if answer.is_true("base64Encoded") {
      String::from_utf8_lossy(&decode_base64(body)).into_owned()
    } else {
      body.into()
    })
  }

  /// The POST body of a request the page sent, or "".
  pub async fn request_post_data(&self, request: &str) -> String {
    match self
      .cdp(
        "Network.getRequestPostData",
        json!({ "requestId": request }),
      )
      .await
    {
      Ok(answer) => answer.str("postData").into(),
      Err(_) => String::new(),
    }
  }

  /// GET `url` with the profile's cookies, following redirects (cookies set on the way are used
  /// for the next step and saved into the profile). An HTTP error status is not a failure here,
  /// but a body over the file limit is.
  pub async fn get(&self, url: &str, max_redirects: usize) -> Result<Fetched> {
    if self.agent().is_none() {
      let agent: Option<String> = self.page_user_agent().await;
      *self.agent() = agent;
    }
    let agent: Option<String> = self.agent().clone();
    let mut jar: Vec<Cookie> = self.cookies().await?;
    let mut learned: Vec<Cookie> = Vec::new();
    let mut current: Url = Url::parse(url)?;
    for hop in 0.. {
      let mut request = net::no_redirects()
        .get(current.clone())
        .header("accept", "*/*");
      let cookie: String = cookie_header(&jar, &current, js::now_ms());
      if !cookie.is_empty() {
        request = request.header("cookie", cookie);
      }
      if let Some(agent) = &agent {
        request = request.header("user-agent", agent);
      }
      let response = request.send().await?;
      for header in response.headers().get_all("set-cookie") {
        let header = String::from_utf8_lossy(header.as_bytes());
        if let Some(cookie) = parse_set_cookie(&header, &current, js::now_ms()) {
          for list in [&mut jar, &mut learned] {
            list.retain(|c| c.key() != cookie.key());
            list.push(cookie.clone());
          }
        }
      }
      let location: String = net::header(&response, "location");
      if response.status().is_redirection() && !location.is_empty() && hop < max_redirects {
        current = current.join(&location)?;
        continue;
      }
      let _ = self.add_cookies(&learned).await;
      return Ok(Fetched {
        status: response.status().as_u16(),
        url: current.into(),
        content_type: net::header(&response, "content-type"),
        disposition: net::header(&response, "content-disposition"),
        body: net::body_within_limit(response).await?,
      });
    }
    unreachable!("the loop above only ends by returning")
  }
}

fn cookie_matches(c: &Cookie, url: &Url, now: i64) -> bool {
  if c.expires > 0.0 && c.expires * 1000.0 < now as f64 {
    return false;
  }
  if c.secure && url.scheme() != "https" {
    return false;
  }
  let host: &str = url.host_str().unwrap_or_default();
  let domain_ok: bool = match c.domain.strip_prefix('.') {
    Some(domain) => host == domain || host.ends_with(&c.domain),
    None => host == c.domain,
  };
  if !domain_ok {
    return false;
  }
  let path: &str = if c.path.is_empty() { "/" } else { &c.path };
  let rest: Option<&str> = url.path().strip_prefix(path);
  rest.is_some_and(|rest| rest.is_empty() || path.ends_with('/') || rest.starts_with('/'))
}

/// The Cookie header for `url` (most specific path first, as browsers send them).
pub fn cookie_header(cookies: &[Cookie], url: &Url, now: i64) -> String {
  let mut matching: Vec<&Cookie> = cookies
    .iter()
    .filter(|c| cookie_matches(c, url, now))
    .collect();
  matching.sort_by_key(|c| std::cmp::Reverse(c.path.len().max(1)));
  let pairs: Vec<String> = matching
    .iter()
    .map(|c| format!("{}={}", c.name, c.value))
    .collect();
  pairs.join("; ")
}

/// A Set-Cookie header as a cookie, for the response's URL.
fn parse_set_cookie(header: &str, url: &Url, now: i64) -> Option<Cookie> {
  let mut parts = header.split(';').map(trim);
  let (name, value) = parts.next()?.split_once('=')?;
  if name.is_empty() {
    return None;
  }
  let mut cookie: Cookie = Cookie {
    name: name.into(),
    value: value.into(),
    domain: url.host_str()?.into(),
    path: "/".into(),
    expires: -1.0,
    http_only: false,
    secure: false,
    same_site: "Lax".into(),
  };
  for part in parts {
    let (key, value) = part.split_once('=').unwrap_or((part, ""));
    match key.to_lowercase().as_str() {
      "domain" => cookie.domain = format!(".{}", value.strip_prefix('.').unwrap_or(value)),
      "path" if !value.is_empty() => cookie.path = value.into(),
      "max-age" => {
        if let Ok(seconds) = value.parse::<f64>() {
          cookie.expires = (now / 1000) as f64 + seconds;
        }
      }
      "expires" if cookie.expires == -1.0 => {
        if let Some(at) = js::parse_date(value) {
          cookie.expires = (at / 1000) as f64;
        }
      }
      "httponly" => cookie.http_only = true,
      "secure" => cookie.secure = true,
      "samesite" => {
        cookie.same_site = match value.to_lowercase().as_str() {
          "strict" => "Strict",
          "none" => "None",
          _ => "Lax",
        }
        .into();
      }
      _ => {}
    }
  }
  Some(cookie)
}

/// A short explanation for a browser that would not start.
fn launch_failure(message: &str, has_driver: bool) -> Error {
  let lower: String = message.to_lowercase();
  let has = |parts: &[&str]| parts.iter().any(|p| lower.contains(p));
  let first: &str = message.lines().next().unwrap_or_default();
  if has(&["user data directory is already in use", "singletonlock"]) {
    return Error::new(
      "The saved browser profile is open in another Chrome (another copy of the server, or d2l-mcp-auth). Close it and try again.",
    );
  }
  if has(&["could not detect installed"]) {
    return Error::new(
      "Google Chrome was not found. Install it, or set D2L_BROWSER_PATH to another Chrome or Chromium.",
    );
  }
  if has(&["only supports chrome version", "version of chromedriver"]) {
    let advice: &str = if has_driver {
      "Update D2L_CHROMEDRIVER_PATH to one for this browser version."
    } else {
      "Update Chrome, or set D2L_CHROMEDRIVER_PATH."
    };
    return Error::new(format!(
      "chromedriver does not match the browser's version: {first}. {advice}"
    ));
  }
  if let Some(binary) = config::browser_path()
    && has(&["cannot find", "no such file", "enoent", "not found"])
  {
    return Error::new(format!(
      "No browser at {binary}. Set D2L_BROWSER_PATH to a Chrome or Chromium that exists."
    ));
  }
  Error::new(format!("Could not start the browser: {first}"))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sends_only_the_cookies_for_an_address() {
    let url: Url = Url::parse("https://a.school.test/d2l/x").unwrap();
    let now: i64 = 1_000_000;
    let make = |header: &str| parse_set_cookie(header, &url, now).unwrap();
    let mut other: Cookie = make("o=1");
    other.domain = "school.test".into();
    let jar: Vec<Cookie> = vec![
      make("a=1; Domain=school.test; Secure"),
      make("b=2=3; Path=/d2l"),
      make("c=4; Path=/d2lx"),
      make("d=5; Max-Age=-10"),
      make("e=6; Expires=Thu, 01 Jan 1970 00:00:10 GMT"),
      other,
    ];
    assert_eq!(cookie_header(&jar, &url, now), "b=2=3; a=1");
    let plain: Url = Url::parse("http://a.school.test/d2l").unwrap();
    assert_eq!(cookie_header(&jar, &plain, now), "b=2=3");
  }
}
