//! Brightspace's raw JSON turned into the short, readable JSON the model gets.
use jiff::{Timestamp, Zoned, tz::TimeZone};
use serde_json::Value;

use crate::{
  config,
  js::{Json, Obj, number, parse_date, show, trim},
  obj, re,
};

/// HTML as plain text, or "".
pub fn strip_html(html: &str) -> String {
  let text = re!(r"<[^>]*>").replace_all(html, "");
  let text: String = text
    .replace("&nbsp;", " ")
    .replace("&amp;", "&")
    .replace("&lt;", "<")
    .replace("&gt;", ">")
    .replace("&quot;", "\"")
    .replace("&#39;", "'")
    .replace("\r\n", "\n");
  trim(&re!(r"\n{3,}").replace_all(&text, "\n\n")).into()
}

/// A `{ Text, Html }` field as plain text: the Text copy if there is one, else the HTML.
pub fn rich_text(value: &Value) -> String {
  strip_html(
    value
      .text("Text")
      .or_else(|| value.text("Html"))
      .unwrap_or_default(),
  )
}

/// The same, or None when there is no text.
pub fn rich(value: &Value) -> Option<String> {
  Some(rich_text(value)).filter(|t| !t.is_empty())
}

fn zone() -> TimeZone {
  config::display_time_zone()
    .and_then(|name| TimeZone::get(&name).ok())
    .unwrap_or_else(TimeZone::system)
}

/// The zone's short name as JavaScript prints it for en-US: the letters Americans use for their
/// own zones, and an offset such as "GMT+5:30" for everyone else.
fn zone_label(at: &Zoned) -> String {
  let name: &str = at.time_zone().iana_name().unwrap_or_default();
  let letters: String = at.strftime("%Z").to_string();
  let offset: i32 = at.offset().seconds();
  if [
    "UTC",
    "Etc/UTC",
    "GMT",
    "Etc/GMT",
    "Etc/UCT",
    "UCT",
    "Zulu",
    "Etc/Zulu",
    "Universal",
    "Etc/Universal",
  ]
  .contains(&name)
    || letters == "UTC"
  {
    return "UTC".into();
  }
  let american: bool = [
    "America/",
    "US/",
    "Canada/",
    "Mexico/",
    "Atlantic/Bermuda",
    "Pacific/Honolulu",
    "EST",
    "MST",
    "CST",
    "PST",
    "HST",
  ]
  .iter()
  .any(|start| name.starts_with(start))
    && !["America/Havana", "America/Miquelon"].contains(&name);
  if american {
    if name == "America/Adak" || name == "US/Aleutian" {
      return if letters == "HST" { "HAST" } else { "HADT" }.into();
    }
    if [
      "AST", "ADT", "EST", "EDT", "CST", "CDT", "MST", "MDT", "PST", "PDT", "AKST", "AKDT", "HST",
    ]
    .contains(&letters.as_str())
    {
      return letters;
    }
  }
  if offset == 0 {
    return "GMT".into();
  }
  let sign: char = if offset < 0 { '-' } else { '+' };
  let minutes: i32 = offset.abs() / 60;
  match minutes % 60 {
    0 => format!("GMT{sign}{}", minutes / 60),
    rest => format!("GMT{sign}{}:{rest:02}", minutes / 60),
  }
}

fn zoned(iso: &str) -> Option<Zoned> {
  let at: Timestamp = Timestamp::from_millisecond(parse_date(iso)?).ok()?;
  Some(at.to_zoned(zone()))
}

/// A readable date with its zone, e.g. "Mon, Nov 24, 2025, 5:00 PM GMT", in D2L_TIMEZONE if
/// set. The zone is always printed: on a server the machine's own is often not the student's.
pub fn format_date(iso: &str) -> Option<String> {
  let at: Zoned = zoned(iso)?;
  Some(format!(
    "{} {}",
    at.strftime("%a, %b %-d, %Y, %-I:%M %p"),
    zone_label(&at)
  ))
}

