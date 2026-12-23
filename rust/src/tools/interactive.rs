//! Reading interactive content (SCORM packages: Articulate Rise/Storyline, H5P and the like).
//!
//! These have no file to download: Brightspace's content service plays them in nested iframes,
//! often on another host (*.content-service.brightspace.com). So the logged-in browser opens
//! the topic the way a student would, and the text of every frame is read. Multi-screen packages
//! can be stepped through by clicking their own Next/Continue button.
use std::time::{Duration, Instant};

use futures::{FutureExt, future::BoxFuture};
use regex::Captures;
use serde_json::{Value, json};
use url::Url;

use super::{
  course_id,
  files::{full_url, is_on},
  text_block,
};
use crate::{
  auth, bail,
  browser::{Browser, Selector, text, wait},
  config,
  drive_url::origin,
  error::Result,
  js::{self, Json, Obj, squash, trim},
  re,
};

const MAX_DEPTH: usize = 6;
const MAX_SCREENSHOTS: usize = 10;
const DEFAULT_MAX_CHARS: usize = 40_000;

/// The package's own Next/Continue control. Only searched inside frames, never the D2L page
/// around it.
fn next_button() -> Selector {
  text(
    "button, [role=\"button\"], a",
    r"^\s*(next|continue|next slide|start|start course)\s*[›»→>]?\s*$",
    "i",
  )
  .or_css("[aria-label^=\"next\" i], [aria-label^=\"continue\" i]")
}

/// Runs in a frame: every iframe/frame element, shadow roots included.
const DEEP_FRAMES: &str = r"
const out = [];
const walk = (root) => {
  for (const el of root.querySelectorAll('*')) {
    if (el.tagName === 'IFRAME' || el.tagName === 'FRAME') out.push(el);
    if (el.shadowRoot) walk(el.shadowRoot);
  }
};
walk(document);
return out;
";

/// Runs in a frame: its visible text, shadow roots included, a line per block.
const DEEP_TEXT: &str = r"
const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'IFRAME', 'FRAME', 'SVG']);
const parts = [];
const visible = (el) => {
  if (!el.getClientRects().length) return false;
  const st = getComputedStyle(el);
  return st.visibility !== 'hidden' && st.display !== 'none';
};
const walk = (node) => {
  for (const child of node.childNodes) {
    if (child.nodeType === 3) {
      const t = child.textContent.replace(/\s+/g, ' ');
      if (t.trim()) parts.push(t);
    } else if (child.nodeType === 1) {
      if (SKIP.has(child.tagName.toUpperCase()) || !visible(child)) continue;
      const block = !getComputedStyle(child).display.startsWith('inline');
      if (block) parts.push('\n');
      if (child.shadowRoot) walk(child.shadowRoot);
      walk(child);
      if (block) parts.push('\n');
    }
  }
};
if (document.body) walk(document.body);
return parts.join('').split('\n').map((l) => l.trim()).filter(Boolean).join('\n');
";

