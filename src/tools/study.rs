//! Finding what belongs together, so an agent can decide what to read: everything in a unit,
//! and what in the course points at an assignment. These tools list; they don't read files.
//! The two whole documents built here (an assignment's bundle, a unit's materials) are for the
//! d2l:// resources.
use regex::Regex;
use serde_json::Value;

use super::{
  Tolerant, announcement_attachment_ref, assignment_attachment_ref, course_id,
  coursework::tidy_document, drive_ref, dropbox::grade_item, list, need, non_zero, or_null, read,
  tolerant, tolerant_if, topic_read_ref,
};
use crate::{
  bail, client,
  content_tree::{
    FlatTopic, FoundModule, all_modules, classify_topic, find_module_by_id, find_modules_by_title,
    get_toc, is_readable, map_limit, walk_module, walk_toc,
  },
  drive_url::is_drive_url,
  error::Result,
  extract::parts_label,
  js::{self, Json, Obj, show, trim},
  marshal::{
    announcement_text, format_date, format_file_size, format_relative_date, marshal_assignment,
    marshal_rubric, marshal_submission, remove_empty, rich, rich_text, rubric_to_markdown,
  },
  obj, re,
};

/// Files fetched at once. Low on purpose: the Pi, and the school's servers.
const CONCURRENCY: usize = 2;

/// Says "this text is about that assignment". `source` is the pattern as answers show it.
pub struct Pattern {
  source: String,
  regex: Regex,
}

fn pattern(source: String) -> Option<Pattern> {
  // JavaScript's \b knows only ASCII letters.
  let regex: Regex = Regex::new(&format!(
    "(?i){}",
    source.replace(r"\b", r"(?-u:\b)").replace(r"\d", "[0-9]")
  ))
  .ok()?;
  Some(Pattern { source, regex })
}

/// Its full name, and short forms such as "HW 3" for "Homework 3" or "Lab #2" for "Lab 2 -
/// Circuits".
fn mention_patterns(name: &str) -> Vec<Pattern> {
  const GROUPS: [&[&str]; 14] = [
    &["assignment", "assign", "asst", "asg"],
    &["homework", "hw"],
    &["lab", "laboratory"],
    &["project", "proj"],
    &["problem set", "pset", "ps"],
    &["quiz"],
    &["essay"],
    &["report"],
    &["exercise", "ex"],
    &["tutorial", "tut"],
    &["milestone", "ms"],
    &["deliverable"],
    &["worksheet"],
    &["case study"],
  ];
  let mut patterns: Vec<Pattern> = Vec::new();
  let lower: String = name.to_lowercase();
  let plain = re!(r"[^a-z0-9]+").replace_all(&lower, " ");
  let full: &str = trim(&plain);
  if full.len() >= 4 {
    let words: Vec<&str> = full.split(' ').collect();
    patterns.extend(pattern(format!(r"\b{}\b", words.join("[^a-z0-9]+"))));
  }
  for group in GROUPS {
    for word in group {
      let numbered = Regex::new(&format!(r"(?-u:\b){word}\s*#?\s*([0-9]+[a-z]?)(?-u:\b)"));
      let number: Option<String> = numbered
        .ok()
        .and_then(|re| re.captures(&lower).map(|m| m[1].to_owned()));
      if let Some(number) = number {
        let words: String = group.join("|");
        patterns.extend(pattern(format!(r"\b(?:{words})\s*#?\s*0*{number}\b")));
        return patterns;
      }
    }
  }
  patterns
}

fn mentions(text: &str, patterns: &[Pattern]) -> bool {
  patterns.iter().any(|p| p.regex.is_match(text))
}

/// True when a content topic is the course's link to this assignment.
fn links_to_assignment(t: &Value, id: i64) -> bool {
  if classify_topic(t) != "assignment" {
    return false;
  }
  if t.int("ToolItemId") == Some(id) {
    return true;
  }
  let pattern: String = format!(r"(?:[?&](?:db|folderId|id)=|/folders?/){id}(?:[^0-9]|$)");
  Regex::new(&pattern).is_ok_and(|re| re.is_match(t.str("Url")))
}

