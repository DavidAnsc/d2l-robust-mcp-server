//! `d2l-mcp-sync`: keep a Markdown copy of every active course on disk.
//!
//! For each course it writes an index, the overview/syllabus, the announcements, one bundle per
//! assignment and one file per top-level module with the text of all its material. Run it on a
//! timer (see deploy/systemd/d2l-mcp-sync.timer): files read before come from the text cache, so
//! later runs only download what changed. Agents can then read or search the folder even while
//! the Brightspace login has expired.
//!
//! Exit codes: 0 done, 1 error, 2 the saved login has expired (run d2l-mcp-auth).
use std::{
  collections::HashSet,
  fs,
  path::{Path, PathBuf},
  process::ExitCode,
};

use icu_normalizer::DecomposingNormalizerBorrowed;
use serde_json::Value;

use crate::{
  bail, client, config,
  content_tree::{Toc, get_toc},
  error::{Kind, Result},
  js::{Json, iso, now_ms, show, trim},
  marshal::{format_date, rich_text},
  re, runtime, set_var,
  tools::{across::active_courses, coursework::build_overview, list, or_null, study},
};

const USAGE: &str = "Usage: d2l-mcp-sync [--dir <folder>] [--course <orgUnitId>]... [--skip units,assignments,overview,announcements]

Writes a Markdown copy of each active course to <folder> (default D2L_SYNC_DIR or ~/d2l-courses).";

#[derive(Debug)]
struct Options {
  dir: PathBuf,
  courses: Vec<i64>,
  skip: HashSet<String>,
}

/// None when the caller only asked for help.
fn parse_args(args: &[String]) -> Result<Option<Options>> {
  let mut options: Options = Options {
    dir: config::sync_dir(),
    courses: Vec::new(),
    skip: HashSet::new(),
  };
  let mut args = args.iter();
  while let Some(arg) = args.next() {
    match arg.as_str() {
      "--help" | "-h" => return Ok(None),
      "--dir" => match args.next().filter(|d| !d.is_empty()) {
        Some(dir) => options.dir = dir.into(),
        None => bail!("--dir needs a folder."),
      },
      "--course" => match args.next().and_then(|id| id.parse::<i64>().ok()) {
        Some(id) if id > 0 => options.courses.push(id),
        _ => bail!("--course needs a course id (orgUnitId)."),
      },
      "--skip" => {
        let parts: &str = args.next().map_or("", String::as_str);
        options
          .skip
          .extend(parts.split(',').map(|p| trim(p).into()));
      }
      _ => bail!("Unknown option {arg}\n{USAGE}"),
    }
  }
  Ok(Some(options))
}

pub fn run(args: &[String]) -> ExitCode {
  if std::env::var_os("D2L_HEADLESS").is_none() {
    set_var("D2L_HEADLESS", "true");
  }
  let synced: Result<()> = parse_args(args).and_then(|options| match options {
    Some(options) => runtime()?.block_on(sync(&options)),
    None => {
      println!("{USAGE}");
      Ok(())
    }
  });
  match synced {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) if error.kind == Kind::SessionExpired => {
      eprintln!("SESSION_EXPIRED: {error}");
      ExitCode::from(2)
    }
    Err(error) => {
      eprintln!("Sync failed: {error}");
      ExitCode::FAILURE
    }
  }
}

/// A name that is safe in a file name on any system.
fn slug(name: &str) -> String {
  let plain = DecomposingNormalizerBorrowed::new_nfkd().normalize(name);
  let kept = re!(r"[^0-9A-Za-z_\s-]").replace_all(&plain, "");
  let dashed = re!(r"[\s-]+").replace_all(trim(&kept), "-");
  let short: String = dashed.chars().take(60).collect();
  if short.is_empty() {
    "untitled".into()
  } else {
    short
  }
}

/// Write via a temporary file and rename, so a reader never sees half a file.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
  let mut temporary = path.as_os_str().to_owned();
  temporary.push(format!(".tmp-{}", std::process::id()));
  fs::write(&temporary, text)?;
  fs::rename(&temporary, path)?;
  Ok(())
}

