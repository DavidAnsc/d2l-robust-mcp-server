//! Finding, reading and checking school email. Nothing here composes or sends.
use serde_json::{Value, json};

use super::{DAY_MS, PAGE_SIZE, gmail_attachment_ref, page, pick};
use crate::{
  bail,
  error::Result,
  js::{Json, Obj, iso, now_ms, to_json, trim},
  mail_message::mail_lookup,
  mailbox::{self, SearchPage},
  obj,
};

fn without(value: &Value, field: &str) -> Value {
  let mut out: Value = value.clone();
  if let Some(fields) = out.as_object_mut() {
    fields.shift_remove(field);
  }
  out
}

/// verify_sent_email and get_email_status.
pub async fn status(args: &Obj) -> Result<String> {
  let after: String = args
    .text("after")
    .map_or_else(|| iso(now_ms() - DAY_MS), str::to_owned);
  let folder: &str = args.text("folder").unwrap_or("sent");
  let to: Vec<String> = match args.at("to") {
    Value::Array(items) => items
      .iter()
      .filter_map(|a| a.as_str().map(str::to_owned))
      .collect(),
    one => vec![one.as_str().unwrap_or_default().into()],
  };
  let subject: &str = args.str("subject");
  let message_id: Option<&str> = args.text("rfc822MessageId");
  let mut query: String = mail_lookup(&to, subject, &after, folder)?;
  if let Some(id) = message_id {
    query += &format!(" rfc822msgid:{id}");
  }
  let matches: Vec<Value> = mailbox::search(&query, 1)
    .await?
    .rows
    .into_iter()
    .filter(|r| r.str("subject") == subject)
    .filter(|r| {
      args
        .text("threadId")
        .is_none_or(|id| id == r.str("threadId"))
    })
    .collect();
  let grouped: bool = matches.first().is_some_and(|m| m.is_true("grouped"));
  let ambiguous: bool =
    matches.len() > 1 || (grouped && message_id.is_none() && args.text("after").is_none());
  let verified: bool = !ambiguous
    && matches
      .first()
      .is_some_and(|m| !m.str("threadId").is_empty());
  let status: &str = match (verified, ambiguous) {
    (true, _) if folder == "sent" => "sent",
    (true, _) => "drafted",
    (_, true) => "ambiguous",
    _ => "unverified",
  };
  let next: &str = if verified {
    "One matching Gmail conversation. This does not prove delivery or identify a particular copy within a thread."
  } else {
    "Do not resend. Narrow ambiguous matches by threadId, Message-ID or time. If indexing is delayed, check again later."
  };
  Ok(to_json(json!({
    "folder": folder, "after": after, "verified": verified, "matches": matches,
    "status": status, "next": next,
  })))
}

async fn conversations(query: &str, args: &Obj) -> Result<String> {
  let found: SearchPage = mailbox::search(trim(query), 1).await?;
  let (mut items, meta) = page(found.rows, args, PAGE_SIZE, None);
  if args.str("detail") == "summary" {
    items = items.iter().map(|r| without(r, "snippet")).collect();
  }
  Ok(to_json(obj! {
    ..meta,
    "items": items,
    "scope": "Current Gmail results page, grouped by conversation",
  }))
}

pub async fn search_emails(args: &Obj) -> Result<String> {
  conversations(args.text("query").unwrap_or("in:inbox"), args).await
}

pub async fn list_drafts(args: &Obj) -> Result<String> {
  conversations(&format!("in:drafts {}", args.str("query")), args).await
}

/// get_latest_inbox and search_inbox.
pub async fn inbox(args: &Obj) -> Result<String> {
  const INBOX_PAGE: usize = 5;
  // Group caller terms so an OR cannot escape the inbox constraint.
  let query: String = match args.text("query") {
    Some(query) => format!("in:inbox ({query})"),
    None => "in:inbox".into(),
  };
  let number: i64 = args.int("gmailPage").unwrap_or(1);
  let found: SearchPage = mailbox::search(&query, number).await?;
  let (items, meta) = page(found.rows, args, INBOX_PAGE, None);
  let items: Vec<Value> = items
    .iter()
    .map(|r| {
      let mut out: Obj = obj! { "sender": r.at("participants") };
      if let Value::Object(rest) = pick(r, &["subject", "date", "unread", "snippet", "threadId"]) {
        out.extend(rest);
      }
      out.into()
    })
    .collect();
  Ok(to_json(obj! {
    ..meta,
    "items": items,
    "gmailPage": number,
    "nextGmailPage": found.has_more.then_some(number + 1),
    "scope": "Gmail conversations, newest first. total counts this Gmail page. Follow nextOffset first, then nextGmailPage with offset 0; a null nextGmailPage marks the final Gmail page.",
  }))
}

/// A conversation's subject and messages, their attachments as read refs.
async fn thread(id: &str) -> Result<(String, Vec<Value>)> {
  let found: Value = mailbox::read_thread(id).await?;
  let messages: Vec<Value> = found
    .list("messages")
    .iter()
    .map(|message| {
      let attachments: Vec<Value> = message
        .list("files")
        .iter()
        .map(|f| {
          let read: Value = gmail_attachment_ref(id, message.str("messageId"), f.str("part"));
          json!({ "name": f.at("name"), "read": read })
        })
        .collect();
      let mut out: Value = pick(message, &["messageId", "from", "date", "body"]);
      out["attachments"] = attachments.into();
      out
    })
    .collect();
  Ok((found.str("subject").into(), messages))
}

pub async fn read_email(args: &Obj) -> Result<String> {
  let id: &str = args.str("threadId");
  let (subject, messages) = thread(id).await?;
  let selected: Option<&Value> = match args.text("messageId") {
    Some(message) => messages.iter().find(|m| m.str("messageId") == message),
    None => messages.last(),
  };
  let Some(message) = selected else {
    bail!("Message not found. Check get_email_thread.");
  };
  Ok(to_json(
    json!({ "threadId": id, "subject": subject, "message": message }),
  ))
}

pub async fn email_thread(args: &Obj) -> Result<String> {
  let id: &str = args.str("threadId");
  let (subject, messages) = thread(id).await?;
  let (mut items, meta) = page(messages, args, PAGE_SIZE, None);
  if args.str("detail") == "summary" {
    items = items.iter().map(|m| without(m, "body")).collect();
  }
  Ok(to_json(
    obj! { "threadId": id, "subject": subject, ..meta, "messages": items },
  ))
}
