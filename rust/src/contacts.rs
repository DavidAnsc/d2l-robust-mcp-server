//! Contact lookup for email: turn a name like "Ms Miller" into an address, the way Gmail's To
//! box suggests people as you type.
//!
//! This calls the service that list comes from (Google's "people stack" autocomplete) with the
//! signed-in profile's cookies. It needs no Gmail page, so it is quick and can't leave a stray
//! draft behind. For a school account it covers the school directory too.
//!
//! Google signs these requests the way its own pages do: an "SAPISIDHASH" built from the SAPISID
//! cookie, the time and the page's origin. The request and answer shapes are Google's own and
//! may need fixing if Google changes them.
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use url::Url;

use crate::{
  bail,
  browser::{Browser, cookie_header},
  cache::hex,
  config,
  error::Result,
  google::with_google,
  js::{self, now_ms, squash},
  mail_message::GMAIL_ORIGIN,
  net, re,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Contact {
  pub name: String,
  /// The first is the one Gmail suggests first.
  pub emails: Vec<String>,
}

impl Contact {
  pub fn to_json(&self) -> Value {
    json!({ "name": self.name, "emails": self.emails })
  }

  pub fn describe(&self) -> String {
    format!("{} <{}>", self.name, self.emails[0])
  }
}

const AUTOCOMPLETE_URL: &str = "https://peoplestack-pa.clients6.google.com/$rpc/peoplestack.PeopleStackAutocompleteService/Autocomplete";
/// Gmail's client number in the request: suggestions ranked the way Gmail ranks them.
const GMAIL_CLIENT: i64 = 134;
const MAX_CONTACTS: usize = 20;

/// The Authorization header Google's pages send: "SAPISIDHASH <time>_<sha1(time sapisid origin)>".
fn sapisid_hash(sapisid: &str, now: i64) -> String {
  let at: i64 = now / 1000;
  let digest = Sha1::digest(format!("{at} {sapisid} {GMAIL_ORIGIN}"));
  format!("SAPISIDHASH {at}_{}", hex(digest))
}

fn add_email(emails: &mut Vec<String>, email: &str) {
  if !emails
    .iter()
    .any(|e| e.to_lowercase() == email.to_lowercase())
  {
    emails.push(email.into());
  }
}

/// What one answer entry says about a person.
#[derive(Default)]
struct Person {
  name: String,
  id: String,
  emails: Vec<String>,
}

impl Person {
  fn walk(&mut self, node: &Value) {
    let Some(items) = node.as_array() else { return };
    if let Some(first) = items.first().and_then(Value::as_str) {
      let named = || {
        items.len() >= 4
          && items[1].is_string()
          && items[3].is_number()
          && !first.starts_with("http:")
          && !first.starts_with("https:")
      };
      if re!(r#"^[^\s@<>()",;]+@[^\s@<>()",;]+\.[^\s@<>()",;]+$"#).is_match(first) {
        add_email(&mut self.emails, first);
      } else if self.name.is_empty() && named() {
        self.name = first.into();
      } else if self.id.is_empty() && items.len() == 1 && re!(r"^[0-9]{10,}$").is_match(first) {
        self.id = first.into();
      }
    }
    for item in items {
      self.walk(item);
    }
  }
}

/// The people in an autocomplete answer. The answer is nested arrays without field names, so
/// this looks for the shapes rather than fixed positions: an address is an array starting with
/// one, a name is ["Full Name", "Given", "Family", n], and a person's id is ["<digits>"]. One
/// person can come back more than once (one entry per address); those are merged.
fn parse_autocomplete(text: &str) -> Result<Vec<Contact>> {
  let text: &str = text.strip_prefix(")]}'").map_or(text, str::trim_start);
  let data: Value = js::parse_json(text)?;
  let mut out: Vec<(String, Contact)> = Vec::new();
  for result in data.get(0).and_then(Value::as_array).into_iter().flatten() {
    let mut person: Person = Person::default();
    person.walk(result);
    let Some(first) = person.emails.first() else {
      continue;
    };
    let key: String = [
      &person.id,
      &person.name.to_lowercase(),
      &first.to_lowercase(),
    ]
    .into_iter()
    .find(|k| !k.is_empty())
    .cloned()
    .unwrap_or_default();
    match out.iter_mut().find(|(known, _)| *known == key) {
      Some((_, known)) => {
        for email in &person.emails {
          add_email(&mut known.emails, email);
        }
      }
      None => {
        let name: String = if person.name.is_empty() {
          first.clone()
        } else {
          person.name
        };
        let emails: Vec<String> = person.emails;
        out.push((key, Contact { name, emails }));
      }
    }
  }
  Ok(out.into_iter().map(|(_, contact)| contact).collect())
}

/// The one contact `query` means, or None when it is unclear: the only match, or the only one
/// whose whole name is `query`.
pub fn pick_contact<'a>(query: &str, contacts: &'a [Contact]) -> Option<&'a Contact> {
  if let [only] = contacts {
    return Some(only);
  }
  let query: String = squash(query).to_lowercase();
  let mut exact = contacts
    .iter()
    .filter(|c| re!(r"\s+").replace_all(&c.name, " ").to_lowercase() == query);
  exact.next().filter(|_| exact.next().is_none())
}

