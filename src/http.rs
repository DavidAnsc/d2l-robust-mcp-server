//! The HTTP transport: MCP at /mcp behind a bearer token, a health check, a fresh login pushed
//! to /session, and (when switched on) OAuth and short-lived file links.
//!
//! Stateless: every MCP request stands alone, so there are no sessions to leak or expire.
use std::sync::Arc;

use axum::{
  Router,
  body::Body,
  extract::Request,
  http::{HeaderMap, StatusCode},
  response::Response,
};
use futures::future::join_all;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

use crate::{
  auth, bail,
  config::{self, HttpConfig},
  error::{Kind, Result},
  js::{self, Json, Obj, iso, trim},
  oauth::{OAuthServer, same_secret},
  re,
  server::{Message, PROTOCOL_VERSIONS, Server, classify, clean_message},
  session,
  tools::{self, Options, export::Exports, upload::Uploads},
};

/// A session export is a few KB; refuse anything much bigger before reading it all.
const MAX_SESSION_BODY: usize = 1024 * 1024;

struct App {
  config: HttpConfig,
  oauth: Option<OAuthServer>,
  server: Server,
}

fn json_answer(status: u16, body: impl Into<Value>, headers: &[(&str, &str)]) -> Response {
  let mut answer = Response::builder()
    .status(status)
    .header("Content-Type", "application/json");
  for (name, value) in headers {
    answer = answer.header(*name, *value);
  }
  answer
    .body(body.into().to_string().into())
    .unwrap_or_default()
}

fn error_answer(status: u16, error: &str) -> Response {
  json_answer(status, json!({ "error": error }), &[])
}

/// A JSON-RPC error about the request as a whole.
fn rpc_answer(status: u16, code: i64, message: &str) -> Response {
  let body: Value =
    json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message }, "id": null });
  json_answer(status, body, &[])
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
  headers
    .get(name)
    .and_then(|value| value.to_str().ok())
    .unwrap_or_default()
}

/// The body as text, or None when it is larger than `limit`.
async fn read_body(body: Body, limit: usize) -> Option<String> {
  let bytes = axum::body::to_bytes(body, limit).await.ok()?;
  Some(String::from_utf8_lossy(&bytes).into_owned())
}

impl App {
  fn new(config: HttpConfig) -> Result<Self> {
    if config.token.is_none() && !config.allow_no_auth {
      bail!(
        "HTTP mode needs D2L_HTTP_TOKEN (a long random secret). Set D2L_HTTP_ALLOW_NO_AUTH=true only if something in front of this server already authenticates every request."
      );
    }
    let links: Option<&String> = config
      .public_url
      .as_ref()
      .filter(|url| config.token.is_some() && url.starts_with("https://"));
    let options: Options = Options {
      // download_file writes to this machine's disk, so remote clients only get it when asked
      // for.
      local_files: config.enable_download,
      exports: links.map(|url| Exports::new(url)),
      uploads: links
        .filter(|_| config::email_enabled())
        .map(|url| Uploads::new(url)),
    };
    let mut oauth: Option<OAuthServer> = None;
    if config.oauth {
      let Some(token) = &config.token else {
        bail!("D2L_OAUTH needs D2L_HTTP_TOKEN: the sign-in page asks for it.");
      };
      let Some(url) = &config.public_url else {
        bail!("D2L_OAUTH needs D2L_PUBLIC_URL, the https address clients reach this server at.");
      };
      let path = config.oauth_state_path.clone();
      oauth = Some(OAuthServer::new(url, token, path));
    }
    Ok(Self {
      server: Server::new(options),
      oauth,
      config,
    })
  }

  /// The token can arrive as `Authorization: Bearer <token>` (preferred) or, for MCP clients
  /// that only let you enter a URL, as the last part of the path.
  fn is_authorized(&self, headers: &HeaderMap, path_token: Option<&str>, oauth: bool) -> bool {
    let Some(token) = &self.config.token else {
      return self.config.allow_no_auth;
    };
    let bearer: &str = header(headers, "authorization")
      .strip_prefix("Bearer ")
      .map(trim)
      .unwrap_or_default();
    let issued = |o: &OAuthServer| o.verify_access_token(bearer);
    (!bearer.is_empty()
      && (same_secret(bearer, token) || (oauth && self.oauth.as_ref().is_some_and(issued))))
      || path_token.is_some_and(|given| same_secret(given, token))
  }

