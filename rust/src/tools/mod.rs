//! What the tool modules share: the course parameter, read refs, paging, lookups that may fail,
//! and the table of tools. Names, descriptions and schemas come from catalog.json (recorded
//! from the TypeScript server by scripts/record-tools.mjs), so they are exactly the same.
use std::{
  collections::VecDeque,
  future::Future,
  sync::{Arc, LazyLock, Mutex},
};

use base64::{Engine, alphabet, engine};
use serde_json::{Value, json};

use crate::{
  bail, client, config,
  drive_url::is_drive_url,
  error::Result,
  extract::{basename, slice_text},
  js::{self, Json, Obj, to_json},
  obj,
};

pub mod across;
pub mod content;
pub mod coursework;
pub mod drive;
pub mod dropbox;
pub mod export;
pub mod files;
pub mod gmail;
pub mod interactive;
pub mod mailbox;
pub mod read;
pub mod session;
pub mod study;
pub mod upload;
pub mod workflows;

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// What one server offers besides the tools every server has.
#[derive(Default)]
pub struct Options {
  /// Files on this machine may be read and written by path.
  pub local_files: bool,
  pub exports: Option<export::Exports>,
  pub uploads: Option<upload::Uploads>,
}

pub enum Output {
  Text(String),
  /// Text and image blocks.
  Content(Vec<Value>),
}

impl From<String> for Output {
  fn from(text: String) -> Self {
    Self::Text(text)
  }
}

pub fn text_block(text: impl Into<String>) -> Value {
  json!({ "type": "text", "text": text.into() })
}

/// Run a tool by its MCP name.
pub async fn call(name: &str, args: Obj, options: &Arc<Options>) -> Result<Output> {
  let args: &Obj = &args;
  let local: bool = options.local_files;
  let text: String = match name {
    "resolve_course" => to_json(workflows::resolve_course(args.str("course")).await?),
    "get_assignment_context" => workflows::assignment_context(args).await?,
    "get_study_context" => workflows::study_context(args).await?,
    "get_dashboard" => workflows::dashboard(args).await?,
    "search_everything" => workflows::search_everything(args).await?,
    "get_assignments" => dropbox::assignments(args).await?,
    "get_assignment" => {
      to_json(dropbox::assignment_details(course_id(args)?, need(args, "assignmentId")).await?)
    }
    "get_assignment_submissions" => {
      to_json(dropbox::submission_details(course_id(args)?, need(args, "assignmentId")).await?)
    }
    "submit_assignment" => dropbox::submit(args, local).await?,
    "get_course_content" => content::course_content(args).await?,
    "get_course_topic" => content::course_topic(args).await?,
    "get_course_modules" => content::course_modules(args).await?,
    "get_course_module" => content::course_module(args).await?,
    "get_my_grades" => content::my_grades(args).await?,
    "get_upcoming_due_dates" => content::upcoming_due_dates(args).await?,
    "get_announcements" => content::announcements(args).await?,
    "get_classlist" => content::classlist(args).await?,
    "get_my_courses" => content::my_courses().await?,
    "get_session_status" => to_json(session::report(args.is_true("check")).await),
    "sign_in_again" => session::sign_in_again().await?,
    "search_file" => read::search_file(args).await?,
    "read_file" => return Ok(Output::Content(read::read_file(args).await?)),
    "read_files" => return Ok(Output::Content(read::read_files(args).await?)),
    "list_unit_items" => to_json(study::list_unit_items(args).await?),
    "find_related" => to_json(study::find_related(args).await?),
    "get_quizzes" => to_json(coursework::course_quizzes(course_id(args)?).await?),
    "get_quiz" => coursework::quiz(args).await?,
    "get_discussions" => coursework::discussions(args).await?,
    "get_discussion_posts" => coursework::discussion_posts(args).await?,
    "get_grade_breakdown" => coursework::grade_breakdown(args).await?,
    "get_course_overview" => coursework::course_overview(args).await?,
    "get_checklists" => coursework::checklists(args).await?,
    "get_active_courses" => to_json(across::active_courses(js::now_ms()).await?),
    "whats_new" => across::whats_new(args).await?,
    "search_course" => across::search_course(args).await?,
    "get_drive_context" => drive::context(args).await?,
    "list_drive_folder" => drive::list_folder(args).await?,
    "search_drive" => drive::search(args).await?,
    "google_sign_in" => drive::sign_in().await?,
    "read_interactive" => return Ok(Output::Content(interactive::read(args).await?)),
    "download_file" => files::download_file(args).await?,
    "export_google_file" => match &options.exports {
      Some(exports) => exports.export(args).await?,
      None => bail!("Exports are off."),
    },
    "prepare_email_upload" => match &options.uploads {
      Some(uploads) => uploads.prepare_tool(args)?,
      None => bail!("Uploads are off."),
    },
    "get_latest_inbox" | "search_inbox" => mailbox::inbox(args).await?,
    "search_emails" => mailbox::search_emails(args).await?,
    "read_email" => mailbox::read_email(args).await?,
    "get_email_thread" => mailbox::email_thread(args).await?,
    "list_drafts" => mailbox::list_drafts(args).await?,
    "verify_sent_email" | "get_email_status" => mailbox::status(args).await?,
    "find_contacts" => gmail::find_contacts(args).await?,
    "draft_email" => gmail::compose(args, false, options).await?,
    "send_email" => gmail::compose(args, true, options).await?,
    "reply_email" => gmail::reply(args).await?,
    _ => bail!("Tool {name} not found"),
  };
  Ok(text.into())
}