/// "today", "in 3 days", "2 days ago"… by calendar day in the display zone, so something due at
/// 23:59 tonight is "today" whatever the time now. Beyond a week, the full date.
pub fn format_relative_date(iso: &str) -> Option<String> {
  let day = |at: &Zoned| {
    at.date()
      .duration_since(jiff::civil::date(1970, 1, 1))
      .as_hours()
      / 24
  };
  let days: i64 = day(&zoned(iso)?) - day(&Timestamp::now().to_zoned(zone()));
  match days {
    0 => Some("today".into()),
    1 => Some("tomorrow".into()),
    -1 => Some("yesterday".into()),
    2..=7 => Some(format!("in {days} days")),
    -7..=-2 => Some(format!("{} days ago", -days)),
    _ => format_date(iso),
  }
}

/// `value.toFixed(1)` of bytes over a unit; whole-number maths, so halves always round up.
fn tenths(bytes: u64, unit: u64) -> String {
  let tenths: u64 = (bytes * 20 + unit) / (unit * 2);
  format!("{}.{}", tenths / 10, tenths % 10)
}

pub fn kilobytes(bytes: usize) -> String {
  tenths(bytes as u64, 1024)
}

pub fn format_file_size(bytes: u64) -> String {
  match bytes {
    0..1024 => format!("{bytes} B"),
    1024..1_048_576 => format!("{} KB", tenths(bytes, 1024)),
    _ => format!("{} MB", tenths(bytes, 1_048_576)),
  }
}

/// Without nulls, empty strings and empty lists.
pub fn remove_empty(mut fields: Obj) -> Value {
  fields.retain(|_, v| match v {
    Value::Null => false,
    Value::String(s) => !s.is_empty(),
    Value::Array(items) => !items.is_empty(),
    _ => true,
  });
  fields.into()
}

/// The files Brightspace lists on something, or None when there are none.
pub fn marshal_files(files: &[Value]) -> Option<Vec<Value>> {
  (!files.is_empty()).then(|| {
    files
      .iter()
      .map(|f| {
        remove_empty(obj! {
          "fileId": f.at("FileId"),
          "name": f.at("FileName"),
          "size": format_file_size(f.at("Size").as_u64().unwrap_or(0)),
        })
      })
      .collect()
  })
}

pub fn marshal_grade(g: &Value) -> Value {
  let score: Option<String> = match (g.some("PointsNumerator"), g.some("PointsDenominator")) {
    (Some(n), Some(d)) => Some(format!("{}/{}", show(n), show(d))),
    _ => None,
  };
  remove_empty(obj! {
    "name": g.at("GradeObjectName"),
    "score": score,
    "percentage": trim(g.str("DisplayedGrade")),
    "feedback": trim(g.at("Comments").str("Text")),
    "lastModified": format_date(g.str("LastModified")),
  })
}

/// An announcement's title and body as one plain text, for searching it.
pub fn announcement_text(a: &Value) -> String {
  format!("{}\n{}", a.str("Title"), rich_text(a.at("Body")))
}

pub fn marshal_announcement(a: &Value) -> Value {
  remove_empty(obj! {
    "id": a.at("Id"),
    "title": a.at("Title"),
    "body": rich_text(a.at("Body")),
    "date": format_date(a.str("CreatedDate")),
    "attachments": marshal_files(a.list("Attachments")),
  })
}

pub fn marshal_calendar_event(e: &Value) -> Value {
  let entity: &Value = e.at("AssociatedEntity");
  let kind: Option<&str> = entity.text("AssociatedEntityType").map(|t| {
    if t.contains("Dropbox") {
      "assignment"
    } else if t.contains("Quiz") {
      "quiz"
    } else if t.contains("Discussion") {
      "discussion"
    } else {
      t.rsplit('.').next().unwrap_or_default()
    }
  });
  remove_empty(obj! {
    "title": e.at("Title"),
    "dueDate": format_date(e.str("StartDateTime")),
    "dueDateRelative": format_relative_date(e.str("StartDateTime")),
    "course": e.at("OrgUnitName"),
    "type": kind,
    "assignmentId": entity.int("AssociatedEntityId").filter(|id| *id != 0),
    "viewUrl": e.at("CalendarEventViewUrl"),
    "submitUrl": entity.at("Link"),
  })
}

