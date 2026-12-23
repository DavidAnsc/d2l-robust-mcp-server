//! Client for the Brightspace REST API.
//!
//! Everything is a GET except `submit_to_dropbox`, the one call that changes anything on the
//! school's site (it hands in files to an assignment).
use std::{
  collections::HashMap,
  sync::{LazyLock, Mutex, MutexGuard},
};

use futures::{FutureExt, future::BoxFuture, future::Shared};
use rand::Rng;
use reqwest::{Method, Response};
use serde_json::{Value, json};
use url::{Url, form_urlencoded};

use crate::{
  auth, bail, config,
  error::{Error, Kind, Result},
  js::{self, Json, decode_uri_component, encode_uri_component, trim},
  net, re, session,
};

/// Safety stop for paged endpoints.
const MAX_PAGES: usize = 50;
const CACHE_TTL_MS: i64 = 60 * 1000;
const CACHE_SIZE: usize = 200;

pub struct Downloaded {
  pub data: Vec<u8>,
  pub content_type: String,
  /// Empty if the server didn't name it.
  pub filename: String,
}

/// What a read ref led to: a file, or words about why there is none (a link, a folder).
pub enum Fetched {
  File(Downloaded),
  Note(String),
}

type Answer = Shared<BoxFuture<'static, Result<Value>>>;

struct Cached {
  at: i64,
  /// Tells two requests for the same path apart when one of them fails.
  id: u64,
  answer: Answer,
}

/// Recent JSON answers, kept briefly: one question often runs several tools that ask for the
/// same things, and calls running at once share one request. Failures are not kept.
#[derive(Default)]
struct Cache {
  next: u64,
  entries: HashMap<String, Cached>,
}

fn cache() -> MutexGuard<'static, Cache> {
  static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
  CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The file name a Content-Disposition header suggests, reduced to a bare name.
pub fn filename_from_disposition(header: &str) -> String {
  let name: String =
    if let Some(star) = re!(r"filename\*\s*=\s*(?:UTF-8|utf-8)''([^;]+)").captures(header) {
      decode_uri_component(trim(&star[1])).unwrap_or_default()
    } else if let Some(plain) = re!(r#"filename\s*=\s*("([^"]*)"|[^;]+)"#).captures(header) {
      trim(plain.get(2).or(plain.get(1)).map_or("", |m| m.as_str())).into()
    } else {
      String::new()
    };
  name.rsplit(['\\', '/']).next().unwrap_or_default().into()
}

async fn send(path: &str, accept: &str, body: Option<&(Vec<u8>, String)>) -> Result<Response> {
  let token: String = auth::get_token().await?;
  let method: Method = if body.is_some() {
    Method::POST
  } else {
    Method::GET
  };
  let mut request = net::client()
    .request(method, format!("{}{path}", config::d2l_base_url()))
    .bearer_auth(token)
    .header("Accept", accept);
  if let Some((data, content_type)) = body {
    request = request
      .header("Content-Type", content_type)
      .body(data.clone());
  }
  Ok(request.send().await?)
}

/// Send a request, retrying once with a fresh token on 401; fails on any other bad status.
async fn request(path: &str, accept: &str, body: Option<(Vec<u8>, String)>) -> Result<Response> {
  let mut response: Response = send(path, accept, body.as_ref()).await?;
  // 401 = the cached token went stale before its hour was up. Get a fresh one from the browser
  // session once; if that still fails, the session itself is gone.
  if response.status() == 401 {
    auth::clear_token_cache();
    response = send(path, accept, body.as_ref()).await?;
    if response.status() == 401 {
      session::mark_expired();
      return Err(session::session_expired());
    }
  }
  if !response.status().is_success() {
    let status: u16 = response.status().as_u16();
    let text: String = response.text().await.unwrap_or_default();
    return Err(Error::with_kind(
      Kind::Api(status),
      format!("D2L API error {status}: {}", js::slice(&text, 0, 500)),
    ));
  }
  session::mark_valid(Some(auth::token_expiry()));
  Ok(response)
}

