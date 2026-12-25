//! The built programs, run as people run them. None of these tests opens a browser, reaches the
//! internet or touches your saved login: each gets an empty home folder and a made-up school.
use std::{
  fs,
  io::{BufRead, BufReader, Read, Write},
  path::PathBuf,
  process::{Child, Command, Output, Stdio},
  sync::atomic::{AtomicUsize, Ordering},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, Response, redirect::Policy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const TOKEN: &str = "test-token-0123456789abcdef";
const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

/// An empty home folder, deleted when dropped.
struct Home(PathBuf);

impl Home {
  fn new() -> Self {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let name: String = format!(
      "d2l-test-{}-{}",
      std::process::id(),
      COUNT.fetch_add(1, Ordering::Relaxed)
    );
    let path: PathBuf = std::env::temp_dir().join(name);
    fs::create_dir_all(&path).unwrap();
    Self(path)
  }

  /// A program with none of this machine's D2L settings.
  fn command(&self, program: &str) -> Command {
    let mut command: Command = Command::new(program);
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("D2L_")) {
      command.env_remove(name);
    }
    command
      .current_dir(&self.0)
      .env("HOME", &self.0)
      .env("USERPROFILE", &self.0)
      .env("D2L_HOST", "learn.example.edu")
      .env("D2L_HEADLESS", "true")
      .stdin(Stdio::null());
    command
  }
}

impl Drop for Home {
  fn drop(&mut self) {
    let _ = fs::remove_dir_all(&self.0);
  }
}

/// `d2l-mcp --http` on a free port, stopped when dropped.
struct Server {
  child: Child,
  base: String,
  http: Client,
  home: Home,
}

impl Server {
  fn start(settings: &[(&str, &str)]) -> Self {
    let home: Home = Home::new();
    let mut child: Child = home
      .command(env!("CARGO_BIN_EXE_d2l-mcp"))
      .arg("--http")
      .env("D2L_HTTP_PORT", "0")
      .env("D2L_HTTP_TOKEN", TOKEN)
      .envs(settings.iter().copied())
      .stderr(Stdio::piped())
      .spawn()
      .unwrap();
    let mut line: String = String::new();
    BufReader::new(child.stderr.take().unwrap())
      .read_line(&mut line)
      .unwrap();
    let base: &str = line
      .split_once("listening on ")
      .and_then(|(_, url)| url.trim().strip_suffix("/mcp"))
      .unwrap_or_else(|| panic!("the server did not start: {line}"));
    Self {
      base: base.into(),
      child,
      http: Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .build()
        .unwrap(),
      home,
    }
  }

  async fn get(&self, path: &str) -> Response {
    let url: String = format!("{}{path}", self.base);
    self.http.get(url).send().await.unwrap()
  }

  async fn post(&self, path: &str, token: &str, body: impl Into<reqwest::Body>) -> Response {
    let mut request = self
      .http
      .post(format!("{}{path}", self.base))
      .header("Content-Type", "application/json")
      .header("Accept", "application/json, text/event-stream")
      .body(body);
    if !token.is_empty() {
      request = request.header("Authorization", format!("Bearer {token}"));
    }
    request.send().await.unwrap()
  }

  async fn form(&self, path: &str, fields: &[(&str, &str)]) -> Response {
    self
      .http
      .post(format!("{}{path}", self.base))
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(query(fields))
      .send()
      .await
      .unwrap()
  }
}

impl Drop for Server {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
  }
}

fn query(fields: &[(&str, &str)]) -> String {
  url::form_urlencoded::Serializer::new(String::new())
    .extend_pairs(fields)
    .finish()
}

async fn body(response: Response) -> Value {
  serde_json::from_str(&response.text().await.unwrap()).unwrap()
}

