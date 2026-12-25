//! Quizzes, discussions, the grade breakdown, the course overview (syllabus) and checklists.
//!
//! Schools differ in which of these the API shows to students. Each tool says plainly when a
//! part is off and falls back to what it can see.
use std::collections::HashMap;

use serde_json::Value;

use super::{
  DAY_MS, Tolerant, course_id, items, list, need, non_zero, or_null, overview_ref, paged_document,
  read, tolerant, topic_ref,
};
use crate::{
  bail, client,
  content_tree::{FlatTopic, get_toc, map_limit, walk_toc},
  error::Result,
  js::{Json, Obj, iso, now_ms, parse_date, show, to_json, trim},
  marshal::{
    format_date, format_relative_date, marshal_calendar_event, remove_empty, rich, rich_text,
  },
  obj, re,
};

fn marshal_quiz(q: &Value) -> Value {
  let limit: &Value = q.at("SubmissionTimeLimit");
  let minutes: Value = non_zero(limit.at("TimeLimitValue"));
  let attempts: &Value = q.at("AttemptsAllowed");
  let attempts: Value = if attempts.is_true("IsUnlimited") {
    "unlimited".into()
  } else {
    attempts.at("NumberOfAttemptsAllowed").clone()
  };
  // The password itself is left out: it's never the student's to see, even if the API sends it.
  remove_empty(obj! {
    "id": q.at("QuizId"),
    "name": q.at("Name"),
    "active": q.at("IsActive"),
    "opens": format_date(q.str("StartDate")),
    "closes": format_date(q.str("EndDate")),
    "due": format_date(q.str("DueDate")),
    "dueRelative": format_relative_date(q.some("DueDate").unwrap_or(q.at("EndDate")).as_str().unwrap_or_default()),
    "timeLimit": (limit.is_true("IsEnforced") && !minutes.is_null())
      .then(|| format!("{minutes} minutes")),
    "attemptsAllowed": attempts,
    "passwordProtected": q.text("Password").map(|_| true),
    "gradeItemId": q.at("GradeItemId"),
    "description": rich(q.at("Description").at("Text")),
    "instructions": rich(q.at("Instructions").at("Text")),
  })
}

/// The quizzes, or those seen in the content outline and calendar when the school blocks the
/// quiz list.
pub async fn course_quizzes(course: i64) -> Result<Value> {
  let quizzes: Tolerant<Vec<Value>> = tolerant(client::quizzes(course)).await?;
  if let Some(quizzes) = quizzes.value {
    return Ok(quizzes.iter().map(marshal_quiz).collect());
  }
  let now: i64 = now_ms();
  let (start, end): (String, String) = (iso(now - 180 * DAY_MS), iso(now + 180 * DAY_MS));
  let (toc, calendar) = tokio::try_join!(
    tolerant(get_toc(course)),
    tolerant(client::my_calendar_events(course, &start, &end)),
  )?;
  let from_content: Vec<Value> = toc
    .value
    .map_or_else(Vec::new, |toc| walk_toc(&toc))
    .iter()
    .filter(|f| f.kind == "quiz")
    .map(|f| {
      remove_empty(obj! {
        "name": f.title(), "quizId": f.topic.at("ToolItemId"), "where": f.path.join(" > "),
        "topicId": f.topic.at("TopicId"),
      })
    })
    .collect();
  let from_calendar: Vec<Value> = calendar
    .value
    .iter()
    .flatten()
    .map(marshal_calendar_event)
    .filter(|e| e.str("type") == "quiz")
    .collect();
  Ok(
    obj! {
      "note": format!(
        "The quiz list is {}; these are the quizzes found elsewhere in the course.",
        quizzes.error.unwrap_or_default()
      ),
      "fromContent": from_content,
      "fromCalendar": from_calendar,
    }
    .into(),
  )
}

