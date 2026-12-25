//! download_file, and fetching a course file with the logged-in browser's cookies.
use std::path::{Component, Path, PathBuf};

use url::Url;

use super::dropbox::mime_by_extension;
use crate::{
  auth, bail,
  client::{Downloaded, Fetched, filename_from_disposition},
  config,
  drive_url::{Purpose, is_drive_url, origin},
  error::Result,
  extract::{basename, extension, extract_file},
  google,
  js::{self, Json, Obj},
  marshal::kilobytes,
};

/// An address on `host`, given whole or as a path.
pub fn full_url(url: &str, host: &str) -> Result<Url> {
  Ok(Url::parse(&if url.starts_with("http") {
    url.to_owned()
  } else {
    let slash: &str = if url.starts_with('/') { "" } else { "/" };
    format!("https://{host}{slash}{url}")
  })?)
}

/// Whether an address is on this host or one of its subdomains.
pub fn is_on(url: &Url, host: &str) -> bool {
  url.scheme() == "https"
    && url
      .host_str()
      .is_some_and(|h| h == host || h.ends_with(&format!(".{host}")))
}

/// Only fetch from the configured Brightspace host (or its subdomains). The request runs with
/// the logged-in browser's cookies, so an arbitrary URL would let a caller make this machine
/// fetch other sites or local-network addresses.
fn resolve_d2l_url(url: &str) -> Result<Url> {
  let host: String = config::d2l_host();
  let full: Url = full_url(url, &host)?;
  if !is_on(&full, &host.to_lowercase()) {
    bail!(
      "Refusing to download from {}: only https://{host} URLs are allowed.",
      origin(&full)
    );
  }
  Ok(full)
}

/// Fetch a file on the Brightspace host with the logged-in browser's cookies. For files under
/// /content/ (course files linked from topics), which the API token alone can't open.
pub async fn fetch_with_session(url: &str) -> Result<Downloaded> {
  let target: Url = resolve_d2l_url(url)?;
  let last: &str = target.path().rsplit('/').next().unwrap_or_default();
  let Some(name) = js::decode_uri_component(if last.is_empty() { "download" } else { last }) else {
    bail!("URI malformed");
  };
  auth::with_authenticated_browser(async |browser| {
    let got = browser.get(target.as_str(), 5).await?;
    if got.status >= 400 {
      bail!("Failed to download file: HTTP {}", got.status);
    }
    Ok(got.into_download(basename(&name)))
  })
  .await
}

/// The path with "." and ".." worked out, without touching the disk.
fn normalized(path: &Path) -> PathBuf {
  let mut out: PathBuf = PathBuf::new();
  for part in path.components() {
    match part {
      Component::CurDir => {}
      Component::ParentDir => {
        out.pop();
      }
      other => out.push(other),
    }
  }
  out
}

/// Where a file goes: a folder, and the file itself when the caller named one.
#[derive(Debug, PartialEq)]
struct Target {
  dir: PathBuf,
  file: Option<PathBuf>,
}

/// When D2L_DOWNLOAD_DIR is set, every file lands inside it and savePath must stay inside it
/// too. None means no restriction.
fn restricted_target(save_path: Option<&str>, root: Option<PathBuf>) -> Result<Option<Target>> {
  let Some(root) = root else {
    return Ok(None);
  };
  let base: PathBuf = normalized(&std::path::absolute(root)?);
  let Some(save_path) = save_path else {
    return Ok(Some(Target {
      dir: base,
      file: None,
    }));
  };
  let target: PathBuf = normalized(&base.join(save_path));
  if !target.starts_with(&base) {
    bail!("savePath must be inside {}", base.display());
  }
  Ok(Some(if target.is_dir() {
    Target {
      dir: target,
      file: None,
    }
  } else {
    Target {
      dir: target.parent().unwrap_or(&base).into(),
      file: Some(target),
    }
  }))
}

