//! Tools that look across courses or across a whole course: this term's courses, what changed
//! since a date, and where something is mentioned.
use serde_json::{Value, json};

use super::{
  DAY_MS, Tolerant, course_id, list, or_null, paged_document, read, tolerant, tolerant_if,
  topic_read_ref,
};
use crate::{
  bail, client, config,
  content_tree::{FlatTopic, get_toc, is_readable, map_limit, walk_toc},
  error::Result,
  js::{self, Json, Obj, iso, now_ms, parse_date, show, trim},
  marshal::{format_date, format_relative_date, marshal_calendar_event, rich_text},
  obj, re,
};

/// Whether dates say a course is current. Ended over two weeks ago: past. Starting over a month
/// from now: not yet. None when there are no dates.
fn current_by_dates(start: &Value, end: &Value, now: i64) -> Option<bool> {
  let date = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
  let (start, end) = (date(start), date(end));
  if start.is_none() && end.is_none() {
    return None;
  }
  let ended: bool = end
    .and_then(|e| parse_date(&e))
    .is_some_and(|e| e < now - 14 * DAY_MS);
  let later: bool = start
    .and_then(|s| parse_date(&s))
    .is_some_and(|s| s > now + 30 * DAY_MS);
  Some(!ended && !later)
}

/// This term's courses, each with why it counts.
pub async fn active_courses(now: i64) -> Result<Vec<Value>> {
  let courses: Vec<Value> = client::my_enrollments()
    .await?
    .into_iter()
    .filter(|e| e.at("OrgUnit").at("Type").str("Code") == "Course Offering")
    .collect();
  let chosen: Option<Vec<i64>> = config::active_course_override()?;
  let chosen: Option<&[i64]> = chosen.as_deref();
  let decided: Vec<Option<Value>> = map_limit(courses, 4, |_, e| decide(e, chosen, now)).await?;
  Ok(decided.into_iter().flatten().collect())
}

async fn decide(e: Value, chosen: Option<&[i64]>, now: i64) -> Result<Option<Value>> {
  let (unit, access): (&Value, &Value) = (e.at("OrgUnit"), e.at("Access"));
  let base: Obj = obj! {
    "id": unit.at("Id"), "name": unit.at("Name"), "code": unit.at("Code"),
    "lastAccessed": format_date(access.str("LastAccessed")),
  };
  let id: i64 = unit.int("Id").unwrap_or(0);
  if let Some(chosen) = chosen {
    let basis: &str = "listed in D2L_ACTIVE_COURSES";
    return Ok(
      chosen
        .contains(&id)
        .then(|| obj! { ..base, "basis": basis }.into()),
    );
  }
  let off = Value::Bool(false);
  if access.at("CanAccess") == &off || access.at("IsActive") == &off {
    return Ok(None);
  }
  // The enrollment may have no dates; the course offering itself may.
  let dated: bool = access.text("StartDate").is_some() || access.text("EndDate").is_some();
  let offering: Tolerant<Value> = tolerant_if(!dated, client::course_offering(id)).await?;
  let offering: Value = offering.value.unwrap_or_default();
  if offering.at("IsActive") == &off {
    return Ok(None);
  }
  let dates: &Value = if dated { access } else { &offering };
  let (start, end): (&Value, &Value) = (dates.at("StartDate"), dates.at("EndDate"));
  let with_dates = |basis: &str| -> Option<Value> {
    Some(
      obj! {
        ..base,
        "startDate": format_date(start.as_str().unwrap_or_default()),
        "endDate": format_date(end.as_str().unwrap_or_default()),
        "semester" ?: offering.at("Semester").text("Name"),
        "basis": basis,
      }
      .into(),
    )
  };
  Ok(match current_by_dates(start, end, now) {
    Some(true) => with_dates("course dates include today"),
    Some(false) => None,
    // No dates anywhere: use whether you've opened it recently (or never, for a new course).
    None => match access.text("LastAccessed").map(parse_date) {
      None => with_dates(
        "no course dates and never opened; may be new (set D2L_ACTIVE_COURSES to be exact)",
      ),
      Some(last) if last.is_some_and(|at| at > now - 150 * DAY_MS) => {
        with_dates("no course dates; opened in the last 5 months")
      }
      Some(_) => None,
    },
  })
}

