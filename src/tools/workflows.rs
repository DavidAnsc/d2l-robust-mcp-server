//! Read-only entry points for common student requests. File extraction stays opt-in.
use serde_json::{Value, json};

use super::{
  DAY_MS, PAGE_SIZE, Tolerant,
  across::{Activity, active_courses, parse_since, recent_activity, search_hits},
  course_id,
  coursework::{course_overview, course_quizzes},
  drive_ref,
  dropbox::{assignment_details, submission_details},
  list, need, page, pick,
  study::{find_related, list_unit_items},
  tolerant, tolerant_if,
};
use crate::{
  bail, client,
  content_tree::map_limit,
  error::Result,
  google,
  js::{self, Json, Obj, now_ms, parse_date, show, to_json, trim},
  marshal::{marshal_grade, rich_text},
  obj, re,
};

fn normalize(value: &str) -> String {
  let lower: String = value.to_lowercase();
  trim(&re!(r"[^\p{L}\p{N}]+").replace_all(&lower, " ")).into()
}

/// An active course by name, abbreviation or code.
pub async fn resolve_course(course: &str) -> Result<Obj> {
  let courses: Vec<Value> = active_courses(now_ms())
    .await?
    .iter()
    .map(|c| json!({ "orgUnitId": c.at("id"), "name": c.at("name"), "code": c.str("code") }))
    .collect();
  let query: String = normalize(course);
  let exact = |c: &&Value| [normalize(c.str("name")), normalize(c.str("code"))].contains(&query);
  let mut matches: Vec<Value> = if query.is_empty() {
    Vec::new()
  } else {
    courses.iter().filter(exact).cloned().collect()
  };
  if matches.is_empty() && js::len(&query) >= 2 {
    matches = courses
      .iter()
      .filter(|c| {
        let name: String = normalize(&format!("{} {}", c.str("name"), c.str("code")));
        query.split(' ').all(|term| {
          let number: bool = term.bytes().all(|b| b.is_ascii_digit());
          name.split(' ').any(|word| {
            if number {
              word == term
            } else {
              word.starts_with(term)
            }
          })
        })
      })
      .cloned()
      .collect();
  }
  Ok(match matches.len() {
    1 => obj! {
      "status": "resolved", "orgUnitId": matches[0].at("orgUnitId"), "candidates": matches,
    },
    0 => obj! { "status": "NOT_FOUND", "candidates": courses },
    _ => obj! { "status": "COURSE_AMBIGUOUS", "candidates": matches },
  })
}

/// A ready-to-call batch, only when the selection is small and unambiguous.
fn read_action(items: &[Value]) -> Option<Value> {
  let files: Vec<&Value> = items.iter().filter_map(|i| i.some("read")).collect();
  (!files.is_empty() && files.len() <= 20)
    .then(|| json!([{ "tool": "read_files", "arguments": { "files": files } }]))
}

fn warnings(parts: impl IntoIterator<Item = Option<String>>) -> Vec<String> {
  parts
    .into_iter()
    .flatten()
    .filter(|w| !w.is_empty())
    .collect()
}

pub async fn assignment_context(args: &Obj) -> Result<String> {
  let (course, id): (i64, i64) = (course_id(args)?, need(args, "assignmentId"));
  let (summary, full): (bool, bool) = (
    args.str("detail") == "summary",
    args.str("detail") == "full",
  );
  let mut assignment: Obj = assignment_details(course, id).await?;
  let discussions: bool = args.at("searchDiscussions").as_bool().unwrap_or(full);
  let wanted: Obj =
    obj! { "orgUnitId": course, "assignmentId": id, "searchDiscussions": discussions };
  let related: Tolerant<Value> = tolerant(find_related(&wanted)).await?;
  let submissions: Tolerant<Vec<Value>> = tolerant(submission_details(course, id)).await?;
  let found: Value = related.value.clone().unwrap_or_default();
  let (items, meta) = page(found.list("content").to_vec(), args, PAGE_SIZE, None);
  let actions: Option<Value> = if summary {
    None
  } else {
    read_action(assignment.list("attachments"))
  };
  if summary {
    assignment.shift_remove("instructions");
    assignment.shift_remove("rubrics");
  }
  let shown: Option<Obj> = related.value.is_some().then(|| {
    let content: Vec<Value> = if summary {
      items
        .iter()
        .map(|i| pick(i, &["title", "topicId", "read"]))
        .collect()
    } else {
      items
    };
    let mut related: Obj = obj! {
      ..found.as_object().cloned().unwrap_or_default(),
      "content": content,
    };
    if summary {
      related.shift_remove("announcements");
    }
    if !full {
      related.shift_remove("matchedBy");
    }
    related
  });
  let attempts: Option<Vec<Value>> = submissions.value.map(|rows| {
    if summary {
      rows
        .iter()
        .map(|s| pick(s, &["submitted", "submissionDate", "grade"]))
        .collect()
    } else {
      rows
    }
  });
  let note = |key: &str| found.text(key).map(str::to_owned);
  Ok(to_json(obj! {
    "orgUnitId": course,
    ..meta,
    "assignment": assignment,
    "related" ?: shown,
    "submissions" ?: attempts,
    "warnings": warnings([
      note("contentNote"),
      note("announcementsNote"),
      related.error.map(|e| format!("related: {e}")),
      submissions.error.map(|e| format!("submissions: {e}")),
    ]),
    "nextActions" ?: actions,
    "next": "Use read_files for attachments and relevant materials. Nearby items may be unrelated.",
  }))
}