/// The course offerings among a person's enrollments.
pub fn marshal_enrollments(items: &[Value]) -> Vec<Value> {
  items
    .iter()
    .filter(|e| e.at("OrgUnit").at("Type").str("Code") == "Course Offering")
    .map(|e| {
      let (unit, access): (&Value, &Value) = (e.at("OrgUnit"), e.at("Access"));
      remove_empty(obj! {
        "id": unit.at("Id"),
        "name": unit.at("Name"),
        "code": unit.at("Code"),
        "type": unit.at("Type").at("Name"),
        "homeUrl": unit.at("HomeUrl"),
        "isActive": access.at("IsActive"),
        "canAccess": access.at("CanAccess"),
        "lastAccessed": format_date(access.str("LastAccessed")),
        "startDate": format_date(access.str("StartDate")),
        "endDate": format_date(access.str("EndDate")),
      })
    })
    .collect()
}

pub fn marshal_rubric(r: &Value) -> Value {
  let groups: &[Value] = r.list("CriteriaGroups");
  let mut criteria: Vec<Value> = Vec::new();
  for group in groups {
    for c in group.list("Criteria") {
      let name: String = match group.text("Name") {
        Some(name) if groups.len() > 1 => format!("{name}: {}", show(c.at("Name"))),
        _ => show(c.at("Name")),
      };
      let levels: Vec<Value> = group
        .list("Levels")
        .iter()
        .enumerate()
        .map(|(i, l)| {
          let cell: &Value = c.list("Cells").get(i).unwrap_or(&Value::Null);
          remove_empty(obj! {
            "level": l.at("Name"),
            "points": cell.some("Points").or(l.some("Points")),
            "description": rich(cell.at("Description")),
          })
        })
        .collect();
      criteria.push(obj! { "name": name, "levels": levels }.into());
    }
  }
  let overall: Vec<Value> = r
    .list("OverallLevels")
    .iter()
    .map(|l| {
      remove_empty(obj! {
        "level": l.at("Name"),
        "from": l.at("RangeStart"),
        "description": rich(l.at("Description")),
      })
    })
    .collect();
  // `criteria` is always present, even with no rows: readers of the Markdown loop over it.
  let mut out: Obj = obj! { "name": r.at("Name"), "description": rich(r.at("Description")) };
  out.insert("criteria".into(), criteria.into());
  out.insert("overallLevels".into(), overall.into());
  remove_empty(out)
}

/// A rubric as Markdown: one heading per criterion, one line per level.
pub fn rubric_to_markdown(r: &Value) -> String {
  let mut lines: Vec<String> = vec![format!("### Rubric: {}", show(r.at("name")))];
  lines.extend(r.text("description").map(str::to_owned));
  let described = |l: &Value| {
    l.text("description")
      .map_or(String::new(), |d| format!(": {d}"))
  };
  for c in r.list("criteria") {
    lines.push(String::new());
    lines.push(format!("**{}**", show(c.at("name"))));
    for l in c.list("levels") {
      let points: String = l
        .some("points")
        .map_or(String::new(), |p| format!(" ({} pts)", show(p)));
      lines.push(format!("- {}{points}{}", show(l.at("level")), described(l)));
    }
  }
  let overall: &[Value] = r.list("overallLevels");
  if !overall.is_empty() {
    lines.push(String::new());
    lines.push("**Overall levels**".into());
    for l in overall {
      let from: String = l
        .some("from")
        .map_or(String::new(), |f| format!(" (from {})", show(f)));
      lines.push(format!("- {}{from}{}", show(l.at("level")), described(l)));
    }
  }
  lines.join("\n")
}