/// "7d", "2w", "24h" or a date, as milliseconds. A week ago when not given.
pub fn parse_since(since: Option<&str>, now: i64) -> Result<i64> {
  let Some(since) = since.filter(|s| !s.is_empty()) else {
    return Ok(now - 7 * DAY_MS);
  };
  if let Some(m) = re!(r"(?i)^([0-9]+)\s*(h|d|w)$").captures(trim(since)) {
    let unit: i64 = match m[2].to_lowercase().as_str() {
      "h" => DAY_MS / 24,
      "d" => DAY_MS,
      _ => 7 * DAY_MS,
    };
    // Far enough back for anything, without overflowing on a silly number.
    let n: i64 = m[1].parse::<i64>().unwrap_or(i64::MAX).min(100_000);
    return Ok(now - n * unit);
  }
  match parse_date(since) {
    Some(at) => Ok(at),
    None => bail!(
      "since must be like \"7d\", \"48h\", \"2w\" or a date such as 2026-11-01; got \"{since}\"."
    ),
  }
}

/// What changed in a course. A part is None when the school blocks it; `warnings` says so.
pub struct Activity {
  pub news: Option<Vec<Value>>,
  pub changed: Option<Vec<FlatTopic>>,
  pub grades: Option<Vec<Value>>,
  pub due: Option<Vec<Value>>,
  pub counts: Obj,
  pub warnings: Vec<String>,
}

pub async fn recent_activity(course: i64, since: i64, now: i64) -> Result<Activity> {
  let after = |at: &str| parse_date(at).is_some_and(|at| at >= since);
  let (start, end): (String, String) = (iso(now), iso(now + 14 * DAY_MS));
  let (news, toc, grades, calendar, updates) = tokio::try_join!(
    tolerant(list(client::news(course))),
    tolerant(get_toc(course)),
    tolerant(list(client::my_grade_values(course))),
    tolerant(client::my_calendar_events(course, &start, &end)),
    tolerant(client::my_updates(course)),
  )?;
  let warnings: Vec<String> = [
    ("announcements", &news.error),
    ("content", &toc.error),
    ("grades", &grades.error),
    ("calendar", &calendar.error),
    ("updates", &updates.error),
  ]
  .iter()
  .filter_map(|(area, error)| error.as_ref().map(|e| format!("{area}: {e}")))
  .collect();
  let keep = |rows: Vec<Value>, dates: &[&str]| -> Vec<Value> {
    rows
      .into_iter()
      .filter(|r| dates.iter().any(|d| after(r.str(d))))
      .collect()
  };
  let mut counts: Obj = match updates.value {
    Some(Value::Object(counts)) => counts,
    _ => Obj::new(),
  };
  counts.retain(|_, v| v.as_f64().is_some_and(|n| n > 0.0));
  Ok(Activity {
    news: news.value.map(|n| keep(n, &["CreatedDate", "StartDate"])),
    changed: toc.value.map(|toc| {
      walk_toc(&toc)
        .into_iter()
        .filter(|f| after(f.topic.str("LastModifiedDate")))
        .collect()
    }),
    grades: grades.value.map(|g| keep(g, &["LastModified"])),
    due: calendar
      .value
      .map(|events| events.iter().map(marshal_calendar_event).collect()),
    counts,
    warnings,
  })
}

