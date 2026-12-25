//! Turning a downloaded file into something a model can read.
//!
//! Text comes out of PDF, Word (.docx), PowerPoint (.pptx), Excel (.xlsx), HTML and plain-text
//! files. Images come back as images. Anything else gets a short note saying what it is.
use std::io::{Cursor, Read};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures::{FutureExt, future::BoxFuture};
use zip::ZipArchive;

use crate::{
  bail, config, convert, docx,
  error::{Error, Result},
  js::{self, to_fixed, trim},
  pdf, re,
};

#[derive(Clone, Default)]
pub struct Extracted {
  /// pdf, docx, pptx, xlsx, html, text, image, zip or unsupported.
  pub kind: String,
  /// Readable text (for images and unsupported files, a one-line note).
  pub text: String,
  /// For images: the bytes as base64, with their MIME type.
  pub image: Option<(String, String)>,
  /// Pages (PDF), slides (PPTX) or sheets (XLSX), when known.
  pub parts: Option<usize>,
  /// A remark for the reader, e.g. that a PDF looks scanned.
  pub note: Option<String>,
  /// True when the file couldn't be parsed (the text then says why).
  pub failed: bool,
}

impl Extracted {
  fn new(kind: &str, text: impl Into<String>) -> Self {
    Self {
      kind: kind.into(),
      text: text.into(),
      ..Self::default()
    }
  }
}

const TEXT_EXTENSIONS: &str = " .txt .md .csv .tsv .json .xml .yaml .yml .css .js .ts .py .java .c .cpp .h .hpp .cs .go .rs .rb .php .sql .r .m .ipynb .tex .bib .log .sh .ini .toml .srt .vtt ";
/// Images larger than this are described, not returned, to keep answers a sane size.
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

/// The file's last path segment.
pub fn basename(path: &str) -> &str {
  path
    .trim_end_matches('/')
    .rsplit('/')
    .next()
    .unwrap_or_default()
}

/// The extension with its dot, or "" (a leading dot doesn't count).
pub fn extension(filename: &str) -> &str {
  let name: &str = basename(filename);
  match name.rfind('.') {
    Some(at) if at > 0 => &name[at..],
    _ => "",
  }
}

pub fn image_type(ext: &str) -> Option<&'static str> {
  Some(match ext {
    ".png" => "image/png",
    ".jpg" | ".jpeg" => "image/jpeg",
    ".gif" => "image/gif",
    ".webp" => "image/webp",
    _ => return None,
  })
}

/// What LibreOffice can turn an old or foreign file into.
fn convertible(ext: &str) -> Option<&'static str> {
  Some(match ext {
    ".doc" | ".rtf" | ".odt" | ".wpd" | ".pages" => "docx",
    ".ppt" | ".pps" | ".odp" => "pptx",
    ".xls" | ".ods" => "xlsx",
    _ => return None,
  })
}

/// What a file is, from its name, its Content-Type and its first bytes.
fn detect_kind(data: &[u8], filename: &str, content_type: &str) -> &'static str {
  let ext: String = extension(filename).to_lowercase();
  let ext: &str = &ext;
  let kind: String = content_type.to_lowercase();
  if data.starts_with(b"%PDF") || ext == ".pdf" || kind.contains("application/pdf") {
    "pdf"
  } else if ext == ".docx" || kind.contains("wordprocessingml") {
    "docx"
  } else if ext == ".pptx" || kind.contains("presentationml") {
    "pptx"
  } else if ext == ".xlsx" || kind.contains("spreadsheetml") {
    "xlsx"
  } else if image_type(ext).is_some() || re!(r"^image/(png|jpeg|gif|webp)").is_match(&kind) {
    "image"
  } else if ext == ".html" || ext == ".htm" || kind.contains("text/html") {
    "html"
  } else if (!ext.is_empty() && TEXT_EXTENSIONS.contains(&format!(" {ext} ")))
    || kind.starts_with("text/")
    || kind.contains("json")
  {
    "text"
  } else if convertible(ext).is_some() {
    "unsupported"
  } else if ext == ".zip" || data.starts_with(b"PK") {
    "zip"
  } else {
    "unsupported"
  }
}

pub fn decode_entities(s: &str) -> String {
  re!(r"(?i)&(#x[0-9a-f]+|#[0-9]+|[a-z]+);")
    .replace_all(s, |m: &regex::Captures<'_>| {
      let code: String = m[1].to_lowercase();
      let number: Option<u32> = match code.strip_prefix('#') {
        Some(hex) if hex.starts_with('x') => u32::from_str_radix(&hex[1..], 16).ok(),
        Some(decimal) => decimal.parse().ok(),
        None => None,
      };
      let named: &str = match code.as_str() {
        "nbsp" => " ",
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "bull" => "•",
        "copy" => "©",
        "deg" => "°",
        _ => &m[0],
      };
      number
        .filter(|n| *n > 0)
        .and_then(char::from_u32)
        .map_or_else(|| named.to_owned(), String::from)
    })
    .into_owned()
}

