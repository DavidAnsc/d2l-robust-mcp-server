/**
 * Ask the TypeScript and the Rust server the same questions, each against its own copy of the
 * made-up school (fake-school.mjs), and print every difference.
 *
 *   npm run build && (cd rust && cargo build --features fake-school)
 *   PDFIUM_LIB=… node rust/scripts/compare.mjs [api|google|mail|http|stdio …]
 *
 * Each group opens two browsers at a time, so name two or three groups per run on a small machine.
 */
import { execFileSync, spawn } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { fileURLToPath } from 'node:url';
import { C, C2, DENIED, DOC, FOLDER, GONE, PDF, SHEET, SLIDES, startSchool } from './fake-school.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const temp = mkdtempSync(join(tmpdir(), 'd2l-compare-'));
const TOKEN = 'compare-token';
const PUBLIC = 'https://mcp.school.test/d2l';
execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '2', '-subj', '/CN=fake', '-keyout', join(temp, 'key.pem'), '-out', join(temp, 'cert.pem'), '-addext', 'subjectAltName=DNS:school.test,DNS:*.google.com,DNS:*.clients6.google.com,DNS:*.microsoftonline.com,DNS:*.usercontent.google.com'], { stdio: 'ignore' });
const [key, cert] = ['key.pem', 'cert.pem'].map((name) => readFileSync(join(temp, name)));
const now = Math.floor(Date.now() / 3600_000) * 3600_000 + (new Date().getMinutes() < 30 ? 0.75 : 1.25) * 3600_000;

async function start(kind, group, extra = {}, args = ['--http']) {
  const school = await startSchool({ key, cert, now });
  const home = join(temp, `${group}-${kind}`);
  const env = {
    PATH: process.env.PATH, HOME: process.env.HOME, TMPDIR: tmpdir(), PDFIUM_LIB: process.env.PDFIUM_LIB,
    HTTPS_PROXY: `http://127.0.0.1:${school.port}`, https_proxy: `http://127.0.0.1:${school.port}`, NO_PROXY: '127.0.0.1,localhost', NODE_USE_ENV_PROXY: '1', NODE_EXTRA_CA_CERTS: join(temp, 'cert.pem'),
    D2L_BROWSER_ARGS: `--proxy-server=http://127.0.0.1:${school.port} --ignore-certificate-errors`, D2L_CHROMEDRIVER_PATH: process.env.D2L_CHROMEDRIVER_PATH,
    D2L_HOST: 'school.test', D2L_SESSION_PATH: join(home, 'session'), D2L_CACHE_DIR: join(home, 'cache'), D2L_DOWNLOAD_DIR: join(home, 'downloads'), D2L_OAUTH_STATE: join(home, 'oauth.json'), D2L_LAUNCH_LOG: join(home, 'launch.log'),
    // Made-up credentials: only the made-up sign-in page above ever sees them.
    D2L_USERNAME: 'student@school.test', D2L_PASSWORD: 'made-up', D2L_GMAIL_API_KEY: 'made-up', D2L_TIMEZONE: 'America/Toronto', D2L_HEADLESS: 'true',
    D2L_HTTP_TOKEN: TOKEN, D2L_HTTP_PORT: '0', D2L_PUBLIC_URL: PUBLIC, D2L_OAUTH: 'true', D2L_HTTP_ENABLE_DOWNLOAD: 'true', ...extra,
  };
  for (const name of Object.keys(env)) if (env[name] === undefined) delete env[name];
  if (env.D2L_HTTP_PORT === '0') env.D2L_HTTP_PORT = String(20000 + Math.floor(Math.random() * 29000));
  const [command, first] = kind === 'node' ? [process.execPath, [join(root, 'dist/index.js')]] : [join(root, 'rust/target/debug/d2l-mcp'), []];
  const child = spawn(command, [...first, ...args], { env, cwd: temp, stdio: ['pipe', 'pipe', 'pipe'] });
  const server = { kind, home, school, child, log: '', base: `http://127.0.0.1:${env.D2L_HTTP_PORT}` };
  child.stderr.on('data', (chunk) => (server.log += chunk));
  child.stdout.on('data', () => undefined);
  if (args.includes('--http')) for (let i = 0; i < 200 && !server.log.includes('listening'); i++) await new Promise((r) => setTimeout(r, 50));
  server.stop = () => new Promise((resolve) => { child.once('exit', resolve); child.kill('SIGTERM'); school.close(); });
  return server;
}