/// Remove files a previous run wrote that this run didn't (a deleted assignment, a renamed unit).
fn prune(dir: &Path, keep: &HashSet<String>) -> Result<()> {
  for entry in fs::read_dir(dir)? {
    let entry = entry?;
    let name: String = entry.file_name().to_string_lossy().into_owned();
    if name.ends_with(".md") && !keep.contains(&name) {
      fs::remove_file(entry.path())?;
    }
  }
  Ok(())
}

/// Note a part that failed in the index and carry on; only an expired login stops the sync.
fn note_failure(index: &mut Vec<String>, what: &str, result: Result<()>) -> Result<()> {
  match result {
    Err(error) if error.kind != Kind::SessionExpired => {
      eprintln!("  {what}: {error}");
      index.push(format!("- {what}: failed ({error})"));
      Ok(())
    }
    result => result,
  }
}

struct Course {
  id: i64,
  name: String,
  code: String,
}

async fn sync(options: &Options) -> Result<()> {
  let mut courses: Vec<Course> = active_courses(now_ms())
    .await?
    .iter()
    .map(|c| Course {
      id: c.int("id").unwrap_or(0),
      name: c.str("name").into(),
      code: c.str("code").into(),
    })
    .collect();
  if !options.courses.is_empty() {
    courses = options
      .courses
      .iter()
      .map(|&id| {
        let known: Option<usize> = courses.iter().position(|c| c.id == id);
        known.map_or_else(
          || Course {
            id,
            name: format!("Course {id}"),
            code: String::new(),
          },
          |at| courses.swap_remove(at),
        )
      })
      .collect();
  }
  fs::create_dir_all(&options.dir)?;
  for course in &courses {
    eprintln!("Syncing {} ({})…", course.name, course.id);
    sync_course(course, options).await?;
  }
  eprintln!(
    "Done: {} course(s) in {}",
    courses.len(),
    options.dir.display()
  );
  Ok(())
}

async fn sync_course(course: &Course, options: &Options) -> Result<()> {
  let label: &str = if course.code.is_empty() {
    &course.name
  } else {
    &course.code
  };
  let dir: PathBuf = options.dir.join(format!("{}-{}", slug(label), course.id));
  fs::create_dir_all(dir.join("assignments"))?;
  fs::create_dir_all(dir.join("units"))?;
  let synced: String = or_null(format_date(&iso(now_ms())));
  let mut index: Vec<String> = vec![
    format!("# {}", course.name),
    String::new(),
    format!("Course {}. Synced {synced}.", course.id),
    String::new(),
  ];
  let wanted = |part: &str| !options.skip.contains(part);

  if wanted("overview") {
    let done: Result<()> = overview(course, &dir, &mut index).await;
    note_failure(&mut index, "overview", done)?;
  }
  if wanted("announcements") {
    let done: Result<()> = announcements(course, &dir, &mut index).await;
    note_failure(&mut index, "announcements", done)?;
  }
  if wanted("assignments") {
    let done: Result<()> = assignments(course, &dir.join("assignments"), &mut index).await;
    note_failure(&mut index, "assignments", done)?;
  }
  if wanted("units") {
    let done: Result<()> = units(course, &dir.join("units"), &mut index).await;
    note_failure(&mut index, "units", done)?;
  }
  write_atomic(&dir.join("README.md"), &(index.join("\n") + "\n"))
}

async fn overview(course: &Course, dir: &Path, index: &mut Vec<String>) -> Result<()> {
  write_atomic(
    &dir.join("overview.md"),
    &build_overview(course.id, true).await?,
  )?;
  index.push("- [Overview and syllabus](overview.md)".into());
  Ok(())
}