/// Without `<script>…</script>`, `<style>`, `<noscript>` and `<head>`.
fn without_hidden_elements(html: &str) -> String {
  let mut out: String = String::with_capacity(html.len());
  let mut rest: &str = html;
  while let Some(m) = re!(r"(?i)<(script|style|noscript|head)").captures(rest) {
    let (whole, name) = (m.get(0).map_or(0..0, |w| w.range()), m[1].to_lowercase());
    let closing = match name.as_str() {
      "script" => re!(r"(?i)</script>"),
      "style" => re!(r"(?i)</style>"),
      "noscript" => re!(r"(?i)</noscript>"),
      _ => re!(r"(?i)</head>"),
    };
    out.push_str(&rest[..whole.start]);
    rest = match closing.find(&rest[whole.end..]) {
      Some(end) => &rest[whole.end + end.end()..],
      None => {
        // Not closed (or a longer name such as <header>): keep it and look further on.
        out.push_str(&rest[whole.clone()]);
        &rest[whole.end..]
      }
    };
  }
  out.push_str(rest);
  out
}

/// HTML to readable text: drops scripts and styles, keeps line structure (paragraphs, headings,
/// list items, table rows) and link targets.
pub fn html_to_text(html: &str) -> String {
  type Caps<'a> = regex::Captures<'a>;
  let text: String = without_hidden_elements(html);
  let text = re!(r"(?s)<!--.*?-->").replace_all(&text, "");
  let text = re!(r#"(?is)<a\s[^>]*href\s*=\s*["']([^"']+)["'][^>]*>(.*?)</a>"#).replace_all(
    &text,
    |m: &Caps<'_>| {
      let label = re!(r"<[^>]*>").replace_all(&m[2], "");
      let label: &str = trim(&label);
      if label.is_empty() || label == &m[1] {
        m[1].to_owned()
      } else {
        format!("{label} ({})", &m[1])
      }
    },
  );
  let text = re!(r"(?i)<img\s[^>]*>").replace_all(&text, |m: &Caps<'_>| {
    let value = |re: &regex::Regex| {
      re.captures(&m[0])
        .map(|c| trim(&c[1]).to_owned())
        .filter(|v| !v.is_empty())
    };
    let alt: Option<String> = value(re!(r#"(?i)\salt\s*=\s*["']([^"']*)["']"#));
    let src: Option<String> = value(re!(r#"(?i)\ssrc\s*=\s*["']([^"']*)["']"#));
    if alt.is_none() && src.is_none() {
      return String::new();
    }
    let alt: String = alt.map_or(String::new(), |a| format!(": {a}"));
    // Data URIs are the image itself; far too long to print.
    let place: String = src
      .filter(|s| !s.starts_with("data:"))
      .map_or(String::new(), |s| format!(" ({s})"));
    format!("[Image{alt}{place}]")
  });
  let text = re!(r"(?i)<h([1-6])[^>]*>").replace_all(&text, |m: &Caps<'_>| {
    format!("\n\n{} ", "#".repeat(m[1].parse().unwrap_or(1)))
  });
  let text = re!(r"(?i)<li[^>]*>").replace_all(&text, "\n- ");
  let text = re!(r"(?i)<br\s*/?>").replace_all(&text, "\n");
  let text = re!(r"(?i)</(p|div|h[1-6]|tr|ul|ol|table|section|article|blockquote|pre)>")
    .replace_all(&text, "\n");
  let text = re!(r"(?i)</t[dh]>").replace_all(&text, "\t");
  let text = re!(r"<[^>]*>").replace_all(&text, "");
  let text: String = decode_entities(&text);
  let text = re!(r"\r\n?").replace_all(&text, "\n");
  let text = re!(r"[ \t]+\n").replace_all(&text, "\n");
  trim(&re!(r"\n{3,}").replace_all(&text, "\n\n")).into()
}

async fn pdf_text(data: Vec<u8>) -> Result<Extracted> {
  // OCR needs the bytes again, but only a small scan-like file gets that far.
  let mut pages: Vec<String> = pdf::pages(data.clone()).await?;
  let count: usize = pages.len();
  let mut note: Option<String> = None;
  // Under ~20 characters a page usually means the pages are pictures (a scan).
  if pages.iter().map(|p| js::len(p)).sum::<usize>() < count * 20 {
    let max: usize = config::ocr_max_pages();
    let ocr: Option<Vec<String>> = if config::ocr_enabled() {
      convert::ocr_pdf(&data, count, max).await
    } else {
      None
    };
    note = Some(
      match ocr.filter(|texts| texts.iter().any(|t| !t.is_empty())) {
        Some(texts) => {
          for (page, text) in pages.iter_mut().zip(texts) {
            *page = text;
          }
          let cut: String = if count > max {
            format!(" Only the first {max} of {count} pages were recognized (D2L_OCR_MAX_PAGES).")
          } else {
            String::new()
          };
          format!(
            "This PDF is scanned; its text was recognized by OCR and may contain mistakes.{cut}"
          )
        }
        None => format!(
          "Little or no text found: this PDF is probably scanned images.{} or read pages as pictures with read_file asImages=true.",
          if config::ocr_enabled() {
            " Install tesseract and poppler (pdftoppm) on the server to have it read by OCR,"
          } else {
            ""
          }
        ),
      },
    );
  }
  let body: Vec<String> = pages
    .iter()
    .enumerate()
    .map(|(i, text)| format!("--- Page {} ---\n{text}", i + 1))
    .collect();
  Ok(Extracted {
    parts: Some(count),
    note,
    ..Extracted::new("pdf", body.join("\n\n"))
  })
}

type Zip<'a> = ZipArchive<Cursor<&'a [u8]>>;

fn open_zip(data: &[u8]) -> Result<Zip<'_>> {
  ZipArchive::new(Cursor::new(data)).map_err(|e| Error::new(e.to_string()))
}