/// GET an API path as JSON. `fresh` skips the short-lived cache.
async fn get_with(path: &str, fresh: bool) -> Result<Value> {
  let (answer, id) = {
    let mut cache = cache();
    let now: i64 = js::now_ms();
    match cache.entries.get(path) {
      Some(hit) if !fresh && now - hit.at < CACHE_TTL_MS => (hit.answer.clone(), hit.id),
      _ => {
        let wanted: String = path.to_owned();
        let answer: Answer = async move {
          let response: Response = request(&wanted, "application/json", None).await?;
          Ok(js::parse_json(&response.text().await?)?)
        }
        .boxed()
        .shared();
        cache.next += 1;
        let id: u64 = cache.next;
        // An expired answer is only memory: drop them all here, so the cache shrinks again.
        cache.entries.retain(|_, c| now - c.at < CACHE_TTL_MS);
        cache.entries.insert(
          path.into(),
          Cached {
            at: now,
            id,
            answer: answer.clone(),
          },
        );
        if cache.entries.len() > CACHE_SIZE
          && let Some(oldest) = cache
            .entries
            .iter()
            .min_by_key(|(_, c)| c.id)
            .map(|(k, _)| k.clone())
        {
          cache.entries.remove(&oldest);
        }
        (answer, id)
      }
    }
  };
  let result: Result<Value> = answer.await;
  if result.is_err() {
    let mut cache = cache();
    if cache.entries.get(path).is_some_and(|c| c.id == id) {
      cache.entries.remove(path);
    }
  }
  result
}

pub async fn get(path: &str) -> Result<Value> {
  get_with(path, false).await
}

/// GET a file, refusing one over D2L_MAX_FILE_MB before reading its body, so a huge video
/// can't fill the Pi's memory.
async fn get_file(path: &str) -> Result<Downloaded> {
  let response: Response = request(path, "*/*", None).await?;
  let declared: u64 = response.content_length().unwrap_or(0);
  if declared > config::max_file_bytes() {
    bail!(
      "File is {} MB, over the {} MB limit (D2L_MAX_FILE_MB).",
      js::to_fixed(declared as f64 / 1_048_576.0, 1),
      config::max_file_mb()
    );
  }
  let content_type: String = Some(net::header(&response, "content-type"))
    .filter(|t| !t.is_empty())
    .unwrap_or_else(|| "application/octet-stream".into());
  let filename: String = filename_from_disposition(&net::header(&response, "content-disposition"));
  Ok(Downloaded {
    data: net::body_within_limit(response).await?,
    content_type,
    filename,
  })
}

/// Every object of a list endpoint: a plain array, or pages whose `Next` link is followed.
async fn get_all(first: String) -> Result<Vec<Value>> {
  let mut path: Option<String> = Some(first);
  let mut objects: Vec<Value> = Vec::new();
  for _ in 0..MAX_PAGES {
    let Some(current) = path else { break };
    match get(&current).await? {
      Value::Array(items) => return Ok(items),
      page => {
        objects.extend_from_slice(page.list("Objects"));
        path = match page.text("Next") {
          // It may be absolute; keep only the path so it always goes to the configured host.
          Some(next) => {
            let url: Url = Url::parse(&config::d2l_base_url())?.join(next)?;
            Some(match url.query() {
              Some(query) => format!("{}?{query}", url.path()),
              None => url.path().into(),
            })
          }
          None => None,
        };
      }
    }
  }
  Ok(objects)
}

fn le(course: i64) -> String {
  format!("/d2l/api/le/{}/{course}", config::LE_VERSION)
}

fn lp() -> String {
  format!("/d2l/api/lp/{}", config::LP_VERSION)
}

// Assignments (dropbox)
pub async fn dropbox_folders(course: i64) -> Result<Value> {
  get(&format!("{}/dropbox/folders/", le(course))).await
}

pub async fn dropbox_folder(course: i64, folder: i64) -> Result<Value> {
  get(&format!("{}/dropbox/folders/{folder}", le(course))).await
}

pub async fn dropbox_submissions(course: i64, folder: i64) -> Result<Value> {
  get(&format!(
    "{}/dropbox/folders/{folder}/submissions/",
    le(course)
  ))
  .await
}

pub struct SubmitFile {
  pub filename: String,
  pub data: Vec<u8>,
  pub content_type: String,
}

