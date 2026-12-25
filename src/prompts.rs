//! MCP prompts and resources, for clients that use them instead of (or as well as) tools.
//!
//! Prompts are ready-made requests ("write a guide for this assignment") that tell the model
//! which tools to call and in what order. Resources expose the same documents the study tools
//! build, under d2l:// addresses that a client can attach to a conversation.
use std::sync::Mutex;

use serde_json::{Value, json};

use crate::{
  bail, client,
  content_tree::{get_toc, map_limit},
  error::Result,
  js::{self, Json, Obj, now_ms, to_json},
  obj, re,
  server::{RpcError, catalog, resource_url},
  tools::{
    across::active_courses,
    list,
    read::{Load, Loaded, load_file},
    study::{assignment_bundle, unit_materials},
    topic_ref,
  },
  validate,
};

pub const COURSES_URI: &str = "d2l://courses";

const COURSE_HINT: &str = "Pass an active course name as course or its numeric ID as orgUnitId. Use get_my_courses for past terms.";

/// The prompt's text, filled in.
fn text(name: &str, args: &Obj) -> Option<String> {
  let course: &str = args.str("course");
  Some(match name {
    "assignment-guide" => {
      let assignment: &str = args.str("assignment");
      format!(
        r#"Write me a guide for the assignment "{assignment}" in my course "{course}".

Gather what you need, using your judgement about what is relevant:
- {COURSE_HINT} Find the assignment with get_assignments if I didn't give its id.
- Use get_assignment_context for instructions, rubric, weight, attachments, feedback and related materials.
- Follow nextOffset while hasMore. Read relevant attachments, templates and notes with read_files.
- If the instructions leave something open, check announcements and discussions (find_related with
  searchDiscussions=true, or search_course) before saying it is unclear.

Then write the guide. Cover what to hand in, how and when (exact date, time and zone); the task in steps;
how it is graded (every rubric criterion, what earns full marks, its weight); format rules; which course
material to use and where it is; clarifications from announcements; a checklist before submitting; and
open questions to ask the instructor. Quote exact wording for requirements and dates, and say where each
point comes from. Do not write the assignment itself."#
      )
    }
    "study-guide" => {
      let units: &str = args.str("units");
      let (for_test, about_test): (String, String) = match args.text("test") {
        Some(test) => (format!(" for {test}"), format!(" for \"{test}\"")),
        None => Default::default(),
      };
      format!(
        r#"Make me a study guide{for_test} in my course "{course}", covering {units}.

Gather what you need, using your judgement:
- {COURSE_HINT}
- Use get_study_context with unit or moduleIds. Follow nextOffset while hasMore.
  Module descriptions often state the learning outcomes: use them to decide what matters.
- Read the substantive material with read_files in batches: lecture slides, notes, worksheets and their
  solutions, practice tests. Skip administrative items. For slides whose meaning is in a diagram or an
  equation, look at them with read_file asImages=true.
- Check what the test covers and its format: the returned course quizzes, get_course_overview, and search_course{about_test} or get_announcements with a query.

Then write the guide: what the test covers and its format if known; for each unit the key ideas,
definitions, every formula with what each symbol means, and a worked example of each method, in the
order the course teaches them; links between units and common mistakes; practice questions with
answers based on the worksheets; and a one-page summary. Name the file each point comes from, and
list the items you could not read (videos, links, external tools)."#
      )
    }
    "catch-up" => {
      let since: &str = args.at("since").as_str().unwrap_or("a week ago");
      let option: String = args
        .text("since")
        .map_or(String::new(), |s| format!(" (since=\"{s}\")"));
      format!(
        r#"Catch me up on my courses since {since}.
Start with whats_new{option}; open anything that needs a closer look (an announcement's
attachment, a changed file, new feedback). Then summarize, most urgent first: deadlines in the next week,
announcements that change something (dates, requirements, rooms), new grades and feedback, and new
material to review. Keep it short and give exact dates."#
      )
    }
    _ => return None,
  })
}

pub fn get(name: &str, given: Option<&Value>) -> std::result::Result<Value, RpcError> {
  let prompts: &[Value] = catalog().list("prompts");
  let Some(prompt) = prompts.iter().find(|p| p.str("name") == name) else {
    return Err(RpcError::invalid(format!("Prompt {name} not found")));
  };
  let (mut properties, mut required): (Obj, Vec<&Value>) = Default::default();
  for argument in prompt.list("arguments") {
    properties.insert(argument.str("name").into(), json!({ "type": "string" }));
    if argument.is_true("required") {
      required.push(argument.at("name"));
    }
  }
  let schema: Value = json!({ "type": "object", "properties": properties, "required": required });
  let args: Obj = validate::arguments(&schema, &[], given).map_err(|issues| {
    RpcError::invalid(format!("Invalid arguments for prompt {name}: {issues}"))
  })?;
  let text: String = text(name, &args).unwrap_or_default();
  Ok(json!({ "messages": [{ "role": "user", "content": { "type": "text", "text": text } }] }))
}