pub async fn quiz(args: &Obj) -> Result<String> {
  let (course, id): (i64, i64) = (course_id(args)?, need(args, "quizId"));
  let quiz: Value = marshal_quiz(&client::quiz(course, id).await?);
  let attempts: Tolerant<Vec<Value>> = tolerant(client::quiz_attempts(course, id)).await?;
  let rows: Option<Vec<Value>> = attempts.value.map(|rows| {
    rows
      .iter()
      .map(|a| {
        remove_empty(obj! {
          "attempt": a.some("AttemptNumber").unwrap_or(a.at("AttemptId")),
          "started": format_date(a.str("Started")),
          "completed": format_date(a.str("Completed")),
          "score": a.at("Score"),
          "graded": a.at("IsGraded"),
          "feedback": rich(a.at("Feedback")),
        })
      })
      .collect()
  });
  Ok(to_json(obj! {
    ..quiz.as_object().cloned().unwrap_or_default(),
    "attempts" ?: rows,
    "attemptsNote" ?: attempts.error.map(|e| format!("Attempts: {e}.")),
  }))
}

pub async fn discussions(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let forums: Vec<Value> = list(client::forums(course)).await?;
  let out: Vec<Value> = map_limit(forums, 4, |_, f| async move {
    let forum: i64 = f.int("ForumId").unwrap_or(0);
    let topics: Tolerant<Vec<Value>> = tolerant(list(client::forum_topics(course, forum))).await?;
    let rows: Vec<Value> = topics
      .value
      .iter()
      .flatten()
      .map(|t| {
        remove_empty(obj! {
          "topicId": t.at("TopicId"),
          "name": t.at("Name"),
          "description": rich(t.at("Description")),
          "opens": format_date(t.str("StartDate")),
          "closes": format_date(t.str("EndDate")),
          "locked": t.is_true("IsLocked").then_some(true),
        })
      })
      .collect();
    Ok(remove_empty(obj! {
      "forumId": f.at("ForumId"),
      "name": f.at("Name"),
      "description": rich(f.at("Description")),
      "locked": f.is_true("IsLocked").then_some(true),
      "topics": rows,
      "topicsNote": topics.error.map(|e| format!("Topics: {e}.")),
    }))
  })
  .await?;
  Ok(to_json(out))
}

/// Posts as threads: each starting post, then its replies indented under it, oldest first.
fn posts_to_markdown(posts: Vec<Value>, max: usize) -> String {
  let mut live: Vec<Value> = posts
    .into_iter()
    .filter(|p| !p.is_true("IsDeleted"))
    .collect();
  live.sort_by_key(|p| parse_date(p.str("DatePosted")).unwrap_or(0));
  let ids: Vec<Option<i64>> = live.iter().map(|p| p.int("PostId")).collect();
  let mut by_parent: HashMap<Option<i64>, Vec<usize>> = HashMap::new();
  for (i, p) in live.iter().enumerate() {
    let parent: Option<i64> = p
      .int("ParentPostId")
      .filter(|id| *id != 0 && ids.contains(&Some(*id)));
    by_parent.entry(parent).or_default().push(i);
  }
  let mut lines: Vec<String> = Vec::new();
  let mut shown: usize = 0;
  // Still to visit, last first. A post is taken out of the map when visited, so posts that
  // answer each other in a circle end.
  let mut stack: Vec<(usize, usize)> = Vec::new();
  let push = |stack: &mut Vec<(usize, usize)>, replies: Option<Vec<usize>>, depth: usize| {
    stack.extend(replies.into_iter().flatten().rev().map(|i| (i, depth)));
  };
  push(&mut stack, by_parent.remove(&None), 0);
  while let Some((i, depth)) = stack.pop() {
    if shown >= max {
      break;
    }
    shown += 1;
    let p: &Value = &live[i];
    let indent: String = "  ".repeat(depth);
    let who: &str = if p.is_true("IsAnonymous") {
      "Anonymous"
    } else {
      p.text("PostingUserDisplayName").unwrap_or("Someone")
    };
    let files: String = match p.int("AttachmentCount") {
      Some(n) if n != 0 => format!(" [{n} attachment(s)]"),
      _ => String::new(),
    };
    lines.push(format!(
      "{indent}- **{}** — {who}, {}{files}",
      p.text("Subject").unwrap_or("(no subject)"),
      or_null(format_date(p.str("DatePosted")))
    ));
    let body: Vec<String> = rich_text(p.at("Message"))
      .split('\n')
      .map(|l| format!("{indent}  {l}"))
      .collect();
    lines.push(body.join("\n"));
    lines.push(String::new());
    push(&mut stack, by_parent.remove(&ids[i]), depth + 1);
  }
  if shown < live.len() {
    lines.push(format!(
      "_({} more posts not shown; raise maxPosts to see them.)_",
      live.len() - shown
    ));
  }
  trim(&lines.join("\n")).into()
}