/// Hand in files to an assignment as the signed-in user. Brightspace takes a multipart/mixed
/// body: the comment as JSON, then one part per file.
pub async fn submit_to_dropbox(
  course: i64,
  folder: i64,
  files: &[SubmitFile],
  comment: &str,
) -> Result<()> {
  let boundary: String = format!("d2lmcp{:x}{:x}", js::now_ms(), rand::rng().random::<u64>());
  let mut body: Vec<u8> = format!(
    "--{boundary}\r\nContent-Type: application/json\r\n\r\n{}\r\n",
    json!({ "Text": comment, "Html": null })
  )
  .into_bytes();
  for file in files {
    let name: String = file.filename.replace(['"', '\r', '\n', '\\'], "_");
    body.extend_from_slice(
      format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"\"; filename=\"{name}\"\r\nContent-Type: {}\r\n\r\n",
        file.content_type
      )
      .as_bytes(),
    );
    body.extend_from_slice(&file.data);
    body.extend_from_slice(b"\r\n");
  }
  body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
  request(
    &format!(
      "{}/dropbox/folders/{folder}/submissions/mysubmissions/",
      le(course)
    ),
    "application/json",
    Some((body, format!("multipart/mixed; boundary={boundary}"))),
  )
  .await?;
  cache().entries.clear();
  Ok(())
}

/// A file the instructor attached to an assignment.
pub async fn dropbox_attachment(course: i64, folder: i64, file: i64) -> Result<Downloaded> {
  get_file(&format!(
    "{}/dropbox/folders/{folder}/attachments/{file}",
    le(course)
  ))
  .await
}

/// A file you submitted to an assignment.
pub async fn submission_file(
  course: i64,
  folder: i64,
  submission: i64,
  file: i64,
) -> Result<Downloaded> {
  get_file(&format!(
    "{}/dropbox/folders/{folder}/submissions/{submission}/files/{file}",
    le(course)
  ))
  .await
}

/// A file attached to your feedback. `entity` is your user (or group) id.
pub async fn feedback_file(
  course: i64,
  folder: i64,
  entity_type: &str,
  entity: i64,
  file: i64,
) -> Result<Downloaded> {
  get_file(&format!(
    "{}/dropbox/folders/{folder}/feedback/{entity_type}/{entity}/attachments/{file}",
    le(course)
  ))
  .await
}

/// Rubrics attached to an object: `object_type` is Dropbox, Quiz or Discussion.
pub async fn rubrics(course: i64, object_type: &str, object: i64) -> Result<Value> {
  get(&format!(
    "{}/rubrics?objectType={object_type}&objectId={object}",
    le(course)
  ))
  .await
}

// Quizzes
pub async fn quizzes(course: i64) -> Result<Vec<Value>> {
  get_all(format!("{}/quizzes/", le(course))).await
}

pub async fn quiz(course: i64, quiz: i64) -> Result<Value> {
  get(&format!("{}/quizzes/{quiz}", le(course))).await
}

pub async fn quiz_attempts(course: i64, quiz: i64) -> Result<Vec<Value>> {
  get_all(format!("{}/quizzes/{quiz}/attempts/", le(course))).await
}

// Discussions
pub async fn forums(course: i64) -> Result<Value> {
  get(&format!("{}/discussions/forums/", le(course))).await
}

pub async fn forum_topics(course: i64, forum: i64) -> Result<Value> {
  get(&format!(
    "{}/discussions/forums/{forum}/topics/",
    le(course)
  ))
  .await
}

pub async fn topic_posts(course: i64, forum: i64, topic: i64) -> Result<Value> {
  get(&format!(
    "{}/discussions/forums/{forum}/topics/{topic}/posts/",
    le(course)
  ))
  .await
}

// Checklists
pub async fn checklists(course: i64) -> Result<Vec<Value>> {
  get_all(format!("{}/checklists/", le(course))).await
}

pub async fn checklist_categories(course: i64, checklist: i64) -> Result<Vec<Value>> {
  get_all(format!("{}/checklists/{checklist}/categories/", le(course))).await
}

pub async fn checklist_items(course: i64, checklist: i64, category: i64) -> Result<Vec<Value>> {
  get_all(format!(
    "{}/checklists/{checklist}/categories/{category}/items/",
    le(course)
  ))
  .await
}