/// Course content about an assignment, in three groups that don't overlap.
struct Related {
  /// The course's link(s) to the assignment itself.
  linked: Vec<FlatTopic>,
  /// Items whose title names it.
  named: Vec<FlatTopic>,
  /// Other items in the same module as a link (often notes or templates for it).
  nearby: Vec<FlatTopic>,
}

fn related_topics(all: Vec<FlatTopic>, id: i64, patterns: &[Pattern]) -> Related {
  let (linked, rest): (Vec<FlatTopic>, Vec<FlatTopic>) = all
    .into_iter()
    .partition(|f| links_to_assignment(&f.topic, id));
  let (named, rest): (Vec<FlatTopic>, Vec<FlatTopic>) = rest
    .into_iter()
    .partition(|f| mentions(f.title(), patterns));
  let nearby: Vec<FlatTopic> = rest
    .into_iter()
    .filter(|f| linked.iter().any(|l| l.module_id == f.module_id))
    .collect();
  Related {
    linked,
    named,
    nearby,
  }
}

/// Posts that mention an assignment, across every discussion topic; or why that failed.
async fn discussion_mentions(
  course: i64,
  patterns: &[Pattern],
) -> Result<std::result::Result<Vec<String>, String>> {
  let forums: Tolerant<Vec<Value>> = tolerant(list(client::forums(course))).await?;
  let Some(forums) = forums.value else {
    let why: String = forums.error.unwrap_or_default();
    return Ok(Err(format!("Discussions: {why}")));
  };
  let mut topics: Vec<(Value, Value)> = Vec::new();
  for forum in forums {
    let id: i64 = forum.int("ForumId").unwrap_or(0);
    let found: Tolerant<Vec<Value>> = tolerant(list(client::forum_topics(course, id))).await?;
    for topic in found.value.into_iter().flatten() {
      topics.push((forum.clone(), topic));
    }
  }
  topics.truncate(40);
  let lists: Vec<Vec<String>> = map_limit(topics, 4, |_, (forum, topic)| async move {
    let (f, t): (i64, i64) = (
      forum.int("ForumId").unwrap_or(0),
      topic.int("TopicId").unwrap_or(0),
    );
    let posts: Tolerant<Vec<Value>> = tolerant(list(client::topic_posts(course, f, t))).await?;
    Ok(
      posts
        .value
        .iter()
        .flatten()
        .filter(|p| {
          let text: String = format!("{}\n{}", p.str("Subject"), rich_text(p.at("Message")));
          !p.is_true("IsDeleted") && mentions(&text, patterns)
        })
        .map(|p| {
          format!(
            "### {} > {}: {}\n{}, {}\n\n{}",
            show(forum.at("Name")),
            show(topic.at("Name")),
            p.text("Subject").unwrap_or("(no subject)"),
            p.some("PostingUserDisplayName")
              .map_or_else(|| "Someone".into(), show),
            or_null(format_date(p.str("DatePosted"))),
            rich_text(p.at("Message"))
          )
        })
        .collect(),
    )
  })
  .await?;
  Ok(Ok(lists.concat()))
}

fn not_readable(kind: &str) -> Option<&'static str> {
  Some(match kind {
    "link" => "a link to another site; its content is not in Brightspace",
    "video" => "a video; the API gives no transcript (captions may be on the video player)",
    "audio" => "an audio file; there is no transcript",
    "assignment" => "an assignment: use get_assignment_bundle",
    "quiz" => "a quiz: use get_quizzes for its details",
    "discussion" => "a discussion: use get_discussions and get_discussion_posts",
    "checklist" => "a checklist: use get_checklists",
    "survey" => "a survey",
    "external_tool" => {
      "an external tool (LTI): it runs on another service, so its content cannot be read here"
    }
    "other" => "an item this server cannot read",
    _ => return None,
  })
}