pub async fn discussion_posts(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let keyed: Obj = obj! { ..args.clone(), "orgUnitId": course };
  paged_document("posts", &keyed, async {
    let (forum, topic): (i64, i64) = (need(args, "forumId"), need(args, "topicId"));
    let posts: Vec<Value> = list(client::topic_posts(course, forum, topic)).await?;
    let max: usize = args.int("maxPosts").map_or(200, |n| n as usize);
    let text: String = posts_to_markdown(posts, max);
    Ok(if text.is_empty() {
      "_(No posts.)_".into()
    } else {
      text
    })
  })
  .await
}

fn breakdown(objects: &[Value], categories: &[Value], values: &[Value]) -> Obj {
  let item = |g: &Value| -> Value {
    let id: String = show(g.at("Id"));
    let v: &Value = values
      .iter()
      .find(|v| trim(&show(v.at("GradeObjectIdentifier"))) == id)
      .unwrap_or(&Value::Null);
    let share = |a: &str, b: &str| v.some(a).map(|a| format!("{}/{}", show(a), show(v.at(b))));
    remove_empty(obj! {
      "id": g.at("Id"),
      "name": g.at("Name"),
      "weight": non_zero(g.at("Weight")),
      "maxPoints": g.at("MaxPoints"),
      "yourScore": share("PointsNumerator", "PointsDenominator"),
      "yourGrade": trim(v.str("DisplayedGrade")),
      "weightedContribution": share("WeightedNumerator", "WeightedDenominator"),
      "bonus": g.is_true("IsBonus").then_some(true),
      "notCounted": g.is_true("ExcludeFromFinalGradeCalculation").then_some(true),
    })
  };
  let counted: Vec<&Value> = objects
    .iter()
    .filter(|g| !["Category", "Text"].contains(&g.str("GradeType")))
    .collect();
  let grouped: Vec<Value> = categories
    .iter()
    .map(|c| {
      let inside: Vec<Value> = counted
        .iter()
        .filter(|g| g.at("CategoryId") == c.at("Id"))
        .map(|g| item(g))
        .collect();
      remove_empty(obj! {
        "category": c.at("Name"),
        "weight": non_zero(c.at("Weight")),
        "maxPoints": c.at("MaxPoints"),
        "notCounted": c.is_true("ExcludeFromFinalGrade").then_some(true),
        "items": inside,
      })
    })
    .collect();
  let loose: Vec<Value> = counted
    .iter()
    .filter(|g| {
      non_zero(g.at("CategoryId")).is_null()
        || !categories.iter().any(|c| c.at("Id") == g.at("CategoryId"))
    })
    .map(|g| item(g))
    .collect();
  let weighted: bool = objects
    .iter()
    .chain(categories)
    .any(|x| !non_zero(x.at("Weight")).is_null());
  let scheme: &str = if weighted {
    "weighted (weights are % of the final grade; an item inside a category counts toward that category)"
  } else {
    "points (each item counts by its max points)"
  };
  obj! { "scheme": scheme, "categories": grouped, "uncategorized": loose }
}

