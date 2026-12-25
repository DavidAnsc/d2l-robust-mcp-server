//! Google Drive links: what a link points at, and which address fetches its contents.
//!
//! No browser or network here. Only Google's Docs/Drive hosts are accepted: requests run with
//! the signed-in browser's cookies, so an arbitrary address would let a caller make this
//! machine fetch other sites.
use serde_json::Value;
use url::Url;

use crate::{
  bail,
  error::Result,
  js::{Json, Obj, parse_json, trim, unique},
  obj, re,
};

pub struct DriveRef {
  /// document, spreadsheets, presentation, drawings, form, file, folder or unknown.
  pub kind: String,
  pub id: String,
  /// A "Publish to the web" link (…/d/e/<id>/pub): its id is not the file's id.
  pub published: bool,
}

impl DriveRef {
  pub fn new(kind: &str, id: &str) -> Self {
    Self {
      kind: kind.into(),
      id: id.into(),
      published: false,
    }
  }
}

const HOSTS: [&str; 3] = [
  "docs.google.com",
  "drive.google.com",
  "drive.usercontent.google.com",
];

fn is_id(text: &str) -> bool {
  re!(r"^[A-Za-z0-9_-]{10,}$").is_match(text)
}

/// `scheme://host[:port]`, as `URL.origin` gives it.
pub fn origin(url: &Url) -> String {
  url.origin().ascii_serialization()
}

/// What a Drive or Docs link points at. A bare file id is accepted too; its kind is "unknown"
/// until it is fetched. Fails for anything else.
pub fn parse_drive_url(input: &str) -> Result<DriveRef> {
  let s: &str = trim(input);
  if is_id(s) {
    return Ok(DriveRef::new("unknown", s));
  }
  let Ok(url) = Url::parse(s) else {
    bail!("Not a Google Drive link: {s}");
  };
  if url.scheme() != "https" || !url.host_str().is_some_and(|h| HOSTS.contains(&h)) {
    bail!(
      "Only Google Drive and Docs links (https://{}) are allowed, not {}.",
      HOSTS.join(", https://"),
      origin(&url)
    );
  }
  // Signed-in links carry the account number: /drive/u/1/folders/…, /document/u/0/d/…
  let path: String = re!(r"/u/[0-9]+/").replace(url.path(), "/").into_owned();
  let query_id: Option<String> = url
    .query_pairs()
    .find(|(k, _)| k == "id")
    .map(|(_, v)| v.into_owned())
    .filter(|id| is_id(id));

  let doc =
    re!(r"^/(document|spreadsheets|presentation|drawings|forms)/d/(e/)?([A-Za-z0-9_-]{10,})");
  if let Some(m) = doc.captures(&path) {
    let kind: &str = if &m[1] == "forms" { "form" } else { &m[1] };
    return Ok(DriveRef {
      published: m.get(2).is_some(),
      ..DriveRef::new(kind, &m[3])
    });
  }
  if let Some(m) = re!(r"^/file/d/([A-Za-z0-9_-]{10,})").captures(&path) {
    return Ok(DriveRef::new("file", &m[1]));
  }
  if let Some(m) = re!(r"^/drive/(?:mobile/)?folders/([A-Za-z0-9_-]{10,})").captures(&path) {
    return Ok(DriveRef::new("folder", &m[1]));
  }
  match (query_id, path.as_str()) {
    (Some(id), "/embeddedfolderview") => Ok(DriveRef::new("folder", &id)),
    (Some(id), "/uc" | "/download") => Ok(DriveRef::new("file", &id)),
    (Some(id), "/open") => Ok(DriveRef::new("unknown", &id)),
    _ => bail!("Not a link to a Google Drive file or folder: {s}"),
  }
}

pub fn is_drive_url(url: &str) -> bool {
  re!(r"(?i)^https://").is_match(trim(url))
    && parse_drive_url(url).is_ok_and(|r| r.kind != "unknown" || re!(r"[?&]id=").is_match(url))
}

/// Text: a format the text extractor reads well. Pictures: a PDF, for pictures of pages.
#[derive(Clone, Copy, PartialEq)]
pub enum Purpose {
  Text,
  Pictures,
}

