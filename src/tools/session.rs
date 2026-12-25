//! Whether the saved login still works, and signing in again.
use crate::{
  auth, client,
  error::Result,
  js::{Obj, to_json},
  obj, session,
};

/// Stay well under the roughly one-minute limit MCP clients put on a tool call.
pub const SIGN_IN_WAIT_MS: u64 = 40_000;

/// The session status; with `check`, after a lightweight live API call.
pub async fn report(check: bool) -> Obj {
  let mut problem: Option<String> = None;
  if check && let Err(error) = client::whoami(true).await {
    // An expired login has already updated the status; report anything else alongside it.
    problem = (!error.is_login()).then_some(error.message);
  }
  obj! {
    ..session::session_status(),
    "google": session::google_status(),
    "checkError" ?: problem,
  }
}

pub async fn sign_in_again() -> Result<String> {
  Ok(to_json(if auth::sign_in_again(SIGN_IN_WAIT_MS).await? {
    obj! { "result": "signed_in", "next": "Signed in. Retry the failed read." }
  } else {
    obj! {
      "result": "in_progress",
      "next": "Still signing in. Call sign_in_again again, then retry the failed read.",
    }
  }))
}
