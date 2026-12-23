//! One course's basics: its content tree, grades, calendar, announcements and members, and the
//! list of every course you were enrolled in.
use serde_json::{Value, json};

use super::{
  DAY_MS, PAGE_SIZE, announcement_attachment_ref, course_id, list, need, page, topic_read_ref,
  with_refs,
};
use crate::{
  bail, client,
  content_tree::{
    FoundModule, classify_topic, find_module_by_id, get_toc, is_readable, walk_module,
  },
  error::Result,
  js::{self, Json, Obj, iso, now_ms, to_json},
  marshal::{
    announcement_text, format_date, marshal_announcement, marshal_calendar_event,
    marshal_enrollments, marshal_grade, marshal_topic, remove_empty, rich,
  },
  obj,
};

/// A topic as the content tools show it: what it is, and when it last changed.
fn topic_summary(course: i64, t: &Value) -> Value {
  let kind: &str = classify_topic(t);
  remove_empty(obj! {
    "id": t.at("TopicId"),
    "title": t.at("Title"),
    "kind": kind,
    "url": t.at("Url"),
    "lastModified": format_date(t.str("LastModifiedDate")),
    "assignmentId": (kind == "assignment").then(|| t.at("ToolItemId")),
    "read": is_readable(kind).then(|| topic_read_ref(course, t)),
  })
}

fn module_tree(course: i64, m: &Value) -> Value {
  let topics: Vec<Value> = m
    .list("Topics")
    .iter()
    .map(|t| topic_summary(course, t))
    .collect();
  let modules: Vec<Value> = m
    .list("Modules")
    .iter()
    .map(|c| module_tree(course, c))
    .collect();
  remove_empty(obj! {
    "id": m.at("ModuleId"),
    "title": m.at("Title"),
    "description": rich(m.at("Description")),
    "topics": topics,
    "modules": modules,
  })
}

pub async fn course_content(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let toc = get_toc(course).await?;
  let tree: Vec<Value> = toc.iter().map(|m| module_tree(course, m)).collect();
  Ok(to_json(tree))
}

pub async fn course_topic(args: &Obj) -> Result<String> {
  let topic: Value = client::content_topic(course_id(args)?, need(args, "topicId")).await?;
  Ok(to_json(marshal_topic(&topic)))
}

pub async fn course_modules(args: &Obj) -> Result<String> {
  let toc = get_toc(course_id(args)?).await?;
  let rows: Vec<Value> = toc
    .iter()
    .map(|m| {
      let inner: Vec<Value> = m
        .list("Modules")
        .iter()
        .map(|c| json!({ "id": c.at("ModuleId"), "title": c.at("Title") }))
        .collect();
      remove_empty(obj! {
        "id": m.at("ModuleId"),
        "title": m.at("Title"),
        "description": rich(m.at("Description")),
        "subModules": inner,
        "topicCount": walk_module(m, &[]).len(),
      })
    })
    .collect();
  Ok(to_json(rows))
}

pub async fn course_module(args: &Obj) -> Result<String> {
  let (course, id): (i64, i64) = (course_id(args)?, need(args, "moduleId"));
  let Some(FoundModule { module, parents }) = find_module_by_id(&get_toc(course).await?, id) else {
    bail!("Module {id} is not in course {course}'s content. get_course_content lists the modules.");
  };
  let mut path: Vec<String> = parents;
  path.push(module.str("Title").into());
  let mut out: Obj = obj! { "path": path.join(" > ") };
  if let Value::Object(tree) = module_tree(course, &module) {
    out.extend(tree);
  }
  Ok(to_json(out))
}

pub async fn my_grades(args: &Obj) -> Result<String> {
  let grades: Vec<Value> = list(client::my_grade_values(course_id(args)?)).await?;
  Ok(to_json(
    grades.iter().map(marshal_grade).collect::<Vec<Value>>(),
  ))
}

pub async fn upcoming_due_dates(args: &Obj) -> Result<String> {
  let now: i64 = now_ms();
  let start: String = iso(now - args.int("daysBack").unwrap_or(7) * DAY_MS);
  let end: String = iso(now + args.int("daysAhead").unwrap_or(30) * DAY_MS);
  let events: Vec<Value> = client::my_calendar_events(course_id(args)?, &start, &end).await?;
  Ok(to_json(
    events
      .iter()
      .map(marshal_calendar_event)
      .collect::<Vec<Value>>(),
  ))
}

pub async fn announcements(args: &Obj) -> Result<String> {
  let course: i64 = course_id(args)?;
  let news: Vec<Value> = list(client::news(course)).await?;
  let since: Option<i64> = match args.text("since") {
    Some(since) => Some(super::across::parse_since(Some(since), now_ms())?),
    None => None,
  };
  let query: String = args.str("query").to_lowercase();
  let words: Vec<&str> = query
    .split(js::is_space)
    .filter(|w| !w.is_empty())
    .collect();
  let rows: Vec<Value> = news
    .iter()
    .filter(|n| {
      let start: &str = n.text("StartDate").unwrap_or(n.str("CreatedDate"));
      since.is_none_or(|from| js::parse_date(start).is_some_and(|at| at >= from))
    })
    .filter(|n| {
      let text: String = announcement_text(n).to_lowercase();
      words.iter().all(|w| text.contains(w))
    })
    .map(|n| {
      let mut a: Value = marshal_announcement(n);
      if a.some("attachments").is_some() {
        a["attachments"] = with_refs(a.list("attachments"), |file| {
          announcement_attachment_ref(course, a.at("id"), file)
        })
        .into();
      }
      a
    })
    .collect();
  Ok(to_json(rows))
}

pub async fn classlist(args: &Obj) -> Result<String> {
  let rows: Vec<Value> = client::classlist(course_id(args)?).await?;
  let role: Option<i64> = args.int("roleId");
  let members: Vec<Obj> = rows
    .iter()
    .filter(|r| role.is_none() || r.int("RoleId") == role)
    .map(|r| {
      obj! {
        "id" ?: r.get("Identifier"), "name" ?: r.get("DisplayName"), "roleId" ?: r.get("RoleId"),
        "role" ?: r.get("ClasslistRoleDisplayName"), "email" ?: r.get("Email"),
      }
    })
    .collect();
  let (items, meta) = page(members, args, PAGE_SIZE, None);
  Ok(to_json(obj! { "items": items, ..meta }))
}

pub async fn my_courses() -> Result<String> {
  Ok(to_json(marshal_enrollments(
    &client::my_enrollments().await?,
  )))
}