fn text(bytes: &[u8]) -> String {
  String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn http_mode_needs_a_token() {
  let output: Output = Home::new()
    .command(env!("CARGO_BIN_EXE_d2l-mcp"))
    .arg("--http")
    .output()
    .unwrap();
  assert_eq!(output.status.code(), Some(1));
  assert!(text(&output.stderr).contains("D2L_HTTP_TOKEN"));
}

#[tokio::test]
async fn every_mcp_request_needs_the_token() {
  let server: Server = Server::start(&[]);
  for (path, token) in [("/mcp", ""), ("/mcp", "wrong"), ("/mcp/wrong", "")] {
    let refused: Response = server.post(path, token, PING).await;
    assert_eq!(refused.status(), 401, "{path} {token}");
    assert_eq!(refused.headers()["www-authenticate"], "Bearer");
  }
  let in_path: String = format!("/mcp/{TOKEN}");
  for (path, token) in [("/mcp", TOKEN), (&in_path, "")] {
    let answer: Value = body(server.post(path, token, PING).await).await;
    assert_eq!(answer, json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
  }
  assert_eq!(server.get("/nope").await.status(), 404);
  assert_eq!(server.get(&in_path).await.status(), 405);
}

#[tokio::test]
async fn takes_requests_over_4_mb() {
  let server: Server = Server::start(&[]);
  let request: Value = json!({
    "jsonrpc": "2.0", "id": 1, "method": "ping", "params": { "padding": "a".repeat(4 << 20) },
  });
  let answer: Response = server.post("/mcp", TOKEN, request.to_string()).await;
  assert_eq!(body(answer).await["result"], json!({}));
}

#[tokio::test]
async fn remote_clients_get_no_tool_that_writes_to_this_disk() {
  let list: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#;
  let names = async |settings: &[(&str, &str)]| -> Vec<String> {
    let server: Server = Server::start(settings);
    let answer: Value = body(server.post("/mcp", TOKEN, list).await).await;
    let tools: &Vec<Value> = answer["result"]["tools"].as_array().unwrap();
    tools
      .iter()
      .map(|t| t["name"].as_str().unwrap().into())
      .collect()
  };
  let usual: Vec<String> = names(&[]).await;
  assert!(usual.contains(&"read_file".into()) && usual.contains(&"send_email".into()));
  assert!(!usual.contains(&"download_file".into()));
  let no_email: Vec<String> = names(&[("D2L_EMAIL", "off")]).await;
  assert!(!no_email.contains(&"send_email".into()));
}

#[tokio::test]
async fn health_tells_strangers_only_the_state() {
  let server: Server = Server::start(&[]);
  let health: Response = server.get("/health").await;
  assert_eq!(health.status(), 200);
  assert_eq!(body(health).await, json!({ "state": "unknown" }));
  // A live check would open a browser.
  assert_eq!(server.get("/health?check=true").await.status(), 401);
}

#[tokio::test]
async fn an_expired_login_has_a_fixed_error_code() {
  let server: Server = Server::start(&[]);
  let call: &str = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_my_courses","arguments":{}}}"#;
  let answer: Value = body(server.post("/mcp", TOKEN, call).await).await;
  assert_eq!(answer["result"]["isError"], true);
  let message: &str = answer["result"]["content"][0]["text"].as_str().unwrap();
  assert!(message.starts_with("SESSION_EXPIRED: "), "{message}");
  assert_eq!(server.get("/health").await.status(), 503);
}

#[tokio::test]
async fn a_pushed_login_is_checked_before_it_is_used() {
  let export = |host: &str| {
    json!({ "format": "d2l-mcp-session", "version": 1, "host": host, "cookies": [] }).to_string()
  };
  let ours: String = export("learn.example.edu");
  let server: Server = Server::start(&[]);
  assert_eq!(
    server.post("/session", "", ours.clone()).await.status(),
    401
  );
  // Never with the token in the address, where logs would keep it.
  let in_path: String = format!("/session/{TOKEN}");
  assert_eq!(server.post(&in_path, "", ours.clone()).await.status(), 404);
  let other: Response = server.post("/session", TOKEN, export("other.edu")).await;
  assert_eq!(other.status(), 400);
  assert!(
    body(other).await["error"]
      .as_str()
      .unwrap()
      .contains("other.edu")
  );
  assert_eq!(
    server.post("/session", TOKEN, r#"{"a":1}"#).await.status(),
    400
  );

  let off: Server = Server::start(&[("D2L_HTTP_ALLOW_SESSION_PUSH", "false")]);
  assert_eq!(off.post("/session", TOKEN, ours).await.status(), 403);
}

#[tokio::test]
async fn oauth_sign_in_from_start_to_finish() {
  const BACK: &str = "https://client.example/callback";
  let server: Server = Server::start(&[
    ("D2L_OAUTH", "true"),
    ("D2L_PUBLIC_URL", "https://pi.example"),
  ]);
  let refused: Response = server.post("/mcp", "", PING).await;
  assert_eq!(
    refused.headers()["www-authenticate"],
    "Bearer resource_metadata=\"https://pi.example/.well-known/oauth-protected-resource\""
  );

  let register: Value = json!({ "redirect_uris": [BACK], "client_name": "Test <b>app</b>" });
  let registered: Response = server.post("/register", "", register.to_string()).await;
  assert_eq!(registered.status(), 201);
  let registered: Value = body(registered).await;
  let client: &str = registered["client_id"].as_str().unwrap();

  let verifier: &str = "a-verifier-that-is-long-enough-for-the-standard-1234";
  let challenge: String = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
  let ask = |back: &'static str| {
    vec![
      ("client_id", client),
      ("redirect_uri", back),
      ("response_type", "code"),
      ("code_challenge", &*challenge),
      ("code_challenge_method", "S256"),
      ("state", "xyz"),
    ]
  };
  let page: Response = server
    .get(&format!("/authorize?{}", query(&ask(BACK))))
    .await;
  assert_eq!(page.status(), 200);
  assert!(
    page
      .text()
      .await
      .unwrap()
      .contains("Test &lt;b&gt;app&lt;/b&gt;")
  );
  // An address that was never registered: say no here rather than send anyone there.
  let elsewhere: String = query(&ask("https://evil.example/cb"));
  let elsewhere: Response = server.get(&format!("/authorize?{elsewhere}")).await;
  assert_eq!(elsewhere.status(), 400);
  assert!(elsewhere.headers().get("location").is_none());

  let approve = async |password: &str| {
    let mut fields: Vec<(&str, &str)> = ask(BACK);
    fields.push(("password", password));
    server.form("/authorize", &fields).await
  };
  let code = async || {
    let approved: Response = approve(TOKEN).await;
    assert_eq!(approved.status(), 302);
    let back = url::Url::parse(approved.headers()["location"].to_str().unwrap()).unwrap();
    assert!(back.as_str().starts_with(BACK));
    let value = |name: &str| {
      back
        .query_pairs()
        .find(|(key, _)| key == name)
        .unwrap()
        .1
        .into_owned()
    };
    assert_eq!(value("state"), "xyz");
    value("code")
  };
  let swap = async |code: &str, verifier: &str| {
    let fields: [(&str, &str); 5] = [
      ("grant_type", "authorization_code"),
      ("code", code),
      ("client_id", client),
      ("redirect_uri", BACK),
      ("code_verifier", verifier),
    ];
    server.form("/token", &fields).await
  };
  assert_eq!(approve("nope").await.status(), 401);
  // A failed swap uses the code up.
  let spoiled: String = code().await;
  assert_eq!(swap(&spoiled, "wrong").await.status(), 400);
  assert_eq!(swap(&spoiled, verifier).await.status(), 400);

  let tokens: Response = swap(&code().await, verifier).await;
  assert_eq!(tokens.status(), 200);
  let tokens: Value = body(tokens).await;
  let access: &str = tokens["access_token"].as_str().unwrap();
  assert_eq!(server.post("/mcp", access, PING).await.status(), 200);
  assert_eq!(server.post("/mcp", TOKEN, PING).await.status(), 200);

  // Refresh tokens work once.
  let refresh: [(&str, &str); 3] = [
    ("grant_type", "refresh_token"),
    ("refresh_token", tokens["refresh_token"].as_str().unwrap()),
    ("client_id", client),
  ];
  assert_eq!(server.form("/token", &refresh).await.status(), 200);
  assert_eq!(server.form("/token", &refresh).await.status(), 400);

  #[cfg(unix)]
  {
    let state: PathBuf = server.home.0.join(".d2l-session/oauth.json");
    let mode: u32 =
      std::os::unix::fs::PermissionsExt::mode(&fs::metadata(state).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
  }
}

#[test]
fn answers_over_stdio() {
  let home: Home = Home::new();
  let mut child: Child = home
    .command(env!("CARGO_BIN_EXE_d2l-mcp"))
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()
    .unwrap();
  writeln!(child.stdin.take().unwrap(), "{PING}").unwrap();
  let mut answer: String = String::new();
  child
    .stdout
    .take()
    .unwrap()
    .read_to_string(&mut answer)
    .unwrap();
  child.wait().unwrap();
  let answer: Value = serde_json::from_str(&answer).unwrap();
  assert_eq!(answer, json!({ "jsonrpc": "2.0", "id": 1, "result": {} }));
}

#[test]
fn the_other_programs_say_when_the_login_is_missing() {
  for (program, args) in [
    (env!("CARGO_BIN_EXE_d2l-mcp-auth"), &["--status"][..]),
    (env!("CARGO_BIN_EXE_d2l-mcp-sync"), &[]),
  ] {
    let output: Output = Home::new().command(program).args(args).output().unwrap();
    assert_eq!(output.status.code(), Some(2), "{program}");
    assert!(text(&output.stderr).contains("D2L session expired or missing"));
  }
  let output: Output = Home::new()
    .command(env!("CARGO_BIN_EXE_d2l-mcp-auth"))
    .arg("--what")
    .output()
    .unwrap();
  assert_eq!(output.status.code(), Some(1));
  assert!(text(&output.stderr).contains("--push [url]"));
}

/// Needs PDFIUM_LIB: PDFium is a separate download.
#[test]
fn reads_pdfs_page_by_page() {
  if std::env::var_os("PDFIUM_LIB").is_none() {
    eprintln!("skipped: PDFIUM_LIB is not set");
    return;
  }
  let read = |data: &[u8]| -> Output {
    let mut child: Child = Home::new()
      .command(env!("CARGO_BIN_EXE_d2l-mcp"))
      .arg("--read-pdf")
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .unwrap();
    child.stdin.take().unwrap().write_all(data).unwrap();
    child.wait_with_output().unwrap()
  };
  let output: Output = read(include_bytes!("fixtures/files/notes.pdf"));
  assert!(output.status.success(), "{}", text(&output.stderr));
  let pages: Vec<String> = serde_json::from_slice(&output.stdout).unwrap();
  assert_eq!(pages.len(), 3);
  assert!(pages[2].contains("Ohm's law V = IR"));
  assert!(!read(b"%PDF-1.4 garbage").status.success());
}