/// Look up each of `queries` (a name, or part of one or of an address) in the school Google
/// account's contacts and directory. One browser start for all of them.
pub async fn find_contacts(queries: &[String], limit: usize) -> Result<Vec<Vec<Contact>>> {
  let api_key: String = config::gmail_api_key()?;
  let size: usize = limit.clamp(1, MAX_CONTACTS);
  let address: Url = Url::parse(AUTOCOMPLETE_URL)?;
  with_google(async |browser: &Browser| {
    let jar = browser.cookies().await?;
    let google = |domain: &str| domain == "google.com" || domain.ends_with(".google.com");
    let Some(sapisid) = jar
      .iter()
      .find(|c| c.name == "SAPISID" && google(&c.domain))
      .map(|c| c.value.as_str())
      .filter(|value| !value.is_empty())
    else {
      return Ok(None);
    };
    let mut out: Vec<Vec<Contact>> = Vec::new();
    for query in queries {
      let response = net::client()
        .post(address.clone())
        .header("authorization", sapisid_hash(sapisid, now_ms()))
        .header("content-type", "application/json+protobuf")
        .header("x-goog-api-key", &api_key)
        // The account's place in the profile, not its address (Google refuses an address here).
        // The profile is normally signed into the school account only.
        .header("x-goog-authuser", "0")
        .header("x-user-agent", "grpc-web-javascript/0.1")
        .header("origin", GMAIL_ORIGIN)
        .header("referer", format!("{GMAIL_ORIGIN}/"))
        .header("cookie", cookie_header(&jar, &address, now_ms()))
        .body(json!([GMAIL_CLIENT, query, [1, 2], size]).to_string())
        .send()
        .await?;
      let status: u16 = response.status().as_u16();
      let text: String = response.text().await?;
      if status == 401 {
        return Ok(None);
      }
      if !(200..300).contains(&status) {
        bail!("Google's contact lookup answered {status}. Give the email address instead.");
      }
      let mut contacts: Vec<Contact> = parse_autocomplete(&text)?;
      contacts.truncate(size);
      out.push(contacts);
    }
    Ok(Some(out))
  })
  .await
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_people_and_merges_their_entries() {
    let answer: &str = r#")]}'
[[[["100000000001"],[["Ann Lee","Ann","Lee",1]],["ann@x.test"]],
  [["100000000001"],["ANN@x.test"],["lee@x.test"]],
  [["Bo Li","Bo","Li",1],["bo@x.test"]], [["no address"]]]]"#;
    let contacts = parse_autocomplete(answer).unwrap();
    let described: Vec<String> = contacts.iter().map(Contact::describe).collect();
    assert_eq!(described, ["Ann Lee <ann@x.test>", "Bo Li <bo@x.test>"]);
    assert_eq!(contacts[0].emails, ["ann@x.test", "lee@x.test"]);
    assert_eq!(pick_contact(" bo  LI ", &contacts), Some(&contacts[1]));
    assert_eq!(pick_contact("li", &contacts), None);
  }

  #[test]
  fn signs_as_google_pages_do() {
    // From the TypeScript version: sapisidHash("abc", "https://mail.google.com", 1700000000000)
    let hash: String = sapisid_hash("abc", 1_700_000_000_000);
    assert!(hash.starts_with("SAPISIDHASH 1700000000_"));
    assert_eq!(hash.len(), 23 + 40);
  }
}