/// The course a call is about.
pub fn course_id(args: &Obj) -> Result<i64> {
  config::resolve_course_id(args.int("orgUnitId"))
}

/// A required id; the schema check has already made sure it is there.
pub fn need(args: &Obj, name: &str) -> i64 {
  args.int(name).unwrap_or_default()
}

/// The named fields that are there.
pub fn pick(from: &Value, keys: &[&str]) -> Value {
  let mut out: Obj = Obj::new();
  for key in keys {
    if let Some(value) = from.get(*key) {
      out.insert((*key).into(), value.clone());
    }
  }
  out.into()
}

/// A number, or null when it is zero or missing.
pub fn non_zero(value: &Value) -> Value {
  match value.as_f64() {
    Some(n) if n != 0.0 => value.clone(),
    _ => Value::Null,
  }
}

/// Text inside a sentence: "null" when there is none, as the TypeScript server printed it.
pub fn or_null(text: Option<String>) -> String {
  text.unwrap_or_else(|| "null".into())
}

// Lookups that may fail ------------------------------------------------------------------------

pub struct Tolerant<T> {
  pub value: Option<T>,
  /// Why the call gave nothing, in words a student can relay.
  pub error: Option<String>,
}

impl<T> Tolerant<T> {
  /// A lookup that wasn't needed.
  pub fn skipped() -> Self {
    Self {
      value: None,
      error: None,
    }
  }
}

/// Run a call whose failure shouldn't sink a bigger answer: schools turn off different parts of
/// the API for students, so a 403 on rubrics or quizzes is normal. An expired login still
/// fails, because nothing else will work either.
pub async fn tolerant<T>(call: impl Future<Output = Result<T>>) -> Result<Tolerant<T>> {
  Ok(match call.await {
    Ok(value) => Tolerant {
      value: Some(value),
      error: None,
    },
    Err(error) if error.is_login() => return Err(error),
    Err(error) => Tolerant {
      value: None,
      error: Some(match error.status() {
        Some(403) => "not available to students at this school".into(),
        Some(404) => "not found".into(),
        _ => error.message,
      }),
    },
  })
}

/// The same, but only when `wanted`.
pub async fn tolerant_if<T>(
  wanted: bool,
  call: impl Future<Output = Result<T>>,
) -> Result<Tolerant<T>> {
  if wanted {
    tolerant(call).await
  } else {
    Ok(Tolerant::skipped())
  }
}

/// A list the API returned, as items.
pub fn items(value: Value) -> Vec<Value> {
  match value {
    Value::Array(items) => items,
    _ => Vec::new(),
  }
}

