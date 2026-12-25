//! Gmail through the school Google account, with the same saved browser profile as D2L and Drive.
//!
//! Like Drive (google.rs), this uses no Gmail API: that would need a Google Cloud project and,
//! for school accounts, an administrator's approval. Instead it does what a person would: open
//! Gmail's compose window with the recipients and subject filled in, type the body, attach
//! files, and then either leave it as a draft or press Send. Afterwards it looks the message up
//! in Drafts or Sent, so the answer says whether Gmail really has it.
//!
//! This leans on how Gmail's web page works today (the selectors here and the scripts in
//! page/), so it is the part most likely to need fixing if Google changes the page. The
//! selectors are ones that don't depend on the page's language.
use std::{
  collections::HashSet,
  path::PathBuf,
  sync::LazyLock,
  time::{Duration, Instant},
};

use serde_json::{Value, json};
use url::Url;

use crate::{
  bail,
  browser::{Browser, Selector, css, wait},
  cache::{create_private_dir, write_private},
  config,
  convert::TempDir,
  drive_url::origin,
  error::Result,
  extract::basename,
  google::{on_sign_in_page, with_google},
  js::{Json, iso, now_ms, squash, trim},
  mail_message::{
    GMAIL_ORIGIN, MailMessage, Route, compose_url, drafts_search_url, is_gmail_page, mail_lookup,
    mailbox_url,
  },
  mailbox::open_thread,
  re,
  tools::{DAY_MS, GivenFile},
};

pub struct MailResult {
  /// Attachments Gmail turned into Google Drive links.
  pub drive_links: Vec<String>,
  /// Found afterwards in Drafts (draft) or Sent (send).
  pub found: bool,
  /// Where to see it in Gmail.
  pub url: String,
}

/// The message a reply answers.
pub struct ReplyTarget {
  pub thread: String,
  pub message: String,
}

const COMPOSE_WAIT_S: u64 = 30;
const UPLOAD_WAIT_S: u64 = 90;
const SAVE_WAIT_S: u64 = 20;
const SEND_WAIT_S: u64 = 20;
const UNDO_WAIT_S: u64 = 40;
/// At least this long after the compose window closes, for Gmail's "Undo send" delay.
const MIN_AFTER_SEND_S: u64 = 6;
const FIND_WAIT_S: u64 = 20;

static SUBJECT: LazyLock<Selector> = LazyLock::new(|| css(&["input[name=\"subjectbox\"]"]));
static BODY: LazyLock<Selector> = LazyLock::new(|| {
  css(&[
    "div[g_editable=\"true\"][contenteditable=\"true\"]",
    "div[role=\"textbox\"][contenteditable=\"true\"]",
  ])
});
static SEND: LazyLock<Selector> = LazyLock::new(|| {
  css(&[
    "div[role=\"button\"].aoO",
    "[role=\"button\"][data-tooltip*=\"Enter\"]",
  ])
});
const FILE_INPUT: &str = "input[type=\"file\"][name=\"Filedata\"], input[type=\"file\"]";
/// The "Undo" link in the toast Gmail shows while a sent message can still be called back.
static UNDO: LazyLock<Selector> = LazyLock::new(|| css(&["#link_undo"]));
/// Gmail's dialogs: a bad address, "Did you mean to attach files?", a blocked file type. Not
/// role="dialog": the compose window itself can be one.
static DIALOG: LazyLock<Selector> = LazyLock::new(|| css(&["[role=\"alertdialog\"]"]));

fn in_seconds(seconds: u64) -> Instant {
  Instant::now() + Duration::from_secs(seconds)
}

async fn check_reply(page: &Browser, to: &str) -> Result<()> {
  let script: &str = include_str!("page/reply_recipient.js");
  if page.evaluate(script, &[to.to_lowercase().into()]).await? != true {
    bail!(
      "Could not confirm the sole reply recipient. Review the thread in Gmail. Nothing was sent."
    );
  }
  Ok(())
}

