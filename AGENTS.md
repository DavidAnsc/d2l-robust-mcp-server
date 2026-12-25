# AGENTS.md

An MCP server for D2L Brightspace, written in Rust (the crate is in `rust/`). It reads a student's courses: content, assignments, grades, announcements, quizzes, files and Google Drive links. It can also submit files to an assignment, and draft or send email from the school Gmail. It logs in by driving a real Chrome over WebDriver and reusing that browser's session, so it needs no API keys. It runs over stdio for local clients, or over streamable HTTP (optionally behind OAuth) on a server such as a Raspberry Pi.

User-facing setup and every environment variable are documented in [README.md](README.md). Raspberry Pi deployment is in [docs/raspberry-pi.md](docs/raspberry-pi.md), with systemd units in `deploy/systemd/`.

## Commands

Run these in `rust/`:

```bash
cargo test                       # unit tests and tests/programs.rs (never launches a browser)
cargo test tools::study          # one module's tests
cargo clippy --all-targets
cargo fmt
cargo build --release            # target/release/d2l-mcp, d2l-mcp-auth, d2l-mcp-sync
```

CI runs the tests on Linux, macOS and Windows. Run the tests and clippy before calling a change done.

PDFs are read with PDFium, a separate library found beside the program or through `PDFIUM_LIB`. Without `PDFIUM_LIB`, the PDF test is skipped.

## Binaries

All three are the same library started differently (`lib.rs`: `start(Program::…)`).

| Command | Code | Purpose |
|---|---|---|
| `d2l-mcp` | `lib.rs`, `server.rs`, `http.rs` | The MCP server. stdio by default; `--http` for HTTP |
| `d2l-mcp-auth` | `auth_cli.rs` | Log in, check the session, export/import/push cookies, sign into Google |
| `d2l-mcp-sync` | `sync_cli.rs` | Write a Markdown copy of every active course to disk |

## How a tool call flows

1. `server.rs` answers `tools/list` from `catalog.json`. For a call, `validate.rs` checks the arguments against the tool's schema there, and `tools::call` (`tools/mod.rs`) runs it. An error becomes an `isError` result, with fixed prefixes `SESSION_EXPIRED:` and `GOOGLE_SIGN_IN_NEEDED:` that clients and scheduled tasks can detect.
2. A tool calls `client.rs`, thin functions over the Brightspace REST API. GET responses are cached for 60s, and identical calls running at the same time share one request.
3. `client.rs` gets a bearer token from `auth.rs`, which opens the saved Chrome profile (`browser.rs`), loads the D2L home page and takes the token from the page's own API requests. If the profile is logged out, `login_page.rs` tries SSO, then Microsoft sign-in with `D2L_USERNAME`/`D2L_PASSWORD`. If neither works, it fails with `Kind::SessionExpired` (`error.rs`).
4. Raw API JSON goes through `marshal.rs` before it reaches the model.

## Source map