/// A list endpoint as items.
pub async fn list(call: impl Future<Output = Result<Value>>) -> Result<Vec<Value>> {
  call.await.map(items)
}

// Read refs: exactly the arguments read_file takes, so an agent can copy one from any listing.

pub fn drive_ref(url: &str) -> Value {
  json!({ "source": "google_drive", "url": url })
}

pub fn topic_ref(course: i64, topic: i64) -> Value {
  json!({ "source": "topic", "orgUnitId": course, "topicId": topic })
}

/// A link to Google Drive is read from Drive, anything else through D2L.
pub fn topic_read_ref(course: i64, topic: &Value) -> Value {
  if is_drive_url(topic.str("Url")) {
    drive_ref(topic.str("Url"))
  } else {
    topic_ref(course, topic.int("TopicId").unwrap_or(0))
  }
}

pub fn assignment_attachment_ref(course: i64, assignment: i64, file: &Value) -> Value {
  json!({ "source": "assignment_attachment", "orgUnitId": course, "assignmentId": assignment, "fileId": file })
}

pub fn announcement_attachment_ref(course: i64, announcement: &Value, file: &Value) -> Value {
  json!({ "source": "announcement_attachment", "orgUnitId": course, "announcementId": announcement, "fileId": file })
}

pub fn overview_ref(course: i64) -> Value {
  json!({ "source": "overview_attachment", "orgUnitId": course })
}

pub fn gmail_attachment_ref(thread: &str, message: &str, part: &str) -> Value {
  json!({ "source": "gmail_attachment", "threadId": thread, "messageId": message, "part": part })
}

/// Put a read ref on each listed file.
pub fn with_refs(files: &[Value], make: impl Fn(&Value) -> Value) -> Vec<Value> {
  files
    .iter()
    .map(|file| {
      let mut out: Value = file.clone();
      out["read"] = make(file.at("fileId"));
      out
    })
    .collect()
}

// Paging ---------------------------------------------------------------------------------------

/// One page of a list, and what to say about it. `total` when more were found than are given.
pub fn page<T>(rows: Vec<T>, args: &Obj, limit: usize, total: Option<usize>) -> (Vec<T>, Obj) {
  let total: usize = total.unwrap_or(rows.len());
  let offset: usize = args.int("offset").unwrap_or(0) as usize;
  let limit: usize = args.int("limit").map_or(limit, |n| n as usize);
  let items: Vec<T> = rows.into_iter().skip(offset).take(limit).collect();
  let end: usize = offset + items.len();
  let more: bool = end < total;
  let meta: Obj = obj! {
    "total": total, "returned": items.len(), "hasMore": more, "nextOffset": more.then_some(end),
  };
  (items, meta)
}

pub const PAGE_SIZE: usize = 20;

struct Doc {
  key: String,
  at: i64,
  text: Arc<str>,
}

/// One part of a long Markdown document. It is built once and kept for a while, so asking for
/// the next part doesn't download everything again; at offset 0 it is always rebuilt.
pub async fn paged_document(
  tool: &str,
  args: &Obj,
  build: impl Future<Output = Result<String>>,
) -> Result<String> {
  const TTL_MS: i64 = 30 * 60 * 1000;
  const MAX_DOCS: usize = 4;
  static DOCS: LazyLock<Mutex<VecDeque<Doc>>> = LazyLock::new(Mutex::default);
  let lock = || DOCS.lock().unwrap_or_else(|e| e.into_inner());

  let mut rest: Obj = args.clone();
  rest.shift_remove("offset");
  rest.shift_remove("maxChars");
  let key: String = format!("{tool}:{}", Value::from(rest));
  let start: usize = args.int("offset").unwrap_or(0) as usize;
  let max_chars: usize = args.int("maxChars").map_or(40_000, |n| n as usize);

  let fresh = |doc: &Doc| js::now_ms() - doc.at <= TTL_MS;
  let mut known: Option<Arc<str>> = None;
  if start > 0 {
    known = lock()
      .iter()
      .find(|d| d.key == key && fresh(d))
      .map(|d| d.text.clone());
  }
  let text: Arc<str> = match known {
    Some(text) => text,
    None => {
      let text: Arc<str> = build.await?.into();
      let mut docs = lock();
      docs.retain(|d| d.key != key && fresh(d));
      // A document that fits in one answer has no next part to ask for.
      if slice_text(&text, 0, max_chars).1.is_some() || start > 0 {
        docs.push_back(Doc {
          key,
          at: js::now_ms(),
          text: text.clone(),
        });
      }
      while docs.len() > MAX_DOCS {
        docs.pop_front();
      }
      text
    }
  };
  let (slice, next) = slice_text(&text, start, max_chars);
  if start == 0 && next.is_none() {
    return Ok(text.to_string());
  }
  let more: String = match next {
    Some(next) => {
      format!("Call again with the same arguments and offset={next} for the next part.]")
    }
    None => "This is the last part.]".into(),
  };
  Ok(format!(
    "[Part: characters {start}–{} of {}. {more}\n\n{slice}",
    start + js::len(slice),
    js::len(&text)
  ))
}