pub async fn study_context(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  if args.text("unit").is_some() && args.text("moduleTitle").is_some() {
    bail!("Pass unit or moduleTitle, not both.");
  }
  let summary: bool = args.str("detail") == "summary";
  let wanted: Obj = obj! {
    ..args.clone(),
    "orgUnitId": course,
    "moduleTitle" ?: args.some("moduleTitle").or(args.some("unit")),
  };
  let unit: Obj = list_unit_items(&wanted).await?;
  let quizzes: Tolerant<Value> = tolerant(course_quizzes(course)).await?;
  let only_course: Obj = obj! { "orgUnitId": course };
  let overview: Tolerant<String> =
    tolerant_if(args.str("detail") == "full", course_overview(&only_course)).await?;
  let (items, meta) = page(unit.list("items").to_vec(), args, PAGE_SIZE, None);
  let brief = |rows: &[Value], keys: &[&str]| -> Vec<Value> {
    if summary {
      rows.iter().map(|r| pick(r, keys)).collect()
    } else {
      rows.to_vec()
    }
  };
  let shown: Option<Value> = quizzes.value.map(|q| match q {
    Value::Array(rows) => brief(&rows, &["id", "name", "due", "closes"]).into(),
    other => other,
  });
  Ok(to_json(obj! {
    "orgUnitId": course,
    ..meta,
    "modules": brief(unit.list("modules"), &["moduleId", "path"]),
    "items": brief(&items, &["title", "topicId", "kind", "read"]),
    "courseQuizzes" ?: shown,
    "overview" ?: overview.value,
    "nextActions" ?: if summary { None } else { read_action(&items) },
    "warnings": warnings([quizzes.error, overview.error]),
    "next": unit.at("next"),
  }))
}

async fn dashboard_course(course: i64, since: i64, now: i64, detail: &str) -> Result<Obj> {
  let activity: Activity = recent_activity(course, since, now).await?;
  let folders: Tolerant<Vec<Value>> = tolerant(list(client::dropbox_folders(course))).await?;
  let due = |a: &Value| parse_date(a.str("DueDate"));
  let assignments: Option<Vec<Value>> = match folders.value {
    None => None,
    Some(rows) => {
      let mut upcoming: Vec<Value> = rows
        .into_iter()
        .filter(|a| due(a).is_some_and(|d| d >= now && d <= now + 14 * DAY_MS))
        .collect();
      upcoming.sort_by_key(due);
      let rows: Vec<Value> = map_limit(upcoming, 2, |_, a| async move {
        let id: i64 = a.int("Id").unwrap_or(0);
        let attempts: Tolerant<Vec<Value>> = tolerant(submission_details(course, id)).await?;
        let status: &str = match &attempts.value {
          None => "unknown",
          Some(rows) if rows.iter().any(|s| s.is_true("submitted")) => "submitted",
          Some(_) => "not_submitted",
        };
        Ok(
          obj! {
            "assignmentId": a.at("Id"), "name": a.at("Name"), "dueAt": a.at("DueDate"),
            "status": status, "warning" ?: attempts.error,
          }
          .into(),
        )
      })
      .await?;
      Some(rows)
    }
  };
  let mut warnings: Vec<String> = activity.warnings;
  warnings.extend(folders.error.map(|e| format!("assignments: {e}")));
  for a in assignments.iter().flatten() {
    if let Some(warning) = a.text("warning") {
      warnings.push(format!("{}: {warning}", show(a.at("name"))));
    }
  }
  let announcements: Option<Vec<Obj>> = activity.news.map(|news| {
    news
      .iter()
      .map(|n| {
        let body: String = rich_text(n.at("Body"));
        let body: Option<String> = match detail {
          "summary" => None,
          "full" => Some(body),
          _ => Some(js::slice(&body, 0, 400).into()),
        };
        obj! {
          "announcementId": n.at("Id"), "title": n.at("Title"), "date": n.at("CreatedDate"),
          "body" ?: body,
        }
      })
      .collect()
  });
  let grades: Option<Vec<Value>> = activity.grades.map(|grades| {
    grades
      .iter()
      .map(marshal_grade)
      .map(|mut g| {
        if let (Value::Object(fields), "summary") = (&mut g, detail) {
          fields.shift_remove("feedback");
        }
        g
      })
      .collect()
  });
  let changed: Option<Vec<Value>> = activity.changed.filter(|_| detail == "full").map(|t| {
    t.iter()
      .map(|f| json!({ "topicId": f.topic.at("TopicId"), "title": f.topic.at("Title") }))
      .collect()
  });
  Ok(obj! {
    "assignments" ?: assignments,
    "calendar" ?: activity.due,
    "announcements" ?: announcements,
    "grades" ?: grades,
    "changedTopics" ?: changed,
    "unread": activity.counts,
    "warnings": warnings,
  })
}