pub async fn grade_breakdown(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let (objects, categories, values, last) = tokio::try_join!(
    tolerant(list(client::grade_objects(course))),
    tolerant(list(client::grade_categories(course))),
    tolerant(list(client::my_grade_values(course))),
    tolerant(client::my_final_grade(course)),
  )?;
  if let (Some(error), Some(_)) = (&objects.error, &values.error) {
    bail!("Grades are {error}.");
  }
  let last: Value = last.value.unwrap_or_default();
  let shown: &str = trim(last.str("DisplayedGrade"));
  let final_grade: Option<String> = if shown.is_empty() {
    last
      .some("PointsNumerator")
      .map(|n| format!("{}/{}", show(n), show(last.at("PointsDenominator"))))
  } else {
    Some(shown.into())
  };
  let parts = |rows: Option<Vec<Value>>| rows.unwrap_or_default();
  Ok(to_json(obj! {
    ..breakdown(&parts(objects.value), &parts(categories.value), &parts(values.value)),
    "finalGrade": final_grade,
    "note" ?: objects.error.map(|e| format!("Weights are {e}; only your scores are shown.")),
  }))
}

pub async fn build_overview(course: i64, include_text: bool) -> Result<String> {
  let mut out: Vec<String> = vec![
    format!("# Course overview (course {course})"),
    String::new(),
    "## Course overview page".into(),
    String::new(),
  ];
  let (overview, toc) = tokio::try_join!(
    tolerant(client::overview(course)),
    tolerant(get_toc(course))
  )?;
  match overview.value {
    None => {
      out.push(format!(
        "_(Overview page: {}.)_",
        overview.error.unwrap_or_default()
      ));
      out.push(String::new());
    }
    Some(page) => {
      out.push(rich(page.at("Description")).unwrap_or_else(|| "_(Empty.)_".into()));
      out.push(String::new());
      let reference: Value = overview_ref(course);
      if page.is_true("HasAttachment") && include_text {
        let args: Obj = reference.as_object().cloned().unwrap_or_default();
        let file = tolerant(read::load_file(&args, read::Load::default())).await?;
        match file.value {
          Some(read::Loaded::File(f)) => {
            out.push(format!("### Attached file: {}", f.filename));
            out.push(String::new());
            out.push(f.extracted.text.clone());
          }
          Some(read::Loaded::Note(note)) => {
            out.push(format!("_(Overview attachment: {note}.)_"));
          }
          None => out.push(format!(
            "_(Overview attachment: {}.)_",
            file.error.unwrap_or_default()
          )),
        }
        out.push(String::new());
      } else if page.is_true("HasAttachment") {
        out.push(format!("_(Has an attached file, read: {reference})_"));
        out.push(String::new());
      }
    }
  }

  let title = re!(
    r"(?i)syllab|course (outline|information|info|overview|schedule|policies)|outline|calendar of|schedule"
  );
  let module = re!(r"(?i)^(syllabus|course (information|info|outline))");
  let candidates: Vec<FlatTopic> = toc
    .value
    .map_or_else(Vec::new, |toc| walk_toc(&toc))
    .into_iter()
    .filter(|f| title.is_match(f.title()) || f.path.iter().any(|p| module.is_match(p)))
    .collect();
  let readable = |f: &FlatTopic| f.kind == "file" || f.kind == "page";
  out.push("## Syllabus-like items in the content".into());
  out.push(String::new());
  if candidates.is_empty() {
    out.push("_(No content items are titled like a syllabus or outline.)_".into());
    out.push(String::new());
  }
  for f in &candidates {
    let reference: String = if readable(f) {
      format!(" read: {}", topic_ref(course, f.id()))
    } else {
      String::new()
    };
    out.push(format!(
      "- [{}] {} > {} (topicId {}){reference}",
      f.kind,
      f.path.join(" > "),
      f.title(),
      f.id()
    ));
  }
  out.push(String::new());
  if include_text {
    let picked: Vec<&FlatTopic> = candidates.iter().filter(|f| readable(f)).take(3).collect();
    let texts: Vec<String> = map_limit(picked, 3, |_, f: &FlatTopic| async move {
      let args: Value = topic_ref(course, f.id());
      let options: read::Load<'_> = read::Load {
        stamp: f.topic.text("LastModifiedDate"),
        prefer_cache: false,
      };
      let got = tolerant(read::load_file(
        args.as_object().unwrap_or(&Obj::new()),
        options,
      ))
      .await?;
      let body: String = match got.value {
        Some(read::Loaded::File(file)) => file.extracted.text.clone(),
        Some(read::Loaded::Note(note)) => format!("_({note})_"),
        None => format!("_({})_", got.error.unwrap_or_default()),
      };
      Ok(format!(
        "### {} (topicId {})\n\n{body}\n",
        f.title(),
        f.id()
      ))
    })
    .await?;
    out.extend(texts);
  }
  Ok(tidy_document(&out))
}