Infrastructure (`rust/src/`):
- `config.rs`: every environment variable, read when used. Add new settings here.
- `error.rs`: the one error type and its kinds; `bail!`.
- `js.rs`: `Obj`, the `obj!` and `re!` macros, loose JSON reading (`.str()`, `.list()`…), and the JavaScript behaviours that clients of the earlier TypeScript version rely on (UTF-16 offsets, number formatting, dates).
- `session.rs`: session state (valid, expired, unknown), cookies and the export-file format.
- `auth.rs`, `browser.rs`, `login_page.rs`, `saved_cookies.rs`: the browser and login. Only `browser.rs` uses the WebDriver library.
- `google.rs`, `drive_url.rs`: Google Drive through the same browser profile (no Drive API). `drive_url.rs` holds pure functions only. `with_google` (sign in when Google asks, then retry) is shared with Gmail.
- `gmail.rs`, `mailbox.rs`, `mail_message.rs`: Gmail through the same profile (no Gmail API): composing, and reading and searching mail. `mail_message.rs` holds pure functions only (address checks, compose/search URLs). The scripts that run inside Gmail's page are in `page/*.js`.
- `contacts.rs`: name → address lookup for email. Calls the service behind Gmail's To-box suggestions directly with the profile's Google cookies; no Gmail page.
- `client.rs`: Brightspace REST, grouped by area (dropbox, quizzes, content, grades…). `net.rs`: the shared HTTP client.
- `content_tree.rs`: the course table of contents. `get_toc` (cached for 5 min), `walk_toc`/`walk_module`, `classify_topic` (a topic's kind) and `map_limit` (bounded concurrency).
- `extract.rs`, `docx.rs`, `pdf.rs`, `convert.rs`: file → text (PDF, docx, pptx, xlsx, HTML, zip) and page pictures. `pdf.rs` reads each PDF in a short-lived copy of the program, so its memory is given back. `convert.rs` runs LibreOffice, Poppler and Tesseract when they are installed.
- `cache.rs`: an on-disk cache of extracted text, keyed by file identity plus a "stamp" that changes when the file does. Bump `EXTRACT_VERSION` whenever extraction output changes.
- `http.rs`, `oauth.rs`: the HTTP transport, bearer-token auth, `POST /session` for pushed logins, and an optional single-user OAuth 2.1 server.
- `prompts.rs`: MCP prompts and `d2l://` resources.
- `catalog.json`: every tool's name, description and schemas, with the settings it is offered under, plus the prompts. `instructions.txt`: what every client is told about the tools on connecting.

Tools (`rust/src/tools/`):
- `mod.rs`: `call` (tool name → function), `course_id`, paging (`page`, `paged_document`), `tolerant`, and **read refs**, the `{ source, ...ids }` objects every listing returns and `read_file`/`read_files` accept. Always build them with the helpers here (`topic_read_ref`, `assignment_attachment_ref`…), never by hand.
- `read.rs`: `read_file`, `read_files`, `search_file` and `load_file` (download + extract, with an in-memory cache and the disk cache).
- Everything else is one module per area: `dropbox` (assignments + submit), `content` (outline, grades, announcements, calendar, classlist), `study` (unit listings, `find_related`, the full bundles used by sync), `coursework` (quizzes, discussions, grade breakdown, overview, checklists), `across` (active courses, whats_new, search), `workflows` (dashboard and the other combined lookups), `drive`, `export` and `upload` (short-lived file links), `gmail` (contacts, draft, send, reply), `mailbox` (reading mail), `interactive` (SCORM), `files` (download_file), `session`.

## Adding or changing a tool

- Add its definition to `catalog.json` and its name to the `match` in `tools::call`. `settings` lists the combinations it is offered under: `local` (files on this machine), `public` (an https address) and `email`; `none` is a server with none of them.
- Resolve the course with `course_id(args)` (falls back to `D2L_COURSE_ID`).
- Write `description` for the model: what it returns, when to use it, and which tool comes next. If it changes how tools fit together, update `instructions.txt` too.
- Return `to_json(...)` for structured data, Markdown for documents, or `Output::Content` for images.
- Anything readable in the output gets a `read` ref. A new read source means touching the schemas in `catalog.json`, the helpers in `tools/mod.rs`, and `download()` in `read.rs`.
- Wrap optional sub-lookups in `tolerant()` so one blocked API area doesn't sink the answer. It still passes on an expired login.
- Unit tests sit at the bottom of each module and use `rust/tests/fixtures/`. `tests/programs.rs` runs the built programs.

## Invariants

- **Read-only except `submit_assignment`, `draft_email`, `send_email` and `reply_email`.** `client::submit_to_dropbox` is the only call that changes anything on the school's site, and `compose_email` (`gmail.rs`) the only one that writes to Gmail. Don't add other writes without the user asking.
- **Hosts are locked down.** Browser-cookie fetches only go to the configured D2L host (`tools/files.rs`) or Google's Docs/Drive hosts (`drive_url.rs`). Gmail pages are only ever built by `mail_message.rs` on mail.google.com, never from a caller's URL, and `contacts.rs` only posts to its one fixed autocomplete address. Never relax these checks: the requests carry the user's cookies.
- **Small machine.** The server is meant to run on a Raspberry Pi: caches are small and bounded, concurrency is low (`map_limit` at 2–4), and files over `D2L_MAX_FILE_MB` are refused before their body is read.
- **Never retry a rejected password** in the same process (`login_page.rs`), so the school account can't be locked.
- Shared helpers already exist for common jobs; reuse them instead of re-implementing: `load_given_file` for files given by path or base64, `rich_text` for Brightspace `{ Text, Html }` fields, `announcement_text`, `format_date`/`format_relative_date` (honours `D2L_TIMEZONE`), `remove_empty`, `parts_label`, `file_too_large`, and `write_private`/`create_private_dir` for anything secret on disk.

## Style

- Two-space indentation (`rustfmt.toml`), explicit types on `let` and `const` where they help the reader.
- It must also build on Windows, where students push their login from: keep Unix-only calls behind `#[cfg(unix)]`.
- Comments explain *why* in plain words; each module opens with a doc comment saying what it's for. Keep that up when adding files.

## Raspberry Pi access

Connect with `ssh -i ~/.ssh/id_to-pi davidan@192.168.1.73`.
