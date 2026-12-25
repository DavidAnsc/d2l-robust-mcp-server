//! A small OAuth 2.1 authorization server for one person, so clients that only connect through
//! OAuth (claude.ai custom connectors, some desktop apps) can use the HTTP server.
//!
//!  1. The client finds this server through /.well-known/oauth-protected-resource and
//!     /.well-known/oauth-authorization-server, and registers itself at /register.
//!  2. It sends you to /authorize. That page names the client and where it will send you back,
//!     and asks for this server's D2L_HTTP_TOKEN. Only someone who knows it can approve.
//!  3. The client swaps the one-time code (with its PKCE verifier) for an access token at
//!     /token, and refreshes it there later.
//!
//! Only S256 PKCE and public clients are supported. Tokens are stored hashed, in a file readable
//! only by this user, so they survive restarts.
use std::{
  collections::HashMap,
  path::PathBuf,
  sync::{Mutex, MutexGuard},
};

use axum::{
  body::Body,
  http::{HeaderMap, StatusCode},
  response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::{
  bail,
  cache::{create_private_dir, hex, write_private},
  error::{Error, Result},
  js::{self, Json, Obj, now_ms},
  obj,
};

const ACCESS_TTL_S: i64 = 24 * 3600;
const REFRESH_TTL_S: i64 = 90 * 24 * 3600;
const CODE_TTL_MS: i64 = 5 * 60 * 1000;
const MAX_CLIENTS: usize = 50;
const MAX_BODY: usize = 64 * 1024;

struct PendingCode {
  client: String,
  redirect: String,
  challenge: String,
  expires: i64,
}

#[derive(Default)]
struct State {
  /// Client id → { client_name, redirect_uris, created }.
  clients: Obj,
  /// The token's SHA-256 → { client_id, kind, expires }, in Unix seconds.
  tokens: Obj,
  codes: HashMap<String, PendingCode>,
  /// When recent wrong passwords were given.
  failures: Vec<i64>,
}

pub struct OAuthServer {
  /// The public base URL, with no trailing slash.
  issuer: String,
  /// What the approval page asks for: the server's D2L_HTTP_TOKEN.
  password: String,
  path: PathBuf,
  state: Mutex<State>,
}

type Params = HashMap<String, String>;

fn sha256(text: &str) -> String {
  hex(Sha256::digest(text))
}

/// Compares hashes, in a time that says nothing about where they differ.
pub fn same_secret(a: &str, b: &str) -> bool {
  let (a, b) = (Sha256::digest(a), Sha256::digest(b));
  let difference: u8 = a.iter().zip(&b).fold(0, |sum, (x, y)| sum | (x ^ y));
  std::hint::black_box(difference) == 0
}

fn random<const N: usize>() -> String
where
  rand::distr::StandardUniform: rand::distr::Distribution<[u8; N]>,
{
  URL_SAFE_NO_PAD.encode(rand::random::<[u8; N]>())
}

fn escape_html(text: &str) -> String {
  text
    .replace('&', "&amp;")
    .replace('<', "&lt;")
    .replace('>', "&gt;")
    .replace('"', "&quot;")
    .replace('\'', "&#39;")
}

/// Redirect URIs a client may register: https anywhere, or http only to this computer.
fn allowed_redirect(uri: &str) -> bool {
  Url::parse(uri).is_ok_and(|u| {
    let local = matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    u.fragment().is_none_or(str::is_empty)
      && (u.scheme() == "https" || (u.scheme() == "http" && local))
  })
}

async fn read_body(body: Body) -> Result<String> {
  match axum::body::to_bytes(body, MAX_BODY).await {
    Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
    Err(_) => bail!("too large"),
  }
}

/// Form-encoded or JSON body as a flat map.
async fn read_params(headers: &HeaderMap, body: Body) -> Result<Params> {
  let text: String = read_body(body).await?;
  let kind: &str = headers
    .get("content-type")
    .and_then(|v| v.to_str().ok())
    .unwrap_or_default();
  if !kind.contains("application/json") {
    return Ok(
      url::form_urlencoded::parse(text.as_bytes())
        .into_owned()
        .collect(),
    );
  }
  let data: Value = js::parse_json(if text.is_empty() { "{}" } else { &text })?;
  let fields = data.as_object().into_iter().flatten();
  Ok(
    fields
      .map(|(name, value)| {
        let value: String = value
          .as_str()
          .map_or_else(|| value.to_string(), str::to_owned);
        (name.clone(), value)
      })
      .collect(),
  )
}

fn json_answer(status: u16, body: impl Into<Value>) -> Response {
  Response::builder()
    .status(status)
    .header("Content-Type", "application/json")
    .header("Cache-Control", "no-store")
    .header("Access-Control-Allow-Origin", "*")
    .body(body.into().to_string().into())
    .unwrap_or_default()
}

fn refuse(error: &str, why: &str) -> Response {
  json_answer(400, json!({ "error": error, "error_description": why }))
}

fn html(status: u16, title: &str, body: &str) -> Response {
  let title: String = escape_html(title);
  let page: String = format!(
    r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title><style>
body{{font:16px/1.5 system-ui,sans-serif;max-width:28rem;margin:3rem auto;padding:0 1rem;color:#222;background:#fafafa}}
input[type=password]{{width:100%;padding:.5rem;margin:.25rem 0 1rem;font:inherit;box-sizing:border-box}}
button{{padding:.5rem 1.25rem;font:inherit;cursor:pointer}}.err{{color:#b00020}}
@media (prefers-color-scheme:dark){{body{{color:#eee;background:#181818}}}}
</style></head><body><h1>{title}</h1>{body}</body></html>"#
  );
  Response::builder()
    .status(status)
    .header("Content-Type", "text/html; charset=utf-8")
    .header("Cache-Control", "no-store")
    // The approval page must not be framed by another site (clickjacking).
    .header("X-Frame-Options", "DENY")
    .header(
      "Content-Security-Policy",
      "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
    )
    .body(page.into())
    .unwrap_or_default()
}

fn cannot_sign_in(problem: &str) -> Response {
  html(
    400,
    "Cannot sign in",
    &format!("<p>{}</p>", escape_html(problem)),
  )
}

fn param<'a>(params: &'a Params, name: &str) -> &'a str {
  params.get(name).map(String::as_str).unwrap_or_default()
}

impl OAuthServer {
  pub fn new(issuer: &str, password: &str, path: PathBuf) -> Self {
    let mut state: State = State::default();
    if path.exists() {
      let read = std::fs::read_to_string(&path)
        .map_err(Error::from)
        .and_then(|text| Ok(js::parse_json(&text)?));
      match read {
        Ok(data) => {
          let part = |name: &str| data.at(name).as_object().cloned().unwrap_or_default();
          state.clients = part("clients");
          state.tokens = part("tokens");
        }
        Err(error) => {
          eprintln!("Could not read the OAuth state file; starting empty: {error}");
        }
      }
    }
    Self {
      issuer: issuer.trim_end_matches('/').into(),
      password: password.into(),
      path,
      state: Mutex::new(state),
    }
  }

  pub fn resource_metadata_url(&self) -> String {
    format!("{}/.well-known/oauth-protected-resource", self.issuer)
  }

  fn state(&self) -> MutexGuard<'_, State> {
    self.state.lock().unwrap_or_else(|e| e.into_inner())
  }

  fn save(&self, state: &mut State) -> Result<()> {
    let now: i64 = now_ms() / 1000;
    state
      .tokens
      .retain(|_, token| token.int("expires").unwrap_or(0) >= now);
    if let Some(dir) = self.path.parent() {
      create_private_dir(dir)?;
    }
    let data: Value = json!({ "clients": state.clients, "tokens": state.tokens });
    write_private(&self.path, data.to_string().as_bytes())?;
    Ok(())
  }

  /// True when `token` is a live access token this server issued.
  pub fn verify_access_token(&self, token: &str) -> bool {
    let state = self.state();
    let token: &Value = state.tokens.at(&sha256(token));
    token.str("kind") == "access"
      && token.int("expires").unwrap_or(0) > now_ms() / 1000
      && state.clients.contains_key(token.str("client_id"))
  }

  /// Whether a request is for one of the routes below.
  pub fn wants(&self, method: &str, path: &str) -> bool {
    matches!(
      (method, path),
      (
        _,
        "/.well-known/oauth-protected-resource"
          | "/.well-known/oauth-protected-resource/mcp"
          | "/.well-known/oauth-authorization-server"
          | "/.well-known/openid-configuration"
      ) | ("OPTIONS" | "POST", "/register" | "/token")
        | ("GET" | "POST", "/authorize")
    ) || (method == "OPTIONS" && path.starts_with("/.well-known/"))
  }

  pub async fn handle(
    &self,
    method: &str,
    url: &Url,
    headers: &HeaderMap,
    body: Body,
  ) -> Result<Response> {
    let issuer: &str = &self.issuer;
    Ok(match (method, url.path()) {
      ("OPTIONS", _) => Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "GET, POST, OPTIONS")
        .header(
          "Access-Control-Allow-Headers",
          "Content-Type, Authorization, MCP-Protocol-Version",
        )
        .body(Body::empty())
        .unwrap_or_default(),
      (_, path) if path.starts_with("/.well-known/oauth-protected-resource") => json_answer(
        200,
        json!({
          "resource": format!("{issuer}/mcp"), "authorization_servers": [issuer],
          "bearer_methods_supported": ["header"],
        }),
      ),
      (_, path) if path.starts_with("/.well-known/") => json_answer(
        200,
        json!({
          "issuer": issuer,
          "authorization_endpoint": format!("{issuer}/authorize"),
          "token_endpoint": format!("{issuer}/token"),
          "registration_endpoint": format!("{issuer}/register"),
          "response_types_supported": ["code"],
          "grant_types_supported": ["authorization_code", "refresh_token"],
          "code_challenge_methods_supported": ["S256"],
          "token_endpoint_auth_methods_supported": ["none"],
          "scopes_supported": ["d2l:read"],
        }),
      ),
      (_, "/register") => self.register(body).await?,
      ("GET", "/authorize") => self.authorize_page(&url.query_pairs().into_owned().collect(), ""),
      (_, "/authorize") => self.authorize(&read_params(headers, body).await?)?,
      _ => match read_params(headers, body).await {
        Ok(params) => self.token(&params)?,
        Err(_) => json_answer(400, json!({ "error": "invalid_request" })),
      },
    })
  }

  async fn register(&self, body: Body) -> Result<Response> {
    let text: String = read_body(body).await.unwrap_or_default();
    let Ok(body) = js::parse_json(&text) else {
      return Ok(refuse("invalid_client_metadata", "Body must be JSON."));
    };
    let uris: Vec<&str> = body
      .list("redirect_uris")
      .iter()
      .filter_map(Value::as_str)
      .collect();
    if uris.is_empty() || !uris.iter().all(|uri| allowed_redirect(uri)) {
      return Ok(refuse(
        "invalid_redirect_uri",
        "redirect_uris must be https URLs, or http://localhost.",
      ));
    }
    let method: &Value = body.at("token_endpoint_auth_method");
    if !method.is_null() && !["", "none"].iter().any(|m| method == m) {
      return Ok(refuse(
        "invalid_client_metadata",
        "Only public clients (token_endpoint_auth_method \"none\") are supported.",
      ));
    }
    let id: String = random::<16>();
    let name: Option<&str> = body
      .at("client_name")
      .as_str()
      .map(|name| js::slice(name, 0, 100));
    let client: Obj = obj! { "client_name" ?: name, "redirect_uris": uris, "created": now_ms() };
    let mut state = self.state();
    state.clients.insert(id.clone(), client.into());
    // Keep the newest clients only; a registration costs nothing, so bound it.
    let mut ids: Vec<(f64, String)> = state
      .clients
      .iter()
      .map(|(id, c)| (c.at("created").as_f64().unwrap_or(0.0), id.clone()))
      .collect();
    ids.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, old) in ids.iter().take(ids.len().saturating_sub(MAX_CLIENTS)) {
      state.clients.shift_remove(old);
    }
    self.save(&mut state)?;
    Ok(json_answer(
      201,
      obj! {
        "client_id": id,
        "client_id_issued_at": now_ms() / 1000,
        "client_name" ?: name,
        "redirect_uris": uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
      },
    ))
  }

  /// The request's client, or a reason it can't go ahead (shown, never redirected to).
  fn check(&self, p: &Params) -> std::result::Result<Value, &'static str> {
    let state = self.state();
    let Some(client) = state.clients.get(param(p, "client_id")) else {
      return Err("Unknown client. Remove and re-add the connector, so it registers again.");
    };
    let redirect: &str = param(p, "redirect_uri");
    if redirect.is_empty() || !client.list("redirect_uris").iter().any(|u| u == redirect) {
      return Err("The redirect address is not one this client registered.");
    }
    if param(p, "response_type") != "code" {
      return Err("Only response_type=code is supported.");
    }
    if param(p, "code_challenge").is_empty() || param(p, "code_challenge_method") != "S256" {
      return Err("PKCE with S256 is required.");
    }
    Ok(client.clone())
  }

  fn authorize_page(&self, p: &Params, error: &str) -> Response {
    let client: Value = match self.check(p) {
      Ok(client) => client,
      Err(problem) => return cannot_sign_in(problem),
    };
    let hidden: String = [
      "client_id",
      "redirect_uri",
      "response_type",
      "code_challenge",
      "code_challenge_method",
      "state",
      "scope",
      "resource",
    ]
    .iter()
    .filter_map(|name| Some((name, escape_html(p.get(*name)?))))
    .map(|(name, value)| format!(r#"<input type="hidden" name="{name}" value="{value}">"#))
    .collect();
    let host: String = Url::parse(param(p, "redirect_uri")).map_or(String::new(), |u| {
      let port: String = u.port().map_or(String::new(), |port| format!(":{port}"));
      format!("{}{port}", u.host_str().unwrap_or_default())
    });
    let name: String = escape_html(client.text("client_name").unwrap_or("An app"));
    let (host, problem) = (escape_html(&host), escape_html(error));
    let problem: String = if error.is_empty() {
      String::new()
    } else {
      format!(r#"<p class="err">{problem}</p>"#)
    };
    html(
      if error.is_empty() { 200 } else { 401 },
      "Allow access to your Brightspace?",
      &format!(
        r#"<p><b>{name}</b> wants read-only access to your courses through this server.</p>
<p>After you allow it, you'll be sent to <b>{host}</b>. If you don't recognise that, close this page.</p>
{problem}
<form method="post" action="/authorize">{hidden}
<label>Server token (D2L_HTTP_TOKEN)<br><input type="password" name="password" autocomplete="current-password" required autofocus></label>
<button type="submit">Allow</button></form>"#
      ),
    )
  }

  fn authorize(&self, p: &Params) -> Result<Response> {
    let now: i64 = now_ms();
    {
      let mut state = self.state();
      state.failures.retain(|at| *at > now - 60_000);
      if state.failures.len() >= 5 {
        return Ok(html(
          429,
          "Too many tries",
          "<p>Wait a minute and try again.</p>",
        ));
      }
    }
    if let Err(problem) = self.check(p) {
      return Ok(cannot_sign_in(problem));
    }
    let password: &str = param(p, "password");
    if password.is_empty() || !same_secret(password, &self.password) {
      self.state().failures.push(now);
      return Ok(self.authorize_page(p, "That is not the server token."));
    }
    let code: String = random::<32>();
    let pending: PendingCode = PendingCode {
      client: param(p, "client_id").into(),
      redirect: param(p, "redirect_uri").into(),
      challenge: param(p, "code_challenge").into(),
      expires: now + CODE_TTL_MS,
    };
    let mut back: Url = Url::parse(&pending.redirect)?;
    {
      let mut state = self.state();
      state.codes.retain(|_, c| c.expires >= now);
      state.codes.insert(code.clone(), pending);
    }
    let mut query: Vec<(String, String)> = back.query_pairs().into_owned().collect();
    let given: &str = param(p, "state");
    for (name, value) in [("code", &*code), ("state", given), ("iss", &self.issuer)] {
      if value.is_empty() {
        continue;
      }
      query.retain(|(known, _)| known != name);
      query.push((name.into(), value.into()));
    }
    back.query_pairs_mut().clear().extend_pairs(query);
    Ok(
      Response::builder()
        .status(StatusCode::FOUND)
        .header("Location", back.as_str())
        .header("Cache-Control", "no-store")
        .body(Body::empty())
        .unwrap_or_default(),
    )
  }

  fn issue(&self, state: &mut State, client: &str) -> Result<Response> {
    let (access, refresh): (String, String) = (random::<32>(), random::<32>());
    let now: i64 = now_ms() / 1000;
    for (token, kind, ttl) in [
      (&access, "access", ACCESS_TTL_S),
      (&refresh, "refresh", REFRESH_TTL_S),
    ] {
      state.tokens.insert(
        sha256(token),
        json!({ "client_id": client, "kind": kind, "expires": now + ttl }),
      );
    }
    self.save(state)?;
    Ok(json_answer(
      200,
      json!({
        "access_token": access, "token_type": "Bearer", "expires_in": ACCESS_TTL_S,
        "refresh_token": refresh, "scope": "d2l:read",
      }),
    ))
  }

  fn token(&self, p: &Params) -> Result<Response> {
    let refused = |why: &str| Ok(refuse("invalid_grant", why));
    let mut state = self.state();
    match param(p, "grant_type") {
      "authorization_code" => {
        // One use only, even when it fails.
        let pending: Option<PendingCode> = state.codes.remove(param(p, "code"));
        let Some(pending) = pending.filter(|c| c.expires >= now_ms()) else {
          return refused("Code unknown or expired.");
        };
        if pending.client != param(p, "client_id") || pending.redirect != param(p, "redirect_uri") {
          return refused("Code was issued to another client or redirect.");
        }
        let verifier: &str = param(p, "code_verifier");
        let hash: String = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        if verifier.is_empty() || hash != pending.challenge {
          return refused("PKCE verification failed.");
        }
        self.issue(&mut state, &pending.client)
      }
      "refresh_token" => {
        let key: String = sha256(param(p, "refresh_token"));
        let known: &Value = state.tokens.at(&key);
        let client: String = known.str("client_id").into();
        let asked: &str = param(p, "client_id");
        let live: bool = known.str("kind") == "refresh"
          && known.int("expires").unwrap_or(0) >= now_ms() / 1000
          && (asked.is_empty() || asked == client)
          && state.clients.contains_key(&client);
        if !live {
          return refused("Refresh token unknown or expired.");
        }
        state.tokens.shift_remove(&key); // rotate
        self.issue(&mut state, &client)
      }
      _ => Ok(json_answer(
        400,
        json!({ "error": "unsupported_grant_type" }),
      )),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn sends_people_back_over_https_or_to_this_machine_only() {
    assert!(allowed_redirect("https://claude.ai/api/mcp/auth_callback"));
    assert!(allowed_redirect("http://localhost:6274/cb"));
    assert!(!allowed_redirect("http://evil.example/cb"));
    assert!(!allowed_redirect("javascript:alert(1)"));
  }
}
