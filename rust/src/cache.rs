//! A disk cache of extracted file text, so reading the same slides again (or after a restart)
//! doesn't download and parse them again.
//!
//! Entries are keyed by what the file is plus a "stamp" that changes when the file does. Without
//! a stamp nothing is cached: a changed file would never be noticed. Images are never cached.
//! Least recently used entries go once the folder grows past D2L_CACHE_MAX_MB.
use std::{
  fs::{self, File, OpenOptions},
  io::Write,
  path::{Path, PathBuf},
  sync::atomic::{AtomicUsize, Ordering},
  time::SystemTime,
};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
  config,
  extract::Extracted,
  js::{Json, Obj},
  obj,
};

/// Bump when extraction changes, so old text is re-read. The "r" keeps entries apart
/// from the ones an earlier TypeScript version left, whose PDF text differs slightly.
const EXTRACT_VERSION: &str = "r1";

pub struct CachedFile {
  pub filename: String,
  pub size: usize,
  pub extracted: Extracted,
}

/// Lowercase hex of a hash.
pub fn hex(bytes: impl AsRef<[u8]>) -> String {
  bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn entry_path(dir: &Path, key: &str, stamp: &str) -> PathBuf {
  let hash: String = hex(Sha256::digest(format!("{EXTRACT_VERSION}|{key}|{stamp}")));
  dir.join(format!("{}.json", &hash[..40]))
}

/// Write a file only this user can read, replacing any old one.
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
  let mut options: OpenOptions = OpenOptions::new();
  options.write(true).create(true).truncate(true);
  // On Windows a new file takes its folder's permissions instead.
  #[cfg(unix)]
  std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
  let mut file: File = options.open(path)?;
  // An existing file keeps its old permissions, so set them again.
  #[cfg(unix)]
  file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
  file.write_all(data)
}

pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
  private_dir_builder().recursive(true).create(path)
}

/// Makes folders only this user can open (on Windows, with the parent folder's permissions).
pub fn private_dir_builder() -> fs::DirBuilder {
  #[allow(unused_mut)]
  let mut builder: fs::DirBuilder = fs::DirBuilder::new();
  #[cfg(unix)]
  std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
  builder
}

pub fn get(key: &str, stamp: &str) -> Option<CachedFile> {
  let path: PathBuf = entry_path(&config::cache_dir()?, key, stamp);
  let value: Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
  // Mark as recently used.
  if let Ok(file) = File::options().append(true).open(&path) {
    let _ = file.set_modified(SystemTime::now());
  }
  Some(CachedFile {
    filename: value.str("filename").into(),
    size: value.at("size").as_u64()? as usize,
    extracted: Extracted {
      kind: value.str("kind").into(),
      text: value.str("text").into(),
      parts: value.at("parts").as_u64().map(|n| n as usize),
      note: value.text("note").map(str::to_owned),
      ..Extracted::default()
    },
  })
}

pub fn put(key: &str, stamp: &str, file: &CachedFile) {
  static WRITES: AtomicUsize = AtomicUsize::new(0);
  let Some(dir) = config::cache_dir() else {
    return;
  };
  let extracted: &Extracted = &file.extracted;
  if extracted.image.is_some() || extracted.failed {
    return;
  }
  let value: Obj = obj! {
    "filename": file.filename, "size": file.size, "kind": extracted.kind,
    "text": extracted.text, "parts": extracted.parts, "note": extracted.note,
  };
  let written = create_private_dir(&dir).and_then(|()| {
    write_private(
      &entry_path(&dir, key, stamp),
      Value::from(value).to_string().as_bytes(),
    )
  });
  match written {
    // A full or read-only disk must not break reading the file itself.
    Err(error) => eprintln!("Text cache write failed: {error}"),
    Ok(()) => {
      if WRITES.fetch_add(1, Ordering::Relaxed) % 20 == 19 {
        prune(&dir, config::cache_max_bytes());
      }
    }
  }
}

/// Delete least recently used entries until the folder is under `max_bytes`.
fn prune(dir: &Path, max_bytes: u64) {
  let Ok(listing) = fs::read_dir(dir) else {
    return;
  };
  let mut entries: Vec<(SystemTime, u64, PathBuf)> = listing
    .flatten()
    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
    .filter_map(|e| {
      let meta = e.metadata().ok()?;
      Some((meta.modified().ok()?, meta.len(), e.path()))
    })
    .collect();
  let mut total: u64 = entries.iter().map(|(_, size, _)| size).sum();
  entries.sort();
  for (_, size, path) in entries {
    if total <= max_bytes {
      break;
    }
    if fs::remove_file(path).is_ok() {
      total -= size;
    }
  }
}