/// The modules a call names by id or title.
async fn resolve_units(course: i64, args: &Obj) -> Result<Vec<FoundModule>> {
  let toc = get_toc(course).await?;
  let mut units: Vec<FoundModule> = Vec::new();
  let several = args.list("moduleIds").iter().filter_map(Value::as_i64);
  for id in args.int("moduleId").into_iter().chain(several) {
    match find_module_by_id(&toc, id) {
      Some(found) => units.push(found),
      None => bail!(
        "Module {id} is not in course {course}'s content. get_course_content lists the modules."
      ),
    }
  }
  if let Some(title) = args.text("moduleTitle") {
    let matches: Vec<FoundModule> = find_modules_by_title(&toc, title);
    if matches.is_empty() {
      let top: Vec<String> = toc
        .iter()
        .map(|m| format!("\"{}\" ({})", show(m.at("Title")), show(m.at("ModuleId"))))
        .collect();
      bail!(
        "No module's title matches \"{title}\". Top-level modules: {}",
        top.join(", ")
      );
    }
    // Drop matches nested inside another match: walking the outer one covers them.
    let id = |f: &FoundModule| f.module.int("ModuleId").unwrap_or(0);
    let inside = |f: &FoundModule| {
      matches.iter().any(|o| {
        id(o) != id(f) && find_module_by_id(std::slice::from_ref(&o.module), id(f)).is_some()
      })
    };
    units.extend(matches.iter().filter(|m| !inside(m)).cloned());
  }
  if units.is_empty() {
    bail!("Pass moduleId, moduleIds or moduleTitle (get_course_content lists the modules).");
  }
  Ok(units)
}

fn wanted(f: &FlatTopic, args: &Obj) -> bool {
  let kinds: &[Value] = args.list("kinds");
  if !kinds.is_empty() && !kinds.iter().any(|k| k == f.kind) {
    return false;
  }
  let extensions: &[Value] = args.list("extensions");
  let path: String = f
    .topic
    .text("Url")
    .unwrap_or(f.title())
    .split('?')
    .next()
    .unwrap_or_default()
    .to_lowercase();
  extensions.is_empty()
    || extensions.iter().filter_map(Value::as_str).any(|e| {
      let e: String = e.to_lowercase();
      path.ends_with(&if e.starts_with('.') {
        e
      } else {
        format!(".{e}")
      })
    })
}

/// How many items of each kind, in the order they first appear.
fn count_kinds(topics: &[FlatTopic]) -> Obj {
  let mut counts: Obj = Obj::new();
  for f in topics {
    let n: i64 = counts.int(f.kind).unwrap_or(0) + 1;
    counts.insert(f.kind.into(), n.into());
  }
  counts
}

/// Each module in the units with its full path and description.
fn module_paths(units: &[FoundModule]) -> Vec<(Value, String, Option<String>)> {
  units
    .iter()
    .flat_map(|u| all_modules(std::slice::from_ref(&u.module), &u.parents))
    .map(|FoundModule { module, parents }| {
      let mut path: Vec<String> = parents;
      path.push(module.str("Title").into());
      (
        module.at("ModuleId").clone(),
        path.join(" > "),
        rich(module.at("Description")),
      )
    })
    .collect()
}

/// One content item as the listing tools show it, with a read ref when it has text.
fn item_summary(course: i64, f: &FlatTopic, why: Option<&str>) -> Value {
  let readable: bool = is_readable(f.kind);
  remove_empty(obj! {
    "title": f.title(),
    "kind": f.kind,
    "where": f.path.join(" > "),
    "topicId": f.topic.at("TopicId"),
    "lastModified": format_date(f.topic.str("LastModifiedDate")),
    "description": rich(f.topic.at("Description")),
    "why": why,
    "read": readable.then(|| topic_read_ref(course, &f.topic)),
    "url": (!readable).then(|| f.topic.at("Url")),
    "note": if readable { None } else { not_readable(f.kind) },
    "assignmentId": (f.kind == "assignment").then(|| f.topic.at("ToolItemId")),
  })
}

