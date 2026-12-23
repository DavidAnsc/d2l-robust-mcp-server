//! Working with a course's content outline (the table of contents): finding modules, walking
//! them, and telling what each topic is (a file, a web page, a link, a quiz, a tool…).
use std::{
  collections::HashMap,
  sync::{Arc, LazyLock, Mutex},
};

use futures::StreamExt;
use serde_json::Value;

use crate::{
  client,
  drive_url::is_drive_url,
  error::Result,
  js::{self, Json, trim},
  re,
};

const TTL_MS: i64 = 5 * 60 * 1000;
const MAX_COURSES: usize = 20;

pub type Toc = Arc<Vec<Value>>;

/// Kinds whose text read_file can usually get.
pub fn is_readable(kind: &str) -> bool {
  ["file", "page", "scorm", "google_drive"].contains(&kind)
}

/// What a topic is, from its address first (most reliable across schools), then its activity
/// type: 1 file, 2 link, 3 assignment, 4 quiz, 5–6 discussion, 7 LTI, 10 checklist, 12 survey,
/// 20–23 SCORM.
pub fn classify_topic(t: &Value) -> &'static str {
  if is_drive_url(t.str("Url")) {
    return "google_drive";
  }
  let url: String = t.str("Url").to_lowercase();
  let path: &str = url.split('?').next().unwrap_or_default();
  let by_address = [
    (re!(r"/dropbox/|type=dropbox"), "assignment"),
    (re!(r"/quizzing/|type=quiz"), "quiz"),
    (re!(r"/survey/|type=survey"), "survey"),
    (re!(r"/discussions?/|type=discuss"), "discussion"),
    (re!(r"/checklist/|type=checklist"), "checklist"),
    (re!(r"/lti/|type=lti|/le/ltilink"), "external_tool"),
    (re!(r"scorm|contentservice"), "scorm"),
  ];
  if let Some((_, kind)) = by_address.iter().find(|(re, _)| re.is_match(&url)) {
    return kind;
  }
  let video = re!(r"\.(mp4|m4v|mov|webm|avi|mkv|wmv)$");
  if path.starts_with("/content/") {
    return if re!(r"\.(html?|xhtml)$").is_match(path) {
      "page"
    } else if video.is_match(path) {
      "video"
    } else if re!(r"\.(mp3|m4a|wav|ogg|aac|flac)$").is_match(path) {
      "audio"
    } else {
      "file"
    };
  }
  match t.int("ActivityType") {
    Some(1) => return "file",
    Some(2) => return "link",
    Some(3) => return "assignment",
    Some(4 | 11) => return "quiz",
    Some(5 | 6) => return "discussion",
    Some(7) => return "external_tool",
    Some(10) => return "checklist",
    Some(12) => return "survey",
    Some(20..=23) => return "scorm",
    _ => {}
  }
  let identifier: String = t.str("TypeIdentifier").to_lowercase();
  if identifier == "file" {
    "file"
  } else if re!(r"^https?://").is_match(&url) {
    let site = re!(r"youtube\.com|youtu\.be|vimeo\.com|kaltura|yuja|panopto");
    if video.is_match(path) || site.is_match(&url) {
      "video"
    } else {
      "link"
    }
  } else if identifier == "link" {
    "link"
  } else {
    "other"
  }
}

/// A topic and where it sits: the module titles from the top of the walk down to its module.
#[derive(Clone)]
pub struct FlatTopic {
  pub topic: Value,
  pub kind: &'static str,
  pub path: Vec<String>,
  pub module_id: Value,
}

impl FlatTopic {
  pub fn id(&self) -> i64 {
    self.topic.int("TopicId").unwrap_or(0)
  }

  pub fn title(&self) -> &str {
    self.topic.str("Title")
  }
}

/// Every topic under `module`, in course order.
pub fn walk_module(module: &Value, parents: &[String]) -> Vec<FlatTopic> {
  let mut path: Vec<String> = parents.to_vec();
  path.push(module.str("Title").into());
  let mut out: Vec<FlatTopic> = module
    .list("Topics")
    .iter()
    .map(|topic| FlatTopic {
      topic: topic.clone(),
      kind: classify_topic(topic),
      path: path.clone(),
      module_id: module.at("ModuleId").clone(),
    })
    .collect();
  for child in module.list("Modules") {
    out.extend(walk_module(child, &path));
  }
  out
}

/// Every topic in the course.
pub fn walk_toc(toc: &[Value]) -> Vec<FlatTopic> {
  toc.iter().flat_map(|m| walk_module(m, &[])).collect()
}

