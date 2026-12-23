//! `d2l-mcp`: the MCP server for D2L Brightspace. Over stdio by default; `--http` for HTTP.
//! Logging in and syncing to disk are still the TypeScript tools (`d2l-mcp-auth`,
//! `d2l-mcp-sync`), which share this server's saved login.
mod auth;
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
      // SAFETY: still the only thread; the runtime starts later.
      unsafe { std::env::set_var(name, value) };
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

fn run(args: &[String]) -> Result<()> {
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
    // SAFETY: still the only thread; the runtime starts below.
    unsafe { std::env::set_var("D2L_HEADLESS", "true") };
  }
  // One thread is enough for one student's requests, and keeps memory low.
  let runtime: LocalRuntime = Builder::new_current_thread()
    .enable_all()
    .build_local(LocalOptions::default())?;
  runtime.block_on(async {
    if http {
      http::serve(config::http_config()?).await
    } else {
      serve_stdio().await
    }
  })
}

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  // The short-lived copy of this program that reads one PDF (see pdf.rs).
  if args.first().is_some_and(|a| a == pdf::ARGUMENT) {
    return pdf::read_stdin();
  }
  match run(&args) {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("Fatal error: {error}");
      ExitCode::FAILURE
    }
  }
}