/// The address that downloads a file's contents, and the extension to give it when Google
/// doesn't name it. None for a folder or an unknown kind.
pub fn export_url(r: &DriveRef, purpose: Purpose) -> Option<(String, &'static str)> {
  let (kind, id): (&str, &str) = (&r.kind, &r.id);
  let pdf: bool = purpose == Purpose::Pictures;
  let pick = |office: &'static str| if pdf { "pdf" } else { office };
  let ext = |office: &'static str| if pdf { ".pdf" } else { office };
  if r.published {
    let folder: &str = if kind == "form" { "forms" } else { kind };
    let base: String = format!("https://docs.google.com/{folder}/d/e/{id}");
    return Some(match kind {
      "spreadsheets" => (format!("{base}/pub?output={}", pick("xlsx")), ext(".xlsx")),
      "form" => (format!("{base}/viewform"), ".html"),
      _ => (format!("{base}/pub"), ".html"),
    });
  }
  let docs: &str = "https://docs.google.com";
  Some(match kind {
    "document" => (
      format!("{docs}/document/d/{id}/export?format={}", pick("docx")),
      ext(".docx"),
    ),
    "spreadsheets" => (
      format!("{docs}/spreadsheets/d/{id}/export?format={}", pick("xlsx")),
      ext(".xlsx"),
    ),
    "presentation" => (
      format!("{docs}/presentation/d/{id}/export/{}", pick("pptx")),
      ext(".pptx"),
    ),
    "drawings" => (format!("{docs}/drawings/d/{id}/export/pdf"), ".pdf"),
    "form" => (format!("{docs}/forms/d/{id}/viewform"), ".html"),
    "file" => (
      format!("https://drive.usercontent.google.com/download?id={id}&export=download&confirm=t"),
      "",
    ),
    _ => return None,
  })
}

/// A link a person can open, for listings.
pub fn view_url(kind: &str, id: &str) -> String {
  match kind {
    "folder" => format!("https://drive.google.com/drive/folders/{id}"),
    "file" => format!("https://drive.google.com/file/d/{id}/view"),
    "unknown" => format!("https://drive.google.com/open?id={id}"),
    "form" => format!("https://docs.google.com/forms/d/{id}/viewform"),
    _ => format!("https://docs.google.com/{kind}/d/{id}/edit"),
  }
}

fn kind_from_mime(mime: &str) -> &'static str {
  match mime {
    "application/vnd.google-apps.document" => "document",
    "application/vnd.google-apps.spreadsheet" => "spreadsheets",
    "application/vnd.google-apps.presentation" => "presentation",
    "application/vnd.google-apps.drawing" => "drawings",
    "application/vnd.google-apps.form" => "form",
    "application/vnd.google-apps.folder" => "folder",
    "" => "unknown",
    _ => "file",
  }
}

