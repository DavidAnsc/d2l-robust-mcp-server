//! Read Gmail's search list without opening conversations. Only explicit reads open a thread.
use serde_json::Value;

use crate::{
  bail,
  browser::{Browser, css, wait},
  client::Downloaded,
  config,
  error::Result,
  google::{on_sign_in_page, with_google},
  js::Json,
  mail_message::{Route, is_gmail_page, mailbox_url},
  tools::decode_base64,
};

/// Open a page of Gmail; false when it asks for a sign-in instead.
async fn open(browser: &Browser, route: Route<'_>) -> Result<bool> {
  browser.use_normal_user_agent().await;
  let url = mailbox_url(route, config::google_email().as_deref())?;
  browser.goto(url.as_str()).await?;
  on_gmail(browser).await
}

async fn on_gmail(browser: &Browser) -> Result<bool> {
  let url: String = browser.url().await?;
  if on_sign_in_page(&url) {
    return Ok(false);
  }
  if !is_gmail_page(&url) {
    bail!("Gmail did not open.");
  }
  Ok(true)
}

fn enabled() -> Result<()> {
  if !config::email_enabled() {
    bail!("Email is disabled.");
  }
  Ok(())
}

pub struct SearchPage {
  /// { threadId, subject, participants, snippet, date, unread, grouped } each.
  pub rows: Vec<Value>,
  pub has_more: bool,
}

fn thread_ids(page: &Value) -> Vec<&str> {
  page
    .list("rows")
    .iter()
    .map(|r| r.str("threadId"))
    .collect()
}

/// One page of Gmail's search results. Gmail's own "/p2" address can show page-one rows, so
/// later pages are reached with its Next button.
pub async fn search(query: &str, gmail_page: i64) -> Result<SearchPage> {
  if gmail_page < 1 {
    bail!("Invalid Gmail page.");
  }
  enabled()?;
  with_google(async |browser: &Browser| {
    if !open(browser, Route::Search(query)).await? {
      return Ok(None);
    }
    let mut previous: Value = Value::Null;
    let mut current: i64 = 1;
    loop {
      let mut result: Option<Value> = None;
      for i in 0..30 {
        wait(500).await;
        let script: &str = include_str!("page/mail_search.js");
        let seen: Value = browser
          .evaluate(script, &[query.into(), current.into()])
          .await?;
        // An empty list can still be filling, and an unchanged one can be the page before.
        let settled: bool = !seen.is_null() && (!seen.list("rows").is_empty() || i >= 3);
        if settled
          && (thread_ids(&previous).is_empty() || thread_ids(&seen) != thread_ids(&previous))
        {
          result = Some(seen);
          break;
        }
      }
      let Some(result) = result else {
        bail!("Gmail search timed out. Results are unverified. Do not resend.");
      };
      let has_more: bool = result.is_true("hasMore");
      if current == gmail_page {
        return Ok(Some(SearchPage {
          rows: result.list("rows").to_vec(),
          has_more,
        }));
      }
      if !has_more {
        return Ok(Some(SearchPage {
          rows: Vec::new(),
          has_more: false,
        }));
      }
      previous = result;
      browser.click(&css(&[".amD.T-I-Js-Gs"])).await?;
      current += 1;
    }
  })
  .await
}

/// The conversation showing: { subject, messages: [{ messageId, from, date, body, files }] }.
/// None when Gmail asks for a sign-in.
pub async fn open_thread(browser: &Browser, thread: &str) -> Result<Option<Value>> {
  if !on_gmail(browser).await? {
    return Ok(None);
  }
  for _ in 0..30 {
    wait(500).await;
    let script: &str = include_str!("page/mail_thread.js");
    let found: Value = browser.evaluate(script, &[thread.into()]).await?;
    if !found.is_null() {
      return Ok(Some(found));
    }
  }
  bail!("Gmail could not load the conversation. Check the threadId with search_emails.")
}

/// A conversation, opened (which may mark it read).
pub async fn read_thread(thread: &str) -> Result<Value> {
  enabled()?;
  with_google(async |browser: &Browser| {
    if !open(browser, Route::Thread(thread)).await? {
      return Ok(None);
    }
    match open_thread(browser, thread).await? {
      Some(found) => Ok(Some(found)),
      None => bail!("Gmail closed the conversation."),
    }
  })
  .await
}

/// Only an attachment actually listed on this Gmail message; never a caller's URL.
pub async fn attachment(thread: &str, message: &str, part: &str) -> Result<Downloaded> {
  enabled()?;
  with_google(async |browser: &Browser| {
    if !open(browser, Route::Thread(thread)).await? {
      return Ok(None);
    }
    let Some(found) = open_thread(browser, thread).await? else {
      bail!("Gmail closed the conversation.");
    };
    let Some(file) = found
      .list("messages")
      .iter()
      .find(|m| m.str("messageId") == message)
      .and_then(|m| m.list("files").iter().find(|f| f.str("part") == part))
    else {
      bail!("Attachment not found. Refresh the message with read_email.");
    };
    let filename: &str = file.str("name");
    let got: Value = browser
      .evaluate(
        include_str!("page/mail_attachment.js"),
        &[message.into(), part.into(), config::max_file_bytes().into()],
      )
      .await?;
    if got.is_null() {
      return Err(config::file_too_large(filename));
    }
    Ok(Some(Downloaded {
      filename: filename.into(),
      content_type: got.str("type").into(),
      data: decode_base64(got.str("data")),
    }))
  })
  .await
}
