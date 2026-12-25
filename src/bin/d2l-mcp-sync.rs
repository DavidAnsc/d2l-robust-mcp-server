//! Copies courses to disk. See sync_cli.rs.
use std::process::ExitCode;

use d2l_mcp::{Program, start};

fn main() -> ExitCode {
  start(Program::Sync)
}
