//! An email to draft or send through Gmail: checking it, and the Gmail addresses that open it.
//!
//! Pure functions with no browser or network. Every address here is on mail.google.com: nothing
//! takes a URL from the caller, because the browser that opens it carries the user's cookies.
use serde_json::Value;
use url::Url;

use crate::{
  bail,
  error::Result,
  js::{Obj, encode_uri_component, parse_date, trim},
  obj, re,
};

pub struct MailMessage {
  pub to: Vec<String>,
  pub cc: Vec<String>,
  pub bcc: Vec<String>,
  pub subject: String,
  /// Plain text; line breaks are kept.
  pub body: String,
}

pub const GMAIL_ORIGIN: &str = "https://mail.google.com";

/// Most recipients across to, cc and bcc: a guard against a runaway list, not Gmail's own limit.
const MAX_RECIPIENTS: usize = 50;

/// "a@x.com; Ms Smith" or ["a@x.com", "Name <b@y.com>"]: each recipient as given, trimmed.
pub fn split_recipients(value: &Value) -> Vec<String> {
  let parts: Vec<&str> = match value {
    Value::String(text) => vec![text],
    Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
    _ => Vec::new(),
  };
  parts
    .iter()
    .flat_map(|part| part.split([',', ';']))
    .map(|part| trim(part).to_owned())
    .filter(|part| !part.is_empty())
    .collect()
}

