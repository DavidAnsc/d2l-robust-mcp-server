//! The text of a Word document: a small XML tree, then the same reading rules the TypeScript
//! server had from mammoth (deleted text left out, merged cells read once, text boxes after
//! their paragraph, two line breaks after each paragraph).
use quick_xml::{Reader, events::Event};

use crate::{
  bail,
  error::{Error, Result},
};

struct Element {
  name: String,
  attributes: Vec<(String, String)>,
  children: Vec<Element>,
  /// Text directly inside this element.
  text: String,
}

impl Element {
  fn first(&self, name: &str) -> Option<&Element> {
    self.children.iter().find(|c| c.name == name)
  }

  /// Follow a path of element names down.
  fn path(&self, names: &[&str]) -> Option<&Element> {
    names.iter().try_fold(self, |at, name| at.first(name))
  }

  fn attribute(&self, name: &str) -> Option<&str> {
    self
      .attributes
      .iter()
      .find(|(k, _)| k == name)
      .map(|(_, v)| v.as_str())
  }
}

fn parse(xml: &str) -> Result<Element> {
  let mut reader = Reader::from_str(xml);
  let mut stack: Vec<Element> = vec![Element {
    name: String::new(),
    attributes: Vec::new(),
    children: Vec::new(),
    text: String::new(),
  }];
  let invalid = |e: quick_xml::Error| Error::new(e.to_string());
  loop {
    let event = reader.read_event().map_err(invalid)?;
    let (start, empty) = match &event {
      Event::Start(e) => (Some(e), false),
      Event::Empty(e) => (Some(e), true),
      Event::End(_) => {
        let done: Option<Element> = stack.pop();
        match (stack.last_mut(), done) {
          (Some(parent), Some(done)) => parent.children.push(done),
          _ => bail!("unbalanced XML"),
        }
        continue;
      }
      Event::Text(t) => {
        if let Some(at) = stack.last_mut() {
          at.text
            .push_str(&t.decode().map_err(|e| Error::new(e.to_string()))?);
        }
        continue;
      }
      Event::CData(t) => {
        if let Some(at) = stack.last_mut() {
          at.text.push_str(&String::from_utf8_lossy(t));
        }
        continue;
      }
      Event::GeneralRef(name) => {
        if let Some(at) = stack.last_mut() {
          let entity: String = format!("&{};", String::from_utf8_lossy(name));
          at.text.push_str(&crate::extract::decode_entities(&entity));
        }
        continue;
      }
      Event::Eof => break,
      _ => continue,
    };
    let Some(start) = start else { continue };
    let element: Element = Element {
      name: String::from_utf8_lossy(start.name().as_ref()).into_owned(),
      attributes: start
        .attributes()
        .flatten()
        .map(|a| {
          let value: String = String::from_utf8_lossy(&a.value).into_owned();
          (
            String::from_utf8_lossy(a.key.as_ref()).into_owned(),
            crate::extract::decode_entities(&value),
          )
        })
        .collect(),
      children: Vec::new(),
      text: String::new(),
    };
    if empty {
      if let Some(parent) = stack.last_mut() {
        parent.children.push(element);
      }
    } else {
      stack.push(element);
    }
  }
  match stack.pop() {
    Some(root) if stack.is_empty() => Ok(root),
    _ => bail!("the XML ends early"),
  }
}

enum Node {
  Text(String),
  /// A named bookmark: no text, but mammoth stops merging a table's cells when it meets one.
  Marker,
  Paragraph(Vec<Node>),
  Row(Vec<Node>),
  Cell {
    span: usize,
    /// The cell continues the one above it, whose text already stands for both.
    continues: bool,
    children: Vec<Node>,
  },
  Group(Vec<Node>),
}

#[derive(Default)]
struct Read {
  nodes: Vec<Node>,
  /// Text boxes, which come after the paragraph they are anchored in.
  extra: Vec<Node>,
}

