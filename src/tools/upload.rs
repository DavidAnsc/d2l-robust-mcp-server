//! Short-lived, single-use PUT links keep attachment bytes out of the MCP client.
use std::{
  collections::HashMap,
  sync::{Arc, Mutex, MutexGuard},
  time::Duration,
};

use axum::{
  body::{Body, Bytes},
  http::StatusCode,
};
use futures::StreamExt;
use url::Url;

use super::export::random_id;
use crate::{
  bail, config,
  error::Result,
  js::{self, Json, Obj, iso, now_ms, to_json},
  obj,
};

const LIFETIME_MS: i64 = 15 * 60 * 1000;

struct Slot {
  filename: String,
  size: Option<u64>,
  expires: i64,
  busy: bool,
  data: Option<Bytes>,
}

pub struct Uploads {
  base: String,
  slots: Arc<Mutex<HashMap<String, Slot>>>,
}

impl Uploads {
  pub fn new(base: &str) -> Self {
    Self {
      base: base.into(),
      slots: Arc::default(),
    }
  }

  fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
    self.slots.lock().unwrap_or_else(|e| e.into_inner())
  }

  /// A new link: { uploadId, uploadUrl, expiresAt }.
  pub fn prepare(&self, filename: &str, size: Option<u64>) -> Result<Obj> {
    let bad = |c: char| c == '/' || c == '\\' || c < ' ';
    if filename.is_empty()
      || js::len(filename) > 255
      || filename.contains(bad)
      || filename == "."
      || filename == ".."
    {
      bail!("Provide a valid attachment filename.");
    }
    let id: String = random_id();
    let expires: i64 = now_ms() + LIFETIME_MS;
    let link: String = Url::parse(&self.base)?
      .join(&format!("/mail-uploads/{id}"))?
      .into();
    {
      let mut slots = self.slots();
      let used: u64 = slots.values().filter_map(|s| s.size).sum();
      let reserved: u64 = size.unwrap_or(0) + used;
      if slots.len() >= 32 || reserved > 2 * config::max_file_bytes() {
        bail!("Temporary upload space is full. Retry in 15 minutes.");
      }
      slots.insert(
        id.clone(),
        Slot {
          filename: filename.into(),
          size,
          expires,
          busy: false,
          data: None,
        },
      );
    }
    let slots = self.slots.clone();
    let expired: String = id.clone();
    tokio::spawn(async move {
      tokio::time::sleep(Duration::from_millis(LIFETIME_MS as u64)).await;
      slots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&expired);
    });
    Ok(obj! { "uploadId": id, "uploadUrl": link, "expiresAt": iso(expires) })
  }

  /// The prepare_email_upload tool.
  pub fn prepare_tool(&self, args: &Obj) -> Result<String> {
    let size: Option<u64> = args.at("size").as_u64();
    Ok(to_json(self.prepare(args.str("filename"), size)?))
  }

  /// Take a slot for a body of this size, or say why not.
  fn reserve(&self, id: &str, length: Option<u64>) -> std::result::Result<u64, StatusCode> {
    let max: u64 = config::max_file_bytes();
    let mut slots = self.slots();
    let used: u64 = slots.values().filter_map(|s| s.size).sum();
    let slot: &mut Slot = slots
      .get_mut(id)
      .filter(|s| s.expires > now_ms())
      .ok_or(StatusCode::NOT_FOUND)?;
    if slot.busy || slot.data.is_some() {
      return Err(StatusCode::CONFLICT);
    }
    let size: u64 = length
      .filter(|n| *n > 0 && slot.size.is_none_or(|size| size == *n))
      .ok_or(StatusCode::BAD_REQUEST)?;
    if size > max || (slot.size.is_none() && used + size > 2 * max) {
      return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    slot.size = Some(size);
    slot.busy = true;
    Ok(size)
  }

  /// Receive a file's bytes on its link.
  pub async fn put(&self, id: &str, length: Option<u64>, body: Body) -> StatusCode {
    let size: usize = match self.reserve(id, length) {
      Ok(size) => size as usize,
      Err(status) => return status,
    };
    let mut data: Vec<u8> = Vec::with_capacity(size);
    let mut chunks = body.into_data_stream();
    while let Some(Ok(chunk)) = chunks.next().await {
      if data.len() + chunk.len() > size {
        break;
      }
      data.extend_from_slice(&chunk);
    }
    let mut slots = self.slots();
    let Some(slot) = slots.get_mut(id) else {
      return StatusCode::BAD_REQUEST;
    };
    slot.busy = false;
    if data.len() != size || slot.expires <= now_ms() {
      return StatusCode::BAD_REQUEST;
    }
    slot.data = Some(data.into());
    StatusCode::CREATED
  }

  /// An uploaded file's name and bytes.
  pub fn get(&self, id: &str) -> Result<(String, Bytes)> {
    let slots = self.slots();
    match slots.get(id).filter(|s| s.expires > now_ms()) {
      Some(Slot {
        filename,
        data: Some(data),
        ..
      }) => Ok((filename.clone(), data.clone())),
      _ => bail!("Email upload missing, incomplete or expired. Use prepare_email_upload again."),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[tokio::test]
  async fn takes_a_file_once() {
    let uploads: Uploads = Uploads::new("https://pi.test/student2");
    assert!(uploads.prepare("../x", None).is_err());
    let slot: Obj = uploads.prepare("a.txt", Some(2)).unwrap();
    let id: &str = slot.str("uploadId");
    assert!(uploads.get(id).is_err());
    assert_eq!(uploads.put(id, Some(3), "abc".into()).await, 400);
    assert_eq!(uploads.put(id, Some(2), "ab".into()).await, 201);
    assert_eq!(uploads.put(id, Some(2), "cd".into()).await, 409);
    assert_eq!(uploads.put("other", Some(2), "cd".into()).await, 404);
    assert_eq!(uploads.get(id).unwrap().1, "ab");
  }
}