/// A module and the titles of the modules above it.
#[derive(Clone)]
pub struct FoundModule {
  pub module: Value,
  pub parents: Vec<String>,
}

/// Every module, parents before children.
pub fn all_modules(mods: &[Value], parents: &[String]) -> Vec<FoundModule> {
  let mut out: Vec<FoundModule> = Vec::new();
  for m in mods {
    out.push(FoundModule {
      module: m.clone(),
      parents: parents.to_vec(),
    });
    let mut below: Vec<String> = parents.to_vec();
    below.push(m.str("Title").into());
    out.extend(all_modules(m.list("Modules"), &below));
  }
  out
}

pub fn find_module_by_id(toc: &[Value], id: i64) -> Option<FoundModule> {
  all_modules(toc, &[])
    .into_iter()
    .find(|f| f.module.int("ModuleId") == Some(id))
}

fn norm(s: &str) -> String {
  trim(&re!(r"[^a-z0-9]+").replace_all(&s.to_lowercase(), " ")).into()
}

/// Modules whose title matches `query`: exact matches (ignoring case and punctuation) win,
/// otherwise every title containing it as whole words. "Unit 3" matches "Unit 3: Thermodynamics"
/// but not "Unit 30".
pub fn find_modules_by_title(toc: &[Value], query: &str) -> Vec<FoundModule> {
  let q: String = norm(query);
  let mut exact: Vec<FoundModule> = Vec::new();
  let mut partial: Vec<FoundModule> = Vec::new();
  for f in all_modules(toc, &[]) {
    let t: String = norm(f.module.str("Title"));
    if t == q {
      exact.push(f);
    } else if format!(" {t} ").contains(&format!(" {q} ")) {
      partial.push(f);
    }
  }
  if exact.is_empty() { partial } else { exact }
}

/// The course outline, cached briefly: many tools need it, and on a big course it is one of the
/// slower calls.
pub async fn get_toc(course: i64) -> Result<Toc> {
  static CACHE: LazyLock<Mutex<HashMap<i64, (i64, Toc)>>> = LazyLock::new(Mutex::default);
  let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
  if let Some((at, toc)) = lock().get(&course)
    && js::now_ms() - at < TTL_MS
  {
    return Ok(toc.clone());
  }
  let mut answer: Value = client::content_toc(course).await?;
  let toc: Toc = Arc::new(match answer.get_mut("Modules").map(Value::take) {
    Some(Value::Array(modules)) => modules,
    _ => Vec::new(),
  });
  let mut cache = lock();
  let now: i64 = js::now_ms();
  cache.retain(|_, (at, _)| now - *at < TTL_MS);
  if cache.len() >= MAX_COURSES
    && let Some(oldest) = cache.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| *k)
  {
    cache.remove(&oldest);
  }
  cache.insert(course, (now, toc.clone()));
  Ok(toc)
}

/// Run `task` over `items` with at most `limit` running at once (a Pi has little to spare),
/// keeping their order. Stops at the first failure.
pub async fn map_limit<T, R, F>(
  items: Vec<T>,
  limit: usize,
  task: impl Fn(usize, T) -> F,
) -> Result<Vec<R>>
where
  F: Future<Output = Result<R>>,
{
  let results: Vec<Result<R>> = futures::stream::iter(items.into_iter().enumerate())
    .map(|(i, item)| task(i, item))
    .buffered(limit)
    .collect()
    .await;
  results.into_iter().collect()
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn matches_whole_words_of_a_title() {
    let toc: Vec<Value> = vec![
      json!({ "ModuleId": 1, "Title": "Unit 3: Heat" }),
      json!({ "ModuleId": 2, "Title": "Unit 30" }),
    ];
    let ids: Vec<Option<i64>> = find_modules_by_title(&toc, "unit 3")
      .iter()
      .map(|f| f.module.int("ModuleId"))
      .collect();
    assert_eq!(ids, [Some(1)]);
  }

  #[test]
  fn tells_topics_apart() {
    let kind = |url: &str| classify_topic(&json!({ "Url": url }));
    assert_eq!(kind("/content/enforced/1/a.html?x=1"), "page");
    assert_eq!(kind("/content/enforced/1/a.MP4"), "video");
    assert_eq!(kind("https://youtu.be/x"), "video");
    assert_eq!(
      kind("https://docs.google.com/document/d/abcdefghijk/edit"),
      "google_drive"
    );
    assert_eq!(kind("/d2l/common/dialogs/quickLink.d2l?type=quiz"), "quiz");
  }
}
