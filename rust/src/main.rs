//! The MCP server. See lib.rs.
use std::process::ExitCode;

use d2l_mcp::{Program, start};

fn main() -> ExitCode {
  start(Program::Server)
}
