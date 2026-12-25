//! draft_email, send_email and reply_email: email from the school Gmail account, through the
//! browser (gmail.rs). find_contacts: Gmail's address suggestions (contacts.rs), which also
//! fill in recipients given by name.
//!
//! Like submit_assignment, drafting and sending act as the user, and D2L_EMAIL=off leaves them
//! out. Attachments may be read from this machine's disk by path only for a local client.
use serde_json::{Value, json};

use super::{GivenFile, Options, load_given_file, read, upload::Uploads};
use crate::{
  bail,
  client::{Downloaded, Fetched},
  contacts::{self, Contact, pick_contact},
  drive_url::Purpose,
  error::{Error, Kind, Result},
  extract::basename,
  gmail::{MailResult, ReplyTarget, compose_email},
  google,
  js::{Json, Obj, iso, now_ms, to_fixed, to_json, trim},
  mail_message::{MailMessage, split_recipients},
  obj,
};

pub async fn find_contacts(args: &Obj) -> Result<String> {
  let query: &str = args.str("query");
  let limit: usize = args.int("limit").unwrap_or(8) as usize;
  let found = contacts::find_contacts(&[trim(query).to_owned()], limit).await?;
  let people: Vec<Value> = found.iter().flatten().map(Contact::to_json).collect();
  let nobody: bool = people.is_empty();
  Ok(to_json(obj! {
    "query": query,
    "contacts": people,
    "note" ?: nobody.then_some(
      "Nobody matched. Try a shorter part of the name, or ask the user for the address."
    ),
  }))
}

/// Recipients given by name (no @) swapped for their address, looked up like Gmail's To box
/// does. Fails, before anything is written, when a name matches nobody or more than one person.
/// Gives back the lists, and which names were filled in with whom.
async fn fill_addresses(args: &Obj) -> Result<([Vec<String>; 3], Obj)> {
  let mut fields: [Vec<String>; 3] = ["to", "cc", "bcc"].map(|f| split_recipients(args.at(f)));
  // One lookup per name, however it is capitalised.
  let mut names: Vec<String> = Vec::new();
  for r in fields.iter().flatten().filter(|r| !r.contains('@')) {
    if !names.iter().any(|n| n.to_lowercase() == r.to_lowercase()) {
      names.push(r.clone());
    }
  }
  let mut filled: Obj = Obj::new();
  if names.is_empty() {
    return Ok((fields, filled));
  }
  let found: Vec<Vec<Contact>> = contacts::find_contacts(&names, 8).await?;
  for (name, contacts) in names.iter().zip(&found) {
    if let Some(one) = pick_contact(name, contacts) {
      filled.insert(name.clone(), one.describe().into());
      continue;
    }
    let message: String = if contacts.is_empty() {
      format!(
        "No contact matches \"{name}\". Give the email address, or try find_contacts with another spelling."
      )
    } else {
      let people: Vec<String> = contacts.iter().map(Contact::describe).collect();
      format!(
        "\"{name}\" matches more than one contact: {}. Give the address of the one meant.",
        people.join(", ")
      )
    };
    let candidates: Vec<Value> = contacts.iter().map(Contact::to_json).collect();
    return Err(Error::with_kind(Kind::Recipient(candidates), message));
  }
  for r in fields.iter_mut().flatten().filter(|r| !r.contains('@')) {
    let known = filled
      .iter()
      .find(|(name, _)| name.to_lowercase() == r.to_lowercase());
    if let Some((_, address)) = known {
      *r = address.as_str().unwrap_or_default().into();
    }
  }
  Ok((fields, filled))
}