/// `parent` elements whose children are read as if they stood in its place.
const TRANSPARENT: [&str; 12] = [
  "w:ins",
  "w:object",
  "w:smartTag",
  "w:drawing",
  "v:roundrect",
  "v:shape",
  "v:textbox",
  "w:txbxContent",
  "v:group",
  "v:rect",
  "w:hyperlink",
  "w:r",
];

#[derive(Default)]
struct Body<'a> {
  /// The contents of paragraphs whose end mark was deleted: they join the next paragraph.
  joined: Vec<&'a Element>,
}

impl<'a> Body<'a> {
  fn all(&mut self, elements: impl IntoIterator<Item = &'a Element>) -> Read {
    let mut out: Read = Read::default();
    for element in elements {
      let read: Read = self.one(element);
      out.nodes.extend(read.nodes);
      out.extra.extend(read.extra);
    }
    out
  }

  fn one(&mut self, e: &'a Element) -> Read {
    let only = |node: Node| Read {
      nodes: vec![node],
      extra: Vec::new(),
    };
    match e.name.as_str() {
      "w:p" => {
        if e.path(&["w:pPr", "w:rPr", "w:del"]).is_some() {
          self.joined.extend(&e.children);
          return Read::default();
        }
        let mut children: Vec<&Element> = std::mem::take(&mut self.joined);
        children.extend(&e.children);
        let read: Read = self.all(children);
        let mut nodes: Vec<Node> = vec![Node::Paragraph(read.nodes)];
        nodes.extend(read.extra);
        Read {
          nodes,
          extra: Vec::new(),
        }
      }
      "w:t" => only(Node::Text(e.text.clone())),
      "w:tab" => only(Node::Text("\t".into())),
      "w:noBreakHyphen" => only(Node::Text("\u{2011}".into())),
      "w:softHyphen" => only(Node::Text("\u{ad}".into())),
      "w:sym" => symbol(e).map_or_else(Read::default, |s| only(Node::Text(s))),
      "w:bookmarkStart" if e.attribute("w:name") != Some("_GoBack") => only(Node::Marker),
      "w:pict" => {
        let mut read: Read = self.all(&e.children);
        read.extra.extend(read.nodes);
        Read {
          nodes: Vec::new(),
          extra: read.extra,
        }
      }
      "mc:AlternateContent" => match e.first("mc:Fallback") {
        Some(fallback) => self.all(&fallback.children),
        None => Read::default(),
      },
      "w:sdt" => {
        let mut read: Read = match e.first("w:sdtContent") {
          Some(content) => self.all(&content.children),
          None => Read::default(),
        };
        // A tick box: its one character is the box, not text.
        if e.path(&["w:sdtPr", "w14:checkbox"]).is_some() && !drop_first_text(&mut read.nodes) {
          read.nodes.clear();
        }
        read
      }
      "w:tbl" => {
        let mut read: Read = self.all(&e.children);
        merge_cells(&mut read.nodes);
        Read {
          nodes: vec![Node::Group(read.nodes)],
          extra: read.extra,
        }
      }
      "w:tr" => {
        if e.path(&["w:trPr", "w:del"]).is_some() {
          return Read::default();
        }
        let read: Read = self.all(&e.children);
        Read {
          nodes: vec![Node::Row(read.nodes)],
          extra: read.extra,
        }
      }
      "w:tc" => {
        let read: Read = self.all(&e.children);
        let merge: Option<&Element> = e.path(&["w:tcPr", "w:vMerge"]);
        Read {
          nodes: vec![Node::Cell {
            span: e
              .path(&["w:tcPr", "w:gridSpan"])
              .and_then(|g| g.attribute("w:val")?.parse().ok())
              .unwrap_or(1),
            continues: merge
              .is_some_and(|m| matches!(m.attribute("w:val"), None | Some("" | "continue"))),
            children: read.nodes,
          }],
          extra: read.extra,
        }
      }
      name if TRANSPARENT.contains(&name) => self.all(&e.children),
      _ => Read::default(),
    }
  }
}