async function rpc(server, method, params, id = 1) {
  const response = await fetch(`${server.base}/mcp`, { method: 'POST', headers: { authorization: `Bearer ${TOKEN}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' }, body: JSON.stringify({ jsonrpc: '2.0', id, method, params }) });
  return response.json();
}

/** Leaves out what is random or differs by design, and parses JSON inside text. */
function tidy(value, server) {
  if (typeof value === 'string') {
    const text = value.replaceAll(server.home, 'HOME').replaceAll(server.base, 'BASE').replace(/[0-9a-f]{64}/g, 'HEX').replace(/\b\d+(\.\d+)?ms\b/g, 'MS');
    if (/^[[{]/.test(text)) try { return { parsed: tidy(JSON.parse(text), server) }; } catch { /* plain text */ }
    return text.replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, (t) => (Math.abs(Date.parse(t) - Date.now()) < 2 * 3600_000 && Date.parse(t) % 60_000 ? 'NOW' : t));
  }
  if (Array.isArray(value)) return value.map((v) => tidy(v, server));
  if (value && typeof value === 'object') {
    if (value.type === 'image') return { ...value, data: createHash('sha256').update(value.data).digest('hex').slice(0, 12) };
    return Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)).map(([k, v]) => [k, tidy(v, server)]));
  }
  return value;
}

function differences(a, b, at = '') {
  if (Object.is(a, b)) return [];
  if (a && b && typeof a === 'object' && typeof b === 'object' && Array.isArray(a) === Array.isArray(b)) {
    return [...new Set([...Object.keys(a), ...Object.keys(b)])].flatMap((k) => differences(a[k], b[k], `${at}.${k}`));
  }
  let [x, y] = [a, b].map((v) => (typeof v === 'string' ? v : (JSON.stringify(v) ?? 'missing')));
  let same = 0;
  while (same < x.length && x[same] === y[same]) same++;
  const cut = (s) => JSON.stringify(s.slice(Math.max(0, same - 40), same + 160));
  return [`${at || '.'}\n      node ${cut(x)}\n      rust ${cut(y)}`];
}

const results = { same: 0, different: 0, errors: 0 };
function report(label, [node, rust]) {
  const found = differences(node, rust);
  const text = JSON.stringify(node);
  if (text.includes('"isError":true')) results.errors++;
  if (process.env.LIST) console.log(`${label} → ${text.length} ${text.includes('"isError":true') ? text.slice(0, 260) : ''}`);
  if (!found.length) results.same++;
  else {
    results.different++;
    console.log(`✗ ${label}\n    ${found.slice(0, 5).join('\n    ')}`);
  }
  if (process.env.SHOW && label.includes(process.env.SHOW)) console.log(label, JSON.stringify(node, null, 1), JSON.stringify(rust, null, 1));
}

/** Run the calls in order on both servers; `steps` are [method, params] or [tool, args]. */
async function compareCalls(group, steps, extra) {
  const servers = await Promise.all(['node', 'rust'].map((kind) => start(kind, group, extra)));
  const answers = await Promise.all(servers.map(async (server) => {
    const out = [];
    for (const [name, params] of steps) {
      const started = Date.now();
      const answer = await (name.includes('/') || name === 'initialize' || name === 'ping' ? rpc(server, name, params) : rpc(server, 'tools/call', { name, arguments: params })).catch((e) => ({ failed: String(e) }));
      out.push(tidy(answer, server));
      if (process.env.TIMES) console.log(server.kind, name, Date.now() - started);
    }
    return out;
  }));
  steps.forEach(([name, params], i) => report(`${group}: ${name} ${JSON.stringify(params ?? {}).slice(0, 160)}`, answers.map((a) => a[i])));
  report(`${group}: what was written at the school`, servers.map((s) => s.school.writes));
  report(`${group}: how often Microsoft sign-in was started`, servers.map((s) => s.school.signIns));
  if (process.env.LOGS) for (const s of servers) console.log(s.kind, s.log);
  await Promise.all(servers.map((s) => s.stop()));
}

const o = { orgUnitId: C };
const topic = (topicId, extra = {}) => ({ source: 'topic', orgUnitId: C, topicId, ...extra });
const uri = (path) => ['resources/read', { uri: path }];
const every = (names, args = o) => names.map((name) => [name, args]);

const groups = {
  api: () => compareCalls('api', [
    ['initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'x', version: '1' } }], ['initialize', { protocolVersion: '1999-01-01', capabilities: {}, clientInfo: { name: 'x', version: '1' } }],
    ['tools/list', {}], ['prompts/list', {}], ['resources/list', {}], ['resources/templates/list', {}], ['ping', {}], ['nope/nope', {}], ['nope', {}],
    ['prompts/get', { name: 'assignment-guide', arguments: { course: 'Physics', assignment: 'Lab' } }], ['prompts/get', { name: 'study-guide', arguments: { course: 'P', units: 'Unit 3', test: 'T1' } }], ['prompts/get', { name: 'study-guide', arguments: { course: 'P', units: 'Unit 3' } }],
    ['prompts/get', { name: 'catch-up', arguments: {} }], ['prompts/get', { name: 'catch-up', arguments: { since: '3d' } }], ['prompts/get', { name: 'study-guide', arguments: {} }], ['prompts/get', { name: 'zzz' }],
    ['completion/complete', { ref: { type: 'ref/prompt', name: 'catch-up' }, argument: { name: 'since', value: '' } }], ['completion/complete', { ref: { type: 'ref/prompt', name: 'zz' }, argument: { name: 'since', value: '' } }],
    uri('d2l://courses'), uri(`d2l://course/${C}/assignment/501`), uri(`d2l://course/${C}/module/10`), uri(`d2l://course/${C}/topic/11`), uri(`d2l://course/${C}/topic/x`), uri('d2l://nope'), uri('zzz'),
    ...every(['get_active_courses', 'get_my_courses', 'get_session_status', 'get_dashboard', 'whats_new'], {}),
    ['get_dashboard', { detail: 'summary', limit: 2 }], ['get_dashboard', { since: '10d' }], ['whats_new', { since: '40d', orgUnitIds: [C] }], ['whats_new', { since: 'soon' }], ['whats_new', { offset: 100, maxChars: 2000 }], ['get_session_status', { check: true }],
    ['resolve_course', { course: 'physics' }], ['resolve_course', { course: 'CS4444' }], ['resolve_course', { course: 'zzz' }], ['resolve_course', { course: String(C) }], ['resolve_course', {}],
    ...every(['get_assignments', 'get_course_content', 'get_course_modules', 'get_my_grades', 'get_upcoming_due_dates', 'get_announcements', 'get_classlist', 'get_quizzes', 'get_discussions', 'get_grade_breakdown', 'get_course_overview', 'get_checklists', 'list_unit_items', 'get_study_context']),
    ...every(['get_assignments', 'get_course_content', 'get_course_modules', 'get_my_grades', 'get_announcements', 'get_classlist', 'get_quizzes', 'get_discussions', 'get_grade_breakdown', 'get_course_overview', 'get_checklists'], { orgUnitId: C2 }),
    ...every(['get_assignments', 'get_my_grades', 'get_quizzes', 'get_course_content'], { orgUnitId: 999 }), ['get_assignments', {}], ['get_assignments', { course: 'CS4444' }], ['get_assignments', { course: 'Physics' }], ['get_assignments', { course: 'zzz' }], ['get_assignments', { course: 'CS4444', orgUnitId: C }],
    ['get_assignments', { ...o, status: 'upcoming' }], ['get_assignments', { ...o, status: 'past' }], ['get_assignments', { ...o, dueWithinDays: 3 }], ['get_assignments', { ...o, detail: 'summary', limit: 2, offset: 1 }], ['get_assignments', { ...o, limit: 0 }], ['get_assignments', { ...o, status: 'x', limit: 'a' }], ['get_assignments', { orgUnitId: '1', offset: 1.5 }],
    ['get_my_grades', { ...o, limit: 1 }], ['get_announcements', { ...o, since: '3d' }], ['get_announcements', { ...o, query: 'celsius lab' }], ['get_announcements', { ...o, detail: 'summary' }], ['get_classlist', { ...o, roleId: 109 }], ['get_classlist', { ...o, detail: 'full', limit: 1 }], ['get_upcoming_due_dates', { ...o, daysBack: 365, daysAhead: 30 }], ['get_upcoming_due_dates', { daysAhead: 5 }],
    ...[501, 503, 504, 37839, 1].flatMap((assignmentId) => every(['get_assignment', 'get_assignment_submissions', 'get_assignment_context', 'find_related'], { ...o, assignmentId })), ['get_assignment', o],
    ['get_assignment_context', { ...o, assignmentId: 501, searchDiscussions: true, detail: 'full' }], ['get_assignment_context', { ...o, assignmentId: 501, detail: 'summary', limit: 3 }], ['find_related', { ...o, assignmentId: 501, searchDiscussions: true }],
    ...[11, 14, 18, 23, 99].map((topicId) => ['get_course_topic', { ...o, topicId }]), ...[10, 20, 30, 99].map((moduleId) => ['get_course_module', { ...o, moduleId }]),
    ['list_unit_items', { ...o, moduleTitle: 'unit 3' }], ['list_unit_items', { ...o, moduleTitle: 'zz' }], ['list_unit_items', { ...o, moduleIds: [20, 31], extensions: ['.docx', 'xlsx'] }], ['list_unit_items', { ...o, moduleId: 10, kinds: ['page', 'quiz'] }], ['list_unit_items', { ...o, kinds: ['bad'] }], ['list_unit_items', { ...o, moduleId: 98 }],
    ['get_study_context', { ...o, unit: 'Unit 3' }], ['get_study_context', { ...o, moduleIds: [10], detail: 'summary', limit: 3 }], ['get_study_context', { ...o, moduleId: 10, detail: 'full', offset: 2 }], ['get_study_context', { ...o, unit: 'heat' }], ['get_study_context', { ...o, unit: 'zz' }],
    ['get_quiz', { ...o, quizId: 44 }], ['get_quiz', { ...o, quizId: 45 }], ['get_discussion_posts', { ...o, forumId: 7, topicId: 8 }], ['get_discussion_posts', { ...o, forumId: 7, topicId: 8, maxPosts: 1 }], ['get_discussion_posts', { ...o, forumId: 7, topicId: 80 }],
    ['get_course_overview', { ...o, includeText: true }], ['get_course_overview', { ...o, includeText: true, offset: 40, maxChars: 2000 }],
    ['search_course', { ...o, query: 'heat lab' }], ['search_course', { ...o, query: 'celsius', includeFiles: true }], ['search_course', { ...o, query: ' ' }], ['search_course', { ...o, query: 'heat', maxResults: 2, maxChars: 2000 }], ['search_everything', { query: 'heat' }], ['search_everything', { query: 'celsius', includeFiles: true, limit: 2 }], ['search_everything', { query: 'zzzz', detail: 'summary' }],
    ...[11, 12, 13, 14, 15, 16, 17, 21, 22, 23, 24, 25, 26, 99].map((id) => ['read_file', topic(id)]), ['read_file', topic(12, { maxChars: 1000, offset: 20 })], ['read_file', topic(12, { pages: '2' })], ['read_file', topic(11, { asImages: true })], ['read_file', topic(11, { asImages: true, pages: '1-9' })], ['read_file', topic(11, { pages: 'x' })], ['read_file', topic(21, { asImages: true })], ['read_file', topic(13, { offset: 99999 })],
    ['read_file', { source: 'assignment_attachment', ...o, assignmentId: 501, fileId: 9001 }], ['read_file', { source: 'submission_file', ...o, assignmentId: 501, submissionId: 766506, fileId: 5 }], ['read_file', { source: 'feedback_file', ...o, assignmentId: 501, entityType: 'user', entityId: 45760, fileId: 3605100 }], ['read_file', { source: 'announcement_attachment', ...o, announcementId: 601, fileId: 777 }], ['read_file', { source: 'overview_attachment', ...o }], ['read_file', { source: 'topic' }], ['read_file', { source: 'zz' }], ['read_file', { source: 'topic', course: 'CS4444', topicId: 11 }],
    ['read_files', { files: [topic(11), topic(12), topic(99), topic(14), { source: 'announcement_attachment', ...o, announcementId: 601, fileId: 777 }] }], ['read_files', { files: [topic(12), topic(21)], maxCharsPerFile: 1000 }], ['read_files', { files: [] }], ['search_file', { read: topic(12), query: 'the' }], ['search_file', { read: topic(11), query: 'zzzz' }], ['search_file', { read: topic(13), query: 'heat', limit: 1 }],
    ['submit_assignment', { ...o, assignmentId: 501, files: [{ filename: 'é lab "1".txt', contentBase64: Buffer.from('hello').toString('base64') }, { filename: 'b.bin', contentBase64: 'AAEC/w==' }], comment: 'Done & dusted é' }], ['submit_assignment', { ...o, assignmentId: 503, files: [{ filename: 'a.txt', contentBase64: 'aGk=' }] }], ['submit_assignment', { ...o, assignmentId: 501, files: [] }], ['submit_assignment', { ...o, assignmentId: 501, files: [{ filename: 'a.txt' }] }], ['submit_assignment', { assignmentId: 501, files: [{ filename: 'a.txt', contentBase64: 'aGk=' }] }], ['submit_assignment', { ...o, assignmentId: 37812, files: [{ filename: 'a.txt', contentBase64: 'aGk=' }] }],
    ['nope_tool', {}], ['get_quiz', { ...o, quizId: -1 }], ['get_session_status', {}],
  ]),
  pages: () => compareCalls('pages', [
    ['read_file', { source: 'url', url: '/content/enforced/68929-X/page.html' }], ['read_file', { source: 'url', url: 'https://school.test/content/enforced/68929-X/a%202.docx' }], ['read_file', { source: 'url', url: 'https://evil.test/x' }],
    ['download_file', { url: '/content/enforced/68929-X/notes.pdf' }], ['download_file', { url: '/content/enforced/68929-X/notes.pdf', savePath: '../../x.pdf' }], ['download_file', { url: '/content/enforced/68929-X/notes.pdf', savePath: 'sub/n.pdf' }], ['download_file', { url: '/content/enforced/68929-X/big.pdf' }], ['download_file', { url: 'https://evil.test/x' }],
    ['read_interactive', { ...o, topicId: 17, steps: 2, screenshots: true }], ['read_interactive', { ...o, topicId: 32 }], ['read_interactive', { url: 'https://evil.test/' }], ['read_interactive', {}], ['sign_in_again', {}],
  ]),
  google: () => compareCalls('google', [
    ['google_sign_in', {}], ['list_drive_folder', { url: `https://drive.google.com/drive/folders/${FOLDER}` }], ['list_drive_folder', { url: `https://drive.google.com/drive/folders/1TopTopTopAbCdEfGhIjKlMnOpQr`, depth: 3 }], ['list_drive_folder', { url: `https://drive.google.com/drive/folders/${FOLDER}`, detail: 'summary', limit: 1 }], ['list_drive_folder', { url: `https://docs.google.com/document/d/${DOC}/edit` }],
    ['search_drive', { query: 'lab' }], ['search_drive', { query: 'lab', kind: 'document', modifiedAfter: '2025-06-01' }], ['search_drive', { query: 'lab', folder: `https://drive.google.com/drive/folders/${FOLDER}`, detail: 'summary' }], ['search_drive', { query: ' ' }],
    ['get_drive_context', { url: `https://docs.google.com/document/d/${DOC}/edit` }], ['get_drive_context', { url: DOC }], ['get_drive_context', { url: `https://docs.google.com/spreadsheets/d/${SHEET}/edit`, detail: 'summary' }], ['get_drive_context', { url: 'https://evil.test' }],
    ['read_file', { source: 'google_drive', url: `https://drive.google.com/file/d/${PDF}/view` }], ['read_file', { source: 'google_drive', url: `https://docs.google.com/presentation/d/${SLIDES}/edit`, asImages: true }], ['read_file', { source: 'google_drive', url: `https://docs.google.com/document/d/${DENIED}/edit` }], ['read_file', { source: 'google_drive', url: `https://drive.google.com/open?id=${GONE}` }],
    ['read_file', topic(18)], ['read_file', { source: 'google_drive', url: `https://drive.google.com/drive/folders/${FOLDER}` }], ['export_google_file', { url: `https://docs.google.com/document/d/${DOC}/edit` }], ['export_google_file', { url: `https://docs.google.com/presentation/d/${SLIDES}/edit`, format: 'editable' }], ['export_google_file', { url: `https://docs.google.com/spreadsheets/d/${SHEET}/edit` }],
    ['search_everything', { query: 'lab', sources: ['d2l', 'google_drive'] }], ['get_session_status', {}],
  ]),
  mail: () => compareCalls('mail', [
    ['find_contacts', { query: 'miller' }], ['find_contacts', { query: 'zz' }], ['find_contacts', { query: 'broken' }], ['get_latest_inbox', {}], ['get_latest_inbox', { gmailPage: 2 }], ['search_inbox', { query: 'fees' }], ['search_inbox', { query: '(x OR y)' }], ['search_emails', { query: 'question' }], ['search_emails', {}], ['list_drafts', {}], ['list_drafts', { query: 'zz' }],
    ['read_email', { threadId: 'aaaaaaaaaaaaaaa1' }], ['read_email', { threadId: 'aaaaaaaaaaaaaaa1', messageId: 'ffffffffffffff' }], ['read_email', { threadId: 'zz' }], ['get_email_thread', { threadId: 'aaaaaaaaaaaaaaa2', detail: 'summary' }], ['read_file', { source: 'gmail_attachment', threadId: 'aaaaaaaaaaaaaaa1', messageId: 'aaaaaaaaaaaaaaa1', part: '0.1' }],
    ['verify_sent_email', { to: 'prof@school.test', subject: 'Question', after: '2025-01-01T00:00:00Z' }], ['get_email_status', { to: ['prof@school.test'], subject: 'Unfinished', folder: 'drafts', after: '2025-01-01T00:00:00Z' }],
  ]),
  compose: () => compareCalls('compose', [
    ['draft_email', { to: 'miller', subject: 's', body: 'b' }], ['draft_email', { to: 'nobody', subject: 's', body: 'b' }], ['draft_email', { to: 'prof@school.test', subject: ' ', body: 'b' }],
    ['send_email', { to: ['prof@school.test'], subject: 'Sent one', body: 'Line 1\nLine 2' }], ['reply_email', { threadId: 'aaaaaaaaaaaaaaa1', messageId: 'aaaaaaaaaaaaaaa1', to: 'prof@school.test', subject: 'Lab groups', body: 'Thanks' }], ['reply_email', { threadId: 'aaaaaaaaaaaaaaa1', messageId: 'aaaaaaaaaaaaaaa1', to: 'other@school.test', subject: 'Lab groups', body: 'Thanks', action: 'send' }],
    ['reply_email', { threadId: 'aaaaaaaaaaaaaaa1', messageId: 'aaaaaaaaaaaaaaa1', to: 'prof@school.test', subject: 'Lab groups', body: 'Sent reply', action: 'send' }],
  ]),
  attach: async () => {
    const servers = await Promise.all(['node', 'rust'].map((kind) => start(kind, 'attach')));
    const answers = await Promise.all(servers.map(async (server) => {
      const out = [];
      const call = async (name, args) => { const r = await rpc(server, 'tools/call', { name, arguments: args }); out.push(tidy(r, server)); return r.result.structuredContent ?? JSON.parse(r.result.content[0].text); };
      const local = (url) => server.base + new URL(url).pathname;
      const put = async (url, body) => out.push((await fetch(local(url), { method: 'PUT', body })).status);
      const slot = await call('prepare_email_upload', { filename: 'é a.txt', size: 5 });
      await call('prepare_email_upload', { filename: '../a', size: 5 });
      await put(slot.uploadUrl, 'toolong');
      await put(slot.uploadUrl, 'hello');
      await put(slot.uploadUrl, 'hello');
      const mail = { to: 'prof@school.test', cc: 'Amy Miller', subject: 'Lab "A" & é', body: 'Hi,\n\nHere it is.\n  Thanks é' };
      await call('draft_email', { ...mail, attachments: [{ uploadId: slot.uploadId }, { read: topic(11) }, { driveUrl: `https://docs.google.com/document/d/${DOC}/edit` }] });
      await call('draft_email', { ...mail, attachments: [{ uploadId: 'zz' }] });
      const file = await call('export_google_file', { url: `https://docs.google.com/document/d/${DOC}/edit` });
      const got = await fetch(local(file.downloadUrl));
      out.push([got.status, ...['content-type', 'content-length', 'content-disposition', 'cache-control', 'x-content-type-options'].map((h) => got.headers.get(h)), createHash('sha256').update(Buffer.from(await got.arrayBuffer())).digest('hex')]);
      out.push(server.school.writes);
      return out;
    }));
    answers[0].forEach((_, i) => report(`attach: step ${i + 1}`, answers.map((a) => a[i])));
    await Promise.all(servers.map((s) => s.stop()));
  },
  refused: () => compareCalls('refused', [['get_my_courses', {}], ['get_my_courses', {}], ['sign_in_again', {}], ['get_session_status', {}], ['google_sign_in', {}], ['google_sign_in', {}]], { D2L_USERNAME: 'wrong@school.test' }),
  phone: () => compareCalls('phone', [['get_my_courses', {}], ['google_sign_in', {}], ['whats_new', {}]], { D2L_USERNAME: 'phone@school.test' }),
  signedout: () => compareCalls('signedout', [['get_my_courses', {}], ['resources/list', {}], uri('d2l://courses'), ['get_session_status', { check: true }], ['google_sign_in', {}], ['find_contacts', { query: 'x' }], ['read_interactive', { ...o, topicId: 17 }]], { D2L_USERNAME: undefined, D2L_PASSWORD: undefined }),
  http: async () => {
    const servers = await Promise.all(['node', 'rust'].map((kind) => start(kind, 'http')));
    const auth = { authorization: `Bearer ${TOKEN}` };
    const mcp = { ...auth, 'content-type': 'application/json', accept: 'application/json, text/event-stream' };
    const list = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'ping' });
    const form = (o) => ({ method: 'POST', body: new URLSearchParams(o) });
    const verifier = 'v'.repeat(50);
    const challenge = createHash('sha256').update(verifier).digest('base64url');
    const cookies = (value) => JSON.stringify({ format: 'd2l-mcp-session', version: 1, host: 'school.test', exportedAt: '2025-01-01T00:00:00Z', cookies: [{ name: 'd2lSessionVal', value, domain: 'school.test', path: '/', expires: -1, httpOnly: true, secure: true, sameSite: 'Lax' }] });
    const post = (body, headers = {}) => ['/mcp', { method: 'POST', headers: { ...mcp, ...headers }, body }];
    const requests = [
      ['/health'], ['/health', { method: 'POST' }], ['/health?check=true'], ['/health?check=true', { headers: auth }], ['/zzz'], ['/mcp'], ['/mcp', { headers: auth }], ['/mcp', { method: 'DELETE', headers: auth }], [`/mcp/${TOKEN}`, { method: 'POST', headers: { ...mcp, authorization: '' }, body: list }], ['/mcp/bad', { method: 'POST', headers: { ...mcp, authorization: '' }, body: list }],
      post(list), post(list, { accept: '*/*' }), post(list, { 'content-type': 'text/plain' }), post('{'), post('{}'), post('[]'), post(`[${list},${list.replace('1', '2').replace('ping', 'zz')}]`), post(`[${list}]`), post('{"jsonrpc":"2.0","method":"notifications/initialized"}'), post(list, { 'mcp-protocol-version': '2020-01-01' }), post(list, { 'mcp-protocol-version': '2025-03-26' }), post('{"jsonrpc":"2.0","id":null,"method":"ping"}'), post('{"jsonrpc":"2.0","id":"a","method":"ping","params":[]}'), post('{"jsonrpc":"2.0","id":1.5,"method":"ping"}'),
      post(`[${list},{"jsonrpc":"2.0","id":3,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"a","version":"1"}}}]`), post('{"jsonrpc":"2.0","id":3,"method":"initialize","params":{}}'), post('{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{}}'), post('{"jsonrpc":"2.0","id":3,"method":"tools/call"}'), post('{"jsonrpc":"2.0","id":3,"method":"resources/read","params":{}}'),
      ['/session'], ['/session', { headers: auth }], ['/session', { method: 'POST', headers: auth, body: '{' }], ['/session', { method: 'POST', headers: auth, body: '{}' }], ['/session', { method: 'POST', headers: auth, body: cookies('abc').replace('school.test', 'other.test') }], ['/session', { method: 'POST', headers: auth, body: cookies('abc') }], ['/health'], ['/session', { method: 'POST', headers: auth, body: 'x'.repeat(1100000) }],
      ['/exports/zz'], ['/mail-uploads/zz', { method: 'PUT', body: 'x' }], ['/.well-known/oauth-protected-resource'], ['/.well-known/oauth-protected-resource/mcp'], ['/.well-known/oauth-authorization-server'], ['/.well-known/openid-configuration'], ['/.well-known/zz'], ['/register', { method: 'OPTIONS' }], ['/register'],
      ['/register', { method: 'POST', body: 'x' }], ['/register', { method: 'POST', body: '{"redirect_uris":["http://evil.test/cb"]}' }], ['/register', { method: 'POST', body: '{"redirect_uris":["https://ok.test/cb"],"token_endpoint_auth_method":"client_secret_basic"}' }], ['/authorize?client_id=zz'], ['/token', form({ grant_type: 'zz' })], ['/token', form({ grant_type: 'authorization_code', code: 'zz' })], ['/token', form({ grant_type: 'refresh_token', refresh_token: 'zz' })], ['/token'],
    ];
    const answers = await Promise.all(servers.map(async (server) => {
      const out = [];
      const ask = async (path, options) => {
        const r = await fetch(server.base + path, { redirect: 'manual', ...options });
        const headers = Object.fromEntries([...r.headers].filter(([k]) => !['date', 'connection', 'keep-alive', 'content-length', 'transfer-encoding', 'allow-'].includes(k)));
        const text = await r.text();
        out.push(tidy({ status: r.status, headers, text }, server));
        return { r, text };
      };
      for (const [path, options] of requests) await ask(path, options);
      // A whole OAuth sign-in. What is random is checked by using it, and hidden before comparing.
      const { text } = await ask('/register', { method: 'POST', headers: { 'content-type': 'application/json' }, body: '{"client_name":"<Claude>","redirect_uris":["https://ok.test/cb?x=1"]}' });
      const client = JSON.parse(text).client_id;
      const query = { client_id: client, redirect_uri: 'https://ok.test/cb?x=1', response_type: 'code', code_challenge: challenge, code_challenge_method: 'S256', state: 'a b&"c' };
      await ask('/authorize?' + new URLSearchParams(query));
      await ask('/authorize?' + new URLSearchParams({ ...query, redirect_uri: 'https://no.test' }));
      await ask('/authorize', form({ ...query, password: 'wrong' }));
      const { r } = await ask('/authorize', form({ ...query, password: TOKEN }));
      const code = new URL(r.headers.get('location')).searchParams.get('code');
      const grant = { grant_type: 'authorization_code', code, client_id: client, redirect_uri: query.redirect_uri, code_verifier: verifier };
      const tokens = JSON.parse((await ask('/token', form(grant))).text);
      await ask('/token', form(grant));
      await ask('/mcp', { method: 'POST', headers: { ...mcp, authorization: `Bearer ${tokens.access_token}` }, body: list });
      await ask('/session', { method: 'POST', headers: { authorization: `Bearer ${tokens.access_token}` } });
      const refresh = { grant_type: 'refresh_token', refresh_token: tokens.refresh_token };
      const next = JSON.parse((await ask('/token', form(refresh))).text);
      await ask('/token', form(refresh));
      for (let i = 0; i < 5; i++) await ask('/authorize', form({ ...query, password: 'wrong' }));
      const hide = [client, code, tokens.access_token, tokens.refresh_token, next.access_token, next.refresh_token];
      let all = JSON.stringify(out).replace(/"client_id_issued_at":\d+/g, '"client_id_issued_at":0');
      for (const secret of hide) all = all.replaceAll(secret, 'RANDOM');
      return { out: JSON.parse(all), tokens, client, state: readFileSync(join(server.home, 'oauth.json'), 'utf8'), access: next.access_token };
    }));
    answers[0].out.forEach((_, i) => report(`http: ${requests[i]?.[1]?.method ?? 'GET'} ${requests[i]?.[0] ?? `sign-in step ${i - requests.length + 1}`} ${String(requests[i]?.[1]?.body ?? '').slice(0, 80)}`, answers.map((a) => a.out[i])));
    await Promise.all(servers.map((s) => s.stop()));
    // Sign-ins made with one server must keep working on the other: each now gets the other's file.
    const swapped = await Promise.all(['node', 'rust'].map(async (kind, i) => {
      writeFileSync(join(temp, `other-${kind}.json`), answers[1 - i].state);
      const server = await start(kind, 'swapped', { D2L_OAUTH_STATE: join(temp, `other-${kind}.json`) });
      const r = await fetch(`${server.base}/mcp`, { method: 'POST', headers: { ...mcp, authorization: `Bearer ${answers[1 - i].access}` }, body: list });
      await server.stop();
      return { status: r.status };
    }));
    report("http: the other server's OAuth sign-in", [swapped[0], swapped[1]]);
    if (swapped[1].status !== 200) console.log('✗ swapped OAuth sign-in refused', swapped);
  },
  stdio: async () => {
    const answers = await Promise.all(['node', 'rust'].map(async (kind) => {
      const server = await start(kind, 'stdio', {}, []);
      let text = '';
      server.child.stdout.on('data', (c) => (text += c));
      server.child.stdin.write('{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"a","version":"1"}}}\n{"jsonrpc":"2.0","method":"notifications/initialized"}\nnot json\n{"jsonrpc":"2.0","id":2,"method":"tools/list"}\n{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_my_courses","arguments":{}}}\n');
      for (let i = 0; i < 300 && !/"id":3/.test(text); i++) await new Promise((r) => setTimeout(r, 100));
      const out = tidy(text.trim().split('\n').map((l) => JSON.parse(l)).sort((a, b) => a.id - b.id), server);
      await server.stop();
      return out;
    }));
    report('stdio: initialize, list, call', answers);
  },
};

const wanted = process.argv.slice(2);
const startedAt = Date.now();
try {
  await Promise.all(Object.entries(groups).filter(([name]) => !wanted.length || wanted.includes(name)).map(([, run]) => run()));
} finally {
  if (process.env.KEEP) console.log(temp);
  else rmSync(temp, { recursive: true, force: true, maxRetries: 3 });
}
console.log(`${results.same} the same (${results.errors} of all were expected errors), ${results.different} different, in ${Math.round((Date.now() - startedAt) / 1000)} s`);
process.exit(results.different ? 1 : 0);
