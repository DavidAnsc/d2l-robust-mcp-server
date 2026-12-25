//! PDF text through PDFium, read in a short-lived copy of this program.
//!
//! Why a second process: PDFium keeps the memory it used (about 60 MB after a big slide deck),
//! and a damaged file that crashes it must not take the server down. The copy reads the PDF from
//! its input, prints the pages as a JSON array and ends, which gives everything back.
use std::{
  io::{Read, Write},
  path::PathBuf,
  process::{ExitCode, Stdio},
  sync::LazyLock,
};

use pdfium_render::prelude::Pdfium;
use tokio::{io::AsyncWriteExt, process::Command};

use crate::{
  bail, config,
  error::{Error, Result},
  js::trim,
  re,
};

/// The argument that makes this program the short-lived copy.
pub const ARGUMENT: &str = "--read-pdf";

fn library() -> PathBuf {
  config::var("PDFIUM_LIB").map_or_else(
    || {
      let name: &str = if cfg!(target_os = "macos") {
        "libpdfium.dylib"
      } else if cfg!(windows) {
        "pdfium.dll"
      } else {
        "libpdfium.so"
      };
      std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .unwrap_or_else(|| name.into())
    },
    Into::into,
  )
}

/// The copy's whole job: PDF bytes in, a JSON array of page texts out.
pub fn read_stdin() -> ExitCode {
  let read = || -> std::result::Result<String, String> {
    let mut data: Vec<u8> = Vec::new();
    std::io::stdin()
      .read_to_end(&mut data)
      .map_err(|e| e.to_string())?;
    let bindings = Pdfium::bind_to_library(library())
      .map_err(|e| format!("PDFium could not be loaded ({e})"))?;
    let pdfium: Pdfium = Pdfium::new(bindings);
    let doc = pdfium
      .load_pdf_from_byte_vec(data, None)
      .map_err(|e| e.to_string())?;
    let mut pages: Vec<String> = Vec::new();
    for page in doc.pages().iter() {
      // Marks a hyphen at a line end with U+0002 and ends lines with CRLF.
      let text: String = page
        .text()
        .map_err(|e| e.to_string())?
        .all()
        .replace('\u{2}', "-\n")
        .replace("\r\n", "\n");
      pages.push(trim(&re!(r"[ \t]+\n").replace_all(&text, "\n")).into());
    }
    serde_json::to_string(&pages).map_err(|e| e.to_string())
  };
  match read() {
    Ok(json) => {
      let sent = std::io::stdout().write_all(json.as_bytes());
      ExitCode::from(u8::from(sent.is_err()))
    }
    Err(message) => {
      eprint!("{message}");
      ExitCode::FAILURE
    }
  }
}

/// The text of every page.
pub async fn pages(data: Vec<u8>) -> Result<Vec<String>> {
  // Found once at start, so replacing the program on disk doesn't stop a running server.
  static PROGRAM: LazyLock<PathBuf> = LazyLock::new(|| {
    if cfg!(target_os = "linux") {
      "/proc/self/exe".into()
    } else {
      std::env::current_exe().unwrap_or_default()
    }
  });
  let mut child = Command::new(&*PROGRAM)
    .arg(ARGUMENT)
    .env("PDFIUM_LIB", library())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()?;
  if let Some(mut input) = child.stdin.take() {
    // A copy that failed early closes its input; its own message says why.
    let _ = input.write_all(&data).await;
  }
  drop(data);
  let output = tokio::time::timeout(crate::convert::TIMEOUT, child.wait_with_output())
    .await
    .map_err(|_| Error::new("reading the PDF timed out"))??;
  if !output.status.success() {
    let message: String = String::from_utf8_lossy(&output.stderr).into_owned();
    bail!(
      "{}",
      if message.is_empty() {
        "the PDF reader stopped unexpectedly"
      } else {
        &message
      }
    );
  }
  Ok(serde_json::from_slice(&output.stdout)?)
}