fn entry(zip: &mut Zip<'_>, name: &str) -> Option<Vec<u8>> {
  let mut out: Vec<u8> = Vec::new();
  zip.by_name(name).ok()?.read_to_end(&mut out).ok()?;
  Some(out)
}

fn entry_text(zip: &mut Zip<'_>, name: &str) -> Option<String> {
  entry(zip, name).map(|data| String::from_utf8_lossy(&data).into_owned())
}

/// Entries such as ppt/slides/slide12.xml, in number order.
fn numbered(zip: &Zip<'_>, folder: &str, stem: &str) -> Vec<String> {
  let mut found: Vec<(u64, String)> = zip
    .file_names()
    .filter_map(|name| {
      let number: &str = name
        .strip_prefix(folder)?
        .strip_prefix(stem)?
        .strip_suffix(".xml")?;
      let digits: bool = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
      Some((number.parse().ok().filter(|_| digits)?, name.to_owned()))
    })
    .collect();
  found.sort();
  found.into_iter().map(|(_, name)| name).collect()
}

fn slides(zip: &Zip<'_>) -> Vec<String> {
  numbered(zip, "ppt/slides/", "slide")
}

fn relationships(zip: &mut Zip<'_>, slide: &str) -> String {
  let name: String = format!("{}.rels", slide.replace("slides/", "slides/_rels/"));
  entry_text(zip, &name).unwrap_or_default()
}