  async fn handle(&self, request: Request) -> Result<Response> {
    let (parts, body) = request.into_parts();
    let (method, headers): (&str, &HeaderMap) = (parts.method.as_str(), &parts.headers);
    let target: &str = parts.uri.path_and_query().map_or("/", |t| t.as_str());
    let url: Url = Url::parse(&format!("http://localhost{target}"))?;
    let path: &str = url.path();
    let options: &Options = self.server.options();

    if let Some(uploads) = &options.uploads
      && method == "PUT"
      && let Some(id) = path.strip_prefix("/mail-uploads/")
    {
      let length: Option<u64> = header(headers, "content-length").parse().ok();
      let mut answer: Response = Response::default();
      *answer.status_mut() = uploads.put(id, length, body).await;
      return Ok(answer);
    }
    if let Some(exports) = &options.exports
      && path.starts_with("/exports/")
      && matches!(method, "GET" | "HEAD")
    {
      return Ok(exports.serve(path));
    }
    if let Some(oauth) = &self.oauth
      && oauth.wants(method, path)
    {
      return oauth.handle(method, &url, headers, body).await;
    }

    let not_allowed = |allow: &str| {
      let body: Value = json!({ "error": "Method not allowed" });
      Ok(json_answer(405, body, &[("Allow", allow)]))
    };
    let unauthorized = |challenge: &str| {
      let body: Value = json!({ "error": "Unauthorized" });
      Ok(json_answer(401, body, &[("WWW-Authenticate", challenge)]))
    };
    if path == "/health" {
      if method != "GET" {
        return not_allowed("GET");
      }
      let live: bool = url
        .query_pairs()
        .find(|(name, _)| name == "check")
        .is_some_and(|(_, value)| value == "true");
      // A live check launches a browser; don't let anonymous callers trigger that.
      if live && !self.is_authorized(headers, None, false) {
        return unauthorized("Bearer");
      }
      let mut status: Obj = if live {
        tools::session::report(true).await
      } else {
        session::session_status()
      };
      let code: u16 = if status.str("state") == "expired" {
        503
      } else {
        200
      };
      if !live {
        // Unauthenticated callers only learn the state word, nothing else.
        status.retain(|name, _| name == "state");
      }
      return Ok(json_answer(code, status, &[]));
    }

    if path == "/session" {
      // Header token only: this endpoint changes state, so no token-in-URL form.
      if !self.is_authorized(headers, None, false) {
        return unauthorized("Bearer");
      }
      if !self.config.allow_session_push {
        return Ok(error_answer(
          403,
          "Session push is off (D2L_HTTP_ALLOW_SESSION_PUSH=false).",
        ));
      }
      if method != "POST" {
        return not_allowed("POST");
      }
      return Ok(session_push(body).await);
    }

    let Some(route) = re!(r"^/mcp(?:/([^/]+))?/?$").captures(path) else {
      return Ok(error_answer(404, "Not found"));
    };
    let path_token: Option<String> = route
      .get(1)
      .and_then(|token| js::decode_uri_component(token.as_str()));
    if !self.is_authorized(headers, path_token.as_deref(), true) {
      // With OAuth on, a 401 tells the client where to find the sign-in metadata (RFC 9728).
      return unauthorized(&self.oauth.as_ref().map_or("Bearer".into(), |oauth| {
        format!(
          "Bearer resource_metadata=\"{}\"",
          oauth.resource_metadata_url()
        )
      }));
    }
    if method != "POST" {
      // Stateless: no server-initiated SSE stream (GET) and no sessions to end (DELETE).
      let mut answer: Response = rpc_answer(405, -32000, "Method not allowed.");
      answer
        .headers_mut()
        .insert("Allow", axum::http::HeaderValue::from_static("POST"));
      return Ok(answer);
    }
    Ok(self.mcp(headers, body).await)
  }

