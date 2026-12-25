//! Google Drive: reading one file, listing folders, searching, and signing in.
use std::collections::HashSet;

use serde_json::Value;

use super::{drive_ref, page, pick, read, session::SIGN_IN_WAIT_MS};
use crate::{
  bail,
  drive_url::{DriveRef, Purpose, export_url},
  error::Result,
  extract::slice_text,
  google,
  js::{self, Json, Obj, parse_date, to_json, trim},
  obj, session,
};

pub async fn context(args: &Obj) -> Result<String> {
  let url: &str = trim(args.str("url"));
  let (detail, offset): (&str, usize) =
    (args.str("detail"), args.int("offset").unwrap_or(0) as usize);
  let found: DriveRef = google::resolve_drive_link(url).await?;
  if found.kind == "folder" {
    bail!("Use list_drive_folder for folders.");
  }
  let reference: Value = drive_ref(url);
  let formats: Vec<String> = js::unique([Purpose::Text, Purpose::Pictures].map(|purpose| {
    match export_url(&found, purpose).map(|(_, ext)| ext.trim_start_matches('.')) {
      Some(ext) if !ext.is_empty() => ext.to_owned(),
      _ => "original".into(),
    }
  }));
  let options: read::Load<'_> = read::Load {
    stamp: None,
    prefer_cache: offset > 0,
  };
  let source: Obj = reference.as_object().cloned().unwrap_or_default();
  let file = match detail {
    "summary" => None,
    _ => match read::load_file(&source, options).await? {
      read::Loaded::File(file) => Some(file),
      read::Loaded::Note(note) => bail!("{note}"),
    },
  };
  let text: &str = file.as_ref().map_or("", |f| &f.extracted.text);
  let max_chars: usize = match args.int("maxChars") {
    Some(max) => max as usize,
    None if detail == "full" => 40_000,
    None => 8_000,
  };
  let (slice, next) = slice_text(text, offset, max_chars);
  Ok(to_json(obj! {
    "kind": found.kind,
    "id": found.id,
    "published" ?: found.published.then_some(true),
    "read": reference,
    "formats": formats,
    "filename" ?: file.as_ref().map(|f| &f.filename),
    "size" ?: file.as_ref().map(|f| f.size),
    "parts" ?: file.as_ref().and_then(|f| f.extracted.parts),
    "text" ?: file.as_ref().map(|_| slice),
    "total": js::len(text),
    "returned": js::len(slice),
    "hasMore": next.is_some(),
    "nextOffset": next,
    "next": "Use read_file with asImages=true for layout or pass the read ref as an email attachment.",
  }))
}

/// Listed entries, each with what to do next: open a folder, or read a file.
fn entries(items: Vec<Obj>, summary: bool) -> Vec<Obj> {
  items
    .into_iter()
    .map(|item| {
      let folder: bool = item.str("kind") == "folder";
      let reference: Value = drive_ref(item.str("url"));
      let shown: Obj = if summary {
        match pick(&item.into(), &["id", "title", "kind", "url"]) {
          Value::Object(fields) => fields,
          _ => Obj::new(),
        }
      } else {
        item
      };
      obj! {
        ..shown,
        "next" ?: folder.then_some("Call list_drive_folder with this item’s url."),
        "read" ?: (!folder).then_some(reference),
      }
    })
    .collect()
}

pub async fn list_folder(args: &Obj) -> Result<String> {
  let depth: i64 = args.int("depth").unwrap_or(1);
  let folder = google::list_drive_folder(trim(args.str("url")), depth).await?;
  // Without any option, the whole list, as before paging existed.
  let paged: bool = ["limit", "offset", "detail", "depth"]
    .iter()
    .any(|o| args.contains_key(*o));
  let all: usize = if paged {
    super::PAGE_SIZE
  } else {
    folder.entries.len()
  };
  let (items, meta) = page(folder.entries, args, all, None);
  Ok(to_json(obj! {
    "folder": folder.title,
    "url": folder.url,
    ..meta,
    "count": items.len(),
    "warnings": folder.warnings,
    "items": entries(items, args.str("detail") == "summary"),
  }))
}

pub async fn search(args: &Obj) -> Result<String> {
  const SEARCHED: usize = 50;
  let ids: Option<HashSet<String>> = match args.text("folder") {
    Some(folder) => Some(
      google::list_drive_folder(folder, 1)
        .await?
        .entries
        .iter()
        .map(|e| e.str("id").to_owned())
        .collect(),
    ),
    None => None,
  };
  let query: &str = trim(args.str("query"));
  let found: Vec<Obj> = google::search_drive(query, SEARCHED).await?;
  let mut warnings: Vec<&str> = Vec::new();
  if found.len() == SEARCHED {
    warnings.push("Only the first 50 results were searched. Narrow the query.");
  }
  let after: Option<i64> = args.text("modifiedAfter").and_then(parse_date);
  let modified = |e: &Obj| parse_date(e.str("modified"));
  if after.is_some() && found.iter().any(|e| modified(e).is_none()) {
    warnings.push("Excluded results with unknown modification dates.");
  }
  let kept: Vec<Obj> = found
    .into_iter()
    .filter(|e| ids.as_ref().is_none_or(|ids| ids.contains(e.str("id"))))
    .filter(|e| args.text("kind").is_none_or(|kind| kind == e.str("kind")))
    .filter(|e| after.is_none_or(|after| modified(e).is_some_and(|at| at > after)))
    .collect();
  let nothing: bool = kept.is_empty();
  let (items, meta) = page(kept, args, 25, None);
  Ok(to_json(obj! {
    "query": query,
    ..meta,
    "count": items.len(),
    "warnings": warnings,
    "items": entries(items, args.str("detail") == "summary"),
    "note" ?: nothing.then_some("Nothing matched. Try fewer words or filters."),
  }))
}

pub async fn sign_in() -> Result<String> {
  let signed_in: bool = google::google_sign_in(SIGN_IN_WAIT_MS).await?;
  let (result, next): (&str, &str) = if signed_in {
    (
      "signed_in",
      "Signed in to Google. Retry failed reads. Check Sent before retrying a send.",
    )
  } else {
    (
      "in_progress",
      "Still signing in. Call google_sign_in again.",
    )
  };
  Ok(to_json(
    obj! { "result": result, ..session::google_status(), "next": next },
  ))
}
