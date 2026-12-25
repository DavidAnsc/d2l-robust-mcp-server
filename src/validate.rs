//! Checks a tool call's arguments against the tool's recorded schema, giving the same errors
//! (zod's) and the same cleaned-up arguments as the TypeScript server: known keys only, in the
//! schema's order.
use serde_json::{Value, json};

use crate::{
  js::{self, Json, Obj, show, trim},
  obj, re,
};

#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Status {
  Valid,
  /// The right type, but outside a limit.
  Dirty,
  Invalid,
}

struct Check<'a> {
  root: &'a Value,
  /// The parameters whose surrounding spaces are removed first, by name.
  trimmed: &'a [&'a str],
  issues: Vec<Value>,
}

fn type_name(value: Option<&Value>) -> &'static str {
  match value {
    None => "undefined",
    Some(Value::Null) => "null",
    Some(Value::Bool(_)) => "boolean",
    Some(Value::Number(_)) => "number",
    Some(Value::String(_)) => "string",
    Some(Value::Array(_)) => "array",
    Some(Value::Object(_)) => "object",
  }
}

impl Check<'_> {
  fn wrong_type(&mut self, expected: &str, value: Option<&Value>, path: &[Value]) -> Status {
    let received: &str = type_name(value);
    let message: String = if value.is_none() {
      "Required".into()
    } else {
      format!("Expected {expected}, received {received}")
    };
    self.issues.push(json!({
      "code": "invalid_type", "expected": expected, "received": received,
      "path": path, "message": message,
    }));
    Status::Invalid
  }

  /// A limit such as minLength: `what` is number, string or array.
  fn limit(
    &mut self,
    size: f64,
    bound: &Value,
    max: bool,
    inclusive: bool,
    what: &str,
    path: &[Value],
  ) -> bool {
    let Some(limit) = bound.as_f64() else {
      return true;
    };
    let ok: bool = match (max, inclusive) {
      (true, true) => size <= limit,
      (true, false) => size < limit,
      (false, true) => size >= limit,
      (false, false) => size > limit,
    };
    if ok {
      return true;
    }
    let message: String = match (what, max, inclusive) {
      ("number", true, _) => format!("Number must be less than or equal to {bound}"),
      ("number", false, true) => format!("Number must be greater than or equal to {bound}"),
      ("number", false, false) => format!("Number must be greater than {bound}"),
      ("string", true, _) => format!("String must contain at most {bound} character(s)"),
      ("string", false, _) => format!("String must contain at least {bound} character(s)"),
      (_, true, _) => format!("Array must contain at most {bound} element(s)"),
      _ => format!("Array must contain at least {bound} element(s)"),
    };
    let (code, key): (&str, &str) = if max {
      ("too_big", "maximum")
    } else {
      ("too_small", "minimum")
    };
    self.issues.push(
      obj! {
        "code": code, key: bound, "type": what, "inclusive": inclusive, "exact": false,
        "message": message, "path": path,
      }
      .into(),
    );
    false
  }

  fn invalid_text(&mut self, validation: &str, message: &str, path: &[Value]) -> Status {
    self.issues.push(json!({
      "validation": validation, "code": "invalid_string", "message": message, "path": path,
    }));
    Status::Dirty
  }

  fn text(&mut self, schema: &Value, text: &str, path: &[Value]) -> (Value, Status) {
    let name: &str = path.last().and_then(Value::as_str).unwrap_or_default();
    let text: &str = if self.trimmed.contains(&name) {
      trim(text)
    } else {
      text
    };
    let length: f64 = js::len(text) as f64;
    let mut status: Status = Status::Valid;
    for (key, max) in [("minLength", false), ("maxLength", true)] {
      if !self.limit(length, schema.at(key), max, true, "string", path) {
        status = Status::Dirty;
      }
    }
    if let Some(pattern) = schema.text("pattern") {
      // The recorded pattern lacks its flags; only the hexadecimal ids ignore case.
      let flags: &str = if pattern.starts_with("^[a-f0-9]") {
        "(?i)"
      } else {
        ""
      };
      let pattern: String = pattern.replace(r"\d", "[0-9]");
      let ok: bool =
        regex::Regex::new(&format!("{flags}{pattern}")).is_ok_and(|re| re.is_match(text));
      if !ok {
        status = self.invalid_text("regex", "Invalid", path);
      }
    }
    match schema.str("format") {
      "date-time" if !is_datetime(text) => {
        self.issues.push(json!({
          "code": "invalid_string", "validation": "datetime", "message": "Invalid datetime",
          "path": path,
        }));
        status = Status::Dirty;
      }
      "email" if !is_email(text) => status = self.invalid_text("email", "Invalid email", path),
      _ => {}
    }
    (text.into(), status)
  }

  fn value(&mut self, schema: &Value, value: Option<&Value>, path: &[Value]) -> (Value, Status) {
    if let Some(reference) = schema.text("$ref") {
      let target: &Value = self
        .root
        .pointer(reference.trim_start_matches('#'))
        .unwrap_or(&Value::Null);
      return self.value(target, value, path);
    }
    if let Some(options) = schema.at("anyOf").as_array() {
      return self.any_of(options, value, path);
    }
    if let Some(options) = schema.at("enum").as_array() {
      return self.one_of(options, value, path);
    }
    match (schema.str("type"), value) {
      ("string", Some(Value::String(text))) => self.text(schema, text, path),
      ("integer" | "number", Some(Value::Number(number))) => {
        let size: f64 = number.as_f64().unwrap_or(f64::NAN);
        let mut status: Status = Status::Valid;
        if schema.str("type") == "integer" && size.fract() != 0.0 {
          self.issues.push(json!({
            "code": "invalid_type", "expected": "integer", "received": "float",
            "message": "Expected integer, received float", "path": path,
          }));
          status = Status::Dirty;
        }
        for (key, max, inclusive) in [
          ("exclusiveMinimum", false, false),
          ("minimum", false, true),
          ("maximum", true, true),
        ] {
          if !self.limit(size, schema.at(key), max, inclusive, "number", path) {
            status = Status::Dirty;
          }
        }
        (js::number(size), status)
      }
      ("boolean", Some(Value::Bool(b))) => (Value::Bool(*b), Status::Valid),
      ("array", Some(Value::Array(items))) => {
        let mut status: Status = Status::Valid;
        for (key, max) in [("minItems", false), ("maxItems", true)] {
          if !self.limit(items.len() as f64, schema.at(key), max, true, "array", path) {
            status = Status::Dirty;
          }
        }
        let mut out: Vec<Value> = Vec::new();
        for (i, item) in items.iter().enumerate() {
          let at: Vec<Value> = [path, &[i.into()]].concat();
          let (item, s) = self.value(schema.at("items"), Some(item), &at);
          out.push(item);
          status = worst(status, s);
        }
        (out.into(), status)
      }
      ("object", Some(Value::Object(fields))) => self.object(schema, fields, path),
      (expected, value) => {
        let expected: &str = if expected == "integer" {
          "number"
        } else {
          expected
        };
        (Value::Null, self.wrong_type(expected, value, path))
      }
    }
  }

  fn object(&mut self, schema: &Value, fields: &Obj, path: &[Value]) -> (Value, Status) {
    let mut out: Obj = Obj::new();
    let mut status: Status = Status::Valid;
    let properties: Option<&Obj> = schema.at("properties").as_object();
    for (key, inner) in properties.into_iter().flatten() {
      let given: Option<&Value> = fields.get(key);
      if given.is_none() && !schema.list("required").iter().any(|r| r == key) {
        continue;
      }
      let at: Vec<Value> = [path, &[key.as_str().into()]].concat();
      let (value, s) = self.value(inner, given, &at);
      out.insert(key.clone(), value);
      status = worst(status, s);
    }
    // Email attachments that may name a file or upload refuse keys they don't know.
    let strict: bool = path.first().is_some_and(|p| p == "attachments")
      && path.len() == 2
      && properties.is_some_and(|p| p.contains_key("uploadId") || p.contains_key("path"))
      && !properties.is_some_and(|p| p.contains_key("contentBase64"));
    let unknown: Vec<&String> = fields
      .keys()
      .filter(|k| strict && !properties.is_some_and(|p| p.contains_key(*k)))
      .collect();
    if !unknown.is_empty() {
      let names: Vec<String> = unknown.iter().map(|k| format!("'{k}'")).collect();
      self.issues.push(json!({
        "code": "unrecognized_keys", "keys": unknown, "path": path,
        "message": format!("Unrecognized key(s) in object: {}", names.join(", ")),
      }));
      status = worst(status, Status::Dirty);
    }
    (out.into(), status)
  }

  fn one_of(
    &mut self,
    options: &[Value],
    value: Option<&Value>,
    path: &[Value],
  ) -> (Value, Status) {
    let names: Vec<String> = options.iter().map(|o| format!("'{}'", show(o))).collect();
    let expected: String = names.join(" | ");
    let Some(Value::String(text)) = value else {
      return (Value::Null, self.wrong_type(&expected, value, path));
    };
    if options.iter().any(|o| o == text) {
      return (text.as_str().into(), Status::Valid);
    }
    self.issues.push(json!({
      "received": text, "code": "invalid_enum_value", "options": options, "path": path,
      "message": format!("Invalid enum value. Expected {expected}, received '{text}'"),
    }));
    (Value::Null, Status::Invalid)
  }

  /// The first option that fits; else the first of the right type; else why none fits.
  fn any_of(
    &mut self,
    options: &[Value],
    value: Option<&Value>,
    path: &[Value],
  ) -> (Value, Status) {
    let mut dirty: Option<(Value, Vec<Value>)> = None;
    let mut errors: Vec<Value> = Vec::new();
    for option in options {
      let mut inner: Check<'_> = Check {
        root: self.root,
        trimmed: self.trimmed,
        issues: Vec::new(),
      };
      let (out, status) = inner.value(option, value, path);
      match status {
        Status::Valid => return (out, status),
        Status::Dirty if dirty.is_none() => dirty = Some((out, inner.issues)),
        _ => errors.push(json!({ "issues": inner.issues, "name": "ZodError" })),
      }
    }
    if let Some((out, issues)) = dirty {
      self.issues.extend(issues);
      return (out, Status::Dirty);
    }
    self.issues.push(json!({
      "code": "invalid_union", "unionErrors": errors, "path": path, "message": "Invalid input",
    }));
    (Value::Null, Status::Invalid)
  }
}

