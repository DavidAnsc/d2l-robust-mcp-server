//! read_file, read_files and search_file: fetch a file from wherever its read ref points and
//! return its text (or pictures of its pages).
use std::{
  collections::VecDeque,
  sync::{Arc, LazyLock, Mutex, MutexGuard},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{current_user_id, drive_ref, files::fetch_with_session, text_block};
use crate::{
  bail,
  cache::{self, CachedFile},
  client::{self, Downloaded, Fetched},
  config,
  content_tree::map_limit,
  drive_url::{Purpose, find_drive_links, is_drive_url},
  error::Result,
  extract::{Extracted, extract_file, page_pictures, parse_page_range, parts_label, slice_text},
  google,
  js::{self, Json, Obj, show, to_json, trim},
  mailbox,
  marshal::format_file_size,
  obj, re,
};

const DEFAULT_MAX_CHARS: usize = 40_000;
/// Most page pictures in one reply; each is roughly 100–300 KB.
const MAX_PICTURES: usize = 10;

/// Recently read files, so reading a long PDF in parts downloads and parses it once. Small on
/// purpose: a Raspberry Pi has little memory.
const CACHE_SIZE: usize = 6;
const CACHE_BYTES: usize = 16 * 1024 * 1024;
const CACHE_TTL_MS: i64 = 30 * 60 * 1000;

struct Recent {
  key: String,
  at: i64,
  file: Arc<CachedFile>,
}

fn recent() -> MutexGuard<'static, VecDeque<Recent>> {
  static RECENT: LazyLock<Mutex<VecDeque<Recent>>> = LazyLock::new(Mutex::default);
  RECENT.lock().unwrap_or_else(|e| e.into_inner())
}

fn cache_get(key: &str) -> Option<Arc<CachedFile>> {
  let mut files = recent();
  files.retain(|f| js::now_ms() - f.at <= CACHE_TTL_MS);
  let at: usize = files.iter().position(|f| f.key == key)?;
  let hit: Recent = files.remove(at)?;
  let file: Arc<CachedFile> = hit.file.clone();
  files.push_back(hit); // most recent last
  Some(file)
}

fn weight(file: &CachedFile) -> usize {
  file.extracted.text.len()
    + file
      .extracted
      .image
      .as_ref()
      .map_or(0, |(data, _)| data.len())
}

fn cache_put(key: &str, file: Arc<CachedFile>) {
  let mut files = recent();
  files.retain(|f| f.key != key && js::now_ms() - f.at <= CACHE_TTL_MS);
  files.push_back(Recent {
    key: key.into(),
    at: js::now_ms(),
    file,
  });
  let mut total: usize = files.iter().map(|f| weight(&f.file)).sum();
  while files.len() > CACHE_SIZE || (files.len() > 1 && total > CACHE_BYTES) {
    if let Some(old) = files.pop_front() {
      total -= weight(&old.file);
    }
  }
}

/// A required field of a read ref.
fn need<'a>(args: &'a Obj, name: &str) -> Result<&'a Value> {
  match args.some(name) {
    Some(value) if value != "" => Ok(value),
    _ => bail!("source \"{}\" needs {name}.", args.str("source")),
  }
}

fn need_id(args: &Obj, name: &str) -> Result<i64> {
  Ok(need(args, name)?.as_i64().unwrap_or_default())
}

fn need_text<'a>(args: &'a Obj, name: &str) -> Result<&'a str> {
  Ok(need(args, name)?.as_str().unwrap_or_default())
}

/// A content topic's file; for Link topics (no file), says where the link goes instead.
async fn topic_file(course: i64, id: i64) -> Result<Fetched> {
  let error = match client::topic_file(course, id).await {
    Ok(mut file) => {
      if file.filename.is_empty() {
        let topic: Value = client::content_topic(course, id).await?;
        let path: &str = topic.str("Url").split('?').next().unwrap_or_default();
        let last: &str = path.rsplit('/').next().unwrap_or_default();
        let Some(name) = js::decode_uri_component(last) else {
          bail!("URI malformed");
        };
        file.filename = if name.is_empty() {
          topic.str("Title").into()
        } else {
          name
        };
      }
      return Ok(Fetched::File(file));
    }
    Err(error) => error,
  };
  if !matches!(error.status(), Some(400 | 404)) {
    return Err(error);
  }
  let topic: Value = client::content_topic(course, id).await?;
  let title: String = show(topic.at("Title"));
  let Some(url) = topic.text("Url") else {
    bail!("Topic {id} (\"{title}\") has no file or link.");
  };
  // A file kept on D2L but not served by the topic endpoint: fetch it with the browser session.
  if url.starts_with("/content/") {
    return fetch_with_session(url).await.map(Fetched::File);
  }
  if is_drive_url(url) {
    return google::fetch_drive_file(url, Purpose::Text).await;
  }
  Ok(Fetched::Note(
    if re!(r"(?i)scorm|contentservice").is_match(url) {
      format!(
        "Topic \"{title}\" is interactive content, not a file. Read it with read_interactive (orgUnitId {course}, topicId {id})."
      )
    } else {
      format!("Topic \"{title}\" is a link, not a file: {url}")
    },
  ))
}

