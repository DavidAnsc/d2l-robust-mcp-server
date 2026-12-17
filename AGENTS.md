# AGENTS.md

An MCP server for D2L Brightspace, written in TypeScript (ESM, Node 20+). It reads a student's courses: content, assignments, grades, announcements, quizzes, files and Google Drive links. It can also submit files to an assignment, and draft or send email from the school Gmail. It logs in by driving a real Chrome with Selenium and reusing that browser's session, so it needs no API keys. It runs over stdio for local clients, or over streamable HTTP (optionally behind OAuth) on a server such as a Raspberry Pi.

User-facing setup and every environment variable are documented in [README.md](README.md). Raspberry Pi deployment is in [docs/raspberry-pi.md](docs/raspberry-pi.md), with systemd units in `deploy/systemd/`.

## Commands

```bash
npm run build        # tsc → dist/
npm run typecheck    # tsc --noEmit
npm test             # vitest unit tests (never launches a browser)
npx vitest run tests/unit/study.test.ts   # one test file
npm run test:integration   # real Brightspace; needs a saved login and D2L_INTEGRATION_TESTS=true
```

CI runs typecheck, test and build on Node 20 and 22. Run all three before calling a change done.

Unit tests run with `D2L_CACHE=off` and `D2L_OCR=off` (see `vitest.config.ts`), so they never touch the real text cache in your home folder.

## Binaries

| Command | Entry | Purpose |
|---|---|---|
| `d2l-mcp` | `src/index.ts` | The MCP server. stdio by default; `--http` for HTTP |
| `d2l-mcp-auth` | `src/auth-cli.ts` | Log in, check the session, export/import/push cookies, sign into Google |
| `d2l-mcp-sync` | `src/sync-cli.ts` | Write a Markdown copy of every active course to disk |

## How a tool call flows

1. `server.ts` registers every tool from the `src/tools/*.ts` modules. A thrown error becomes an `isError` result, with fixed prefixes `SESSION_EXPIRED:` and `GOOGLE_SIGN_IN_NEEDED:` that clients and scheduled tasks can detect.
2. A tool handler calls `client` (`client.ts`), a thin typed wrapper over the Brightspace REST API. GET responses are cached for 60s, and identical calls running at the same time share one request.
3. `client` gets a bearer token from `auth.ts`. auth.ts opens the saved Chrome profile (`browser.ts`), loads the D2L home page and takes the token from the page's own API requests. If the profile is logged out, `login-page.ts` tries SSO, then Microsoft sign-in with `D2L_USERNAME`/`D2L_PASSWORD`. If neither works, it throws `SessionExpiredError` (`session.ts`).
4. Raw API JSON goes through `utils/marshal.ts` (`Raw*` → `Marshalled*`) before it reaches the model.

## Source map

