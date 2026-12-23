//! Optional helpers that use programs installed on the machine, when they are there:
//! LibreOffice (old Office files, and Office → PDF), Poppler's pdftoppm (PDF pages → PNG) and
//! Tesseract (text from pictures of scanned pages).
//!
//! Each returns None when its program is missing, so callers fall back to a note. Work happens
//! in a private temporary folder that is always deleted afterwards.
use std::{
  collections::HashMap,
  fs,
  os::unix::fs::DirBuilderExt,
  path::{Path, PathBuf},
  sync::{LazyLock, Mutex},
  time::Duration,
};

use rand::Rng;
use tokio::process::Command;

use crate::{error::Result, extract::extension, js::trim, re};

pub const TIMEOUT: Duration = Duration::from_secs(180);

/// A folder only this user can open, deleted when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
  pub fn new(prefix: &str) -> Result<Self> {
    let name: String = format!("{prefix}{:016x}", rand::rng().random::<u64>());
    let path: PathBuf = std::env::temp_dir().join(name);
    fs::DirBuilder::new().mode(0o700).create(&path)?;
    Ok(Self(path))
  }

  pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
    self.0.join(name)
  }
}

impl Drop for TempDir {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

/// Full path of a program on PATH (or a known install location).
pub fn find_program(name: &str) -> Option<PathBuf> {
  static FOUND: LazyLock<Mutex<HashMap<String, Option<PathBuf>>>> = LazyLock::new(Mutex::default);
  let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
  found
    .entry(name.into())
    .or_insert_with(|| {
      let on_path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).map(|d| d.join(name)).collect())
        .unwrap_or_default();
      let known: &[&str] = if name == "soffice" {
        &[
          "/Applications/LibreOffice.app/Contents/MacOS/soffice",
          "/usr/lib/libreoffice/program/soffice",
        ]
      } else {
        &[]
      };
      on_path
        .into_iter()
        .chain(known.iter().map(PathBuf::from))
        .find(|p| p.is_file())
    })
    .clone()
}

/// Run a program to its end. None when it fails or takes too long.
async fn run(command: &mut Command) -> Option<Vec<u8>> {
  let output = tokio::time::timeout(TIMEOUT, command.kill_on_drop(true).output())
    .await
    .ok()?
    .ok()?;
  output.status.success().then_some(output.stdout)
}

/// Convert a file with LibreOffice, e.g. ("lecture.ppt", "pptx") or ("notes.docx", "pdf").
pub async fn with_libre_office(data: &[u8], filename: &str, target: &str) -> Option<Vec<u8>> {
  let soffice: PathBuf = find_program("soffice").or_else(|| find_program("libreoffice"))?;
  let dir: TempDir = TempDir::new("d2l-mcp-").ok()?;
  let input: PathBuf = dir.join(format!("input{}", extension(filename)));
  fs::write(&input, data).ok()?;
  run(
    Command::new(soffice)
      .arg(format!(
        "-env:UserInstallation=file://{}",
        dir.join("profile").display()
      ))
      .args([
        "--headless",
        "--norestore",
        "--convert-to",
        target,
        "--outdir",
      ])
      .arg(dir.join("out"))
      .arg(input),
  )
  .await?;
  fs::read(dir.join("out").join(format!("input.{target}"))).ok()
}

/// Render PDF pages first..=last as PNGs at `dpi`, one after another through `each`, so only
/// one picture needs to be in memory. None when pdftoppm is missing or fails.
async fn render(
  pdf: &Path,
  dir: &TempDir,
  first: usize,
  last: usize,
  dpi: u32,
  gray: bool,
) -> Option<Vec<PathBuf>> {
  let mut command: Command = Command::new(find_program("pdftoppm")?);
  command.args(["-png", "-r", &dpi.to_string()]);
  command.args(["-f", &first.to_string(), "-l", &last.to_string()]);
  if gray {
    command.arg("-gray");
  }
  let prefix: String = format!("page{first}");
  run(command.arg(pdf).arg(dir.join(&prefix))).await?;
  // Named page-1.png or page-01.png depending on the page count.
  let mut pages: Vec<(usize, PathBuf)> = fs::read_dir(&dir.0)
    .ok()?
    .flatten()
    .filter_map(|entry| {
      let name: String = entry.file_name().into_string().ok()?;
      let number: &str = name
        .strip_prefix(&prefix)?
        .strip_prefix('-')?
        .strip_suffix(".png")?;
      Some((number.parse().ok()?, entry.path()))
    })
    .collect();
  pages.sort();
  Some(pages.into_iter().map(|(_, path)| path).collect())
}

pub async fn pdf_pages_to_png(
  pdf: &[u8],
  first: usize,
  last: usize,
  dpi: u32,
) -> Option<Vec<Vec<u8>>> {
  let dir: TempDir = TempDir::new("d2l-mcp-").ok()?;
  let input: PathBuf = dir.join("in.pdf");
  fs::write(&input, pdf).ok()?;
  let pages: Vec<PathBuf> = render(&input, &dir, first, last, dpi, false).await?;
  pages.iter().map(|page| fs::read(page).ok()).collect()
}

/// Text of the first pages of a scanned PDF. One page is rendered, read and deleted before the
/// next, so a 40-page scan needs no more memory or disk than one page. None when OCR can't run.
pub async fn ocr_pdf(pdf: &[u8], page_count: usize, max_pages: usize) -> Option<Vec<String>> {
  let tesseract: PathBuf = find_program("tesseract")?;
  find_program("pdftoppm")?;
  let dir: TempDir = TempDir::new("d2l-mcp-").ok()?;
  let input: PathBuf = dir.join("in.pdf");
  fs::write(&input, pdf).ok()?;
  let mut texts: Vec<String> = Vec::new();
  for number in 1..=page_count.min(max_pages) {
    let page: PathBuf = render(&input, &dir, number, number, 200, true)
      .await?
      .into_iter()
      .next()?;
    let text: Option<Vec<u8>> = run(Command::new(&tesseract).arg(&page).arg("stdout")).await;
    let text: String = text.map_or_else(String::new, |t| String::from_utf8_lossy(&t).into_owned());
    texts.push(trim(&re!(r"\f").replace_all(&text, "")).into());
    let _ = fs::remove_file(page);
  }
  Some(texts)
}