// Files a caller hands over --------------------------------------------------------------------

pub struct GivenFile {
  pub filename: String,
  pub data: Vec<u8>,
}

/// Base64 as Node reads it: either alphabet, padding optional, anything else skipped.
pub fn decode_base64(text: &str) -> Vec<u8> {
  let clean: String = text
    .chars()
    .take_while(|c| *c != '=')
    .filter_map(|c| match c {
      '-' => Some('+'),
      '_' => Some('/'),
      c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
      _ => None,
    })
    .collect();
  let config = engine::GeneralPurposeConfig::new()
    .with_decode_allow_trailing_bits(true)
    .with_decode_padding_mode(engine::DecodePaddingMode::Indifferent);
  // One leftover character holds no whole byte.
  let end: usize = clean.len() - usize::from(clean.len() % 4 == 1);
  engine::GeneralPurpose::new(&alphabet::STANDARD, config)
    .decode(&clean[..end])
    .unwrap_or_default()
}

/// Read a file given by path or as base64, refusing empty ones and ones over the limit.
pub fn load_given_file(file: &Value, allow_local: bool) -> Result<GivenFile> {
  let (filename, data): (String, Vec<u8>) = if let Some(encoded) = file.some("contentBase64") {
    let Some(filename) = file.text("filename") else {
      bail!("A file given as contentBase64 needs a filename.");
    };
    (
      filename.into(),
      decode_base64(encoded.as_str().unwrap_or_default()),
    )
  } else if let Some(path) = file.text("path") {
    if !allow_local {
      bail!("Local file paths are off on this server; send the file as filename + contentBase64.");
    }
    let name: &str = file.text("filename").unwrap_or_else(|| basename(path));
    let data: Vec<u8> = std::fs::read(path)
      .map_err(|e| crate::error::Error::new(format!("Could not read {path}: {e}")))?;
    (name.into(), data)
  } else {
    bail!("Each file needs a path or contentBase64.");
  };
  if data.is_empty() {
    bail!("{filename} is empty.");
  }
  if data.len() as u64 > config::max_file_bytes() {
    return Err(config::file_too_large(&filename));
  }
  Ok(GivenFile { filename, data })
}

/// Your own user id.
pub async fn current_user_id() -> Result<i64> {
  let me: Value = client::whoami(false).await?;
  Ok(me.str("Identifier").parse().unwrap_or_default())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_base64_as_node_does() {
    assert_eq!(decode_base64("aGk="), b"hi");
    assert_eq!(decode_base64("aG k\n"), b"hi");
    assert_eq!(decode_base64("-_8"), [0xfb, 0xff]);
  }

  #[test]
  fn pages_a_list() {
    let args: Obj = obj! { "offset": 2, "limit": 2 };
    let (items, meta) = page(vec![1, 2, 3, 4, 5], &args, PAGE_SIZE, None);
    assert_eq!(items, [3, 4]);
    assert_eq!(meta.at("nextOffset"), 4);
  }
}
