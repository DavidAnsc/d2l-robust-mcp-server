//! The MCP server for D2L Brightspace and its two companions, which share one saved login:
//!  - `d2l-mcp` (main.rs): the server. Over stdio by default; `--http` for HTTP.
//!  - `d2l-mcp-auth` (auth_cli.rs): log in, and move a login between machines.
//!  - `d2l-mcp-sync` (sync_cli.rs): write a Markdown copy of every active course to disk.
mod auth;
mod auth_cli;
mod browser;
mod cache;
mod client;
mod config;
mod contacts;
mod content_tree;
mod convert;
mod docx;
mod drive_url;
mod error;
mod extract;
mod gmail;
mod google;
mod http;
mod js;
mod login_page;
mod mail_message;
mod mailbox;
mod marshal;
mod net;
mod oauth;
mod pdf;
mod prompts;
mod saved_cookies;
mod server;
mod session;
mod sync_cli;
mod tools;
mod validate;

use std::{process::ExitCode, sync::Arc};

use serde_json::Value;
use tokio::{
  io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
  runtime::{Builder, LocalOptions, LocalRuntime},
  sync::Mutex,
  task::JoinSet,
};

use crate::{
  error::Result,
  server::{Message, Server, VERSION, classify},
  tools::Options,
};

fn help() -> String {
  format!(
    "d2l-mcp {VERSION}: MCP server for D2L Brightspace (read-only)

Usage:
  d2l-mcp            Serve over stdio (for Claude Desktop and other local clients)
  d2l-mcp --http     Serve over streamable HTTP (see D2L_HTTP_* settings)
  d2l-mcp --version
  d2l-mcp --help

Log in first with: d2l-mcp-auth"
  )
}

/// Add the settings in ./.env, except the ones already set.
fn load_env_file() {
  let Ok(text) = std::fs::read_to_string(".env") else {
    return;
  };
  let line = re!(
    r#"(?m)^[ \t]*(?:export[ \t]+)?([\w.-]+)[ \t]*=[ \t]*(?:"((?s:[^"]*))"|'((?s:[^']*))'|([^\r\n#]*))"#
  );
  for found in line.captures_iter(&text) {
    let (name, quoted) = (&found[1], found.get(2));
    let value: String = match quoted.or(found.get(3)).or(found.get(4)) {
      Some(value) if quoted.is_some() => value.as_str().replace("\\n", "\n"),
      Some(value) if found.get(4).is_some() => js::trim(value.as_str()).into(),
      Some(value) => value.as_str().into(),
      None => String::new(),
    };
    if std::env::var_os(name).is_none() {
      set_var(name, &value);
    }
  }
}

/// Answer the messages on stdin, one JSON-RPC message a line, until it closes.
async fn serve_stdio() -> Result<()> {
  let server: Arc<Server> = Arc::new(Server::new(Options {
    local_files: true,
    ..Options::default()
  }));
  let out: Arc<Mutex<tokio::io::Stdout>> = Arc::new(Mutex::new(tokio::io::stdout()));
  let mut lines = BufReader::new(tokio::io::stdin()).lines();
  let mut running: JoinSet<()> = JoinSet::new();
  eprintln!("D2L Brightspace MCP server running on stdio");
  while let Some(line) = lines.next_line().await? {
    while running.try_join_next().is_some() {}
    let Ok(message) = js::parse_json(&line) else {
      continue;
    };
    if classify(&message) != Some(Message::Request) {
      continue;
    }
    let (server, out) = (server.clone(), out.clone());
    running.spawn_local(async move {
      let answer: Value = server.answer(&message).await;
      let mut out = out.lock().await;
      let _ = out.write_all(format!("{answer}\n").as_bytes()).await;
      let _ = out.flush().await;
    });
  }
  while running.join_next().await.is_some() {}
  Ok(())
}

/// Change a setting for the rest of this run. Only call before the runtime starts.
fn set_var(name: &str, value: &str) {
  // SAFETY: still the only thread; the runtime starts later.
  unsafe { std::env::set_var(name, value) };
}

/// One thread is enough for one student's requests, and keeps memory low.
fn runtime() -> Result<LocalRuntime> {
  let runtime: LocalRuntime = Builder::new_current_thread()
    .enable_all()
    .build_local(LocalOptions::default())?;
  Ok(runtime)
}

fn serve(args: &[String]) -> Result<()> {
  let has = |names: &[&str]| args.iter().any(|a| names.contains(&&**a));
  if has(&["--help", "-h"]) {
    println!("{}", help());
    return Ok(());
  }
  if has(&["--version", "-v"]) {
    println!("{VERSION}");
    return Ok(());
  }
  load_env_file();
  let http: bool = has(&["--http"])
    || config::var("D2L_TRANSPORT").is_some_and(|t| t.eq_ignore_ascii_case("http"));
  if http && std::env::var_os("D2L_HEADLESS").is_none() {
    // A remote client can't click through a login window on this machine.
    set_var("D2L_HEADLESS", "true");
  }
  runtime()?.block_on(async {
    if http {
      http::serve(config::http_config()?).await
    } else {
      serve_stdio().await
    }
  })
}

/// Which of the three programs is running.
pub enum Program {
  Server,
  Auth,
  Sync,
}

pub fn start(program: Program) -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  // The short-lived copy of this program that reads one PDF (see pdf.rs).
  if args.first().is_some_and(|a| a == pdf::ARGUMENT) {
    return pdf::read_stdin();
  }
  match program {
    Program::Auth => auth_cli::run(&args),
    Program::Sync => sync_cli::run(&args),
    Program::Server => match serve(&args) {
      Ok(()) => ExitCode::SUCCESS,
      Err(error) => {
        eprintln!("Fatal error: {error}");
        ExitCode::FAILURE
      }
    },
  }
}
