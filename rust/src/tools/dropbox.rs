//! Assignments: listing them, one in full, your submissions, and handing files in.
use serde_json::{Value, json};

use super::{
  DAY_MS, GivenFile, Tolerant, assignment_attachment_ref, course_id, drive_ref, list,
  load_given_file, need, non_zero, tolerant_if, with_refs,
};
use crate::{
  client,
  drive_url::is_drive_url,
  error::Result,
  extract::extension,
  js::{self, Json, Obj, to_json},
  marshal::{kilobytes, marshal_assignment, marshal_rubric, marshal_submission},
  obj,
};

/// An assignment's grade item and its category, when both can be read.
pub fn grade_item<'a>(
  folder: &Value,
  objects: &'a Tolerant<Vec<Value>>,
  categories: &'a Tolerant<Vec<Value>>,
) -> (Option<&'a Value>, Option<&'a Value>) {
  let find = |list: &'a Tolerant<Vec<Value>>, id: &Value| {
    list.value.iter().flatten().find(|x| x.at("Id") == id)
  };
  let item: Option<&Value> = find(objects, folder.at("GradeItemId"));
  let category: Option<&Value> = item.and_then(|g| find(categories, g.at("CategoryId")));
  (item, category)
}

pub async fn assignment_details(course: i64, id: i64) -> Result<Obj> {
  let folder: Value = client::dropbox_folder(course, id).await?;
  let mut a: Value = marshal_assignment(&folder);
  let own_rubrics: bool = a.some("rubrics").is_some();
  let graded: bool = folder.int("GradeItemId").is_some_and(|id| id != 0);
  let (rubrics, objects, categories) = tokio::try_join!(
    tolerant_if(!own_rubrics, list(client::rubrics(course, "Dropbox", id))),
    tolerant_if(graded, list(client::grade_objects(course))),
    tolerant_if(graded, list(client::grade_categories(course))),
  )?;
  let (item, category) = grade_item(&folder, &objects, &categories);
  let grade: Option<Value> = item.map(|g| {
    let category: Option<Value> =
      category.map(|c| json!({ "name": c.at("Name"), "weight": non_zero(c.at("Weight")) }));
    json!({
      "name": g.at("Name"), "maxPoints": g.at("MaxPoints"), "weight": non_zero(g.at("Weight")),
      "category": category,
    })
  });
  let found: Vec<Value> = rubrics.value.iter().flatten().map(marshal_rubric).collect();
  let none: bool = !own_rubrics && found.is_empty();
  let why: String = rubrics.error.map_or(String::new(), |e| format!(" ({e})"));
  let attachments: Option<Vec<Value>> = a.some("attachments").map(|_| {
    with_refs(a.list("attachments"), |file| {
      assignment_attachment_ref(course, id, file)
    })
  });
  let links: Option<Vec<Value>> = a.some("links").map(|_| {
    a.list("links")
      .iter()
      .map(|l| {
        let mut link: Value = l.clone();
        if is_drive_url(l.str("url")) {
          link["read"] = drive_ref(l.str("url"));
        }
        link
      })
      .collect()
  });
  let fields: Obj = a.as_object_mut().map(std::mem::take).unwrap_or_default();
  Ok(obj! {
    ..fields,
    "rubrics" ?: (!found.is_empty()).then_some(found),
    "rubricNote" ?: none.then(|| format!("No rubric found{why}.")),
    "gradeItem" ?: grade,
    "attachments" ?: attachments,
    "links" ?: links,
  })
}

pub async fn submission_details(course: i64, id: i64) -> Result<Vec<Value>> {
  let submissions: Vec<Value> = list(client::dropbox_submissions(course, id)).await?;
  let refs = |attempt: &Value| -> Option<Vec<Value>> {
    let submission: &Value = attempt.at("submissionId");
    attempt.some("files").map(|_| {
      if submission.is_null() {
        return attempt.list("files").to_vec();
      }
      with_refs(attempt.list("files"), |file| {
        json!({
          "source": "submission_file", "orgUnitId": course, "assignmentId": id,
          "submissionId": submission, "fileId": file,
        })
      })
    })
  };
  Ok(
    submissions
      .iter()
      .map(|raw| {
        let mut s: Value = marshal_submission(raw);
        let group: Obj = if s.str("entityType") == "group" {
          obj! { "entityType": "group", "entityId" ?: s.some("entityId") }
        } else {
          Obj::new()
        };
        if let Some(files) = refs(&s) {
          s["files"] = files.into();
        }
        if s.some("feedbackFiles").is_some() {
          s["feedbackFiles"] = with_refs(s.list("feedbackFiles"), |file| {
            obj! {
              "source": "feedback_file", "orgUnitId": course, "assignmentId": id, "fileId": file,
              ..group.clone()
            }
            .into()
          })
          .into();
        }
        if let Some(Value::Array(earlier)) = s.get_mut("earlierAttempts") {
          for attempt in earlier {
            if let Some(files) = refs(attempt) {
              attempt["files"] = files.into();
            }
          }
        }
        s
      })
      .collect(),
  )
}

pub async fn assignments(args: &Obj) -> Result<String> {
  let now: i64 = js::now_ms();
  let folders: Vec<Value> = list(client::dropbox_folders(course_id(args)?)).await?;
  let within: Option<i64> = args.int("dueWithinDays").map(|days| now + days * DAY_MS);
  let rows: Vec<Value> = folders
    .iter()
    .filter(|a| {
      let due: Option<i64> = js::parse_date(a.str("DueDate"));
      let status: bool = match args.str("status") {
        "upcoming" => due.is_none_or(|d| d >= now),
        "past" => due.is_some_and(|d| d < now),
        _ => true,
      };
      status && within.is_none_or(|end| due.is_some_and(|d| d >= now && d <= end))
    })
    .map(marshal_assignment)
    .collect();
  Ok(to_json(rows))
}

pub fn mime_by_extension(ext: &str) -> Option<&'static str> {
  Some(match ext {
    ".pdf" => "application/pdf",
    ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ".doc" => "application/msword",
    ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ".xls" => "application/vnd.ms-excel",
    ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ".ppt" => "application/vnd.ms-powerpoint",
    ".zip" => "application/zip",
    ".txt" => "text/plain",
    ".html" => "text/html",
    ".jpg" | ".jpeg" => "image/jpeg",
    ".png" => "image/png",
    ".gif" => "image/gif",
    _ => return None,
  })
}

/// Hands files in as the user: the one tool that changes anything on the school's site.
pub async fn submit(args: &Obj, allow_local: bool) -> Result<String> {
  let (course, id): (i64, i64) = (course_id(args)?, need(args, "assignmentId"));
  let files: Vec<client::SubmitFile> = args
    .list("files")
    .iter()
    .map(|file| {
      let GivenFile { filename, data } = load_given_file(file, allow_local)?;
      let ext: String = extension(&filename).to_lowercase();
      Ok(client::SubmitFile {
        content_type: mime_by_extension(&ext)
          .unwrap_or("application/octet-stream")
          .into(),
        filename,
        data,
      })
    })
    .collect::<Result<_>>()?;
  client::submit_to_dropbox(course, id, &files, args.str("comment")).await?;
  let names: Vec<String> = files
    .iter()
    .map(|f| format!("- {} ({} KB)", f.filename, kilobytes(f.data.len())))
    .collect();
  Ok(format!(
    "Submitted {} file(s) to assignment {id}:\n{}\nCheck it with get_assignment_submissions.",
    files.len(),
    names.join("\n")
  ))
}