pub async fn list_unit_items(args: &Obj) -> Result<Obj> {
  let course: i64 = course_id(args)?;
  let units: Vec<FoundModule> = resolve_units(course, args).await?;
  let all: Vec<FlatTopic> = units
    .iter()
    .flat_map(|u| walk_module(&u.module, &u.parents))
    .collect();
  let total: usize = all.len();
  let kept: Vec<FlatTopic> = all.into_iter().filter(|f| wanted(f, args)).collect();
  let modules: Vec<Value> = module_paths(&units)
    .into_iter()
    .map(|(id, path, description)| {
      remove_empty(obj! { "moduleId": id, "path": path, "description": description })
    })
    .collect();
  let out: usize = total - kept.len();
  let rows: Vec<Value> = kept.iter().map(|f| item_summary(course, f, None)).collect();
  Ok(obj! {
    "course": course,
    "modules": modules,
    "counts": count_kinds(&kept),
    "filteredOut" ?: (out > 0).then_some(out),
    "items": rows,
    "next": "Read the items you need with read_files (pass their \"read\" refs, up to 20 at a time). For slides that rely on diagrams or equations, read_file with asImages=true.",
  })
}

/// What in the course points at an assignment: content that links to it or names it (and the
/// readable items beside the link), announcements that mention it, and optionally discussion
/// posts. References and short texts only.
pub async fn find_related(args: &Obj) -> Result<Value> {
  let (course, id): (i64, i64) = (course_id(args)?, need(args, "assignmentId"));
  let raw: Value = client::dropbox_folder(course, id).await?;
  let patterns: Vec<Pattern> = mention_patterns(raw.str("Name"));
  let (toc, news) = tokio::try_join!(
    tolerant(get_toc(course)),
    tolerant(list(client::news(course)))
  )?;
  let topics: Vec<FlatTopic> = toc.value.map_or_else(Vec::new, |toc| walk_toc(&toc));
  let related: Related = related_topics(topics, id, &patterns);
  let mut content: Vec<Value> = Vec::new();
  for (group, why) in [
    (&related.linked, "the link to this assignment"),
    (&related.named, "its title names this assignment"),
    (&related.nearby, "in the same module as the assignment link"),
  ] {
    content.extend(group.iter().map(|f| item_summary(course, f, Some(why))));
  }
  let announcements: Vec<Value> = news
    .value
    .iter()
    .flatten()
    .filter(|n| mentions(&announcement_text(n), &patterns))
    .map(|n| {
      let files: Vec<Obj> = n
        .list("Attachments")
        .iter()
        .map(|f| {
          obj! {
            "name": f.at("FileName"),
            "read": announcement_attachment_ref(course, n.at("Id"), f.at("FileId")),
          }
        })
        .collect();
      remove_empty(obj! {
        "announcementId": n.at("Id"),
        "title": n.at("Title"),
        "date": format_date(n.str("CreatedDate")),
        "body": rich_text(n.at("Body")),
        "attachments": files,
      })
    })
    .collect();
  let (posts, note): (Option<Vec<String>>, Option<String>) = if args.is_true("searchDiscussions") {
    match discussion_mentions(course, &patterns).await? {
      Ok(posts) => (Some(posts), None),
      Err(why) => (None, Some(why)),
    }
  } else {
    let note: &str = "Discussions not searched; pass searchDiscussions=true to include posts that mention it (slower).";
    (None, Some(note.into()))
  };
  let sources: Vec<&str> = patterns.iter().map(|p| p.source.as_str()).collect();
  Ok(remove_empty(obj! {
    "assignment": obj! { "id": raw.at("Id"), "name": raw.at("Name") },
    "contentNote": toc.error.map(|e| format!("Content: {e}.")),
    "matchedBy": sources,
    "content": content,
    "announcements": announcements,
    "announcementsNote": news.error.map(|e| format!("Announcements: {e}.")),
    "discussionPosts": posts,
    "discussionsNote": note,
    "next": "Read whichever of these look useful with read_files. \"Nearby\" items are often lecture notes or templates for the assignment, but not always.",
  }))
}

// Whole documents, for the resources -----------------------------------------------------------