async fn course_news(course: i64, name: &str, since: i64, now: i64) -> Result<String> {
  let activity: Activity = recent_activity(course, since, now).await?;
  let mut out: Vec<String> = vec![format!("## {name} (course {course})"), String::new()];
  out.extend(activity.warnings);
  let mut section = |title: &str, lines: Vec<String>| {
    if !lines.is_empty() {
      out.push(format!("**{title}**"));
      out.push(String::new());
      out.extend(lines);
      out.push(String::new());
    }
  };
  section(
    "Announcements",
    activity
      .news
      .iter()
      .flatten()
      .map(|n| {
        format!(
          "- {} ({}, id {}): {}",
          show(n.at("Title")),
          or_null(format_date(n.str("CreatedDate"))),
          show(n.at("Id")),
          js::slice(&rich_text(n.at("Body")), 0, 400)
        )
      })
      .collect(),
  );
  let changed: Vec<FlatTopic> = activity.changed.unwrap_or_default();
  let mut lines: Vec<String> = changed
    .iter()
    .take(30)
    .map(|f| {
      format!(
        "- [{}] {} > {} (topicId {}, {})",
        f.kind,
        f.path.join(" > "),
        f.title(),
        f.id(),
        or_null(format_relative_date(f.topic.str("LastModifiedDate")))
      )
    })
    .collect();
  if changed.len() > 30 {
    lines.push(format!("- …and {} more", changed.len() - 30));
  }
  section("New or changed content", lines);
  section(
    "Grades released or changed",
    activity
      .grades
      .iter()
      .flatten()
      .map(|g| {
        let score: String = g.some("PointsNumerator").map_or(String::new(), |n| {
          format!("{}/{}", show(n), show(g.at("PointsDenominator")))
        });
        let shown: Vec<&str> = [score.as_str(), trim(g.str("DisplayedGrade"))]
          .into_iter()
          .filter(|s| !s.is_empty())
          .collect();
        let feedback: String = rich_text(g.at("Comments"));
        let feedback: String = if feedback.is_empty() {
          feedback
        } else {
          format!(" — feedback: {}", js::slice(&feedback, 0, 300))
        };
        format!(
          "- {}: {}{feedback}",
          show(g.at("GradeObjectName")),
          shown.join(" ")
        )
      })
      .collect(),
  );
  section(
    "Due in the next 14 days",
    activity
      .due
      .iter()
      .flatten()
      .map(|e| {
        let text = |key: &str| e.text(key).unwrap_or("undefined").to_owned();
        let kind: String = e.text("type").map_or(String::new(), |t| format!(" [{t}]"));
        format!(
          "- {} — {} ({}){kind}",
          text("title"),
          text("dueDate"),
          text("dueDateRelative")
        )
      })
      .collect(),
  );
  if !activity.counts.is_empty() {
    let counts: Vec<String> = activity
      .counts
      .iter()
      .map(|(k, v)| {
        let words = re!(r"([a-z])([A-Z])").replace_all(k, "$1 $2");
        format!("{}: {v}", words.to_lowercase())
      })
      .collect();
    out.push(format!("**Unread in Brightspace:** {}", counts.join(", ")));
    out.push(String::new());
  }
  if out.len() == 2 {
    out.push("_Nothing new._".into());
    out.push(String::new());
  }
  Ok(out.join("\n"))
}

pub async fn whats_new(args: &Obj) -> Result<String> {
  paged_document("whatsnew", args, async {
    let now: i64 = now_ms();
    let since: i64 = parse_since(args.text("since"), now)?;
    let ids: &[Value] = args.list("orgUnitIds");
    let courses: Vec<Value> = if ids.is_empty() {
      active_courses(now).await?
    } else {
      ids
        .iter()
        .map(|id| json!({ "id": id, "name": format!("Course {id}") }))
        .collect()
    };
    let parts: Vec<String> = map_limit(courses, 2, |_, c| async move {
      course_news(c.int("id").unwrap_or(0), &show(c.at("name")), since, now).await
    })
    .await?;
    let title: String = format!("# What's new since {}", or_null(format_date(&iso(since))));
    Ok([vec![title, String::new()], parts].concat().join("\n"))
  })
  .await
}