/// Where to write: honours D2L_DOWNLOAD_DIR, else savePath (folder or file), else ~/Downloads.
fn choose_target(save_path: Option<&str>, filename: &str) -> Result<PathBuf> {
  if let Some(target) = restricted_target(save_path, config::download_root())? {
    std::fs::create_dir_all(&target.dir)?;
    return Ok(target.file.unwrap_or_else(|| target.dir.join(filename)));
  }
  Ok(match save_path.map(Path::new) {
    Some(path) if path.is_dir() => path.join(filename),
    Some(path) if path.exists() => path.into(),
    _ => config::home().join("Downloads").join(filename),
  })
}

/// Add " (1)", " (2)", … before the extension until the name is free.
fn unique_path(target: PathBuf) -> PathBuf {
  let name: String = target
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  let ext: &str = extension(&name);
  let stem: &str = &name[..name.len() - ext.len()];
  (1..)
    .map(|n: u32| target.with_file_name(format!("{stem} ({n}){ext}")))
    .find(|p| !p.exists())
    .filter(|_| target.exists())
    .unwrap_or(target)
}

pub async fn download_file(args: &Obj) -> Result<String> {
  let (url, save_path): (&str, Option<&str>) = (args.str("url"), args.text("savePath"));
  // Fail before opening a browser if savePath is out of bounds.
  restricted_target(save_path, config::download_root())?;
  let file: Downloaded = if is_drive_url(url) {
    match google::fetch_drive_file(url, Purpose::Text).await? {
      Fetched::File(file) => file,
      Fetched::Note(listing) => bail!(
        "That link is a Google Drive folder, not a file. Use list_drive_folder to see what's in it.\n\n{listing}"
      ),
    }
  } else {
    fetch_with_session(url).await?
  };
  let path: PathBuf = unique_path(choose_target(save_path, &file.filename)?);
  std::fs::write(&path, &file.data)?;
  let name: String = path
    .file_name()
    .map(|n| n.to_string_lossy().into_owned())
    .unwrap_or_default();
  let ext: String = extension(&name).to_lowercase();
  let kind: &str = if file.content_type.contains("octet-stream") {
    mime_by_extension(&ext).unwrap_or(&file.content_type)
  } else {
    &file.content_type
  };
  let mut text: String = format!(
    "Downloaded: {name}\nPath: {}\nSize: {} KB\nType: {kind}",
    path.display(),
    kilobytes(file.data.len())
  );
  let read = extract_file(file.data, &format!("file{ext}"), "").await;
  let unreadable: bool = read.failed || read.kind == "unsupported" || read.kind == "image";
  if !unreadable && !read.text.is_empty() {
    text += &format!("\n\n--- File Content ---\n{}", read.text);
  }
  Ok(text)
}

/// The server's suggested file name, or `fallback`.
pub fn filename_or(disposition: &str, fallback: &str) -> String {
  let name: String = filename_from_disposition(disposition);
  if name.is_empty() {
    fallback.into()
  } else {
    name
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keeps_downloads_inside_the_folder() {
    let root = || Some(PathBuf::from("/tmp/d2l-none"));
    assert!(restricted_target(Some("../x"), root()).is_err());
    assert!(restricted_target(Some("/etc/passwd"), root()).is_err());
    assert!(restricted_target(Some("/tmp/d2l-none-more/x"), root()).is_err());
    let target: Target = restricted_target(Some("a/b.pdf"), root()).unwrap().unwrap();
    // Windows adds the drive letter.
    assert_eq!(target.dir, std::path::absolute("/tmp/d2l-none/a").unwrap());
  }

  #[test]
  fn only_the_schools_host() {
    let on = |url: &str| is_on(&full_url(url, "school.test").unwrap(), "school.test");
    assert!(on("/content/x") && on("https://a.school.test/x") && on("https://SCHOOL.test/"));
    assert!(!on("https://evilschool.test/x") && !on("http://school.test/"));
    assert!(!on("https://school.test@evil.example/"));
  }
}