/// A file's text for a document, with a heading; or a one-line reason it has none.
async fn file_section(
  source: &Value,
  stamp: Option<&str>,
  max_chars: Option<usize>,
) -> Result<(String, String)> {
  let options: read::Load<'_> = read::Load {
    stamp,
    prefer_cache: true,
  };
  let nothing: Obj = Obj::new();
  let got = tolerant(read::load_file(
    source.as_object().unwrap_or(&nothing),
    options,
  ))
  .await?;
  let file = match got.value {
    Some(read::Loaded::File(file)) => file,
    Some(read::Loaded::Note(note)) => return Ok((String::new(), format!("_{note}_"))),
    None => {
      let why: String = got.error.unwrap_or_default();
      return Ok((String::new(), format!("_(Could not read: {why})_")));
    }
  };
  let extracted = &file.extracted;
  let meta: Vec<String> = [
    extracted.kind.clone(),
    format_file_size(file.size as u64),
    parts_label(extracted),
  ]
  .into_iter()
  .filter(|m| !m.is_empty())
  .collect();
  let text: &str = trim(&extracted.text);
  let mut body: String = if extracted.image.is_some() {
    "_(Image file: open it with read_file to see it.)_".into()
  } else if text.is_empty() {
    "_(no text)_".into()
  } else {
    text.into()
  };
  if let Some(max) = max_chars.filter(|max| js::len(&body) > *max) {
    body = format!(
      "{}\n\n_(Cut at {max} characters of {}; read_file has the rest.)_",
      js::slice(&body, 0, max),
      js::len(&extracted.text)
    );
  }
  if let Some(note) = &extracted.note {
    body = format!("_Note: {note}_\n\n{body}");
  }
  Ok((format!("{} ({})", file.filename, meta.join(", ")), body))
}

/// Add lines, then a blank one.
fn add(out: &mut Vec<String>, lines: impl IntoIterator<Item = String>) {
  out.extend(lines);
  out.push(String::new());
}

fn heading(out: &mut Vec<String>, title: &str) {
  add(out, [format!("## {title}")]);
}