fn drop_first_text(nodes: &mut [Node]) -> bool {
  nodes.iter_mut().any(|node| match node {
    Node::Text(text) if !text.is_empty() => {
      text.clear();
      true
    }
    Node::Text(_) | Node::Marker => false,
    Node::Paragraph(children)
    | Node::Row(children)
    | Node::Group(children)
    | Node::Cell { children, .. } => drop_first_text(children),
  })
}

/// Leave out cells that continue the one above.
fn merge_cells(rows: &mut [Node]) {
  let regular: bool = rows.iter().all(|row| match row {
    Node::Row(cells) => cells.iter().all(|c| matches!(c, Node::Cell { .. })),
    _ => false,
  });
  if !regular {
    return;
  }
  let mut started: Vec<usize> = Vec::new();
  for row in rows {
    let Node::Row(cells) = row else { continue };
    let mut column: usize = 0;
    cells.retain(|cell| {
      let Node::Cell {
        span, continues, ..
      } = cell
      else {
        return true;
      };
      let below: bool = *continues && started.contains(&column);
      if !below {
        started.push(column);
      }
      column += span;
      !below
    });
  }
}

/// A character from a symbol font such as Wingdings, as the matching Unicode one.
fn symbol(e: &Element) -> Option<String> {
  let (font, code): (&str, &str) = (e.attribute("w:font")?, e.attribute("w:char")?);
  let table: &str = include_str!("dingbats.txt");
  let entries: &str = table.lines().find_map(|line| {
    let (name, entries) = line.split_once('\t')?;
    (name.eq_ignore_ascii_case(font)).then_some(entries)
  })?;
  let find = |code: u32| {
    entries.split(' ').find_map(|entry| {
      let (from, to) = entry.split_once(':')?;
      (u32::from_str_radix(from, 16).ok()? == code)
        .then(|| char::from_u32(u32::from_str_radix(to, 16).ok()?))
        .flatten()
    })
  };
  let number: u32 = u32::from_str_radix(code, 16).ok()?;
  find(number)
    .or_else(|| {
      ((0xF000..=0xF0FF).contains(&number))
        .then(|| find(number & 0xFF))
        .flatten()
    })
    .map(String::from)
}

fn raw_text(nodes: &[Node], out: &mut String) {
  for node in nodes {
    match node {
      Node::Text(text) => out.push_str(text),
      Node::Marker => {}
      Node::Paragraph(children) => {
        raw_text(children, out);
        out.push_str("\n\n");
      }
      Node::Row(children) | Node::Group(children) | Node::Cell { children, .. } => {
        raw_text(children, out);
      }
    }
  }
}

pub fn text(document_xml: &str) -> Result<String> {
  let root: Element = parse(document_xml)?;
  let Some(body) = root.path(&["w:document", "w:body"]) else {
    bail!("Could not find the body element: are you sure this is a docx file?");
  };
  let read: Read = Body::default().all(&body.children);
  let mut out: String = String::new();
  raw_text(&read.nodes, &mut out);
  Ok(out)
}

#[cfg(test)]
mod tests {
  use super::text;

  fn body(inner: &str) -> String {
    text(&format!(
      "<w:document><w:body>{inner}</w:body></w:document>"
    ))
    .unwrap()
  }

  #[test]
  fn reads_paragraphs_and_skips_deletions() {
    let xml: &str = "<w:p><w:r><w:t>a &amp; b</w:t><w:tab/></w:r><w:del><w:r><w:t>x</w:t></w:r></w:del></w:p><w:p/>";
    assert_eq!(body(xml), "a & b\t\n\n\n\n");
  }

  #[test]
  fn reads_a_merged_cell_once() {
    let cell = |merge: &str, t: &str| {
      format!("<w:tc><w:tcPr>{merge}</w:tcPr><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:tc>")
    };
    let xml: String = format!(
      "<w:tbl><w:tr>{}</w:tr><w:tr>{}</w:tr></w:tbl>",
      cell(r#"<w:vMerge w:val="restart"/>"#, "top"),
      cell("<w:vMerge/>", "hidden")
    );
    assert_eq!(body(&xml), "top\n\n");
  }
}
