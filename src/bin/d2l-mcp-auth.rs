//! Manages the saved login. See auth_cli.rs.
use std::process::ExitCode;

use d2l_mcp::{Program, start};

fn main() -> ExitCode {
  start(Program::Auth)
}