pub async fn dashboard(args: &Obj) -> Result<String> {
  let now: i64 = now_ms();
  let since: i64 = parse_since(args.text("since"), now)?;
  let (items, meta) = page(active_courses(now).await?, args, PAGE_SIZE, None);
  let detail: &str = args.str("detail");
  let courses: Vec<Obj> = map_limit(items, 1, |_, c| async move {
    let id: i64 = c.int("id").unwrap_or(0);
    let course: Obj = dashboard_course(id, since, now, detail).await?;
    Ok(obj! { "orgUnitId": id, "name": c.at("name"), ..course })
  })
  .await?;
  let warnings: Vec<String> = courses
    .iter()
    .flat_map(|c| {
      c.list("warnings")
        .iter()
        .map(move |w| format!("{}: {}", show(c.at("name")), show(w)))
    })
    .collect();
  Ok(to_json(obj! {
    ..meta,
    "courses": courses,
    "warnings": warnings,
    "next": "Use get_assignment_context with orgUnitId and assignmentId.",
  }))
}

pub async fn search_everything(args: &Obj) -> Result<String> {
  // A lower-ranked hit in any single course cannot reach this page.
  let end: usize = (args.int("offset").unwrap_or(0) + args.int("limit").unwrap_or(20)) as usize;
  let has = |source: &str| args.list("sources").iter().any(|s| s == source);
  let (query, files): (&str, bool) = (args.str("query"), args.is_true("includeFiles"));
  let detail: &str = args.str("detail");
  let width: usize = if detail == "full" { 800 } else { 240 };
  let courses: Vec<Value> = if has("d2l") || args.some("sources").is_none() {
    active_courses(now_ms()).await?
  } else {
    Vec::new()
  };
  let mut total: usize = 0;
  let mut warnings: Vec<String> = Vec::new();
  let mut rows: Vec<Value> = Vec::new();
  for c in courses {
    let id: i64 = c.int("id").unwrap_or(0);
    let found = search_hits(id, query, files, width).await?;
    total += found.hits.len();
    let name: String = show(c.at("name"));
    warnings.extend(found.warnings.iter().map(|w| format!("{name}: {w}")));
    rows.extend(found.hits.into_iter().take(end).map(|h| {
      obj! {
        "source": "d2l", "orgUnitId": id, "course": name, "where": h.place, ..h.ids,
        "score": h.score, "snippet" ?: (detail != "summary").then_some(h.snippet),
      }
      .into()
    }));
  }
  rows.sort_by_key(|r| std::cmp::Reverse(r.int("score")));
  let drive: Vec<Obj> = if has("google_drive") {
    google::search_drive(query, 50).await?
  } else {
    Vec::new()
  };
  if drive.len() == 50 {
    warnings.push("Drive results limited to the first 50.".into());
  }
  total += drive.len();
  rows.extend(drive.iter().map(|e| {
    let folder: bool = e.str("kind") == "folder";
    obj! {
      "source": "google_drive", "where": e.at("title"), "kind": e.at("kind"), "url": e.at("url"),
      "read" ?: (!folder).then(|| drive_ref(e.str("url"))),
    }
    .into()
  }));
  let (items, meta) = page(rows, args, PAGE_SIZE, Some(total));
  Ok(to_json(obj! {
    ..meta,
    "matches": items,
    "warnings": warnings,
    "next": "Pass read refs to read_files, folder URLs to list_drive_folder or assignmentId to get_assignment_context.",
  }))
}