pub fn marshal_assignment(a: &Value) -> Value {
  let custom: &[Value] = a.list("CustomAllowableFileTypes");
  let file_types: Option<String> = match a.int("AllowableFileType") {
    Some(0) => Some("any".into()),
    Some(5) if !custom.is_empty() => {
      Some(custom.iter().map(show).collect::<Vec<String>>().join(", "))
    }
    _ => None,
  };
  let links: Vec<Value> = a
    .list("LinkAttachments")
    .iter()
    .map(|l| obj! { "name": l.at("LinkName"), "url": l.at("Href") }.into())
    .collect();
  let assessment: &Value = a.at("Assessment");
  let points: Value = assessment
    .some("ScoreDenominator")
    .cloned()
    .unwrap_or_else(|| number(0.0));
  let rubrics: Vec<Value> = assessment
    .list("Rubrics")
    .iter()
    .map(marshal_rubric)
    .collect();
  remove_empty(obj! {
    "id": a.at("Id"),
    "name": a.at("Name"),
    "dueDate": format_date(a.str("DueDate")),
    "dueDateRelative": format_relative_date(a.str("DueDate")),
    "points": points,
    "instructions": rich(a.at("CustomInstructions")),
    "attachments": marshal_files(a.list("Attachments")),
    "links": links,
    "allowedFileTypes": file_types,
    "availableFrom": format_date(a.str("StartDate")),
    "availableUntil": format_date(a.str("EndDate")),
    "gradeItemId": a.at("GradeItemId"),
    "groupAssignment": (a.int("DropboxType") == Some(1)).then_some(true),
    "rubrics": rubrics,
  })
}

pub fn marshal_submission(s: &Value) -> Value {
  // Newest first; don't rely on the API's order.
  let mut attempts: Vec<&Value> = s.list("Submissions").iter().collect();
  attempts.sort_by_key(|a| std::cmp::Reverse(parse_date(a.str("SubmissionDate"))));
  let latest: &Value = attempts.first().copied().unwrap_or(&Value::Null);
  let earlier: Vec<Value> = attempts
    .iter()
    .skip(1)
    .map(|a| {
      remove_empty(obj! {
        "submissionId": a.at("Id"),
        "submissionDate": format_date(a.str("SubmissionDate")),
        "files": marshal_files(a.list("Files")),
        "comment": trim(a.at("Comment").str("Text")),
      })
    })
    .collect();
  let (entity, feedback): (&Value, &Value) = (s.at("Entity"), s.at("Feedback"));
  remove_empty(obj! {
    "submitted": s.int("Status") == Some(1) || !attempts.is_empty(),
    "submittedBy": entity.at("DisplayName"),
    "entityType": entity.str("EntityType").to_lowercase(),
    "entityId": entity.at("EntityId"),
    "submissionId": latest.at("Id"),
    "submissionDate": format_date(latest.str("SubmissionDate")),
    "submissionDateRelative": format_relative_date(latest.str("SubmissionDate")),
    "files": marshal_files(latest.list("Files")),
    "comment": trim(latest.at("Comment").str("Text")),
    "grade": feedback.at("Score"),
    "feedback": rich(feedback.at("Feedback")),
    "feedbackFiles": marshal_files(feedback.list("Files")),
    "earlierAttempts": earlier,
  })
}