/// Every distinct Drive link in some HTML or text (e.g. a content page or an announcement).
pub fn find_drive_links(text: &str) -> Vec<String> {
  let decoded: String = text.replace("&amp;", "&");
  unique(
    re!(r#"https://(?:docs|drive)\.google\.com/[^\s"'<>)\]]+"#)
      .find_iter(&decoded)
      .map(|m| m.as_str().trim_end_matches(['.', ',', ';']).to_owned())
      .filter(|url| is_drive_url(url)),
  )
}

fn decode_html(s: &str) -> String {
  let text: String = re!(r"<[^>]+>")
    .replace_all(s, "")
    .replace("&amp;", "&")
    .replace("&quot;", "\"")
    .replace("&#39;", "'")
    .replace("&#x27;", "'")
    .replace("&lt;", "<")
    .replace("&gt;", ">");
  trim(&text).into()
}

/// A folder's title and files, from drive.google.com/embeddedfolderview?id=…
pub fn parse_folder_view(html: &str) -> (String, Vec<Obj>) {
  let title: String = re!(r"(?is)<title>(.*?)</title>")
    .captures(html)
    .map_or(String::new(), |m| decode_html(&m[1]));
  // Each entry runs to the start of the next one.
  let starts: Vec<usize> = re!(r#"<div class="flip-entry" id="entry-"#)
    .find_iter(html)
    .map(|m| m.start())
    .collect();
  let entry = re!(
    r#"(?s)^<div class="flip-entry" id="entry-([A-Za-z0-9_-]+)".*?<a href="([^"]+)".*?<div class="flip-entry-title">(.*?)</div>(.*)$"#
  );
  let mut entries: Vec<Obj> = Vec::new();
  for (i, start) in starts.iter().enumerate() {
    let end: usize = starts.get(i + 1).copied().unwrap_or(html.len());
    let Some(m) = entry.captures(&html[*start..end]) else {
      continue;
    };
    let href: String = m[2].replace("&amp;", "&");
    let kind: String = parse_drive_url(&href).map_or_else(|_| "unknown".into(), |r| r.kind);
    let modified: Option<String> =
      re!(r#"(?s)<div class="flip-entry-last-modified"><div>(.*?)</div>"#)
        .captures(&m[4])
        .filter(|c| !c[1].is_empty())
        .map(|c| decode_html(&c[1]));
    let url: String = if kind == "unknown" {
      href
    } else {
      view_url(&kind, &m[1])
    };
    entries.push(obj! {
      "title": decode_html(&m[3]), "id": &m[1], "kind": kind, "url": url, "modified" ?: modified,
    });
  }
  (title, entries)
}

/// Files from the answers the Drive web page gets while searching: JSON, or a multipart batch
/// of JSON parts. Anything that isn't a file list is ignored.
pub fn parse_search_response(body: &str) -> Vec<Obj> {
  let parts: Vec<&str> = if body.contains("\n--") {
    re!(r"\r?\n--[^\r\n]*").split(body).collect()
  } else {
    vec![body]
  };
  let mut out: Vec<Obj> = Vec::new();
  for part in parts {
    let (Some(start), Some(end)) = (part.find('{'), part.rfind('}')) else {
      continue;
    };
    if end <= start {
      continue;
    }
    let Ok(data) = parse_json(&part[start..=end]) else {
      continue;
    };
    let items: &[Value] = if data.some("items").is_some() {
      data.list("items")
    } else {
      data.list("files")
    };
    for item in items {
      let Some(id) = item.text("id") else { continue };
      let kind: &str = kind_from_mime(item.str("mimeType"));
      let owner: Option<&str> = item
        .list("ownerNames")
        .first()
        .and_then(Value::as_str)
        .or_else(|| item.list("owners").first()?.text("displayName"));
      let title: &Value = item
        .some("title")
        .or(item.some("name"))
        .unwrap_or(item.at("id"));
      let url: String = item
        .some("alternateLink")
        .and_then(Value::as_str)
        .map_or_else(|| view_url(kind, id), str::to_owned);
      out.push(obj! {
        "title": title, "id": id, "kind": kind, "url": url,
        "modified" ?: item.text("modifiedDate").or(item.text("modifiedTime")),
        "owner" ?: owner.filter(|o| !o.is_empty()),
      });
    }
  }
  out
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn refuses_other_hosts() {
    for bad in [
      "https://evil.example/document/d/abcdefghijk",
      "http://docs.google.com/document/d/abcdefghijk",
      "https://docs.google.com.evil.example/document/d/abcdefghijk",
      "https://docs.google.com@evil.example/document/d/abcdefghijk",
      "https://sites.google.com/document/d/abcdefghijk",
    ] {
      assert!(parse_drive_url(bad).is_err(), "{bad}");
    }
  }

  #[test]
  fn reads_the_usual_links() {
    let kind = |url: &str| parse_drive_url(url).map(|r| (r.kind, r.id)).unwrap();
    let id: String = "abcdefghijk".into();
    assert_eq!(
      kind("https://docs.google.com/document/u/0/d/abcdefghijk/edit"),
      ("document".into(), id.clone())
    );
    assert_eq!(
      kind("https://drive.google.com/drive/u/1/folders/abcdefghijk"),
      ("folder".into(), id.clone())
    );
    assert_eq!(kind("abcdefghijk"), ("unknown".into(), id));
  }

  #[test]
  fn asks_for_formats_the_extractor_reads() {
    let url = |kind: &str, purpose: Purpose| {
      export_url(&DriveRef::new(kind, "abcdefghijk"), purpose).map(|(url, _)| url)
    };
    for (kind, path) in [
      ("document", "document/d/abcdefghijk/export?format=docx"),
      (
        "spreadsheets",
        "spreadsheets/d/abcdefghijk/export?format=xlsx",
      ),
      ("presentation", "presentation/d/abcdefghijk/export/pptx"),
    ] {
      assert_eq!(
        url(kind, Purpose::Text),
        Some(format!("https://docs.google.com/{path}"))
      );
    }
    assert_eq!(
      url("presentation", Purpose::Pictures).as_deref(),
      Some("https://docs.google.com/presentation/d/abcdefghijk/export/pdf")
    );
    assert_eq!(url("folder", Purpose::Text), None);
  }

  #[test]
  fn reads_a_folder_page() {
    let (title, entries) =
      parse_folder_view(include_str!("../tests/fixtures/drive/folderview.html"));
    assert_eq!(title, "SNC2D Handouts");
    let found: Vec<(&str, &str)> = entries
      .iter()
      .map(|e| (e.str("title"), e.str("kind")))
      .collect();
    assert_eq!(
      found,
      [
        ("Chemistry Lab & Safety", "document"),
        ("Periodic table.pdf", "file"),
        ("Unit 2", "folder"),
      ]
    );
  }

  #[test]
  fn reads_search_answers_plain_and_batched() {
    let json: &str = r#"{"kind":"drive#fileList","items":[{"id":"abcdefghijk","title":"Lab report","mimeType":"application/vnd.google-apps.document","ownerNames":["A Teacher"]}]}"#;
    let batch: String = format!(
      "--b\r\nContent-Type: application/http\r\n\r\nHTTP/1.1 200 OK\r\n\r\n{json}\r\n--b--"
    );
    for body in [json, &batch] {
      let found: Vec<Obj> = parse_search_response(body);
      assert_eq!(found.len(), 1);
      assert_eq!(found[0].str("title"), "Lab report");
      assert_eq!(found[0].str("kind"), "document");
    }
    assert!(parse_search_response("not json").is_empty());
  }
}
