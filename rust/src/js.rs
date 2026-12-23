//! The few JavaScript behaviours that show in this server's output: UTF-16 text offsets,
//! number formatting, truthiness, lenient dates and JSON layout. The tools were first written
//! in TypeScript and clients rely on answers looking exactly the same.
use std::collections::HashSet;

use jiff::{Timestamp, civil, fmt::rfc2822, tz::TimeZone};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value};

pub type Obj = Map<String, Value>;

/// A JSON object that keeps the order given. `"key" ?: option` leaves the key out for None.
#[macro_export]
macro_rules! obj {
  (@add $m:ident) => {};
  (@add $m:ident ..$v:expr, $($rest:tt)*) => {
    $m.extend($v);
    obj!(@add $m $($rest)*);
  };
  (@add $m:ident ..$v:expr) => { $m.extend($v); };
  (@add $m:ident $k:tt ?: $v:expr) => { obj!(@add $m $k ?: $v,) };
  (@add $m:ident $k:tt : $v:expr) => { obj!(@add $m $k : $v,) };
  (@add $m:ident $k:tt ?: $v:expr, $($rest:tt)*) => {
    if let Some(value) = $v { $m.insert($k.to_string(), serde_json::json!(value)); }
    obj!(@add $m $($rest)*);
  };
  (@add $m:ident $k:tt : $v:expr, $($rest:tt)*) => {
    $m.insert($k.to_string(), serde_json::json!($v));
    obj!(@add $m $($rest)*);
  };
  ($($body:tt)*) => {{
    #[allow(unused_mut)]
    let mut map: $crate::js::Obj = $crate::js::Obj::new();
    obj!(@add map $($body)*);
    map
  }};
}

/// A regular expression compiled once.
#[macro_export]
macro_rules! re {
  ($pattern:expr) => {{
    static RE: std::sync::LazyLock<regex::Regex> =
      std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid pattern"));
    &*RE
  }};
}

static NULL: Value = Value::Null;

/// Reading loosely shaped JSON, where any field may be missing or null.
pub trait Json {
  fn at(&self, key: &str) -> &Value;

  /// The field as text, or None when it is missing, null, not text or empty.
  fn text(&self, key: &str) -> Option<&str> {
    self.at(key).as_str().filter(|s| !s.is_empty())
  }
  /// The field as text, or "".
  fn str(&self, key: &str) -> &str {
    self.at(key).as_str().unwrap_or_default()
  }
  fn int(&self, key: &str) -> Option<i64> {
    self.at(key).as_i64()
  }
  /// The field's items, or none.
  fn list(&self, key: &str) -> &[Value] {
    self.at(key).as_array().map_or(&[], Vec::as_slice)
  }
  fn is_true(&self, key: &str) -> bool {
    self.at(key) == &Value::Bool(true)
  }
  /// The field unless it is missing or null.
  fn some(&self, key: &str) -> Option<&Value> {
    Some(self.at(key)).filter(|v| !v.is_null())
  }
}

impl Json for Value {
  fn at(&self, key: &str) -> &Value {
    self.get(key).unwrap_or(&NULL)
  }
}

impl Json for Obj {
  fn at(&self, key: &str) -> &Value {
    self.get(key).unwrap_or(&NULL)
  }
}

/// Parse JSON, turning 20.0 into 20: JavaScript has one kind of number and prints it as "20".
pub fn parse_json(text: &str) -> Result<Value, serde_json::Error> {
  let mut value: Value = serde_json::from_str(text)?;
  whole_numbers(&mut value);
  Ok(value)
}

fn whole_numbers(value: &mut Value) {
  match value {
    Value::Number(n) => {
      if let (true, Some(f)) = (n.is_f64(), n.as_f64())
        && f.fract() == 0.0
        && f.abs() < 9_007_199_254_740_992.0
      {
        *value = (f as i64).into();
      }
    }
    Value::Array(items) => items.iter_mut().for_each(whole_numbers),
    Value::Object(fields) => fields.values_mut().for_each(whole_numbers),
    _ => {}
  }
}

/// `JSON.stringify(value, null, 2)`.
pub fn to_json(value: impl Into<Value>) -> String {
  serde_json::to_string_pretty(&value.into()).unwrap_or_default()
}

/// A number, whole when it can be.
pub fn number(value: f64) -> Value {
  let mut out: Value = value.into();
  whole_numbers(&mut out);
  out
}

/// A value inside a template string: `${value}`.
pub fn show(value: &Value) -> String {
  match value {
    Value::String(s) => s.clone(),
    other => other.to_string(),
  }
}

/// `number.toFixed(digits)`: halves round up, unlike Rust's formatting.
pub fn to_fixed(value: f64, digits: usize) -> String {
  // Every f64 has a finite decimal expansion; this many digits is exact for the sizes used here.
  let exact: String = format!("{:.60}", value.abs());
  let cut: usize = exact.find('.').unwrap_or(exact.len()) + 1 + digits;
  let mut kept: Vec<u8> = exact.as_bytes()[..cut].to_vec();
  if exact.as_bytes()[cut] >= b'5' {
    let mut i: usize = kept.len();
    loop {
      if i == 0 {
        kept.insert(0, b'1');
        break;
      }
      i -= 1;
      match kept[i] {
        b'.' => {}
        b'9' => kept[i] = b'0',
        _ => {
          kept[i] += 1;
          break;
        }
      }
    }
  }
  let mut out: String = String::from_utf8(kept).unwrap_or_default();
  if digits == 0 {
    out.pop();
  }
  if value < 0.0 && out.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
    out.insert(0, '-');
  }
  out
}