async fn begin_reply(page: &Browser, target: &ReplyTarget, message: &MailMessage) -> Result<()> {
  let Some(thread) = open_thread(page, &target.thread).await? else {
    bail!("Gmail signed out before replying.");
  };
  let unchanged: bool = thread.str("subject") == message.subject
    && thread.list("messages").last().is_some_and(|last| {
      last.str("messageId") == target.message
        && last.str("from").to_lowercase() == message.to[0].to_lowercase()
    });
  if !unchanged {
    bail!("The latest message, sender or subject changed. Read the thread again before replying.");
  }
  let script: &str = include_str!("page/reply_open.js");
  if page.evaluate(script, &[(&*target.message).into()]).await? != true {
    bail!("No unique reply editor available. Check for existing drafts in Gmail.");
  }
  for _ in 0..20 {
    if page.is_visible(&BODY).await {
      break;
    }
    wait(250).await;
  }
  check_reply(page, &message.to[0]).await
}

/// Attachments on disk, for the page's file input to read.
struct TempFiles {
  /// Deleted with this.
  _dir: Option<TempDir>,
  paths: Vec<PathBuf>,
}

impl TempFiles {
  /// Each file in its own folder, so two files with the same name both keep it.
  fn new(files: &[GivenFile]) -> Result<Self> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if files.is_empty() {
      return Ok(Self { _dir: None, paths });
    }
    let dir: TempDir = TempDir::new("d2l-mail-")?;
    for (i, file) in files.iter().enumerate() {
      let folder: PathBuf = dir.join(i.to_string());
      create_private_dir(&folder)?;
      let given: String = file.filename.replace('\\', "/");
      let name: String = match basename(&given) {
        "" | "." | ".." => format!("attachment-{}", i + 1),
        name => name.into(),
      };
      let path: PathBuf = folder.join(name);
      write_private(&path, &file.data)?;
      paths.push(path);
    }
    Ok(Self {
      _dir: Some(dir),
      paths,
    })
  }

  fn names(&self) -> Vec<String> {
    self
      .paths
      .iter()
      .filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned()))
      .collect()
  }
}

/// Open Gmail's compose window for `message` (or a reply), attach `attachments`, then save it
/// as a draft or send it. Fails, before anything is sent, if Gmail doesn't take the recipients,
/// the body or a file, or shows a dialog instead of sending.
pub async fn compose_email(
  message: &MailMessage,
  attachments: &[GivenFile],
  send: bool,
  reply: Option<&ReplyTarget>,
) -> Result<MailResult> {
  let account: Option<String> = config::google_email();
  let account: Option<&str> = account.as_deref();
  let files: TempFiles = TempFiles::new(attachments)?;
  with_google(async |page: &Browser| {
    page.use_normal_user_agent().await;
    let url: String = match reply {
      Some(reply) => mailbox_url(Route::Thread(&reply.thread), account)?.into(),
      None => compose_url(message, account),
    };
    page.goto(&url).await?;
    if on_sign_in_page(&page.url().await?) {
      return Ok(None);
    }
    if let Some(reply) = reply {
      begin_reply(page, reply, message).await?;
    } else {
      wait_for_compose(page).await?;
      check_recipients(page, message).await?;
    }
    if !files.paths.is_empty() {
      attach(page, &files).await?;
    }
    page.network_events().await; // from here on: requests made because of the body and the send
    let drive_links: Vec<String> = type_body(page, &message.body, files.names()).await?;
    if reply.is_some() {
      check_reply(page, &message.to[0]).await?;
    }
    let compose: Compose<'_> = Compose {
      page,
      message,
      account,
      reply: reply.is_some(),
      drive_links,
      seen: SaveRequests::default(),
    };
    if send {
      compose.finish_send().await.map(Some)
    } else {
      compose.finish_draft().await.map(Some)
    }
  })
  .await
}

async fn wait_for_compose(page: &Browser) -> Result<()> {
  let deadline: Instant = in_seconds(COMPOSE_WAIT_S);
  while Instant::now() < deadline {
    if page.is_visible(&SUBJECT).await && page.is_visible(&BODY).await {
      return Ok(());
    }
    let url: String = page.url().await?;
    if !is_gmail_page(&url) && !on_sign_in_page(&url) && !url.starts_with("about:") {
      let url: Url = Url::parse(&url)?;
      bail!(
        "Gmail did not open for the school Google account (it went to {}{}). The school may have turned Gmail off for students.",
        origin(&url),
        url.path()
      );
    }
    wait(500).await;
  }
  let title: Value = page
    .evaluate("return document.title", &[])
    .await
    .unwrap_or_default();
  bail!(
    "Gmail's compose window did not open within {COMPOSE_WAIT_S}s (page: \"{}\").",
    title.as_str().unwrap_or_default()
  )
}