  async fn mcp(&self, headers: &HeaderMap, body: Body) -> Response {
    // Allow one full file as base64 plus JSON overhead.
    let limit: u64 = 4 * config::max_file_bytes().div_ceil(3) + 1024 * 1024;
    let length: Option<u64> = header(headers, "content-length").parse().ok();
    if length.is_some_and(|length| length > limit) {
      return error_answer(413, "MCP request too large");
    }
    let Some(text) = read_body(body, limit as usize).await else {
      return error_answer(413, "MCP request too large");
    };
    let Ok(body) = js::parse_json(&text) else {
      return rpc_answer(400, -32700, "Parse error");
    };
    drop(text);

    let accept: &str = header(headers, "accept");
    if !accept.contains("application/json") || !accept.contains("text/event-stream") {
      return rpc_answer(
        406,
        -32000,
        "Not Acceptable: Client must accept both application/json and text/event-stream",
      );
    }
    if !header(headers, "content-type").contains("application/json") {
      return rpc_answer(
        415,
        -32000,
        "Unsupported Media Type: Content-Type must be application/json",
      );
    }
    let messages: &[Value] = match &body {
      Value::Array(messages) => messages,
      one => std::slice::from_ref(one),
    };
    let kinds: Option<Vec<Message>> = messages.iter().map(classify).collect();
    let Some(kinds) = kinds else {
      return rpc_answer(400, -32700, "Parse error");
    };
    if messages.iter().any(|m| m.str("method") == "initialize") {
      if messages.len() > 1 {
        return rpc_answer(
          400,
          -32600,
          "Invalid Request: Only one initialization request is allowed",
        );
      }
    } else if let Some(version) = headers.get("mcp-protocol-version")
      && !PROTOCOL_VERSIONS.iter().any(|v| version == v)
    {
      let supported: String = PROTOCOL_VERSIONS.join(", ");
      return rpc_answer(
        400,
        -32000,
        &format!("Bad Request: Unsupported protocol version (supported versions: {supported})"),
      );
    }
    let requests: Vec<&Value> = messages
      .iter()
      .zip(kinds)
      .filter(|(_, kind)| *kind == Message::Request)
      .map(|(message, _)| message)
      .collect();
    if requests.is_empty() {
      let mut answer: Response = Response::default();
      *answer.status_mut() = StatusCode::ACCEPTED;
      return answer;
    }
    let mut answers: Vec<Value> =
      join_all(requests.into_iter().map(|r| self.server.answer(r))).await;
    if answers.len() == 1 {
      json_answer(200, answers.remove(0), &[])
    } else {
      json_answer(200, answers, &[])
    }
  }
}

/// POST /session: replace the server's saved login with cookies from `d2l-mcp-auth --push`.
/// This is how a laptop logs the Pi in again from anywhere, without SSH.
async fn session_push(body: Body) -> Response {
  let Some(text) = read_body(body, MAX_SESSION_BODY).await else {
    return error_answer(413, "Body too large");
  };
  let (host, cookies) = match session::parse_export_file(&text) {
    Ok(data) => data,
    Err(error) => return error_answer(400, &error.message),
  };
  let ours: String = config::d2l_host();
  if host != ours {
    let error: String = format!("Session is for {host}, but this server uses {ours}.");
    return error_answer(400, &error);
  }
  match auth::import_cookies(&cookies).await {
    Ok(expires) => {
      let count: usize = cookies.len();
      eprintln!("Session replaced via POST /session ({count} cookies).");
      json_answer(
        200,
        json!({ "state": "valid", "cookies": count, "tokenExpiresAt": iso(expires) }),
        &[],
      )
    }
    Err(error) if error.kind == Kind::SessionExpired => json_answer(
      422,
      json!({
        "state": "expired",
        "error": "Those cookies do not log in. Log in again on the laptop, then push.",
      }),
      &[],
    ),
    Err(error) => {
      // Saved, but the check couldn't reach Brightspace (network, D2L down): say so.
      eprintln!("Session pushed, but checking it failed: {error}");
      let reason: String = clean_message(&error.message);
      json_answer(
        502,
        json!({
          "state": "unknown",
          "error": format!("Saved the login, but could not check it: {reason}"),
        }),
        &[],
      )
    }
  }
}

pub async fn serve(config: HttpConfig) -> Result<()> {
  let (host, port): (String, u16) = (config.host.clone(), config.port);
  let open: bool = config.token.is_none();
  let app: Arc<App> = Arc::new(App::new(config)?);
  let router: Router = Router::new().fallback(move |request: Request| {
    let app: Arc<App> = app.clone();
    async move {
      // On its own, so that a client hanging up can't stop a browser or a send halfway.
      let answered = tokio::task::spawn_local(async move { app.handle(request).await }).await;
      let problem: String = match answered {
        Ok(Ok(answer)) => return answer,
        Ok(Err(error)) => error.message,
        Err(crash) => crash.to_string(),
      };
      eprintln!("HTTP request failed: {problem}");
      rpc_answer(500, -32603, "Internal server error")
    }
  });
  let listener: TcpListener = TcpListener::bind((&*host, port)).await?;
  let address = listener.local_addr()?;
  eprintln!("D2L Brightspace MCP server listening on http://{address}/mcp");
  if open {
    eprintln!("WARNING: running without D2L_HTTP_TOKEN (D2L_HTTP_ALLOW_NO_AUTH=true).");
  }
  if !["127.0.0.1", "::1", "localhost"].contains(&&*host) {
    eprintln!(
      "WARNING: bound to {host}, not loopback. Other machines on the network can reach it."
    );
  }
  axum::serve(listener, router).await?;
  Ok(())
}