/// Lines joined, with at most one blank line between any two and one line end at the end.
pub fn tidy_document(lines: &[String]) -> String {
  let text: String = lines.join("\n");
  format!("{}\n", trim(&re!(r"\n{3,}").replace_all(&text, "\n\n")))
}

pub async fn course_overview(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let keyed: Obj = obj! { ..args.clone(), "orgUnitId": course };
  let build = build_overview(course, args.is_true("includeText"));
  paged_document("overview", &keyed, build).await
}

pub async fn checklists(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let lists: Vec<Value> = client::checklists(course).await?;
  let out: Vec<Value> = map_limit(lists, 4, |_, c| async move {
    let id: i64 = c.int("ChecklistId").unwrap_or(0);
    let found: Tolerant<Vec<Value>> = tolerant(client::checklist_categories(course, id)).await?;
    let categories: Vec<Value> =
      map_limit(found.value.unwrap_or_default(), 4, |_, cat| async move {
        let category: i64 = cat.int("CategoryId").unwrap_or(0);
        let rows: Tolerant<Vec<Value>> =
          tolerant(client::checklist_items(course, id, category)).await?;
        let rows: Vec<Value> = rows
          .value
          .iter()
          .flatten()
          .map(|i| {
            remove_empty(obj! {
              "name": i.at("Name"),
              "description": rich(i.at("Description")),
              "due": format_date(i.str("DueDate")),
            })
          })
          .collect();
        Ok(remove_empty(obj! {
          "name": cat.at("Name"), "description": rich(cat.at("Description")), "items": rows,
        }))
      })
      .await?;
    Ok(remove_empty(obj! {
      "checklistId": c.at("ChecklistId"), "name": c.at("Name"),
      "description": rich(c.at("Description")), "categories": categories,
    }))
  })
  .await?;
  Ok(to_json(items(out.into())))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn threads_posts_and_stops_at_the_limit() {
    let post = |id: i64, parent: Option<i64>, date: &str| {
      json!({ "PostId": id, "ParentPostId": parent, "Subject": id.to_string(), "DatePosted": date,
        "PostingUserDisplayName": "A", "Message": { "Text": "hi" } })
    };
    let posts: Vec<Value> = vec![
      post(3, Some(1), "2026-01-03T00:00:00Z"),
      post(1, None, "2026-01-01T00:00:00Z"),
      post(2, Some(1), "2026-01-02T00:00:00Z"),
      post(4, None, "2026-01-04T00:00:00Z"),
    ];
    let text: String = posts_to_markdown(posts, 3);
    let order: Vec<&str> = re!(r"\*\*([0-9])\*\*")
      .captures_iter(&text)
      .map(|c| c.get(1).map_or("", |m| m.as_str()))
      .collect();
    assert_eq!(order, ["1", "2", "3"]);
    assert!(text.contains("  - **2**"));
    assert!(text.contains("1 more posts not shown"));
  }
}