/// Gmail turns each address into a chip carrying it; one that is missing was not taken.
async fn check_recipients(page: &Browser, message: &MailMessage) -> Result<()> {
  let html: Value = page.evaluate("return document.body.innerHTML", &[]).await?;
  let html: String = html.as_str().unwrap_or_default().to_lowercase();
  let missing: Vec<&str> = message
    .recipients()
    .filter(|a| !html.contains(&a.to_lowercase()))
    .map(String::as_str)
    .collect();
  if !missing.is_empty() {
    bail!(
      "Gmail's compose window did not take {}. Nothing was sent or saved.",
      missing.join(", ")
    );
  }
  Ok(())
}

async fn dialog_text(page: &Browser) -> Option<String> {
  let texts: Vec<String> = page
    .texts(&DIALOG)
    .await
    .iter()
    .map(|t| squash(t))
    .filter(|t| !t.is_empty())
    .collect();
  (!texts.is_empty()).then(|| texts.join(" / "))
}

async fn attach(page: &Browser, files: &TempFiles) -> Result<()> {
  page.set_files(FILE_INPUT, &files.paths).await?;
  let names: Vec<String> = files.names();
  let deadline: Instant = in_seconds(UPLOAD_WAIT_S);
  while Instant::now() < deadline {
    wait(1000).await;
    if let Some(dialog) = dialog_text(page).await {
      bail!("Gmail refused an attachment: {dialog}. Nothing was sent or saved.");
    }
    let state: Value = page
      .evaluate(
        r#"return { text: document.body.innerText, uploading: [...document.querySelectorAll('[role="progressbar"]')].filter((e) => e.getClientRects().length > 0).length }"#,
        &[],
      )
      .await?;
    let text: &str = state.str("text");
    if state.int("uploading") == Some(0) && names.iter().all(|n| text.contains(&**n)) {
      return Ok(());
    }
  }
  bail!("Gmail did not finish uploading the attachments within {UPLOAD_WAIT_S}s. Nothing was sent.")
}

/// Put the body at the top of the editor. Returns which of the attached files Gmail turned into
/// Google Drive links.
async fn type_body(page: &Browser, body: &str, names: Vec<String>) -> Result<Vec<String>> {
  let Some(editor) = page.find(&BODY).await.into_iter().next() else {
    bail!("Gmail's compose window has no message box. Nothing was sent or saved.");
  };
  let mut lines: Vec<&str> = body.split('\n').collect();
  lines.extend(["", ""]); // A blank line after it, so it doesn't run into the signature.
  let typed: Value = page
    .evaluate(
      include_str!("page/mail_body.js"),
      &[editor.to_json()?, lines.into()],
    )
    .await?;
  let first: &str = body
    .split('\n')
    .find(|line| !trim(line).is_empty())
    .unwrap_or_default();
  if !squash(typed.str("text")).contains(&squash(first)) {
    bail!("Could not type the message into Gmail. Nothing was sent or saved.");
  }
  let links: &[Value] = typed.list("links");
  Ok(
    names
      .into_iter()
      .filter(|name| links.iter().any(|l| l == name))
      .collect(),
  )
}

/// Gmail's Save requests (for drafts and sends): which started, and which got an answer.
#[derive(Default)]
struct SaveRequests {
  started: HashSet<String>,
  ok: bool,
}

impl SaveRequests {
  /// Take in the network events since the last look. `started` keeps the unfinished ones.
  async fn look(&mut self, page: &Browser) {
    for event in page.network_events().await {
      let params: &Value = event.at("params");
      let id: &str = params.str("requestId");
      match event.str("method") {
        "Network.requestWillBeSent" => {
          let save = re!(r"^https://mail\.google\.com/sync/u/[0-9]+/i/s\b");
          if save.is_match(params.at("request").str("url")) {
            self.started.insert(id.into());
          }
        }
        "Network.responseReceived" if self.started.contains(id) => {
          self.ok |= params.at("response").int("status") == Some(200);
        }
        "Network.loadingFinished" | "Network.loadingFailed" => {
          self.started.remove(id);
        }
        _ => {}
      }
    }
  }
}