fn worst(a: Status, b: Status) -> Status {
  if b > a { b } else { a }
}

fn is_datetime(text: &str) -> bool {
  re!(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T(?:[01][0-9]|2[0-3]):[0-5][0-9](?::[0-5][0-9](?:\.[0-9]+)?)?(?:Z|[+-](?:[01][0-9]|2[0-3]):?[0-5][0-9])$")
    .is_match(text)
    && text[..10].parse::<jiff::civil::Date>().is_ok()
}

fn is_email(text: &str) -> bool {
  re!(r"(?i)^[A-Z0-9_'+\-.]*[A-Z0-9_+\-]@([A-Z0-9][A-Z0-9\-]*\.)+[A-Z]{2,}$").is_match(text)
    && !text.starts_with('.')
    && !text.contains("..")
}

/// The cleaned-up arguments, or zod's list of problems as text.
pub fn arguments(schema: &Value, trimmed: &[&str], given: Option<&Value>) -> Result<Obj, String> {
  let mut check: Check<'_> = Check {
    root: schema,
    trimmed,
    issues: Vec::new(),
  };
  let (value, _) = check.value(schema, given, &[]);
  match value {
    Value::Object(fields) if check.issues.is_empty() => Ok(fields),
    _ => Err(js::to_json(check.issues)),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keeps_known_keys_in_the_schemas_order() {
    let schema: Value = json!({ "type": "object", "required": ["b"], "properties": {
      "a": { "type": "string", "minLength": 1 },
      "b": { "type": "integer", "exclusiveMinimum": 0 },
    }});
    let given: Value = json!({ "x": 1, "b": 2, "a": " hi " });
    let out: Obj = arguments(&schema, &["a"], Some(&given)).unwrap();
    assert_eq!(Value::from(out).to_string(), r#"{"a":"hi","b":2}"#);
    let error: String = arguments(&schema, &[], Some(&json!({ "b": -1.5 }))).unwrap_err();
    assert!(error.contains("Expected integer, received float"));
    assert!(error.contains("Number must be greater than 0"));
    let missing: String = arguments(&schema, &[], None).unwrap_err();
    assert!(missing.contains("Required"));
  }
}