/// Runs in a frame: where a 'Go to Activity' / 'Open in new window' control would open the
/// content (an onclick window.open(...) or a target=_blank link to a launch page), or ''.
const LAUNCH_URL: &str = r#"
let found = '';
const walk = (root) => {
  for (const el of root.querySelectorAll('[onclick*="window.open"], a[target="_blank"][href*="/launch"]')) {
    const m = (el.getAttribute('onclick') || '').match(/window\.open\(\s*['"]([^'"]+)['"]/);
    const url = m ? m[1] : el.getAttribute('href');
    if (url && /launch|scorm|contentservice/i.test(url)) { found = new URL(url, location.href).href; return; }
  }
  for (const el of root.querySelectorAll('*')) if (!found && el.shadowRoot) walk(el.shadowRoot);
};
walk(document);
return found;
"#;

/// Runs in a frame: the text of each URL, relative to the frame's page; null for any that
/// fails.
const FETCH_TEXTS: &str = r"
const done = arguments[arguments.length - 1];
const urls = arguments[0];
Promise.all(urls.map((u) => fetch(new URL(u, location.href)).then((r) => (r.ok ? r.text() : null)).catch(() => null))).then(done);
";

/// Only the school's host and Brightspace's own content hosts, as with downloads.
fn resolve_url(url: &str) -> Result<Url> {
  let host: String = config::d2l_host();
  let full: Url = full_url(url, &host)?;
  if !is_on(&full, &host.to_lowercase()) && !is_on(&full, "brightspace.com") {
    bail!(
      "Refusing to open {}: only https://{host} and *.brightspace.com URLs are allowed.",
      origin(&full)
    );
  }
  Ok(full)
}

/// What to do in each frame.
enum Visit {
  /// Collect its text.
  Text(Vec<String>),
  /// Click its Next/Continue control and stop.
  ClickNext,
  /// Read it if it is a Storyline player, and stop.
  Storyline(Option<String>),
}

impl Visit {
  /// Visit one frame; true to stop. `depth` 0 is the page around the package.
  async fn frame(&mut self, page: &Browser, depth: usize) -> Result<bool> {
    match self {
      Self::Text(texts) => {
        let found: Value = page.evaluate(DEEP_TEXT, &[]).await.unwrap_or_default();
        let found: &str = found.as_str().unwrap_or_default();
        let clean = re!(r"[ \t]+\n").replace_all(found, "\n");
        let clean = re!(r"\n{3,}").replace_all(&clean, "\n\n");
        let clean: String = trim(&clean).into();
        if !clean.is_empty() && !texts.contains(&clean) {
          texts.push(clean);
        }
        Ok(false)
      }
      _ if depth == 0 => Ok(false),
      Self::ClickNext => {
        let button: Selector = next_button();
        if !page.is_visible(&button).await {
          return Ok(false);
        }
        page.click(&button).await?;
        Ok(true)
      }
      Self::Storyline(found) => {
        let player: &str =
          r#"return !!(window.DS || document.querySelector('script[src*="html5/data/js"]'))"#;
        if page.evaluate(player, &[]).await.unwrap_or_default() == true {
          *found = storyline_text(page).await?;
        }
        Ok(found.is_some())
      }
    }
  }
}

/// Visit the page and every frame inside it, depth first, until one says to stop.
fn each_frame<'a>(
  page: &'a Browser,
  visit: &'a mut Visit,
  depth: usize,
) -> BoxFuture<'a, Result<bool>> {
  async move {
    if visit.frame(page, depth).await? {
      return Ok(true);
    }
    if depth >= MAX_DEPTH {
      return Ok(false);
    }
    // Brightspace's own pages are web components, so look inside shadow roots too.
    for frame in page.elements(DEEP_FRAMES, &[]).await {
      if page.enter_frame(frame).await.is_err() {
        continue;
      }
      let stop: Result<bool> = each_frame(page, visit, depth + 1).await;
      page.parent_frame().await;
      if stop? {
        return Ok(true);
      }
    }
    Ok(false)
  }
  .boxed()
}

async fn visit_all(page: &Browser, mut visit: Visit) -> Result<(Visit, bool)> {
  page.top_frame().await?;
  let stopped: bool = each_frame(page, &mut visit, 0).await?;
  page.top_frame().await?;
  Ok((visit, stopped))
}

/// The visible text of every frame, joined (the D2L page around the package included).
async fn screen_text(page: &Browser) -> Result<String> {
  Ok(match visit_all(page, Visit::Text(Vec::new())).await? {
    (Visit::Text(texts), _) => texts.join("\n\n"),
    _ => String::new(),
  })
}

/// Wait until the text stops changing (players load in stages), up to 30 seconds.
async fn settled_text(page: &Browser) -> Result<String> {
  let deadline: Instant = Instant::now() + Duration::from_secs(30);
  let mut last: String = String::new();
  while Instant::now() < deadline {
    wait(1500).await;
    let now: String = screen_text(page).await?;
    if now == last && !now.is_empty() {
      break;
    }
    last = now;
  }
  Ok(last)
}