/// A course's modules and assignments as resources. Parts that can't be listed are left out.
async fn course_resources(_: usize, course: Value) -> Result<(Vec<Value>, Vec<Value>)> {
  let id: i64 = course.int("id").unwrap_or_default();
  let label: &str = course.text("code").unwrap_or(course.str("name"));
  let resource = |kind: &str, item: i64, title: &str, about: String| {
    json!({
      "description": about, "mimeType": "text/markdown",
      "uri": format!("d2l://course/{id}/{kind}/{item}"), "name": format!("{label}: {title}"),
    })
  };
  let mut assignments: Vec<Value> = Vec::new();
  let mut modules: Vec<Value> = Vec::new();
  if let Ok(toc) = get_toc(id).await {
    for m in toc.iter() {
      let title: &str = m.str("Title");
      let about: String = format!("All material in \"{title}\"");
      modules.push(resource(
        "module",
        m.int("ModuleId").unwrap_or_default(),
        title,
        about,
      ));
    }
  }
  if let Ok(folders) = list(client::dropbox_folders(id)).await {
    for a in &folders {
      let about: String = "Assignment bundle".into();
      assignments.push(resource(
        "assignment",
        a.int("Id").unwrap_or_default(),
        a.str("Name"),
        about,
      ));
    }
  }
  Ok((assignments, modules))
}

/// Every resource: briefly cached, because clients list them often.
pub async fn resources() -> Result<Vec<Value>> {
  const LIST_TTL_MS: i64 = 5 * 60 * 1000;
  static CACHE: Mutex<Option<(i64, Vec<Value>)>> = Mutex::new(None);
  let lock = || CACHE.lock().unwrap_or_else(|e| e.into_inner());
  if let Some((at, known)) = &*lock()
    && now_ms() - at < LIST_TTL_MS
  {
    return Ok(known.clone());
  }
  let mut out: Vec<Value> = vec![json!({
    "uri": COURSES_URI, "name": "active-courses",
    "description": "Your current courses", "mimeType": "application/json",
  })];
  // An expired login (or Brightspace being down) must not break listing; tools will say why.
  let Ok(courses) = active_courses(now_ms()).await else {
    return Ok(out);
  };
  let mut modules: Vec<Value> = Vec::new();
  for (assignments, more) in map_limit(courses, 2, course_resources).await? {
    out.extend(assignments);
    modules.extend(more);
  }
  out.extend(modules);
  *lock() = Some((now_ms(), out.clone()));
  Ok(out)
}

/// Resources are whole documents; cap them so one can't swamp a client.
fn cap(text: String) -> String {
  const MAX: usize = 1_000_000;
  if js::len(&text) <= MAX {
    return text;
  }
  format!(
    "{}\n\n(Cut at {MAX} characters; use the matching tool with offset for the rest.)",
    js::slice(&text, 0, MAX)
  )
}

async fn document(course: i64, kind: &str, id: i64) -> Result<String> {
  match kind {
    "assignment" => assignment_bundle(course, id).await,
    "module" => unit_materials(course, id).await,
    _ => {
      let source: Value = topic_ref(course, id);
      let source: Obj = source.as_object().cloned().unwrap_or_default();
      let options: Load<'_> = Load {
        stamp: None,
        prefer_cache: false,
      };
      Ok(match load_file(&source, options).await? {
        Loaded::Note(note) => note,
        Loaded::File(file) => format!("File: {}\n\n{}", file.filename, file.extracted.text),
      })
    }
  }
}

fn id(text: &str) -> Result<i64> {
  match text.parse::<i64>() {
    Ok(id) if id > 0 => Ok(id),
    _ => bail!("Not an id: {text}"),
  }
}

pub async fn read(uri: &str) -> std::result::Result<Value, RpcError> {
  let uri: String = resource_url(uri)?.into();
  let contents = |mime: &str, text: String| {
    let content: Obj = obj! { "uri": uri, "mimeType": mime, "text": text };
    json!({ "contents": [content] })
  };
  if uri == COURSES_URI {
    let courses: Vec<Value> = active_courses(now_ms()).await?;
    return Ok(contents("application/json", to_json(courses)));
  }
  let address = re!(r"^d2l://course/([^/,]+)/(assignment|module|topic)/([^/,]+)$");
  let Some(parts) = address.captures(&uri) else {
    return Err(RpcError::invalid(format!("Resource {uri} not found")));
  };
  let text: String = document(id(&parts[1])?, &parts[2], id(&parts[3])?).await?;
  let mime: &str = if &parts[2] == "topic" {
    "text/plain"
  } else {
    "text/markdown"
  };
  Ok(contents(mime, cap(text)))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn fills_in_a_prompt() {
    let prompt: Value = get("catch-up", Some(&json!({ "since": "3d" })))
      .ok()
      .unwrap();
    let text: &str = prompt["messages"][0]["content"]["text"].as_str().unwrap();
    assert!(text.starts_with(
      "Catch me up on my courses since 3d.\nStart with whats_new (since=\"3d\"); open"
    ));
    assert!(get("study-guide", Some(&json!({}))).is_err());
    assert!(get("nope", None).is_err());
  }
}