Infrastructure (`src/`):
- `config.ts`: every environment variable. Read lazily through functions, never as module-level constants, so tests can set `process.env` after import. Add new settings here.
- `session.ts`: session state (valid, expired, unknown), the two error classes, and the export-file format.
- `auth.ts`, `browser.ts`, `login-page.ts`, `saved-cookies.ts`: the browser and login. Only `browser.ts` imports Selenium.
- `google.ts`, `drive-url.ts`: Google Drive through the same browser profile (no Drive API). `drive-url.ts` holds pure functions only. `withGoogle` (sign in when Google asks, then retry) is shared with Gmail.
- `gmail.ts`, `mail-message.ts`: Gmail through the same profile (no Gmail API): fills Gmail's compose page, then saves a draft or sends, and looks the message up in Drafts/Sent. `mail-message.ts` holds pure functions only (address checks, compose/search URLs).
- `contacts.ts`: name → address lookup for email. Calls the service behind Gmail's To-box suggestions (peoplestack autocomplete) straight from Node with the profile's Google cookies and an SAPISIDHASH header; no Gmail page.
- `client.ts`: Brightspace REST. Grouped by area (dropbox, quizzes, content, grades…). `getAllObjects` follows ObjectListPage paging.
- `content-tree.ts`: the course table of contents. `getToc` (cached for 5 min), `walkToc`/`walkModule`/`eachModule`, `classifyTopic` (a topic's kind) and `mapLimit` (bounded concurrency).
- `extract.ts`, `convert.ts`: file → text (PDF, docx, pptx, xlsx, HTML, zip) and page pictures. `convert.ts` shells out to LibreOffice, Poppler and Tesseract when they are installed.
- `cache.ts`: an on-disk cache of extracted text, keyed by file identity plus a "stamp" that changes when the file does. Bump `EXTRACT_VERSION` whenever extraction output changes.
- `http.ts`, `oauth.ts`: the HTTP transport, bearer-token auth, `POST /session` for pushed logins, and an optional single-user OAuth 2.1 server.
- `prompts.ts`: MCP prompts and `d2l://` resources.

Tools (`src/tools/`):
- `common.ts`: `ToolDef`/`ToolSet` (the shape of a tool), `ToolContent`, `courseIdParam`, `resolveCourseId`, `toJson`, `DAY_MS`.
- `refs.ts`: **read refs**, the `{ source, ...ids }` objects every listing returns and `read_file`/`read_files` accept. Always build them with the helpers here (`topicReadRef`, `assignmentAttachmentRef`, `feedbackFileRef`…), never by hand.
- `read.ts`: `read_file`, `read_files` and `loadFile` (download + extract, with an in-memory cache and the disk cache).
- `tolerant.ts`: `tolerant(fn)` wraps a sub-lookup that a school may block for students (403/404). It returns `{ value }` or `{ error }` instead of failing the whole answer, but still re-throws `SessionExpiredError`.
- `paged.ts`: `pagedDocument` for long Markdown answers that are read in parts with `offset`.
- `gmail.ts`: `find_contacts`, `draft_email` and `send_email` (recipients given by name are filled in via `contacts.ts`), registered apart from the read-only tools (like `submit_assignment`) and left out with `D2L_EMAIL=off`.
- Everything else is one module per area: `dropbox` (assignments + submit), `content`, `study` (unit listings, `find_related`, the full bundles used by sync), `coursework` (quizzes, discussions, grade breakdown, overview, checklists), `across` (active courses, whats_new, search), `drive`, `interactive` (SCORM), `files` (download_file), `session`, `grades`, `news`, `calendar`, `enrollments`.

## Adding or changing a tool

- Add the tool to the module's exported object, which ends with `} satisfies ToolSet;`. The key is the MCP tool name. A new module must also be spread into `readOnlyTools` in `server.ts`.
- `schema` is a zod raw shape. Use `courseIdParam` for the course, and resolve it with `resolveCourseId(args.orgUnitId)` (falls back to `D2L_COURSE_ID`).
- Write `description` for the model: what it returns, when to use it, and which tool comes next. If it changes how tools fit together, update `INSTRUCTIONS` in `server.ts` too.
- Return `toJson(...)` for structured data, Markdown for documents, or `ToolContent[]` for images.
- Anything readable in the output gets a `read` ref from `refs.ts`. Adding a new read source means touching `READ_SOURCES`/`ReadRef` in `refs.ts` plus `download()` and `keyFor()` in `read.ts`.
- Wrap optional sub-lookups in `tolerant()` so one blocked API area doesn't sink the answer.
- `server.test.ts` asserts the total tool count; update it when adding a tool.
- Tests mock `../../src/client.js` with `vi.mock` and feed it JSON fixtures from `tests/fixtures/`. Follow `tests/unit/tools.test.ts`.

## Invariants

- **Read-only except `submit_assignment`, `draft_email` and `send_email`.** `client.submitToDropbox` is the only call that changes anything on the school's site, and `composeEmail` (`gmail.ts`) the only one that writes to Gmail. Don't add other writes without the user asking.
- **Hosts are locked down.** Browser-cookie fetches only go to the configured D2L host (`resolveD2LUrl` in `tools/files.ts`) or Google's Docs/Drive hosts (`drive-url.ts`). Gmail pages are only ever built by `mail-message.ts` on mail.google.com, never from a caller's URL, and `contacts.ts` only posts to its one fixed autocomplete address. Never relax these checks: the requests carry the user's cookies.
- **Small machine.** The server is meant to run on a Raspberry Pi: caches are small and bounded, concurrency is low (`mapLimit` at 2–4), and files over `D2L_MAX_FILE_MB` are refused before their body is read.
- **Never retry a rejected password** in the same process (`login-page.ts`), so the school account can't be locked.
- Shared helpers already exist for common jobs; reuse them instead of re-implementing: `loadGivenFiles()`/`givenFileSchema()` for files given by path or base64, `richText()` for Brightspace `{ Text, Html }` fields, `announcementText()`, `formatDate`/`formatRelativeDate` (honours `D2L_TIMEZONE`), `removeEmpty`, `partsLabel()`, `fileTooLargeError()`, and the shared `RawGrade`/`RawGradeObject`/`RawGradeCategory` types in `utils/marshal.ts`.

## Style

- TypeScript `strict`, ESM with `.js` extensions in relative imports, two-space indentation, single quotes, semicolons.
- Comments explain *why* in plain words; each module opens with a doc comment saying what it's for. Keep that up when adding files.

## Raspberry Pi access

Connect with `ssh -i ~/.ssh/id_to-pi davidan@192.168.1.73`.