/// `text.length`: UTF-16 units, which is what offsets in tool answers count.
pub fn len(text: &str) -> usize {
  if text.is_ascii() {
    text.len()
  } else {
    text.chars().map(char::len_utf16).sum()
  }
}

/// The byte position of a UTF-16 offset (the next character's start when inside a pair).
pub fn byte_at(text: &str, offset: usize) -> usize {
  if text.is_ascii() {
    return offset.min(text.len());
  }
  let mut units: usize = 0;
  for (at, c) in text.char_indices() {
    if units >= offset {
      return at;
    }
    units += c.len_utf16();
  }
  text.len()
}

/// `text.slice(start, end)` for offsets that aren't negative.
pub fn slice(text: &str, start: usize, end: usize) -> &str {
  if end <= start {
    return "";
  }
  let from: usize = byte_at(text, start);
  let rest: &str = &text[from..];
  &rest[..byte_at(rest, end - start)]
}

pub fn is_space(c: char) -> bool {
  (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

pub fn trim(text: &str) -> &str {
  text.trim_matches(is_space)
}

/// `text.replace(/\s+/g, ' ').trim()`.
pub fn squash(text: &str) -> String {
  text
    .split(is_space)
    .filter(|part| !part.is_empty())
    .collect::<Vec<&str>>()
    .join(" ")
}

pub fn encode_uri_component(text: &str) -> String {
  const KEEP: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');
  utf8_percent_encode(text, KEEP).to_string()
}

/// None for text JavaScript would refuse to decode.
pub fn decode_uri_component(text: &str) -> Option<String> {
  if re!(r"%(?:[^0-9A-Fa-f]|[0-9A-Fa-f][^0-9A-Fa-f]|[0-9A-Fa-f]?$)").is_match(text) {
    return None;
  }
  percent_decode_str(text)
    .decode_utf8()
    .ok()
    .map(|s| s.into_owned())
}

/// Items in order without repeats.
pub fn unique<T: Clone + Eq + std::hash::Hash>(items: impl IntoIterator<Item = T>) -> Vec<T> {
  let mut seen: HashSet<T> = HashSet::new();
  items
    .into_iter()
    .filter(|item| seen.insert(item.clone()))
    .collect()
}

pub fn now_ms() -> i64 {
  Timestamp::now().as_millisecond()
}

/// `new Date(ms).toISOString()`.
pub fn iso(ms: i64) -> String {
  Timestamp::from_millisecond(ms).map_or_else(|_| String::new(), |t| format!("{t:.3}"))
}

/// `Date.parse(text)`: the formats that turn up here. A time without a zone is local, but a
/// date alone in ISO form is UTC, as in JavaScript.
pub fn parse_date(text: &str) -> Option<i64> {
  let text: &str = trim(text);
  if let Ok(t) = text.parse::<Timestamp>() {
    return Some(t.as_millisecond());
  }
  if let Some(m) = re!(r"^(\d{4})(?:-(\d{2})(?:-(\d{2}))?)?$").captures(text) {
    let part = |i: usize| m.get(i).map_or(Some(1), |p| p.as_str().parse::<i8>().ok());
    let date: civil::Date = civil::Date::new(m[1].parse().ok()?, part(2)?, part(3)?).ok()?;
    return Some(
      date
        .to_zoned(TimeZone::UTC)
        .ok()?
        .timestamp()
        .as_millisecond(),
    );
  }
  if re!(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}").is_match(text)
    && let Ok(t) = text.parse::<civil::DateTime>()
  {
    let zoned = t.to_zoned(TimeZone::system()).ok()?;
    return Some(zoned.timestamp().as_millisecond());
  }
  let spaced: String = text.replace('-', " ");
  if let Ok(t) = rfc2822::parse(&spaced) {
    return Some(t.timestamp().as_millisecond());
  }
  let plain: String = squash(&text.replace(',', " "));
  [
    "%B %d %Y", "%b %d %Y", "%d %B %Y", "%d %b %Y", "%Y/%m/%d", "%m/%d/%Y",
  ]
  .iter()
  .find_map(|format| civil::Date::strptime(format, &plain).ok())
  .and_then(|date| date.to_zoned(TimeZone::system()).ok())
  .map(|zoned| zoned.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn counts_text_as_javascript_does() {
    let text: &str = "aé😀b";
    assert_eq!(len(text), 5);
    assert_eq!(slice(text, 1, 4), "é😀");
    assert_eq!(slice(text, 4, 99), "b");
  }

  #[test]
  fn rounds_halves_up() {
    assert_eq!(to_fixed(1.25, 1), "1.3");
    assert_eq!(to_fixed(9.96, 1), "10.0");
    assert_eq!(to_fixed(0.05, 1), "0.1");
    assert_eq!(to_fixed(-0.01, 1), "0.0");
    assert_eq!(to_fixed(72.5, 0), "73");
  }

  #[test]
  fn reads_dates() {
    assert_eq!(parse_date("1970-01-02"), Some(86_400_000));
    assert_eq!(parse_date("1970-01-01T00:00:01.500Z"), Some(1500));
    assert_eq!(parse_date("Thu, 01-Jan-1970 00:00:10 GMT"), Some(10_000));
    assert_eq!(parse_date("nonsense"), None);
    assert_eq!(iso(1500), "1970-01-01T00:00:01.500Z");
  }

  #[test]
  fn prints_whole_numbers_without_a_point() {
    assert_eq!(
      parse_json(r#"{"a":20.0,"b":0.5}"#).unwrap().to_string(),
      r#"{"a":20,"b":0.5}"#
    );
  }
}