fn docx_text(data: &[u8]) -> Result<Extracted> {
  let mut zip: Zip<'_> = open_zip(data)?;
  let main: String = entry_text(&mut zip, "_rels/.rels")
    .and_then(|rels| {
      re!(r"<Relationship\s[^>]*>")
        .find_iter(&rels)
        .find(|m| m.as_str().contains("/officeDocument\""))
        .and_then(|m| re!(r#"Target="/?([^"]+)""#).captures(m.as_str()))
        .map(|c| c[1].to_owned())
    })
    .filter(|name| zip.index_for_name(name).is_some())
    .unwrap_or_else(|| "word/document.xml".into());
  let Some(xml) = entry_text(&mut zip, &main) else {
    bail!("Could not find main document part. Are you sure this is a valid .docx file?");
  };
  Ok(Extracted::new("docx", trim(&docx::text(&xml)?)))
}

/// The text of a slide or its notes, one line per paragraph.
fn drawing_text(xml: &str) -> String {
  let lines: Vec<String> = xml
    .split("</a:p>")
    .map(|p| {
      let text: String = re!(r"<a:t>([^<]*)</a:t>")
        .captures_iter(p)
        .map(|c| c[1].to_owned())
        .collect();
      trim(&decode_entities(&text)).to_owned()
    })
    .filter(|line| !line.is_empty())
    .collect();
  lines.join("\n")
}

fn pptx_text(data: &[u8]) -> Result<Extracted> {
  let mut zip: Zip<'_> = open_zip(data)?;
  let names: Vec<String> = slides(&zip);
  let mut out: Vec<String> = Vec::new();
  for (i, slide) in names.iter().enumerate() {
    let xml: String = entry_text(&mut zip, slide).unwrap_or_default();
    let mut section: String = format!("--- Slide {} ---\n{}", i + 1, drawing_text(&xml));
    // Speaker notes: the slide's relationships file points at its notes part.
    let rels: String = relationships(&mut zip, slide);
    if let Some(m) = re!(r#"Target="\.\./notesSlides/(notesSlide[0-9]+\.xml)""#).captures(&rels)
      && let Some(notes) = entry_text(&mut zip, &format!("ppt/notesSlides/{}", &m[1]))
    {
      // Notes parts also hold the slide number placeholder; drop bare numbers.
      let text: String = drawing_text(&notes);
      let kept: Vec<&str> = text
        .split('\n')
        .filter(|l| !l.bytes().all(|b| b.is_ascii_digit()))
        .collect();
      if !kept.is_empty() {
        section.push_str(&format!("\n[Speaker notes]\n{}", kept.join("\n")));
      }
    }
    out.push(section);
  }
  Ok(Extracted {
    parts: Some(names.len()),
    ..Extracted::new("pptx", out.join("\n\n"))
  })
}

/// "B" → column index 1.
fn column_index(letters: &str) -> usize {
  letters
    .bytes()
    .fold(0_usize, |n, c| {
      n.saturating_mul(26)
        .saturating_add(usize::from(c - b'A') + 1)
    })
    .saturating_sub(1)
}

/// The last column Excel has; a made-up reference past it must not make us fill memory.
const MAX_COLUMN: usize = 16_383;

fn xlsx_text(data: &[u8]) -> Result<Extracted> {
  let mut zip: Zip<'_> = open_zip(data)?;
  let inner = |re: &regex::Regex, xml: &str| -> String {
    re.captures_iter(xml).map(|c| c[1].to_owned()).collect()
  };
  let shared_xml: String = entry_text(&mut zip, "xl/sharedStrings.xml").unwrap_or_default();
  let mut shared: Vec<String> = shared_xml
    .split("</si>")
    .map(|si| decode_entities(&inner(re!(r"<t[^>]*>([^<]*)</t>"), si)))
    .collect();
  shared.pop();
  drop(shared_xml);

  let workbook: String = entry_text(&mut zip, "xl/workbook.xml").unwrap_or_default();
  let names: Vec<String> = re!(r#"<sheet [^>]*name="([^"]*)""#)
    .captures_iter(&workbook)
    .map(|c| decode_entities(&c[1]))
    .collect();
  let sheets: Vec<String> = numbered(&zip, "xl/worksheets/", "sheet");
  let mut out: Vec<String> = Vec::new();
  for (i, sheet) in sheets.iter().enumerate() {
    let xml: String = entry_text(&mut zip, sheet).unwrap_or_default();
    let mut rows: Vec<String> = Vec::new();
    for row in re!(r"(?s)<row[^>]*>(.*?)</row>").captures_iter(&xml) {
      let mut cells: Vec<String> = Vec::new();
      for c in re!(r"(?s)<c ([^>]*?)(?:/>|>(.*?)</c>)").captures_iter(&row[1]) {
        let content: &str = c.get(2).map_or("", |m| m.as_str());
        let column: Option<usize> = re!(r#"r="([A-Z]+)[0-9]+""#)
          .captures(&c[1])
          .map(|m| column_index(&m[1]));
        let kind = re!(r#"t="([^"]+)""#).captures(&c[1]);
        let v: Option<String> = re!(r"<v>([^<]*)</v>")
          .captures(content)
          .map(|m| m[1].to_owned());
        let value: String = match (kind.as_ref().map(|k| &k[1]), v) {
          (Some("s"), Some(v)) => v
            .parse::<usize>()
            .ok()
            .and_then(|n| shared.get(n).cloned())
            .unwrap_or_default(),
          (Some("inlineStr"), _) => re!(r"<t[^>]*>([^<]*)</t>")
            .captures(content)
            .map_or(String::new(), |m| decode_entities(&m[1])),
          (_, Some(v)) => decode_entities(&v),
          _ => String::new(),
        };
        let column: usize = column.unwrap_or(cells.len());
        if column > MAX_COLUMN {
          continue;
        }
        if cells.len() <= column {
          cells.resize(column + 1, String::new());
        }
        cells[column] = value.replace(['\t', '\n'], " ");
      }
      if cells.iter().any(|c| !c.is_empty()) {
        rows.push(cells.join("\t"));
      }
    }
    let name: String = names
      .get(i)
      .cloned()
      .unwrap_or_else(|| format!("Sheet {}", i + 1));
    out.push(format!("--- Sheet: {name} ---\n{}", rows.join("\n")));
  }
  Ok(Extracted {
    parts: Some(sheets.len()),
    ..Extracted::new("xlsx", out.join("\n\n"))
  })
}

/// Inner files of a zip worth reading, and how much of them.
const ZIP_MAX_FILES: usize = 25;
const ZIP_MAX_CHARS: usize = 300_000;
const ZIP_MAX_ENTRY_BYTES: u64 = 20 * 1024 * 1024;

/// A zip's file list, then the text of the readable files inside it (handouts, SCORM packages,
/// starter code). Nested zips are only listed.
async fn zip_contents(data: &[u8], depth: usize) -> Result<Extracted> {
  let mut zip: Zip<'_> = open_zip(data)?;
  let files: Vec<String> = zip
    .file_names()
    .filter(|name| !name.ends_with('/') && !name.starts_with("__MACOSX/"))
    .map(str::to_owned)
    .collect();
  let scorm: bool = zip.index_for_name("imsmanifest.xml").is_some();
  let what: &str = if scorm {
    "SCORM package"
  } else {
    "Zip archive"
  };
  let mut out: Vec<String> = vec![format!(
    "{what} with {} files:\n{}",
    files.len(),
    files.join("\n")
  )];
  if depth > 0 {
    return Ok(Extracted::new("zip", out.remove(0)));
  }

  let skip = re!(r"(?i)\.(js|css|map|woff2?|ttf|eot|svg|png|jpe?g|gif|webp|ico|swf|xsd|dtd|xml)$");
  let (mut chars, mut read): (usize, usize) = (0, 0);
  for name in files
    .iter()
    .filter(|n| !skip.is_match(n) && detect_kind(&[], n, "") != "unsupported")
  {
    if read >= ZIP_MAX_FILES || chars >= ZIP_MAX_CHARS {
      out.push(format!(
        "(Stopped after {read} files; read the others separately.)"
      ));
      break;
    }
    if zip
      .by_name(name)
      .is_ok_and(|f| f.size() > ZIP_MAX_ENTRY_BYTES)
    {
      continue;
    }
    let bytes: Vec<u8> =
      entry(&mut zip, name).ok_or_else(|| Error::new(format!("{name} is damaged")))?;
    let inner: Extracted = extract_at_depth(bytes, basename(name), "", depth + 1).await;
    if inner.image.is_some() || inner.kind == "unsupported" || trim(&inner.text).is_empty() {
      continue;
    }
    let body: &str = js::slice(&inner.text, 0, ZIP_MAX_CHARS - chars);
    chars += js::len(body);
    read += 1;
    out.push(format!("=== {name} ===\n{body}"));
  }
  Ok(Extracted {
    note: scorm
      .then(|| "SCORM package: the readable pages inside it are shown below the file list.".into()),
    ..Extracted::new("zip", out.join("\n\n"))
  })
}

/// Word, PowerPoint and Excel files are zips; without a name or type, look inside to tell.
fn sniff_office_zip(data: &[u8]) -> &'static str {
  let Ok(zip) = open_zip(data) else {
    return "zip";
  };
  [
    ("word/document.xml", "docx"),
    ("ppt/presentation.xml", "pptx"),
    ("xl/workbook.xml", "xlsx"),
  ]
  .iter()
  .find(|(name, _)| zip.index_for_name(name).is_some())
  .map_or("zip", |(_, kind)| kind)
}

/// Readable content from a file's bytes. Never fails for a bad file: it says so instead.
pub async fn extract_file(data: Vec<u8>, filename: &str, content_type: &str) -> Extracted {
  extract_at_depth(data, filename, content_type, 0).await
}

fn extract_at_depth<'a>(
  data: Vec<u8>,
  filename: &'a str,
  content_type: &'a str,
  depth: usize,
) -> BoxFuture<'a, Extracted> {
  async move {
    let ext: String = extension(filename).to_lowercase();
    let target: Option<&str> = convertible(&ext);
    if let Some(target) = target.filter(|_| depth == 0)
      && let Some(converted) = convert::with_libre_office(&data, filename, target).await
    {
      let name: &str = basename(filename);
      let stem: &str = name.strip_suffix(&ext).unwrap_or(name);
      let result: Extracted =
        extract_at_depth(converted, &format!("{stem}.{target}"), "", depth + 1).await;
      let more: String = result
        .note
        .as_ref()
        .map_or(String::new(), |n| format!(" {n}"));
      return Extracted {
        note: Some(format!("Converted from {ext} with LibreOffice.{more}")),
        ..result
      };
    }
    let audio = re!(r"(?i)\.(mp3|m4a|wav|ogg|aac|flac)$");
    if audio.is_match(filename)
      || re!(r"(?i)\.(mp4|m4v|mov|webm|avi|mkv|wmv)$").is_match(filename)
    {
      let what: &str = if audio.is_match(filename) {
        "audio"
      } else {
        "a video"
      };
      return Extracted::new(
        "unsupported",
        format!(
          "{filename} is {what}: it has no text. Look for a transcript or captions file (.vtt or .srt) next to it in the course content."
        ),
      );
    }
    let mut kind: &str = detect_kind(&data, filename, content_type);
    if kind == "zip" {
      kind = sniff_office_zip(&data);
    }
    let result: Result<Extracted> = match kind {
      "pdf" => pdf_text(data).await,
      "docx" => docx_text(&data),
      "pptx" => pptx_text(&data),
      "xlsx" => xlsx_text(&data),
      "html" => Ok(Extracted::new(
        "html",
        html_to_text(&String::from_utf8_lossy(&data)),
      )),
      "text" => Ok(Extracted::new("text", String::from_utf8_lossy(&data))),
      "zip" => zip_contents(&data, depth).await,
      "image" => Ok(image(&data, filename, &ext, content_type)),
      _ => {
        let hint: String = target.map_or(String::new(), |t| {
          format!(
            " {ext} files can be read when LibreOffice is installed on the server; otherwise ask the instructor for a {t} or PDF version."
          )
        });
        let served: &str = if content_type.is_empty() {
          "unknown type"
        } else {
          content_type
        };
        Ok(Extracted::new(
          "unsupported",
          format!("Can't extract text from {filename} ({served}).{hint}"),
        ))
      }
    };
    result.unwrap_or_else(|error| Extracted {
      failed: true,
      ..Extracted::new(kind, format!("Could not read {filename} as {kind}: {error}"))
    })
  }
  .boxed()
}

fn image(data: &[u8], filename: &str, ext: &str, content_type: &str) -> Extracted {
  if data.len() > MAX_IMAGE_BYTES {
    let size: String = to_fixed(data.len() as f64 / 1_048_576.0, 1);
    return Extracted::new(
      "image",
      format!("Image {filename} is {size} MB, too large to return."),
    );
  }
  let served: &str = content_type.split(';').next().unwrap_or_default();
  let mime: &str = image_type(ext).unwrap_or(if served.is_empty() {
    "image/png"
  } else {
    served
  });
  Extracted {
    image: Some((STANDARD.encode(data), mime.into())),
    ..Extracted::new("image", format!("Image: {filename}"))
  }
}

/// "12 slides", "4 pages" or "3 sheets" for a file that has countable parts; "" otherwise.
pub fn parts_label(extracted: &Extracted) -> String {
  let unit: &str = match extracted.kind.as_str() {
    "pdf" => "pages",
    "pptx" => "slides",
    "xlsx" => "sheets",
    _ => return String::new(),
  };
  extracted
    .parts
    .map_or(String::new(), |n| format!("{n} {unit}"))
}

/// One window of a long text, and where the next one starts (None at the end). Offsets count as
/// JavaScript does.
pub fn slice_text(text: &str, offset: usize, max_chars: usize) -> (&str, Option<usize>) {
  let total: usize = js::len(text);
  let start: usize = offset.min(total);
  let end: usize = total.min(start + max_chars);
  let from: usize = js::byte_at(text, start);
  if end == total {
    return (&text[from..], None);
  }
  let window: &str = js::slice(&text[from..], 0, end - start);
  let mut to: usize = from + window.len();
  // Prefer to cut at a line break near the end of the window.
  let line_break: Option<usize> = if text[to..].starts_with('\n') {
    Some(to)
  } else {
    window.rfind('\n').map(|at| from + at)
  };
  if let Some(at) = line_break
    && js::len(&text[from..at]) as f64 > max_chars as f64 * 0.8
  {
    to = at + 1;
  }
  let slice: &str = &text[from..to];
  let next: usize = start + js::len(slice);
  (slice, (next < total).then_some(next))
}

/// A picture of one page or slide.
pub struct PagePicture {
  pub page: usize,
  pub mime: String,
  pub data: Vec<u8>,
}

/// "3", "2-5", "1,4,7-9" → sorted page numbers, at most `limit` of them.
pub fn parse_page_range(spec: Option<&str>, limit: usize) -> Result<Vec<usize>> {
  let Some(spec) = spec.filter(|s| !trim(s).is_empty()) else {
    return Ok((1..=limit).collect());
  };
  let mut pages: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
  for part in spec.split(',') {
    let range = re!(r"^([0-9]+)(?:\s*-\s*([0-9]+))?$").captures(trim(part));
    let bounds = range.and_then(|m| {
      let a: usize = m[1].parse().ok()?;
      let b: usize = m.get(2).map_or(Some(a), |b| b.as_str().parse().ok())?;
      Some((a.min(b), a.max(b)))
    });
    let Some((first, last)) = bounds else {
      bail!("pages must look like \"3\", \"2-5\" or \"1,4,7-9\"; got \"{spec}\".");
    };
    pages.extend((first.max(1)..=last).take(1000_usize.saturating_sub(pages.len())));
  }
  Ok(pages.into_iter().take(limit).collect())
}

/// The images embedded in each of the given slides (when slides can't be rendered).
fn slide_media(data: &[u8], pages: &[usize]) -> Result<Vec<PagePicture>> {
  let mut zip: Zip<'_> = open_zip(data)?;
  let names: Vec<String> = slides(&zip);
  let mut out: Vec<PagePicture> = Vec::new();
  for page in pages {
    let Some(slide) = names.get(page - 1) else {
      continue;
    };
    let rels: String = relationships(&mut zip, slide);
    for m in re!(r#"(?i)Target="\.\./media/([^"]+\.(png|jpe?g|gif|webp))""#).captures_iter(&rels) {
      if let Some(bytes) = entry(&mut zip, &format!("ppt/media/{}", &m[1]))
        && bytes.len() <= MAX_IMAGE_BYTES
      {
        let mime: &str = image_type(&extension(&m[1]).to_lowercase()).unwrap_or("image/png");
        out.push(PagePicture {
          page: *page,
          mime: mime.into(),
          data: bytes,
        });
      }
    }
  }
  Ok(out)
}

/// Pictures of the given pages (PDF) or slides (PowerPoint; also Word and Excel pages). Without
/// the programs to render them, PowerPoint falls back to the images embedded in each slide. A
/// note comes back (as the inner Err) when nothing works.
pub async fn page_pictures(
  data: Vec<u8>,
  filename: &str,
  content_type: &str,
  pages: &[usize],
) -> Result<std::result::Result<Vec<PagePicture>, String>> {
  let mut kind: &str = detect_kind(&data, filename, content_type);
  if kind == "zip" {
    kind = sniff_office_zip(&data);
  }
  if kind == "image" {
    return Ok(Err(
      "This file is already an image: read it without asImages.".into(),
    ));
  }
  let ext: String = extension(filename).to_lowercase();
  let office: bool = ["docx", "pptx", "xlsx"].contains(&kind) || convertible(&ext).is_some();
  let converted: Option<Vec<u8>> = if kind != "pdf" && office {
    convert::with_libre_office(&data, filename, "pdf").await
  } else {
    None
  };
  let pdf: Option<&[u8]> = if kind == "pdf" {
    Some(&data)
  } else {
    converted.as_deref()
  };
  if let Some(pdf) = pdf.filter(|_| convert::find_program("pdftoppm").is_some()) {
    let mut out: Vec<PagePicture> = Vec::new();
    // Render runs of consecutive pages in one call each.
    for run in pages.chunk_by(|a, b| b - a == 1) {
      let pngs: Vec<Vec<u8>> = convert::pdf_pages_to_png(pdf, run[0], run[run.len() - 1], 100)
        .await
        .unwrap_or_default();
      out.extend(pngs.into_iter().enumerate().map(|(k, data)| PagePicture {
        page: run[0] + k,
        mime: "image/png".into(),
        data,
      }));
    }
    return Ok(if out.is_empty() {
      Err("Those pages are past the end of the file.".into())
    } else {
      Ok(out)
    });
  }
  if kind == "pptx" {
    let media: Vec<PagePicture> = slide_media(&data, pages)?;
    return Ok(if media.is_empty() {
      Err("Rendering slides needs LibreOffice and poppler (pdftoppm) on the server, and these slides have no embedded pictures.".into())
    } else {
      Ok(media)
    });
  }
  let needs: &str = if kind == "pdf" {
    "poppler (pdftoppm)"
  } else {
    "LibreOffice and poppler (pdftoppm)"
  };
  Ok(Err(format!(
    "Pictures of pages need {needs} installed on the server."
  )))
}

#[cfg(test)]
mod tests {
  use std::io::Write;

  use super::*;

  #[test]
  fn html_keeps_structure_and_links() {
    let html: &str = "<head><title>x</title></head><h2>Hi</h2><p>See <a href='/a'>this</a></p><ul><li>one<li>two</ul><script>bad()</script>";
    assert_eq!(html_to_text(html), "## Hi\nSee this (/a)\n\n- one\n- two");
  }

  #[test]
  fn an_unclosed_or_longer_tag_name_is_kept() {
    assert_eq!(html_to_text("<header>Top</header><p>a</p>"), "Topa");
  }

  #[test]
  fn windows_end_at_line_breaks() {
    let text: String = format!("{}\n{}", "a".repeat(9), "b".repeat(9));
    assert_eq!(slice_text(&text, 0, 11), ("aaaaaaaaa\n", Some(10)));
    assert_eq!(slice_text(&text, 10, 11), ("bbbbbbbbb", None));
    assert_eq!(slice_text(&text, 99, 11), ("", None));
  }

  #[test]
  fn page_ranges() {
    assert_eq!(parse_page_range(Some("4, 2-3,3"), 8).unwrap(), [2, 3, 4]);
    assert_eq!(parse_page_range(None, 3).unwrap(), [1, 2, 3]);
    assert!(parse_page_range(Some("x"), 3).is_err());
  }

  #[test]
  fn extensions_as_node_sees_them() {
    assert_eq!(extension("a/b.tar.gz"), ".gz");
    assert_eq!(extension(".bashrc"), "");
    assert_eq!(extension("none"), "");
  }

  async fn read(data: &[u8], filename: &str) -> Extracted {
    extract_file(data.to_vec(), filename, "").await
  }

  fn zipped(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in files {
      zip
        .start_file(*name, zip::write::SimpleFileOptions::default())
        .unwrap();
      zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
  }

  #[tokio::test]
  async fn reads_slides_in_order_with_notes() {
    // No usable name or type: found by looking inside the zip.
    let file: Extracted = read(include_bytes!("../tests/fixtures/files/lec.pptx"), "file").await;
    assert_eq!((&*file.kind, file.parts), ("pptx", Some(3)));
    assert!(file.text.find("Slide 1") < file.text.find("Slide 3"));
    assert!(file.text.contains("Kirchhoff's law & point 2"));
    assert!(
      file
        .text
        .contains("[Speaker notes]\nRemember to explain example 2")
    );
  }

  #[tokio::test]
  async fn reads_word_documents() {
    let file: Extracted = read(include_bytes!("../tests/fixtures/files/a2.docx"), "a2.docx").await;
    assert_eq!(file.kind, "docx");
    assert!(
      file
        .text
        .contains("Write 500 words on <circuits> & \"loops\".")
    );
  }

  #[tokio::test]
  async fn reads_every_sheet_keeping_columns() {
    let file: Extracted = read(include_bytes!("../tests/fixtures/files/g.xlsx"), "g.xlsx").await;
    assert_eq!((&*file.kind, file.parts), ("xlsx", Some(2)));
    assert!(
      file
        .text
        .contains("--- Sheet: Marks ---\nName\tScore\nQuiz 1\t8.5")
    );
    assert!(file.text.contains("\t\t\tfar cell"));
    assert!(file.text.contains("--- Sheet: Other ---"));
  }

  #[tokio::test]
  async fn reads_the_files_in_a_zip() {
    let data: Vec<u8> = zipped(&[
      ("handout/readme.txt", "Start with question 1."),
      ("handout/page.html", "<h1>Part B</h1>"),
      ("handout/style.css", "body{}"),
    ]);
    let file: Extracted = read(&data, "bundle.zip").await;
    assert_eq!(file.kind, "zip");
    assert!(file.text.contains("Zip archive with 3 files"));
    assert!(
      file
        .text
        .contains("=== handout/readme.txt ===\nStart with question 1.")
    );
    assert!(file.text.contains("# Part B"));
    assert!(!file.text.contains("=== handout/style.css"));

    let scorm: Vec<u8> = zipped(&[
      ("imsmanifest.xml", "<manifest/>"),
      ("index.html", "<p>Overview</p>"),
    ]);
    let file: Extracted = read(&scorm, "pkg.zip").await;
    assert!(file.text.starts_with("SCORM package") && file.text.contains("Overview"));
  }

  #[test]
  fn tells_kinds_apart() {
    assert_eq!(
      detect_kind(b"%PDF-1.7", "download", "application/octet-stream"),
      "pdf"
    );
    assert_eq!(detect_kind(b"<p>", "x", "text/html; charset=utf-8"), "html");
    assert_eq!(detect_kind(b"a,b", "marks.csv", ""), "text");
    assert_eq!(detect_kind(b"", "diagram.PNG", ""), "image");
  }
}