pub async fn assignment_bundle(course: i64, id: i64) -> Result<String> {
  const RELATED_CHARS: usize = 20_000;
  let raw: Value = client::dropbox_folder(course, id).await?;
  let a: Value = marshal_assignment(&raw);
  let patterns: Vec<Pattern> = mention_patterns(raw.str("Name"));
  let graded: bool = !non_zero(raw.at("GradeItemId")).is_null();
  let own_rubrics: bool = !raw.at("Assessment").list("Rubrics").is_empty();

  // Independent lookups; any of them may be off for students at a given school.
  let (subs, news, toc, objects, categories, grades, rubrics) = tokio::try_join!(
    tolerant(list(client::dropbox_submissions(course, id))),
    tolerant(list(client::news(course))),
    tolerant(get_toc(course)),
    tolerant_if(graded, list(client::grade_objects(course))),
    tolerant_if(graded, list(client::grade_categories(course))),
    tolerant_if(graded, list(client::my_grade_values(course))),
    tolerant_if(!own_rubrics, list(client::rubrics(course, "Dropbox", id))),
  )?;

  let mut out: Vec<String> = Vec::new();
  add(
    &mut out,
    [format!("# Assignment: {}", show(raw.at("Name")))],
  );
  out.push(format!("- Assignment id: {id} (course {course})"));
  out.push(match a.text("dueDate") {
    Some(due) => format!("- Due: {due} ({})", show(a.at("dueDateRelative"))),
    None => "- Due: no due date set".into(),
  });
  let (from, until): (Option<&str>, Option<&str>) =
    (a.text("availableFrom"), a.text("availableUntil"));
  if from.is_some() || until.is_some() {
    out.push(format!(
      "- Open: {} until {}",
      from.unwrap_or("now"),
      until.unwrap_or("no end date")
    ));
  }
  if !non_zero(a.at("points")).is_null() {
    out.push(format!("- Points: {}", show(a.at("points"))));
  }
  let who: &str = if a.is_true("groupAssignment") {
    "group"
  } else {
    "individual"
  };
  let types: String = a
    .text("allowedFileTypes")
    .map_or(String::new(), |t| format!("; file types: {t}"));
  out.push(format!("- Submission: {who}{types}"));
  if let (Some(grade), category) = grade_item(&raw, &objects, &categories) {
    out.extend(grade_lines(
      grade,
      category,
      grades.value.as_deref().unwrap_or(&[]),
    ));
  }
  out.push(String::new());

  heading(&mut out, "Instructions");
  add(
    &mut out,
    [a.text("instructions").unwrap_or("_(No instructions written on the assignment page; check the attached files and related content below.)_").into()],
  );

  heading(&mut out, "Rubric");
  let found: Vec<Value> = if a.some("rubrics").is_some() {
    a.list("rubrics").to_vec()
  } else {
    rubrics.value.iter().flatten().map(marshal_rubric).collect()
  };
  if found.is_empty() {
    add(
      &mut out,
      [
        "_(No rubric attached, or the school does not show rubrics to students through the API.)_"
          .into(),
      ],
    );
  } else {
    add(&mut out, found.iter().map(rubric_to_markdown));
  }

  let attachments: Vec<Value> = raw.list("Attachments").to_vec();
  if !attachments.is_empty() {
    heading(&mut out, "Attached files");
    let sections: Vec<String> = map_limit(attachments, CONCURRENCY, |_, f| async move {
      let source: Value = assignment_attachment_ref(course, id, f.at("FileId"));
      let (title, body) = file_section(&source, Some("by-file-id"), None).await?;
      let title: String = if title.is_empty() {
        show(f.at("FileName"))
      } else {
        title
      };
      Ok(format!(
        "### {title} (fileId {})\n\n{body}\n",
        show(f.at("FileId"))
      ))
    })
    .await?;
    out.extend(sections);
  }
  let links: Vec<Value> = a.list("links").to_vec();
  if !links.is_empty() {
    heading(&mut out, "Links on the assignment");
    let sections: Vec<String> = map_limit(links, CONCURRENCY, |_, l| async move {
      let (name, url): (String, &str) = (show(l.at("name")), l.str("url"));
      if !is_drive_url(url) {
        return Ok(format!("- {name}: {url}\n"));
      }
      let (_, body) = file_section(&drive_ref(url), None, None).await?;
      Ok(format!("### {name} ({url})\n\n{body}\n"))
    })
    .await?;
    out.extend(sections);
  }

  if let Some(toc) = toc.value {
    let mut related: Related = related_topics(walk_toc(&toc), id, &patterns);
    related.nearby.retain(|f| is_readable(f.kind));
    heading(&mut out, "Related course content");
    if related.linked.is_empty() && related.named.is_empty() && related.nearby.is_empty() {
      add(
        &mut out,
        ["_(Nothing in the course content links to or names this assignment.)_".into()],
      );
    }
    for (group, why) in [
      (&related.linked, "the link to this assignment"),
      (&related.named, "title names this assignment"),
      (&related.nearby, "in the same module as the assignment link"),
    ] {
      out.extend(group.iter().map(|f| {
        format!(
          "- [{}] {} > {} (topicId {}) — {why}",
          f.kind,
          f.path.join(" > "),
          f.title(),
          f.id()
        )
      }));
    }
    out.push(String::new());
    let readable: Vec<FlatTopic> = related
      .named
      .into_iter()
      .chain(related.nearby)
      .filter(|f| is_readable(f.kind))
      .take(8)
      .collect();
    let sections: Vec<String> = map_limit(readable, CONCURRENCY, |_, f| async move {
      let source: Value = topic_read_ref(course, &f.topic);
      let stamp: Option<&str> = f.topic.text("LastModifiedDate");
      let (title, body) = file_section(&source, stamp, Some(RELATED_CHARS)).await?;
      let title: String = if title.is_empty() {
        title
      } else {
        format!(" — {title}")
      };
      Ok(format!(
        "### {}{title} (topicId {})\n\n{body}\n",
        f.title(),
        f.id()
      ))
    })
    .await?;
    out.extend(sections);
  }

  heading(&mut out, "Announcements that mention it");
  let relevant: Vec<&Value> = news
    .value
    .iter()
    .flatten()
    .filter(|n| mentions(&announcement_text(n), &patterns))
    .collect();
  if let Some(error) = &news.error {
    add(&mut out, [format!("_(Announcements: {error}.)_")]);
  } else if relevant.is_empty() {
    add(&mut out, ["_(None found.)_".into()]);
  }
  for n in relevant {
    add(
      &mut out,
      [format!(
        "### {} ({}, id {})",
        show(n.at("Title")),
        or_null(format_date(n.str("CreatedDate"))),
        show(n.at("Id"))
      )],
    );
    add(&mut out, [rich_text(n.at("Body"))]);
    let files: Vec<String> = n
      .list("Attachments")
      .iter()
      .map(|f| file_label(f.at("FileName"), f.at("FileId")))
      .collect();
    if !files.is_empty() {
      add(&mut out, [format!("Attachments: {}", files.join(", "))]);
    }
  }

  heading(&mut out, "Your submissions and feedback");
  match (&subs.error, subs.value) {
    (Some(error), _) => add(&mut out, [format!("_(Submissions: {error}.)_")]),
    (None, rows) => {
      let submitted: Vec<Value> = rows
        .iter()
        .flatten()
        .map(marshal_submission)
        .filter(|s| s.is_true("submitted"))
        .collect();
      if submitted.is_empty() {
        add(&mut out, ["_(Nothing submitted yet.)_".into()]);
      }
      add(&mut out, submitted.iter().flat_map(submission_lines));
    }
  }
  Ok(tidy_document(&out))
}