/// Words and "quoted phrases" of a query, lower-cased.
fn query_terms(query: &str) -> Vec<String> {
  re!(r#""([^"]+)"|(\S+)"#)
    .captures_iter(query)
    .filter_map(|m| m.get(1).or(m.get(2)))
    .map(|m| trim(&m.as_str().to_lowercase()).to_owned())
    .filter(|t| !t.is_empty())
    .collect()
}

pub struct Hit {
  pub place: String,
  /// The ids to open it with.
  pub ids: Obj,
  pub score: usize,
  pub snippet: String,
}

/// Every term must appear; the score is how often they do. Also where the first one is.
fn score_text(text: &str, terms: &[String]) -> Option<(usize, usize)> {
  let lower: String = text.to_lowercase();
  let mut score: usize = 0;
  let mut at: usize = usize::MAX;
  for term in terms {
    at = at.min(lower.find(term.as_str())?);
    score += lower.matches(term.as_str()).count();
  }
  Some((score, js::len(&lower[..at])))
}

fn snippet(text: &str, at: usize, width: usize) -> String {
  let start: usize = at.saturating_sub(width / 2);
  let from: usize = js::byte_at(text, start);
  let window: &str = js::slice(&text[from..], 0, width);
  let more: bool = from + window.len() < text.len();
  format!(
    "{}{}{}",
    if start > 0 { "…" } else { "" },
    js::squash(window),
    if more { "…" } else { "" }
  )
}

/// Extracted text split at its page/slide/sheet markers, so a hit can say "slide 12".
fn sections(text: &str) -> Vec<(String, &str)> {
  let marker = re!(r"(?m)^--- ((?:Page|Slide) [0-9]+|Sheet: [^\n]*?) ---$");
  let mut out: Vec<(String, &str)> = Vec::new();
  let mut label: String = String::new();
  let mut from: usize = 0;
  for m in marker.captures_iter(text) {
    let Some(whole) = m.get(0) else { continue };
    let part: &str = &text[from..whole.start()];
    if !label.is_empty() || !trim(part).is_empty() {
      out.push((label, part));
    }
    label = m[1].to_lowercase();
    from = whole.end();
  }
  out.push((label, &text[from..]));
  out
}

pub struct Found {
  pub hits: Vec<Hit>,
  pub files_read: usize,
  pub warnings: Vec<String>,
}

pub async fn search_hits(
  course: i64,
  query: &str,
  include_files: bool,
  width: usize,
) -> Result<Found> {
  let terms: Vec<String> = query_terms(query);
  if terms.is_empty() {
    bail!("query is empty.");
  }
  let mut hits: Vec<Hit> = Vec::new();
  let hit = |place: String, ids: Obj, text: &str| -> Option<Hit> {
    let (score, at) = score_text(text, &terms)?;
    Some(Hit {
      place,
      ids,
      score,
      snippet: snippet(text, at, width),
    })
  };
  let topic_ids = |f: &FlatTopic| -> Obj {
    obj! {
      "topicId": f.topic.at("TopicId"),
      "read" ?: is_readable(f.kind).then(|| topic_read_ref(course, &f.topic)),
    }
  };
  let (toc, assignments, news, quizzes) = tokio::try_join!(
    tolerant(get_toc(course)),
    tolerant(list(client::dropbox_folders(course))),
    tolerant(list(client::news(course))),
    tolerant(client::quizzes(course)),
  )?;
  let topics: Vec<FlatTopic> = toc.value.map_or_else(Vec::new, |toc| walk_toc(&toc));
  for f in &topics {
    hits.extend(hit(
      format!(
        "Content: {} > {} [{}]",
        f.path.join(" > "),
        f.title(),
        f.kind
      ),
      topic_ids(f),
      &format!(
        "{}\n{}\n{}",
        f.title(),
        f.path.join(" "),
        rich_text(f.topic.at("Description"))
      ),
    ));
  }
  for a in assignments.value.iter().flatten() {
    let name: String = show(a.at("Name"));
    hits.extend(hit(
      format!("Assignment: {name}"),
      obj! { "assignmentId": a.at("Id") },
      &format!("{name}\n{}", rich_text(a.at("CustomInstructions"))),
    ));
  }
  for n in news.value.iter().flatten() {
    let title: String = show(n.at("Title"));
    hits.extend(hit(
      format!(
        "Announcement: {title} ({})",
        or_null(format_date(n.str("CreatedDate")))
      ),
      obj! { "announcementId": n.at("Id") },
      &format!("{title}\n{}", rich_text(n.at("Body"))),
    ));
  }
  for q in quizzes.value.iter().flatten() {
    let name: String = show(q.at("Name"));
    hits.extend(hit(
      format!("Quiz: {name}"),
      obj! { "quizId": q.at("QuizId") },
      &format!("{name}\n{}", rich_text(q.at("Description").at("Text"))),
    ));
  }

  let mut warnings: Vec<String> = [
    ("content", &toc.error),
    ("assignments", &assignments.error),
    ("announcements", &news.error),
    ("quizzes", &quizzes.error),
  ]
  .iter()
  .filter_map(|(area, error)| error.as_ref().map(|e| format!("{area}: {e}")))
  .collect();

  let mut files_read: usize = 0;
  if include_files {
    let readable: Vec<&FlatTopic> = topics.iter().filter(|f| is_readable(f.kind)).collect();
    let count: usize = readable.len();
    // Search each file as it is read, so only the ones being read are in memory.
    let read: Vec<Option<Vec<Hit>>> = map_limit(readable, 2, |_, f: &FlatTopic| {
      let hit = &hit;
      async move {
        let options: read::Load<'_> = read::Load {
          stamp: f.topic.text("LastModifiedDate"),
          prefer_cache: true,
        };
        let source: Value = topic_read_ref(course, &f.topic);
        let got = tolerant(read::load_file(
          source.as_object().unwrap_or(&Obj::new()),
          options,
        ))
        .await?;
        let Some(read::Loaded::File(file)) = got.value else {
          return Ok(None);
        };
        let mut found: Vec<Hit> = Vec::new();
        for (label, text) in sections(&file.extracted.text) {
          let label: String = if label.is_empty() {
            label
          } else {
            format!(", {label}")
          };
          let place: String = format!("File: {} > {}{label}", f.path.join(" > "), f.title());
          found.extend(hit(place, topic_ids(f), text));
        }
        Ok(Some(found))
      }
    })
    .await?;
    files_read = read.iter().flatten().count();
    hits.extend(read.into_iter().flatten().flatten());
    if files_read < count {
      warnings.push(format!(
        "{} files could not be searched.",
        count - files_read
      ));
    }
  }
  hits.sort_by_key(|h| std::cmp::Reverse(h.score));
  Ok(Found {
    hits,
    files_read,
    warnings,
  })
}

