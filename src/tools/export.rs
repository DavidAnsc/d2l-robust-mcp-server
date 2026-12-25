//! Short-lived, unguessable links to Google exports, scoped to one HTTP server.
use std::{
  collections::HashMap,
  sync::{Arc, Mutex, MutexGuard},
  time::Duration,
};

use axum::{body::Bytes, http::StatusCode, response::Response};
use url::Url;

use super::dropbox::mime_by_extension;
use crate::{
  bail,
  cache::hex,
  client::{Downloaded, Fetched},
  config,
  drive_url::{Purpose, parse_drive_url, view_url},
  error::Result,
  google,
  js::{Json, Obj, encode_uri_component, iso, now_ms, to_json},
  obj, re,
};

const LIFETIME_MS: i64 = 5 * 60 * 1000;

struct File {
  data: Bytes,
  filename: String,
  kind: &'static str,
  expires: i64,
}

pub struct Exports {
  base: String,
  files: Arc<Mutex<HashMap<String, File>>>,
}

/// An unguessable name for a link.
pub fn random_id() -> String {
  hex(rand::random::<[u8; 32]>())
}

fn requested(file: Fetched, start: &[u8]) -> Option<Downloaded> {
  match file {
    Fetched::File(file) if file.data.starts_with(start) => Some(file),
    _ => None,
  }
}

impl Exports {
  pub fn new(base: &str) -> Self {
    Self {
      base: base.into(),
      files: Arc::default(),
    }
  }

  fn files(&self) -> MutexGuard<'_, HashMap<String, File>> {
    self.files.lock().unwrap_or_else(|e| e.into_inner())
  }

  /// The export_google_file tool.
  pub async fn export(&self, args: &Obj) -> Result<String> {
    let url: &str = args.str("url");
    let pdf: bool = args.text("format").is_none_or(|f| f == "pdf");
    let source = parse_drive_url(url)?;
    if source.published || !["document", "presentation", "unknown"].contains(&&*source.kind) {
      bail!("Use a regular docs.google.com document or presentation link from search_drive.");
    }
    let purpose: Purpose = if pdf {
      Purpose::Pictures
    } else {
      Purpose::Text
    };
    let mut file: Fetched = google::fetch_drive_file(url, purpose).await?;
    // Drive's open?id links can return the original Office file even for a PDF request.
    if let Fetched::File(got) = &file
      && pdf
      && source.kind == "unknown"
      && let Some(office) = re!(r"(?i)\.(docx|pptx)$").captures(&got.filename)
    {
      let kind: &str = if office[1].eq_ignore_ascii_case("pptx") {
        "presentation"
      } else {
        "document"
      };
      file = google::fetch_drive_file(&view_url(kind, &source.id), purpose).await?;
    }
    let start: &[u8] = if pdf { b"%PDF-" } else { b"PK\x03\x04" };
    let Some(file) = requested(file, start) else {
      bail!("Google did not return the requested export. Check sign-in and download permissions.");
    };
    let ext: String = file
      .filename
      .rfind('.')
      .map_or(String::new(), |at| file.filename[at..].to_lowercase());
    let expected: &[&str] = if pdf { &[".pdf"] } else { &[".docx", ".pptx"] };
    if !expected.contains(&&*ext) {
      bail!("Expected a Google document or presentation.");
    }
    let size: usize = file.data.len();
    let path: String = format!("/exports/{}", random_id());
    let expires: i64 = now_ms() + LIFETIME_MS;
    let link: String = Url::parse(&self.base)?.join(&path)?.into();
    {
      let mut files = self.files();
      let used: usize = size + files.values().map(|f| f.data.len()).sum::<usize>();
      if files.len() >= 32 || used as u64 > 2 * config::max_file_bytes() {
        bail!("Temporary download space is full. Retry in five minutes.");
      }
      files.insert(
        path.clone(),
        File {
          data: file.data.into(),
          filename: file.filename.clone(),
          kind: mime_by_extension(&ext).unwrap_or("application/octet-stream"),
          expires,
        },
      );
    }
    let files = self.files.clone();
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(LIFETIME_MS as u64)).await;
      files
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&path);
    });
    Ok(to_json(obj! {
      "filename": file.filename, "size": size, "downloadUrl": link, "expiresAt": iso(expires),
    }))
  }

  pub fn serve(&self, path: &str) -> Response {
    let answer = Response::builder().header("Cache-Control", "private, no-store");
    let files = self.files();
    let answer = match files.get(path).filter(|f| now_ms() < f.expires) {
      None => answer.status(StatusCode::NOT_FOUND).body(().into()),
      Some(file) => answer
        .header("Content-Type", file.kind)
        .header("Content-Length", file.data.len())
        .header(
          "Content-Disposition",
          format!(
            "attachment; filename*=UTF-8''{}",
            encode_uri_component(&file.filename).replace('\'', "%27")
          ),
        )
        .header("X-Content-Type-Options", "nosniff")
        .body(file.data.clone().into()),
    };
    answer.unwrap_or_default()
  }
}