// Course overview (the syllabus page some schools use)
pub async fn overview(course: i64) -> Result<Value> {
  get(&format!("{}/overview", le(course))).await
}

pub async fn overview_attachment(course: i64) -> Result<Downloaded> {
  get_file(&format!("{}/overview/attachment", le(course))).await
}

/// Counts of unread or new items in a course.
pub async fn my_updates(course: i64) -> Result<Value> {
  get(&format!("{}/updates/myUpdates", le(course))).await
}

// Content
/// The file behind a content topic (Link topics have none).
pub async fn topic_file(course: i64, topic: i64) -> Result<Downloaded> {
  get_file(&format!("{}/content/topics/{topic}/file", le(course))).await
}

pub async fn content_toc(course: i64) -> Result<Value> {
  get(&format!("{}/content/toc", le(course))).await
}

pub async fn content_topic(course: i64, topic: i64) -> Result<Value> {
  get(&format!("{}/content/topics/{topic}", le(course))).await
}

// Grades
pub async fn my_grade_values(course: i64) -> Result<Value> {
  get(&format!("{}/grades/values/myGradeValues/", le(course))).await
}

pub async fn grade_objects(course: i64) -> Result<Value> {
  get(&format!("{}/grades/", le(course))).await
}

/// Your final grade, when the course releases it.
pub async fn my_final_grade(course: i64) -> Result<Value> {
  get(&format!("{}/grades/final/values/myGradeValue", le(course))).await
}

pub async fn grade_categories(course: i64) -> Result<Value> {
  get(&format!("{}/grades/categories/", le(course))).await
}

pub async fn my_calendar_events(course: i64, start: &str, end: &str) -> Result<Vec<Value>> {
  let query: String = form_urlencoded::Serializer::new(String::new())
    .append_pair("startDateTime", start)
    .append_pair("endDateTime", end)
    .finish();
  get_all(format!("{}/calendar/events/myEvents/?{query}", le(course))).await
}

// Announcements
pub async fn news(course: i64) -> Result<Value> {
  get(&format!("{}/news/", le(course))).await
}

pub async fn news_attachment(course: i64, item: i64, file: i64) -> Result<Downloaded> {
  get_file(&format!("{}/news/{item}/attachments/{file}", le(course))).await
}

pub async fn classlist(course: i64) -> Result<Vec<Value>> {
  get_all(format!("{}/classlist/paged/", le(course))).await
}

// User and enrollments
/// A course's own record: its dates, active flag and semester.
pub async fn course_offering(course: i64) -> Result<Value> {
  get(&format!("{}/courses/{course}", lp())).await
}

pub async fn whoami(fresh: bool) -> Result<Value> {
  get_with(&format!("{}/users/whoami", lp()), fresh).await
}

/// All enrollments, following the bookmark while there are more.
pub async fn my_enrollments() -> Result<Vec<Value>> {
  let mut items: Vec<Value> = Vec::new();
  let mut query: String = String::new();
  for _ in 0..MAX_PAGES {
    let page: Value = get(&format!("{}/enrollments/myenrollments/{query}", lp())).await?;
    items.extend_from_slice(page.list("Items"));
    let paging: &Value = page.at("PagingInfo");
    match paging.text("Bookmark") {
      Some(bookmark) if paging.is_true("HasMoreItems") => {
        query = format!("?bookmark={}", encode_uri_component(bookmark));
      }
      _ => break,
    }
  }
  Ok(items)
}

#[cfg(test)]
mod tests {
  use super::filename_from_disposition;

  #[test]
  fn reduces_suggested_names_to_a_bare_name() {
    let name = filename_from_disposition;
    assert_eq!(name(r#"attachment; filename="a b.pdf""#), "a b.pdf");
    assert_eq!(
      name("attachment; filename*=UTF-8''caf%C3%A9.pdf"),
      "café.pdf"
    );
    assert_eq!(name(r#"attachment; filename="../../etc/passwd""#), "passwd");
    assert_eq!(name("attachment; filename*=UTF-8''%zz"), "");
    assert_eq!(name("inline"), "");
  }
}