pub async fn search_course(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let keyed: Obj = obj! { ..args.clone(), "orgUnitId": course };
  paged_document("search", &keyed, async {
    let (query, files): (&str, bool) = (args.str("query"), args.is_true("includeFiles"));
    let found: Found = search_hits(course, query, files, 240).await?;
    let max: usize = args.int("maxResults").map_or(30, |n| n as usize);
    let count: usize = found.hits.len();
    let plural: &str = if count == 1 { "" } else { "es" };
    let best: String = if count > max {
      format!(", best {max} shown")
    } else {
      String::new()
    };
    let searched: String = if files {
      format!(", and the text of {} files.", found.files_read)
    } else {
      ". Set includeFiles=true to search inside slides, PDFs and documents too (slower the first time).".into()
    };
    let mut out: Vec<String> = vec![
      format!("# Search \"{query}\" in course {course}"),
      String::new(),
      format!("{count} match{plural}{best}. Searched content titles and descriptions, assignment instructions, announcements and quizzes{searched}"),
      String::new(),
    ];
    out.extend(found.warnings);
    for h in found.hits.into_iter().take(max) {
      out.push(format!("- **{}** {}", h.place, Value::from(h.ids)));
      out.push(format!("  {}", h.snippet));
    }
    Ok(out.join("\n") + "\n")
  })
  .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_since() {
    let now: i64 = 100 * DAY_MS;
    assert_eq!(parse_since(None, now).unwrap(), 93 * DAY_MS);
    assert_eq!(parse_since(Some("2W"), now).unwrap(), 86 * DAY_MS);
    assert!(parse_since(Some("soon"), now).is_err());
  }

  #[test]
  fn scores_and_splits() {
    let terms: Vec<String> = query_terms(r#"Bayes "of the""#);
    assert_eq!(terms, ["bayes", "of the"]);
    assert_eq!(score_text("Of the BAYES bayes", &terms), Some((3, 0)));
    assert_eq!(score_text("bayes", &terms), None);
    let labels: Vec<String> = sections("--- Slide 1 ---\na\n\n--- Sheet: X ---\nb")
      .into_iter()
      .map(|(l, _)| l)
      .collect();
    assert_eq!(labels, ["slide 1", "sheet: x"]);
  }
}