/// Older connectors can submit a client path to request an upload link.
fn prepare_client_uploads(attachments: &[Value], uploads: &Uploads) -> Result<Option<Obj>> {
  let mut pending: Vec<Obj> = Vec::new();
  for (index, file) in attachments.iter().enumerate() {
    let path: &str = file.str("path");
    let other = ["contentBase64", "driveUrl", "uploadId"];
    if path.is_empty() || path.starts_with("upload:") || other.iter().any(|f| file.get(f).is_some())
    {
      continue;
    }
    let slashes: String = path.replace('\\', "/");
    let filename: &str = match file.str("filename") {
      "" => basename(&slashes),
      name => name,
    };
    let slot: Obj = uploads.prepare(filename, None)?;
    pending.push(obj! {
      "index": index,
      "filename": filename,
      "uploadUrl": slot.at("uploadUrl"),
      "uploadId": slot.at("uploadId"),
      "expiresAt": slot.at("expiresAt"),
      "replacement": json!({ "path": format!("upload:{}", slot.str("uploadId")) }),
    });
  }
  Ok((!pending.is_empty()).then(|| {
    obj! {
      "result": "upload_required",
      "status": "upload_required",
      "sent": false,
      "drafted": false,
      "pending": pending,
      "next": "Nothing was sent or drafted. PUT each raw file to its private uploadUrl with curl --fail --upload-file. After HTTP 201 replace each attachment at its zero-based index with its replacement object and call the same tool again. Keep URLs and IDs private.",
    }
  }))
}

fn uploaded(uploads: &Uploads, id: &str) -> Result<GivenFile> {
  let (filename, data) = uploads.get(id)?;
  Ok(GivenFile {
    filename,
    data: data.to_vec(),
  })
}

/// A download that can be attached: a real file, not a note or a web page.
fn attachable(file: Fetched) -> Option<Downloaded> {
  let Fetched::File(file) = file else {
    return None;
  };
  let page: bool = file.content_type.to_lowercase().starts_with("text/html");
  (!page && !file.data.is_empty()).then_some(file)
}

async fn load_attachment(file: &Value, options: &Options) -> Result<GivenFile> {
  let given = |field: &str| file.get(field).is_some();
  let alone: bool = file.as_object().is_some_and(|f| f.len() == 1);
  if let Value::Object(read) = file.at("read") {
    let got: Option<Downloaded> = attachable(read::download(read, Purpose::Pictures).await?);
    let Some(got) = got.filter(|f| !f.filename.is_empty()) else {
      bail!("The read reference did not resolve to a downloadable attachment.");
    };
    return Ok(GivenFile {
      filename: got.filename,
      data: got.data,
    });
  }
  let uploads: Option<&Uploads> = options.uploads.as_ref();
  if let Some(uploads) = uploads.filter(|_| !options.local_files)
    && let Some(id) = file.str("path").strip_prefix("upload:")
    && !["contentBase64", "driveUrl", "uploadId"]
      .into_iter()
      .any(given)
  {
    return uploaded(uploads, id);
  }
  if given("uploadId") {
    match uploads {
      Some(uploads) if alone => return uploaded(uploads, file.str("uploadId")),
      _ => bail!("Use uploadId alone on a server with email uploads enabled."),
    }
  }
  if !given("driveUrl") {
    return load_given_file(file, options.local_files);
  }
  if given("path") || given("contentBase64") {
    bail!("Use driveUrl alone, without path or contentBase64.");
  }
  let link: &str = trim(file.str("driveUrl"));
  let Some(got) = attachable(google::fetch_drive_file(link, Purpose::Pictures).await?) else {
    bail!("Drive did not return a downloadable attachment. Check the file link and permissions.");
  };
  let filename: String = match file.str("filename") {
    "" => got.filename,
    name => name.into(),
  };
  if filename.to_lowercase().ends_with(".pdf") && !got.data.starts_with(b"%PDF-") {
    bail!("Drive did not return a PDF. Try the direct Google Docs or Slides link.");
  }
  Ok(GivenFile {
    filename,
    data: got.data,
  })
}