/// The file a read ref points at.
pub async fn download(args: &Obj, purpose: Purpose) -> Result<Fetched> {
  match args.str("source") {
    "gmail_attachment" => {
      let (thread, message) = (need_text(args, "threadId")?, need_text(args, "messageId")?);
      let part: &str = need_text(args, "part")?;
      return mailbox::attachment(thread, message, part)
        .await
        .map(Fetched::File);
    }
    "url" => {
      return fetch_with_session(need_text(args, "url")?)
        .await
        .map(Fetched::File);
    }
    "google_drive" => return google::fetch_drive_file(need_text(args, "url")?, purpose).await,
    _ => {}
  }
  let course: i64 = config::resolve_course_id(args.int("orgUnitId"))?;
  let id = |name: &str| need_id(args, name);
  let file: Downloaded = match args.str("source") {
    "topic" => return topic_file(course, id("topicId")?).await,
    "assignment_attachment" => {
      client::dropbox_attachment(course, id("assignmentId")?, id("fileId")?).await?
    }
    "submission_file" => {
      let (a, s, f) = (id("assignmentId")?, id("submissionId")?, id("fileId")?);
      client::submission_file(course, a, s, f).await?
    }
    "feedback_file" => {
      let (a, f) = (id("assignmentId")?, id("fileId")?);
      let kind: &str = args.text("entityType").unwrap_or("user");
      let entity: i64 = match args.int("entityId") {
        Some(entity) => entity,
        None if kind == "group" => id("entityId")?,
        None => current_user_id().await?,
      };
      client::feedback_file(course, a, kind, entity, f).await?
    }
    "announcement_attachment" => {
      client::news_attachment(course, id("announcementId")?, id("fileId")?).await?
    }
    _ => client::overview_attachment(course).await?,
  };
  Ok(Fetched::File(file))
}

/// Something that changes when the file does, for the disk cache. Files with a fileId are
/// replaced, not edited, in Brightspace, so the id is enough; a topic needs its modified date.
/// None means "don't use the disk cache".
async fn stamp_for(args: &Obj, known: Option<&str>) -> Option<String> {
  if let Some(known) = known.filter(|k| !k.is_empty()) {
    return Some(known.into());
  }
  config::cache_dir()?;
  match args.str("source") {
    "assignment_attachment" | "submission_file" | "feedback_file" | "announcement_attachment" => {
      Some("by-file-id".into())
    }
    "topic" => {
      let course: i64 = config::resolve_course_id(args.int("orgUnitId")).ok()?;
      let topic: Value = client::content_topic(course, args.int("topicId")?)
        .await
        .ok()?;
      topic.text("LastModifiedDate").map(str::to_owned)
    }
    _ => None,
  }
}

#[derive(Default)]
pub struct Load<'a> {
  /// Something that changes when the file does (e.g. a topic's LastModifiedDate).
  pub stamp: Option<&'a str>,
  /// Reuse a recent in-memory copy even at offset 0.
  pub prefer_cache: bool,
}

pub enum Loaded {
  File(Arc<CachedFile>),
  /// Why there is no file, e.g. that a topic is a link.
  Note(String),
}