/// The JSON inside a Storyline data file:
/// `window.globalProvideData('slide', '<JSON as a JS string>')`. Parsed as text; the file is
/// never run.
fn parse_provide_data(js: &str) -> Option<Value> {
  let data = re!(r"(?s)globalProvideData\(\s*'\w+'\s*,\s*'(.*)'\s*\)\s*;?\s*$").captures(js)?;
  // Escapes such as \ud83d\ude00 are halves of one character, so decode runs of them together.
  let json = re!(r"(?s)(?:\\u[0-9a-fA-F]{4})+|\\x[0-9a-fA-F]{2}|\\.").replace_all(
    &data[1],
    |m: &Captures<'_>| {
      let whole: &str = &m[0];
      let hex = |part: &str| u16::from_str_radix(part, 16).unwrap_or(0xfffd);
      match whole.as_bytes()[1] {
        b'u' if whole.len() > 2 => {
          let units: Vec<u16> = whole.split("\\u").skip(1).map(hex).collect();
          String::from_utf16_lossy(&units)
        }
        b'x' if whole.len() > 2 => String::from_utf16_lossy(&[hex(&whole[2..])]),
        b'n' => "\n".into(),
        b't' => "\t".into(),
        b'r' => "\r".into(),
        b'b' => "\u{8}".into(),
        b'f' => "\u{c}".into(),
        b'v' => "\u{b}".into(),
        b'0' => "\0".into(),
        _ => whole[1..].into(),
      }
    },
  );
  serde_json::from_str(&json).ok()
}

/// The text on a slide (its layers included): one line per paragraph of every text box, in
/// order, without repeats.
fn slide_text(node: &Value, lines: &mut Vec<String>) {
  match node {
    Value::Array(items) => items.iter().for_each(|item| slide_text(item, lines)),
    Value::Object(fields) => {
      let Some(blocks) = fields.at("blocks").as_array() else {
        fields.values().for_each(|field| slide_text(field, lines));
        return;
      };
      for block in blocks {
        let line: String = block.list("spans").iter().map(|s| s.str("text")).collect();
        let line: String = squash(&line);
        if !line.is_empty() && !lines.contains(&line) {
          lines.push(line);
        }
      }
    }
    _ => {}
  }
}

async fn fetch_texts(page: &Browser, urls: &[&str]) -> Vec<Option<String>> {
  let answer: Value = page
    .evaluate_async(FETCH_TEXTS, &[urls.into()])
    .await
    .unwrap_or_default();
  (0..urls.len())
    .map(|i| answer.get(i)?.as_str().map(str::to_owned))
    .collect()
}

/// A Storyline course's full text, read from its data files rather than by playing it (so
/// nothing is clicked and the user's place in it is untouched). None when the current frame
/// isn't a Storyline player.
async fn storyline_text(page: &Browser) -> Result<Option<String>> {
  let data: Option<String> = fetch_texts(page, &["html5/data/js/data.js"])
    .await
    .remove(0);
  let Some(data) = data.filter(|d| d.contains("globalProvideData")) else {
    return Ok(None);
  };
  let data: Value = parse_provide_data(&data).unwrap_or_default();
  // Every slide in order: its title, and the file holding its content.
  let slides: Vec<(String, &str)> = data
    .list("scenes")
    .iter()
    .flat_map(|scene| scene.list("slides"))
    .filter_map(|s| Some((squash(s.str("title")), s.text("html5url")?)))
    .collect();
  let mut sections: Vec<String> = Vec::new();
  for batch in slides.chunks(20) {
    let urls: Vec<&str> = batch.iter().map(|(_, url)| *url).collect();
    for ((title, _), file) in batch.iter().zip(fetch_texts(page, &urls).await) {
      let mut lines: Vec<String> = Vec::new();
      if let Some(slide) = file.and_then(|f| parse_provide_data(&f)) {
        slide_text(&slide, &mut lines);
      }
      lines.retain(|line| line != title);
      let title: String = if title.is_empty() {
        format!("Slide {}", sections.len() + 1)
      } else {
        title.clone()
      };
      lines.insert(0, format!("## {title}"));
      sections.push(lines.join("\n"));
    }
  }
  Ok((!sections.is_empty()).then(|| sections.join("\n\n")))
}