/// draft_email and send_email.
pub async fn compose(args: &Obj, send: bool, options: &Options) -> Result<String> {
  let attachments: &[Value] = args.list("attachments");
  let alone = |a: &Value| a.as_object().is_some_and(|a| a.len() == 1);
  if attachments
    .iter()
    .any(|a| a.get("read").is_some() && !alone(a))
  {
    bail!("Use read alone for an attachment.");
  }
  if let Some(uploads) = &options.uploads
    && !options.local_files
    && let Some(request) = prepare_client_uploads(attachments, uploads)?
  {
    return Ok(to_json(request));
  }
  let (recipients, filled) = fill_addresses(args).await?;
  let mut files: Vec<GivenFile> = Vec::new();
  for attachment in attachments {
    files.push(load_attachment(attachment, options).await?);
  }
  deliver(args, recipients, filled, files, send, None).await
}

/// reply_email: answer the latest sender in the same conversation.
pub async fn reply(args: &Obj) -> Result<String> {
  let target: ReplyTarget = ReplyTarget {
    thread: args.str("threadId").into(),
    message: args.str("messageId").into(),
  };
  let (recipients, filled) = fill_addresses(args).await?;
  let send: bool = args.str("action") == "send";
  deliver(args, recipients, filled, Vec::new(), send, Some(target)).await
}

async fn deliver(
  args: &Obj,
  [to, cc, bcc]: [Vec<String>; 3],
  filled: Obj,
  files: Vec<GivenFile>,
  send: bool,
  reply: Option<ReplyTarget>,
) -> Result<String> {
  // The schema trims a reply's text.
  let body: &str = match reply {
    Some(_) => trim(args.str("body")),
    None => args.str("body"),
  };
  let message: MailMessage = MailMessage::new(&to, &cc, &bcc, args.str("subject"), body)?;
  if reply.is_some() && message.recipients().count() != 1 {
    bail!("Reply to one sender only.");
  }
  let lookup: Obj = obj! {
    "to": message.to,
    "subject": message.subject,
    "after": iso(now_ms()),
    "threadId" ?: reply.as_ref().map(|r| &r.thread),
  };
  let result: MailResult = compose_email(&message, &files, send, reply.as_ref())
    .await
    .map_err(|mut error| {
      if send {
        error.message += &format!(
          " Do not resend automatically. Check verify_sent_email with {}",
          Value::from(lookup.clone())
        );
      }
      error
    })?;
  let attached: Vec<String> = files
    .iter()
    .filter(|f| !result.drive_links.contains(&f.filename))
    .map(|f| {
      let size: String = to_fixed(f.data.len() as f64 / 1024.0, 1);
      format!("{} ({size} KB)", f.filename)
    })
    .collect();
  let summary: Obj = obj! {
    ..message.describe(),
    "filledFromContacts" ?: (!filled.is_empty()).then_some(filled),
    "convertedToDriveLinks" ?: (!result.drive_links.is_empty()).then_some(result.drive_links),
    "attachments" ?: (!attached.is_empty()).then_some(attached),
  };
  let found: bool = result.found;
  Ok(to_json(if send {
    obj! {
      "result": "sent",
      "status": if found { "sent" } else { "unverified" },
      "verify": json!({ "tool": "verify_sent_email", "arguments": lookup }),
      ..summary,
      "inSent": found,
      "gmail": result.url,
      "note" ?: (!found).then_some("Gmail took the message, but it did not show in Sent yet. Use verify_sent_email to check Sent before sending it again."),
    }
  } else {
    let lookup: Obj = obj! { ..lookup, "folder": "drafts" };
    obj! {
      "result": "drafted",
      "status": if found { "drafted" } else { "unverified" },
      "verify": json!({ "tool": "get_email_status", "arguments": lookup }),
      ..summary,
      "inDrafts": found,
      "gmail": result.url,
      "next": if found {
        "Review the draft in Gmail before sending."
      } else {
        "Check get_email_status before creating another draft."
      },
    }
  }))
}