/// Download and extract a file, using the memory cache (recent reads) and the disk cache (text
/// kept between runs).
pub async fn load_file(args: &Obj, options: Load<'_>) -> Result<Loaded> {
  let key: Option<String> = key_for(args);
  if let Some(key) = key.as_ref().filter(|_| options.prefer_cache)
    && let Some(hit) = cache_get(key)
  {
    return Ok(Loaded::File(hit));
  }
  let stamp: Option<String> = if key.is_some() && args.str("source") != "google_drive" {
    stamp_for(args, options.stamp).await
  } else {
    None
  };
  if let (Some(key), Some(stamp)) = (&key, &stamp)
    && let Some(hit) = cache::get(key, stamp)
  {
    let hit: Arc<CachedFile> = Arc::new(hit);
    cache_put(key, hit.clone());
    return Ok(Loaded::File(hit));
  }
  let got: Downloaded = match download(args, Purpose::Text).await? {
    Fetched::File(file) => file,
    Fetched::Note(note) => return Ok(Loaded::Note(note)),
  };
  let filename: String = named(got.filename);
  let size: usize = got.data.len();
  // A page's text loses its links. Teachers often link Google Docs and Drive folders from
  // pages, so list those under the text, ready to read.
  let links: Vec<String> = if args.str("source") != "google_drive" && size < 5_000_000 {
    find_drive_links(&String::from_utf8_lossy(&got.data))
  } else {
    Vec::new()
  };
  let mut extracted: Extracted = extract_file(got.data, &filename, &got.content_type).await;
  if extracted.kind == "html" && !links.is_empty() {
    let list: Vec<String> = links
      .iter()
      .map(|url| format!("- {}", drive_ref(url)))
      .collect();
    extracted.text += &format!(
      "\n\nGoogle Drive links on this page (read them with read_files):\n{}",
      list.join("\n")
    );
  }
  let file: Arc<CachedFile> = Arc::new(CachedFile {
    filename,
    size,
    extracted,
  });
  if let Some(key) = &key {
    cache_put(key, file.clone());
    if let Some(stamp) = &stamp {
      cache::put(key, stamp, &file);
    }
  }
  Ok(Loaded::File(file))
}

fn named(filename: String) -> String {
  if filename.is_empty() {
    "file".into()
  } else {
    filename
  }
}

fn describe(file: &CachedFile) -> String {
  let parts: String = parts_label(&file.extracted);
  let parts: String = if parts.is_empty() {
    parts
  } else {
    format!(", {parts}")
  };
  format!(
    "File: {} ({}, {}{parts})",
    file.filename,
    file.extracted.kind,
    format_file_size(file.size as u64)
  )
}

fn image_block(data: &str, mime: &str) -> Value {
  json!({ "type": "image", "data": data, "mimeType": mime })
}

/// Pictures of pages or slides, for diagrams, equations and scanned pages that text loses.
async fn read_as_images(args: &Obj) -> Result<Vec<Value>> {
  let got: Downloaded = match download(args, Purpose::Pictures).await? {
    Fetched::File(file) => file,
    Fetched::Note(note) => return Ok(vec![text_block(note)]),
  };
  let filename: String = named(got.filename);
  let pages: Vec<usize> = parse_page_range(args.text("pages"), MAX_PICTURES)?;
  let pictures = match page_pictures(got.data, &filename, &got.content_type, &pages).await? {
    Ok(pictures) => pictures,
    Err(note) => return Ok(vec![text_block(format!("File: {filename}\n{note}"))]),
  };
  let shown: Vec<String> = js::unique(pictures.iter().map(|p| p.page))
    .iter()
    .map(usize::to_string)
    .collect();
  let mut content: Vec<Value> = vec![text_block(format!(
    "File: {filename}: pictures of page/slide {}. Ask for others with pages=\"…\" (up to {MAX_PICTURES} at a time).",
    shown.join(", ")
  ))];
  for p in pictures.into_iter().take(3 * MAX_PICTURES) {
    content.push(text_block(format!("Page/slide {}:", p.page)));
    content.push(image_block(&STANDARD.encode(&p.data), &p.mime));
  }
  Ok(content)
}

fn or_no_text(slice: &str) -> String {
  if slice.is_empty() {
    "(no text)".into()
  } else {
    slice.into()
  }
}