pub fn marshal_topic(t: &Value) -> Value {
  remove_empty(obj! {
    "id": t.at("TopicId"),
    "title": t.at("Title"),
    "description": rich(t.at("Description")),
    "url": t.at("Url"),
    "type": t.at("TypeIdentifier"),
  })
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use crate::js::parse_json;

  use super::*;

  #[test]
  fn sizes_match_the_typescript_ones() {
    assert_eq!(format_file_size(1023), "1023 B");
    assert_eq!(format_file_size(1280), "1.3 KB");
    assert_eq!(format_file_size(1_048_575), "1024.0 KB");
    assert_eq!(format_file_size(5 * 1_048_576), "5.0 MB");
  }

  #[test]
  fn strips_html() {
    assert_eq!(
      strip_html("<p>a&nbsp;&amp;lt; b</p>\r\n\r\n\r\n\r\nc "),
      "a < b\n\nc"
    );
  }

  fn fixture(text: &str) -> Value {
    parse_json(text).unwrap()
  }

  #[test]
  fn empty_fields_are_left_out_but_zero_and_false_stay() {
    let fields: Obj =
      obj! { "a": 0, "b": false, "c": "", "d": Value::Null, "e": Vec::<Value>::new(), "f": "x" };
    assert_eq!(
      remove_empty(fields),
      json!({ "a": 0, "b": false, "f": "x" })
    );
  }

  #[test]
  fn trims_grades() {
    let raw: Value = fixture(include_str!("../tests/fixtures/grades.json"));
    let grades: Vec<Value> = raw.as_array().unwrap().iter().map(marshal_grade).collect();
    assert_eq!(grades[0].str("name"), "Weekly Report");
    assert_eq!(grades[0].str("score"), "10/10");
    assert_eq!(grades[0].str("percentage"), "100 %");
    assert!(grades[0].at("feedback").is_null());
    assert_eq!(grades[1].str("feedback"), "Good work!");
    assert!(grades[2].at("score").is_null());
  }

  #[test]
  fn trims_announcements() {
    let raw: Value = fixture(include_str!("../tests/fixtures/announcements.json"));
    let first: Value = marshal_announcement(&raw[0]);
    assert_eq!(first.int("id"), Some(118_403));
    assert!(first.str("body").contains("Technology Report") && !first.str("body").contains('<'));
    assert_eq!(
      marshal_announcement(&raw[1]).at("attachments"),
      &json!([{ "fileId": 55501, "name": "syllabus.pdf", "size": "100.0 KB" }])
    );
  }

  #[test]
  fn trims_calendar_events() {
    let raw: Value = fixture(include_str!("../tests/fixtures/calendar.json"));
    let events: &Vec<Value> = raw.as_array().or(raw.at("Objects").as_array()).unwrap();
    let first: Value = marshal_calendar_event(&events[0]);
    assert_eq!(first.str("type"), "assignment");
    assert_eq!(first.int("assignmentId"), Some(37_826));
    let second: Value = marshal_calendar_event(&events[1]);
    assert_eq!(second.str("type"), "quiz");
    assert!(second.str("submitUrl").contains("quiz_summary"));
  }

  #[test]
  fn keeps_only_courses() {
    let raw: Value = fixture(include_str!("../tests/fixtures/enrollments.json"));
    let items: &Vec<Value> = raw.as_array().or(raw.at("Items").as_array()).unwrap();
    let courses: Vec<Value> = marshal_enrollments(items);
    assert_eq!(courses.len(), 1);
    assert_eq!(courses[0].int("id"), Some(68_929));
    assert_eq!(courses[0].str("code"), "CS4444_SEM1_2025_6");
  }

  #[test]
  fn trims_assignments() {
    let raw: Value = fixture(include_str!("../tests/fixtures/assignments.json"));
    let first: Value = marshal_assignment(&raw[0]);
    assert_eq!(first.int("points"), Some(10));
    assert_eq!(first.str("allowedFileTypes"), ".docx");
    assert_eq!(
      first.str("instructions"),
      "Submit your weekly report in .docx format."
    );
    let second: Value = marshal_assignment(&raw[1]);
    assert_eq!(second.at("attachments")[0].int("fileId"), Some(55_502));
    assert_eq!(second.at("links")[0].str("name"), "Citation Guide");
    assert_eq!(second.str("allowedFileTypes"), "any");
  }

  #[test]
  fn shows_the_newest_attempt_first() {
    let raw: Value = fixture(include_str!("../tests/fixtures/submissions.json"));
    let s: Value = marshal_submission(&raw[0]);
    assert_eq!(s.int("submissionId"), Some(766_506));
    assert_eq!(s.int("grade"), Some(45));
    assert_eq!(s.str("feedback"), "Excellent work on the analysis!");
    assert_eq!(
      s.at("files"),
      &json!([{ "fileId": 3_605_044, "name": "TechnologyAnalysis.pdf", "size": "1.9 MB" }])
    );
    assert_eq!(
      s.at("earlierAttempts")[0].int("submissionId"),
      Some(766_400)
    );
    assert_eq!(s.at("feedbackFiles")[0].int("fileId"), Some(3_605_100));
    assert_eq!(s.int("entityId"), Some(45_760));
  }
}