fn file_label(name: &Value, id: &Value) -> String {
  format!("{} (fileId {})", show(name), show(id))
}

/// What an assignment counts for, and your grade on it.
fn grade_lines(grade: &Value, category: Option<&Value>, grades: &[Value]) -> Vec<String> {
  let part = |value: &Value, make: &dyn Fn(String) -> String| -> String {
    if non_zero(value).is_null() {
      String::new()
    } else {
      make(show(value))
    }
  };
  let weight: String = part(grade.at("Weight"), &|w| format!("weight {w}"));
  let place: String = match category {
    Some(c) => {
      let share: String = part(c.at("Weight"), &|w| {
        format!(" (category weight {w}% of the final grade)")
      });
      format!(" within category \"{}\"{share}", show(c.at("Name")))
    }
    None if !weight.is_empty() => "% of the final grade".into(),
    None => String::new(),
  };
  let max: String = part(grade.at("MaxPoints"), &|m| format!("out of {m} points"));
  let join = |parts: &[&str]| {
    let kept: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    kept.join(", ")
  };
  let flag = |name: &str, label: &'static str| if grade.is_true(name) { label } else { "" };
  let extra: String = join(&[
    flag("IsBonus", "bonus"),
    flag(
      "ExcludeFromFinalGradeCalculation",
      "not counted in the final grade",
    ),
  ]);
  let extra: String = if extra.is_empty() {
    extra
  } else {
    format!(" ({extra})")
  };
  let mut out: Vec<String> = vec![format!(
    "- Grade item: \"{}\" {}{extra}",
    show(grade.at("Name")),
    join(&[&max, &format!("{weight}{place}")])
  )];
  let id: String = show(grade.at("Id"));
  let mine: Option<&Value> = grades
    .iter()
    .find(|g| trim(&show(g.at("GradeObjectIdentifier"))) == id);
  if let Some(points) = mine.and_then(|m| m.some("PointsNumerator")) {
    let mine: &Value = mine.unwrap_or(&Value::Null);
    let shown: String = mine
      .text("DisplayedGrade")
      .map_or(String::new(), |g| format!(" ({})", trim(g)));
    out.push(format!(
      "- Your grade: {}/{}{shown}",
      show(points),
      show(mine.at("PointsDenominator"))
    ));
  }
  out
}

fn submission_lines(s: &Value) -> Vec<String> {
  let files = |key: &str| -> String {
    let names: Vec<String> = s
      .list(key)
      .iter()
      .map(|f| file_label(f.at("name"), f.at("fileId")))
      .collect();
    names.join(", ")
  };
  let handed: String = files("files");
  let text = |key: &str| s.text(key).unwrap_or("undefined").to_owned();
  let mut out: Vec<String> = vec![format!(
    "- Last submitted: {} ({}); files: {}",
    text("submissionDate"),
    text("submissionDateRelative"),
    if handed.is_empty() { "none" } else { &handed }
  )];
  let earlier: usize = s.list("earlierAttempts").len();
  if earlier > 0 {
    out.push(format!("- Earlier attempts: {earlier}"));
  }
  if let Some(grade) = s.some("grade") {
    out.push(format!("- Score: {}", show(grade)));
  }
  if let Some(feedback) = s.text("feedback") {
    out.push(format!("- Feedback: {feedback}"));
  }
  if !s.list("feedbackFiles").is_empty() {
    out.push(format!("- Feedback files: {}", files("feedbackFiles")));
  }
  out
}