/// A filled-in message, ready to save or send.
struct Compose<'a> {
  page: &'a Browser,
  message: &'a MailMessage,
  account: Option<&'a str>,
  reply: bool,
  drive_links: Vec<String>,
  seen: SaveRequests,
}

impl Compose<'_> {
  fn result(self, found: bool, folder: &str) -> MailResult {
    MailResult {
      drive_links: self.drive_links,
      found,
      url: format!("{GMAIL_ORIGIN}/mail/#{folder}"),
    }
  }

  async fn finish_draft(mut self) -> Result<MailResult> {
    let deadline: Instant = in_seconds(SAVE_WAIT_S);
    while Instant::now() < deadline && !self.seen.ok {
      wait(1000).await;
      self.seen.look(self.page).await;
    }
    wait(1000).await;
    let found: bool = self.find("drafts", None).await;
    if !self.seen.ok && !found {
      bail!(
        "Gmail did not confirm the draft was saved, and it is not in Drafts. Try again, or check Drafts in Gmail."
      );
    }
    Ok(self.result(found, "drafts"))
  }

  async fn finish_send(mut self) -> Result<MailResult> {
    let page: &Browser = self.page;
    let after: String = iso(now_ms());
    let drafts: String = drafts_search_url(self.message, self.account);
    let linked: bool = !self.drive_links.is_empty();
    let conversion: String = if linked {
      format!(
        "Gmail converted {} to Google Drive links. ",
        self.drive_links.join(", ")
      )
    } else {
      String::new()
    };
    let request: Value = if linked {
      access_request(page, self.message, &self.drive_links).await?
    } else {
      Value::Null
    };
    self.press_send().await?;

    // Usually the compose window closes, or Gmail shows its "Undo" toast, once it takes the
    // message; a dialog means it did not. On the full-page compose (tf=cm) the Subject box can
    // stay on screen after sending, so neither showing is not proof of failure: Sent decides
    // below.
    let mut taken: bool = false;
    let mut shared: bool = false;
    let mut deadline: Instant = in_seconds(SEND_WAIT_S);
    while Instant::now() < deadline {
      wait(500).await;
      if linked {
        match &*check_access(page, &request, shared).await? {
          "confirmed" => {
            shared = true;
            deadline = in_seconds(SEND_WAIT_S);
            continue;
          }
          "waiting" => continue,
          "review" => bail!(
            "{conversion}Gmail needs Drive access approval. Could not verify recipient-only Viewer access for this file. Review the draft in Gmail instead of resending: {drafts}"
          ),
          _ => {}
        }
      }
      if let Some(dialog) = dialog_text(page).await {
        bail!(
          "{conversion}Gmail did not send the message: {dialog}. It was left unsent (Gmail may keep it in Drafts)."
        );
      }
      let editor: &Selector = if self.reply { &BODY } else { &SUBJECT };
      if page.is_visible(&UNDO).await || (!linked && !page.is_visible(editor).await) {
        taken = true;
        break;
      }
    }

    // Gmail holds a sent message for a few seconds so it can be undone, and only then sends it
    // from the page. Closing the browser before that would cancel it, so wait it out.
    let closed: Instant = Instant::now();
    while closed.elapsed().as_secs() < UNDO_WAIT_S {
      wait(1000).await;
      self.seen.look(page).await;
      let undo_showing: bool = page.is_visible(&UNDO).await;
      let pending: bool = !self.seen.started.is_empty();
      if !undo_showing && !pending && closed.elapsed().as_secs() >= MIN_AFTER_SEND_S {
        break;
      }
    }

    let found: bool = self.find("sent", Some(&after)).await;
    if !found && (!taken || linked) {
      let status: &str = if self.find("drafts", None).await {
        "A matching draft exists."
      } else {
        "Check Sent and Drafts before retrying."
      };
      let advice: &str = if shared {
        " The Viewer access prompt was accepted. Check Sent before taking any further action."
      } else if linked {
        " Review the recipient’s Drive access in Gmail."
      } else {
        ""
      };
      bail!(
        "Gmail did not confirm sending or find a Sent match. {conversion}{status}{advice} Do not resend automatically. {drafts}"
      );
    }
    Ok(self.result(found, "sent"))
  }

  async fn press_send(&self) -> Result<()> {
    let page: &Browser = self.page;
    if self.reply {
      check_reply(page, &self.message.to[0]).await?;
      let script: &str = include_str!("page/reply_send.js");
      if page.evaluate(script, &[]).await? != true {
        bail!("Could not isolate the reply Send button. Check Drafts.");
      }
      return Ok(());
    }
    if page.is_visible(&SEND).await {
      page.click(&SEND).await
    } else {
      page.press_control_enter(&BODY).await
    }
  }

  /// Whether Gmail's search shows the message. A check only: any failure means "not found".
  async fn find(&self, folder: &str, after: Option<&str>) -> bool {
    self.search_for(folder, after).await.unwrap_or(false)
  }

  /// Inside Gmail's app this only changes the part of the address after #, so the page is not
  /// reloaded (which could cut off a send still going).
  async fn search_for(&self, folder: &str, after: Option<&str>) -> Result<bool> {
    let page: &Browser = self.page;
    let after: String = after.map_or_else(|| iso(now_ms() - DAY_MS), str::to_owned);
    let query: String = mail_lookup(&self.message.to, &self.message.subject, &after, folder)?;
    let target: Url = mailbox_url(Route::Search(&query), self.account)?;
    let current: String = page.url().await?;
    // Gmail turns the compose address (view=cm) into tf=cm; a hash change on that page doesn't
    // search.
    if is_gmail_page(&current) && !re!(r"[?&](view|tf)=cm\b").is_match(&current) {
      let hash: String = format!("#{}", target.fragment().unwrap_or_default());
      page
        .evaluate("location.hash = arguments[0]", &[hash.into()])
        .await?;
    } else {
      page.goto(target.as_str()).await?;
    }
    let args: [Value; 2] = [(&*self.message.subject).into(), query.into()];
    let deadline: Instant = in_seconds(FIND_WAIT_S);
    while Instant::now() < deadline {
      wait(1000).await;
      if page
        .evaluate(include_str!("page/mail_found.js"), &args)
        .await?
        == true
      {
        return Ok(true);
      }
    }
    Ok(false)
  }
}