fn cut(text: String, max_chars: usize) -> String {
  if js::len(&text) <= max_chars {
    return text;
  }
  format!(
    "{}\n\n[Cut at {max_chars} characters; raise maxChars to see more.]",
    js::slice(&text, 0, max_chars)
  )
}

/// What has been seen while stepping through a package.
#[derive(Default)]
struct Seen {
  screens: Vec<String>,
  images: Vec<Value>,
}

impl Seen {
  async fn capture(&mut self, page: &Browser, screenshots: bool) -> Result<()> {
    let text: String = settled_text(page).await?;
    if !text.is_empty() && self.screens.last() != Some(&text) {
      self.screens.push(text);
    }
    if screenshots
      && self.images.len() < MAX_SCREENSHOTS
      && let Some(data) = page.screenshot().await
    {
      self
        .images
        .push(json!({ "type": "image", "data": data, "mimeType": "image/png" }));
    }
    Ok(())
  }
}

pub async fn read(args: &Obj) -> Result<Vec<Value>> {
  let target: String = if let Some(url) = args.text("url") {
    resolve_url(url)?.into()
  } else if let Some(topic) = args.int("topicId") {
    let (base, course): (String, i64) = (config::d2l_base_url(), course_id(args)?);
    format!("{base}/d2l/le/content/{course}/viewContent/{topic}/View")
  } else {
    bail!("Give a topicId (with orgUnitId) or a url.");
  };
  let steps: i64 = args.int("steps").unwrap_or(0);
  let screenshots: bool = args.is_true("screenshots");
  let max_chars: usize = args
    .int("maxChars")
    .map_or(DEFAULT_MAX_CHARS, |n| n as usize);

  auth::with_authenticated_browser(async |page: &Browser| {
    page.goto(&target).await?;
    // Content set to open in a new window shows only a launch button: open that in this tab.
    wait(3000).await;
    let launch: Value = page.evaluate(LAUNCH_URL, &[]).await.unwrap_or_default();
    if let Some(launch) = launch.as_str().filter(|l| !l.is_empty()) {
      page.goto(resolve_url(launch)?.as_str()).await?;
    }
    let mut seen: Seen = Seen::default();
    seen.capture(page, screenshots).await?;
    if let (Visit::Storyline(Some(course)), _) = visit_all(page, Visit::Storyline(None)).await? {
      let text: String = format!(
        "Articulate Storyline course, read from its slide data (every slide, without playing it):\n\n{course}"
      );
      seen.images.insert(0, text_block(cut(text, max_chars)));
      return Ok(seen.images);
    }
    let mut stopped_early: bool = false;
    for _ in 0..steps {
      if !visit_all(page, Visit::ClickNext).await?.1 {
        stopped_early = true;
        break;
      }
      seen.capture(page, screenshots).await?;
    }
    let mut text: String = if seen.screens.len() > 1 {
      let screens: Vec<String> = seen
        .screens
        .iter()
        .enumerate()
        .map(|(i, s)| format!("--- Screen {} ---\n{s}", i + 1))
        .collect();
      screens.join("\n\n")
    } else {
      seen.screens.join("")
    };
    if text.is_empty() {
      text = "No text found. The content may be drawn as pictures; try screenshots=true.".into();
    }
    if stopped_early {
      text += "\n\n(No Next/Continue button found; that may be the end of the content.)";
    }
    seen.images.insert(0, text_block(cut(text, max_chars)));
    Ok(seen.images)
  })
  .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_storyline_data() {
    let js: &str = r#"window.globalProvideData('slide', '{"a":[{"blocks":[{"spans":[{"text":"It\'s "},{"text":"\\"on\\" \ud83d\ude00"}]}]}]}');"#;
    let mut lines: Vec<String> = Vec::new();
    slide_text(&parse_provide_data(js).unwrap(), &mut lines);
    assert_eq!(lines, ["It's \"on\" 😀"]);
    assert_eq!(parse_provide_data("alert(1)"), None);
  }
}
