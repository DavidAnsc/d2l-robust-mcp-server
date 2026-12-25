//! The one error type, with the kinds that clients are told about by a fixed code.
use std::fmt;

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
  Plain,
  /// The saved login no longer works.
  SessionExpired,
  /// Google asks for a sign-in. `browser_refused`: a visible window may still work.
  GoogleSignIn {
    browser_refused: bool,
  },
  /// An error answer from the Brightspace API.
  Api(u16),
  /// A recipient's name that matched nobody, or more than one person.
  Recipient(Vec<Value>),
}

/// Cloneable, because calls running at the same time share one request and its failure.
#[derive(Clone, Debug)]
pub struct Error {
  pub kind: Kind,
  pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
  pub fn new(message: impl Into<String>) -> Self {
    Self {
      kind: Kind::Plain,
      message: message.into(),
    }
  }

  pub fn with_kind(kind: Kind, message: impl Into<String>) -> Self {
    Self {
      kind,
      message: message.into(),
    }
  }

  pub fn status(&self) -> Option<u16> {
    match self.kind {
      Kind::Api(status) => Some(status),
      _ => None,
    }
  }

  /// A login problem (D2L's or Google's): nothing else will work either, so stop.
  pub fn is_login(&self) -> bool {
    matches!(self.kind, Kind::SessionExpired | Kind::GoogleSignIn { .. })
  }

  pub fn is_google(&self) -> bool {
    matches!(self.kind, Kind::GoogleSignIn { .. })
  }
}

impl fmt::Display for Error {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(&self.message)
  }
}

impl std::error::Error for Error {}

macro_rules! from_error {
  ($($from:ty),*) => {$(
    impl From<$from> for Error {
      fn from(error: $from) -> Self {
        Self::new(error.to_string())
      }
    }
  )*};
}
from_error!(
  std::io::Error,
  serde_json::Error,
  url::ParseError,
  thirtyfour::error::WebDriverError
);

impl From<reqwest::Error> for Error {
  /// In Node's words, which clients of the TypeScript server already know. The first one also
  /// marks the failure as a timeout (see server.rs).
  fn from(error: reqwest::Error) -> Self {
    Self::new(if error.is_timeout() {
      "The operation was aborted due to timeout"
    } else if error.is_body() || error.is_decode() {
      "terminated"
    } else {
      "fetch failed"
    })
  }
}

/// Return early with a plain error.
#[macro_export]
macro_rules! bail {
  ($($arg:tt)*) => {
    return Err($crate::error::Error::new(format!($($arg)*)))
  };
}