pub async fn read_file(args: &Obj) -> Result<Vec<Value>> {
  if args.is_true("asImages") {
    return read_as_images(args).await;
  }
  let offset: usize = args.int("offset").unwrap_or(0) as usize;
  let max_chars: usize = args
    .int("maxChars")
    .map_or(DEFAULT_MAX_CHARS, |n| n as usize);
  // A continuation (offset > 0) reuses the copy in memory; a fresh read checks for changes.
  let options: Load<'_> = Load {
    stamp: None,
    prefer_cache: offset > 0,
  };
  let file: Arc<CachedFile> = match load_file(args, options).await? {
    Loaded::File(file) => file,
    Loaded::Note(note) => return Ok(vec![text_block(note)]),
  };
  let extracted: &Extracted = &file.extracted;
  let mut lines: Vec<String> = vec![describe(&file)];
  lines.extend(extracted.note.iter().map(|n| format!("Note: {n}")));
  if let Some((data, mime)) = &extracted.image {
    return Ok(vec![text_block(lines.join("\n")), image_block(data, mime)]);
  }
  let (slice, next) = slice_text(&extracted.text, offset, max_chars);
  if offset > 0 || next.is_some() {
    let more: String = next.map_or(" This is the end.".into(), |next| {
      format!(" Call read_file again with the same arguments and offset={next} to continue.")
    });
    lines.push(format!(
      "Showing characters {offset}–{} of {}.{more}",
      offset + js::len(slice),
      js::len(&extracted.text)
    ));
  }
  lines.push(String::new());
  lines.push(or_no_text(slice));
  Ok(vec![text_block(lines.join("\n"))])
}

/// The cache key for a read ref, without downloading anything; None if it is incomplete.
fn key_for(args: &Obj) -> Option<String> {
  let source: &str = args.str("source");
  match source {
    "gmail_attachment" => return None,
    "url" => return args.text("url").map(|url| format!("url:{url}")),
    "google_drive" => return args.text("url").map(|url| format!("gdrive:{url}")),
    _ => {}
  }
  let course: i64 = config::resolve_course_id(args.int("orgUnitId")).ok()?;
  let id = |name: &str| show(args.at(name));
  Some(match source {
    "topic" => format!("topic:{course}:{}", id("topicId")),
    "assignment_attachment" => format!("att:{course}:{}:{}", id("assignmentId"), id("fileId")),
    "submission_file" => format!(
      "sub:{course}:{}:{}:{}",
      id("assignmentId"),
      id("submissionId"),
      id("fileId")
    ),
    "feedback_file" => {
      let kind: &str = args.text("entityType").unwrap_or("user");
      let entity: String = match args.int("entityId") {
        Some(entity) => entity.to_string(),
        // One server serves one student, so "me" is always the same person.
        None if kind == "user" => "me".into(),
        None => return None,
      };
      format!(
        "fb:{course}:{}:{kind}:{entity}:{}",
        id("assignmentId"),
        id("fileId")
      )
    }
    "announcement_attachment" => {
      format!("news:{course}:{}:{}", id("announcementId"), id("fileId"))
    }
    _ => format!("overview:{course}"),
  })
}

/// Default characters per file in read_files, and the most in one reply overall.
const BATCH_PER_FILE: usize = 15_000;
const BATCH_TOTAL: usize = 150_000;
/// Files fetched and read at once: each may be large, and a Pi has little memory.
const BATCH_AT_ONCE: usize = 2;

/// Several files in one reply, each under its own header. A file longer than its share is cut,
/// and its header says exactly which read_file call gets the rest. A file that fails says why
/// without stopping the others.
pub async fn read_files(args: &Obj) -> Result<Vec<Value>> {
  let refs: Vec<&Obj> = args
    .list("files")
    .iter()
    .filter_map(Value::as_object)
    .collect();
  let per: usize = args
    .int("maxCharsPerFile")
    .map_or(BATCH_PER_FILE, |n| n as usize)
    .min(BATCH_TOTAL);
  let share: usize = per.min(BATCH_TOTAL / refs.len().max(1)).max(2000);
  let parts: Vec<String> = map_limit(refs, BATCH_AT_ONCE, |i, r: &Obj| async move {
    let label: String = format!("[{}] {}", i + 1, Value::from(r.clone()));
    let options: Load<'_> = Load {
      stamp: None,
      prefer_cache: true,
    };
    let file: Arc<CachedFile> = match load_file(r, options).await {
      Ok(Loaded::File(file)) => file,
      Ok(Loaded::Note(note)) => return Ok(format!("=== {label}\n{note}")),
      Err(error) if error.is_login() => return Err(error),
      Err(error) => return Ok(format!("=== {label}\nCould not read: {error}")),
    };
    let extracted: &Extracted = &file.extracted;
    let mut lines: Vec<String> = vec![format!("=== {label}"), describe(&file)];
    lines.extend(extracted.note.iter().map(|n| format!("Note: {n}")));
    if extracted.image.is_some() {
      lines.push("(An image: read it with read_file to see it.)".into());
      return Ok(lines.join("\n"));
    }
    let (slice, next) = slice_text(&extracted.text, 0, share);
    if let Some(next) = next {
      let rest: Obj = obj! { ..r.clone(), "offset": next };
      lines.push(format!(
        "Showing characters 0–{} of {}. For the rest: read_file {}",
        js::len(slice),
        js::len(&extracted.text),
        Value::from(rest)
      ));
    }
    lines.push(String::new());
    lines.push(or_no_text(slice));
    Ok(lines.join("\n"))
  })
  .await?;
  Ok(vec![text_block(parts.join("\n\n"))])
}