// Gmail's extra Send step when an uploaded attachment becomes a Drive link ------------------------

/// Who may be given access to which file, or null when that is not one person and one file.
async fn access_request(page: &Browser, message: &MailMessage, files: &[String]) -> Result<Value> {
  let ([file], 1) = (files, message.recipients().count()) else {
    return Ok(Value::Null);
  };
  let recipient: String = message.to[0].to_lowercase();
  // Gmail sometimes displays just the recipient's name in the sharing dialog.
  let names: Value = page
    .evaluate(
      include_str!("page/recipient_names.js"),
      &[(&*recipient).into()],
    )
    .await?;
  Ok(json!({ "filename": file, "recipient": recipient, "names": names }))
}

/// Deal with the sharing dialog, wherever it is: "absent", "review" (a person must look),
/// "confirmed" (pressed Send for Viewer access) or "waiting" (pressed before, still showing).
async fn check_access(page: &Browser, request: &Value, clicked: bool) -> Result<String> {
  let inspect = async || -> Result<String> {
    let script: &str = include_str!("page/confirm_viewer.js");
    let decision: Value = page
      .evaluate(script, &[request.clone(), clicked.into()])
      .await?;
    Ok(decision.as_str().unwrap_or_default().into())
  };
  let decision: String = inspect().await?;
  if decision != "absent" {
    return Ok(decision);
  }
  let frames: Selector = css(&[
    "iframe[src^=\"https://drive.google.com/\"],iframe[src^=\"https://docs.google.com/\"],iframe[src^=\"https://mail.google.com/\"]",
  ]);
  for frame in page.find(&frames).await {
    let decision: Result<String> = async {
      page.enter_frame(frame).await?;
      inspect().await
    }
    .await;
    page.top_frame().await?;
    let decision: String = decision?;
    if decision != "absent" {
      return Ok(decision);
    }
  }
  Ok("absent".into())
}
