//! The shared HTTP client, for everything the server fetches itself.
use std::{sync::LazyLock, time::Duration};

use reqwest::{Client, Response, redirect::Policy};

use crate::{
  config,
  error::{Error, Result},
};

fn build(redirects: Policy) -> Client {
  let builder = Client::builder()
    .user_agent("node")
    .redirect(redirects)
    .read_timeout(Duration::from_secs(300));
  #[cfg(feature = "fake-school")]
  let builder = builder.tls_danger_accept_invalid_certs(true);
  builder.build().expect("the HTTP client starts")
}

/// Follows redirects; never sends the browser's cookies.
pub fn client() -> &'static Client {
  static CLIENT: LazyLock<Client> = LazyLock::new(|| build(Policy::limited(20)));
  &CLIENT
}

/// Leaves redirects to the caller, who decides which cookies the next address may see.
pub fn no_redirects() -> &'static Client {
  static CLIENT: LazyLock<Client> = LazyLock::new(|| build(Policy::none()));
  &CLIENT
}

/// The body, stopping as soon as it passes the file limit.
pub async fn body_within_limit(mut response: Response) -> Result<Vec<u8>> {
  let limit: u64 = config::max_file_bytes();
  let mut data: Vec<u8> = Vec::new();
  while let Some(chunk) = response.chunk().await.map_err(Error::from)? {
    if (data.len() + chunk.len()) as u64 > limit {
      return Err(config::file_too_large("File"));
    }
    data.extend_from_slice(&chunk);
  }
  Ok(data)
}

/// A response header, or "".
pub fn header(response: &Response, name: &str) -> String {
  response
    .headers()
    .get(name)
    .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
    .unwrap_or_default()
}