pub async fn unit_materials(course: i64, module: i64) -> Result<String> {
  let units: Vec<FoundModule> = resolve_units(course, &obj! { "moduleId": module }).await?;
  let topics: Vec<FlatTopic> = units
    .iter()
    .flat_map(|u| walk_module(&u.module, &u.parents))
    .collect();
  let counts: Vec<String> = count_kinds(&topics)
    .iter()
    .map(|(kind, n)| format!("{n} {kind}"))
    .collect();
  let counts: String = if counts.is_empty() {
    "none".into()
  } else {
    counts.join(", ")
  };
  let titles: Vec<String> = units
    .iter()
    .map(|u| {
      format!(
        "{} (moduleId {})",
        show(u.module.at("Title")),
        show(u.module.at("ModuleId"))
      )
    })
    .collect();
  let mut out: Vec<String> = Vec::new();
  add(
    &mut out,
    [format!("# Unit materials: {}", titles.join("; "))],
  );
  add(
    &mut out,
    [format!(
      "Course {course}. {} items: {counts}.",
      topics.len()
    )],
  );
  heading(&mut out, "Contents");
  add(
    &mut out,
    topics.iter().enumerate().map(|(i, f)| {
      let modified: String = f.topic.text("LastModifiedDate").map_or(String::new(), |d| {
        format!(", updated {}", or_null(format_relative_date(d)))
      });
      format!(
        "{}. [{}] {} > {} (topicId {}{modified})",
        i + 1,
        f.kind,
        f.path.join(" > "),
        f.title(),
        f.id()
      )
    }),
  );

  // Module descriptions often hold the week's learning outcomes: keep them.
  let described = module_paths(&units);
  let sections: Vec<(String, String)> = map_limit(topics, CONCURRENCY, |_, f| async move {
    let title: String = format!("### {} ({}, topicId {})", f.title(), f.kind, f.id());
    let description: String =
      rich(f.topic.at("Description")).map_or(String::new(), |d| format!("{d}\n\n"));
    let path: String = f.path.join(" > ");
    if !is_readable(f.kind) {
      let place: String = f
        .topic
        .text("Url")
        .map_or(String::new(), |u| format!(" Address: {u}"));
      let what: &str = not_readable(f.kind).unwrap_or("not readable here");
      return Ok((
        path,
        format!("{title}\n\n{description}_This is {what}.{place}_"),
      ));
    }
    let source: Value = topic_read_ref(course, &f.topic);
    let (file, body) = file_section(&source, f.topic.text("LastModifiedDate"), None).await?;
    let file: String = if file.is_empty() {
      file
    } else {
      format!("\nFile: {file}")
    };
    Ok((path, format!("{title}{file}\n\n{description}{body}")))
  })
  .await?;
  let mut last: String = String::new();
  for (path, section) in sections {
    if path != last {
      heading(&mut out, &path);
      let about: Option<&String> = described
        .iter()
        .rfind(|(_, p, d)| *p == path && d.is_some())
        .and_then(|(_, _, d)| d.as_ref());
      if let Some(about) = about {
        add(&mut out, [about.clone()]);
      }
      last = path;
    }
    add(&mut out, [section]);
  }
  Ok(tidy_document(&out))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn matches_short_forms_of_a_name() {
    let patterns: Vec<Pattern> = mention_patterns("Homework 3: Loops");
    assert_eq!(patterns[1].source, r"\b(?:homework|hw)\s*#?\s*0*3\b");
    for text in ["see hw3", "HW #03 is due", "homework 3 - loops"] {
      assert!(mentions(text, &patterns), "{text}");
    }
    assert!(!mentions("hw 30", &patterns));
  }

  #[test]
  fn finds_the_link_to_an_assignment() {
    let link = |url: &str| json!({ "Url": url, "ActivityType": 3 });
    assert!(links_to_assignment(
      &link("/d2l/lms/dropbox/x?db=12&ou=1"),
      12
    ));
    assert!(!links_to_assignment(&link("/d2l/lms/dropbox/x?db=123"), 12));
  }
}