async fn announcements(course: &Course, dir: &Path, index: &mut Vec<String>) -> Result<()> {
  let news: Vec<Value> = list(client::news(course.id)).await?;
  let mut out: Vec<String> = vec![format!("# Announcements: {}", course.name), String::new()];
  for item in &news {
    out.extend([
      format!("## {}", show(item.at("Title"))),
      format!(
        "{} (id {})",
        or_null(format_date(item.str("CreatedDate"))),
        show(item.at("Id"))
      ),
      String::new(),
      rich_text(item.at("Body")),
      String::new(),
    ]);
  }
  write_atomic(&dir.join("announcements.md"), &out.join("\n"))?;
  index.push(format!(
    "- [Announcements](announcements.md) ({})",
    news.len()
  ));
  Ok(())
}

async fn assignments(course: &Course, dir: &Path, index: &mut Vec<String>) -> Result<()> {
  let mut keep: HashSet<String> = HashSet::new();
  index.extend(["", "## Assignments", ""].map(String::from));
  for assignment in list(client::dropbox_folders(course.id)).await? {
    let title: &str = assignment.str("Name");
    let id: i64 = assignment.int("Id").unwrap_or(0);
    let name: String = format!("{}-{id}.md", slug(title));
    let written: Result<()> = async {
      write_atomic(
        &dir.join(&name),
        &study::assignment_bundle(course.id, id).await?,
      )
    }
    .await;
    if written.is_ok() {
      let due: String = assignment.text("DueDate").map_or(String::new(), |d| {
        format!(", due {}", or_null(format_date(d)))
      });
      index.push(format!("- [{title}](assignments/{name}){due}"));
      keep.insert(name);
    }
    note_failure(index, &format!("assignment \"{title}\""), written)?;
  }
  prune(dir, &keep)
}

async fn units(course: &Course, dir: &Path, index: &mut Vec<String>) -> Result<()> {
  let mut keep: HashSet<String> = HashSet::new();
  index.extend(["", "## Units", ""].map(String::from));
  let toc: Toc = get_toc(course.id).await?;
  for (i, module) in toc.iter().enumerate() {
    let title: &str = module.str("Title");
    let id: i64 = module.int("ModuleId").unwrap_or(0);
    let name: String = format!("{:02}-{}-{id}.md", i + 1, slug(title));
    let written: Result<()> = async {
      write_atomic(
        &dir.join(&name),
        &study::unit_materials(course.id, id).await?,
      )
    }
    .await;
    if written.is_ok() {
      index.push(format!("- [{title}](units/{name})"));
      keep.insert(name);
    }
    note_failure(index, &format!("unit \"{title}\""), written)?;
  }
  prune(dir, &keep)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn names_files_safely() {
    assert_eq!(
      slug("Unité 3: Lab / Réport -- draft"),
      "Unite-3-Lab-Report-draft"
    );
    assert_eq!(slug("../../etc/passwd"), "etcpasswd");
    assert_eq!(slug("期末"), "untitled");
    assert_eq!(slug(&"a".repeat(99)).len(), 60);
  }

  #[test]
  fn reads_its_options() {
    let parse = |line: &str| {
      let args: Vec<String> = line.split_whitespace().map(String::from).collect();
      parse_args(&args)
    };
    let options: Options = parse("--dir /tmp/x --course 5 --course 6 --skip units,overview")
      .unwrap()
      .unwrap();
    assert_eq!(options.dir, PathBuf::from("/tmp/x"));
    assert_eq!(options.courses, [5, 6]);
    assert!(options.skip.contains("units") && options.skip.contains("overview"));
    assert!(parse("--help").unwrap().is_none());
    for wrong in ["--dir", "--course x", "--course -1", "--what"] {
      assert!(parse(wrong).is_err(), "{wrong}");
    }
  }

  #[test]
  fn prunes_only_its_own_stale_files() {
    let dir = crate::convert::TempDir::new("d2l-sync-test-").unwrap();
    let path: PathBuf = dir.join("");
    for name in ["keep.md", "stale.md", "notes.txt"] {
      write_atomic(&path.join(name), "x").unwrap();
    }
    prune(&path, &HashSet::from(["keep.md".to_owned()])).unwrap();
    let mut left: Vec<String> = fs::read_dir(&path)
      .unwrap()
      .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
      .collect();
    left.sort();
    assert_eq!(left, ["keep.md", "notes.txt"]);
  }
}