struct Passage<'a> {
  excerpt: &'a str,
  offset: usize,
  location: String,
  score: usize,
}

/// The passages of a text that hold any of the words, best first.
fn passages<'a>(text: &'a str, terms: &[String]) -> Vec<Passage<'a>> {
  let marker = re!(r"--- (Page|Slide|Sheet) ([^\n]+?) ---");
  let mut out: Vec<Passage<'a>> = Vec::new();
  let mut from: usize = 0;
  let mut offset: usize = 0;
  // The last marker seen, and where the search for the next one goes on.
  let mut place: Option<String> = None;
  let mut searched: usize = 0;
  while from < text.len() {
    let excerpt: &str = js::slice(&text[from..], 0, 1000);
    let lead: usize = marker
      .find(excerpt)
      .filter(|m| m.start() == 0)
      .map_or(0, |m| m.end());
    while let Some(m) = marker.captures_at(text, searched) {
      let end: usize = m.get(0).map_or(0, |whole| whole.end());
      if end > from + lead {
        break;
      }
      place = Some(format!("{} {}", &m[1], &m[2]));
      searched = end;
    }
    let lower: String = excerpt.to_lowercase();
    let score: usize = terms.iter().filter(|t| lower.contains(t.as_str())).count();
    if score > 0 {
      let location: String = place
        .clone()
        .unwrap_or_else(|| format!("Character {offset}"));
      out.push(Passage {
        excerpt,
        offset,
        location,
        score,
      });
    }
    from += js::byte_at(&text[from..], 800);
    offset += 800;
  }
  out.sort_by_key(|p| std::cmp::Reverse(p.score));
  out
}

pub async fn search_file(args: &Obj) -> Result<String> {
  let nothing: Obj = Obj::new();
  let source: &Obj = args.at("read").as_object().unwrap_or(&nothing);
  let options: Load<'_> = Load {
    stamp: None,
    prefer_cache: true,
  };
  let file: Arc<CachedFile> = match load_file(source, options).await? {
    Loaded::File(file) => file,
    Loaded::Note(note) => return Ok(to_json(json!({ "matches": [], "note": note }))),
  };
  let query: String = trim(args.str("query")).to_lowercase();
  let terms: Vec<String> = js::unique(
    query
      .split(js::is_space)
      .filter(|t| !t.is_empty())
      .map(str::to_owned),
  );
  let found: Vec<Passage<'_>> = passages(&file.extracted.text, &terms);
  let limit: usize = args.int("limit").map_or(5, |n| n as usize);
  let matches: Vec<Obj> = found
    .iter()
    .take(limit)
    .map(|p| {
      obj! {
        "excerpt": p.excerpt, "offset": p.offset, "location": p.location, "score": p.score,
        "read": obj! { ..source.clone(), "offset": p.offset, "maxChars": 2000 },
      }
    })
    .collect();
  Ok(to_json(obj! {
    "filename": file.filename, "totalMatches": found.len(), "matches": matches,
    "note" ?: file.extracted.note.as_ref(),
  }))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_passages_with_their_page() {
    let text: String = format!(
      "--- Page 1 ---\n{}\n--- Page 2 ---\nHeat flows",
      "x ".repeat(500)
    );
    let found: Vec<Passage<'_>> = passages(&text, &["heat".into()]);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].offset, 800);
    assert_eq!(found[0].location, "Page 1");
  }

  #[test]
  fn names_a_missing_field() {
    let args: Obj = obj! { "source": "topic" };
    let error = need(&args, "topicId").unwrap_err();
    assert_eq!(error.message, "source \"topic\" needs topicId.");
  }
}