/// The bare addresses in a list of recipients, without repeats. Fails on a bad one.
fn parse_addresses(list: &[String], field: &str) -> Result<Vec<String>> {
  let mut out: Vec<String> = Vec::new();
  for raw in list {
    let bare = re!(r"<([^<>]+)>\s*$").captures(raw);
    let address: &str = trim(bare.as_ref().map_or(raw, |m| m.get(1).unwrap().as_str()));
    // Deliberately plain: one @, no spaces, a dot in the domain. Gmail does the real check.
    let valid = re!(r#"^[^\s@<>(),;:"\[\]\\]+@[^\s@<>(),;:"\[\]\\]+\.[^\s@<>(),;:"\[\]\\]+$"#);
    if !valid.is_match(address) {
      bail!("\"{raw}\" in {field} is not an email address.");
    }
    if !out
      .iter()
      .any(|a| a.to_lowercase() == address.to_lowercase())
    {
      out.push(address.into());
    }
  }
  Ok(out)
}

impl MailMessage {
  /// Check and tidy what the caller gave. Fails with a message the model can relay.
  pub fn new(
    to: &[String],
    cc: &[String],
    bcc: &[String],
    subject: &str,
    body: &str,
  ) -> Result<Self> {
    let message: Self = Self {
      to: parse_addresses(to, "to")?,
      cc: parse_addresses(cc, "cc")?,
      bcc: parse_addresses(bcc, "bcc")?,
      subject: trim(&re!(r"[\r\n]+").replace_all(subject, " ")).into(),
      body: body.replace("\r\n", "\n").replace('\r', "\n"),
    };
    if message.to.is_empty() {
      bail!("Give at least one address in \"to\".");
    }
    let count: usize = message.recipients().count();
    if count > MAX_RECIPIENTS {
      bail!("Too many recipients ({count}); the most is {MAX_RECIPIENTS}.");
    }
    // Gmail stops to ask before sending without one, and teachers filter on it.
    if message.subject.is_empty() {
      bail!("Give the email a subject.");
    }
    if trim(&message.body).is_empty() {
      bail!("The email body is empty.");
    }
    Ok(message)
  }

  pub fn recipients(&self) -> impl Iterator<Item = &String> {
    self.to.iter().chain(&self.cc).chain(&self.bcc)
  }

  /// A short summary for tool output.
  pub fn describe(&self) -> Obj {
    obj! {
      "to": self.to,
      "cc" ?: (!self.cc.is_empty()).then_some(&self.cc),
      "bcc" ?: (!self.bcc.is_empty()).then_some(&self.bcc),
      "subject": self.subject,
    }
  }
}

/// Gmail itself. `account` picks the signed-in Google account when the profile has several.
fn gmail(account: Option<&str>) -> Url {
  let mut url: Url = Url::parse("https://mail.google.com/mail/").expect("a fixed address");
  if let Some(account) = account {
    url.query_pairs_mut().append_pair("authuser", account);
  }
  url
}

/// The page that opens Gmail's compose window with the recipients and subject filled in. The
/// body is typed in afterwards (a long one does not fit in an address).
pub fn compose_url(message: &MailMessage, account: Option<&str>) -> String {
  let mut url: Url = gmail(account);
  {
    let mut query = url.query_pairs_mut();
    query.append_pair("view", "cm").append_pair("fs", "1");
    for (name, list) in [
      ("to", &message.to),
      ("cc", &message.cc),
      ("bcc", &message.bcc),
    ] {
      if !list.is_empty() {
        query.append_pair(name, &list.join(","));
      }
    }
    query.append_pair("su", &message.subject);
  }
  url.into()
}

/// Gmail's search for a message in Drafts, for a person to open.
pub fn drafts_search_url(message: &MailMessage, account: Option<&str>) -> String {
  let terms: String = format!(
    "in:drafts to:{} newer_than:1d subject:\"{}\"",
    message.to[0],
    message.subject.replace('"', "")
  );
  format!("{}#search/{}", gmail(account), encode_uri_component(&terms))
}

/// True when a page address is Gmail itself, not a sign-in or "service not available" page.
pub fn is_gmail_page(url: &str) -> bool {
  Url::parse(url).is_ok_and(|u| {
    u.origin().ascii_serialization() == GMAIL_ORIGIN && u.path().starts_with("/mail/")
  })
}

/// A page inside Gmail.
#[derive(Clone, Copy)]
pub enum Route<'a> {
  Search(&'a str),
  Thread(&'a str),
}

/// Only Gmail routes, even when the query contains a URL or a hash.
pub fn mailbox_url(route: Route<'_>, account: Option<&str>) -> Result<Url> {
  let mut url: Url = gmail(account);
  let hash: String = match route {
    Route::Search(query) => format!("search/{}", encode_uri_component(query)),
    Route::Thread(id) => {
      if !re!(r"(?i)^[a-f0-9]{10,32}$").is_match(id) {
        bail!("Use a threadId returned by search_emails.");
      }
      format!("all/{id}")
    }
  };
  url.set_fragment(Some(&hash));
  Ok(url)
}

/// The search that finds one message in a folder ("sent" or "drafts").
pub fn mail_lookup(to: &[String], subject: &str, after: &str, folder: &str) -> Result<String> {
  let addresses: Vec<String> = parse_addresses(to, "to")?;
  let phrase: String = subject.replace(['"', '\r', '\n', '\\'], " ");
  let phrase: &str = trim(&phrase);
  let after: Option<i64> = parse_date(after);
  let (Some(after), false, false) = (after, addresses.is_empty(), phrase.is_empty()) else {
    bail!("Give a recipient, subject and valid start time.");
  };
  let to: String = addresses.iter().map(|a| format!("to:{a} ")).collect();
  Ok(format!(
    "in:{folder} {to}subject:\"{phrase}\" after:{}",
    after.div_euclid(1000)
  ))
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn checks_a_message() {
    let list = |v: Value| split_recipients(&v);
    let make =
      |to: Value, subject: &str| MailMessage::new(&list(to), &[], &[], subject, "Hi\r\nthere");
    let message = make(json!("Ann <a@x.test>; A@x.test, b@y.test"), "Hi\nyou").unwrap();
    assert_eq!(message.to, ["a@x.test", "b@y.test"]);
    assert_eq!((&*message.subject, &*message.body), ("Hi you", "Hi\nthere"));
    assert_eq!(
      make(json!(["nobody"]), "x").err().unwrap().message,
      "\"nobody\" in to is not an email address."
    );
    assert!(make(json!([]), "x").is_err());
    assert_eq!(
      compose_url(&message, Some("me@x.test")),
      "https://mail.google.com/mail/?authuser=me%40x.test&view=cm&fs=1&to=a%40x.test%2Cb%40y.test&su=Hi+you"
    );
  }

  #[test]
  fn stays_on_gmail() {
    let url = mailbox_url(Route::Search("https://evil.test/#x"), None).unwrap();
    assert_eq!(
      url.as_str(),
      "https://mail.google.com/mail/#search/https%3A%2F%2Fevil.test%2F%23x"
    );
    assert!(mailbox_url(Route::Thread("../x"), None).is_err());
    assert!(!is_gmail_page("https://mail.google.com.evil.test/mail/"));
  }
}
