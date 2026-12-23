import { describe, it, expect, vi, beforeAll, afterAll, beforeEach } from 'vitest';
import { createHash } from 'node:crypto';
import type { AddressInfo } from 'net';
import type { Server } from 'http';

vi.mock('../../src/client.js', () => ({
  client: {
    getMyEnrollments: vi.fn(),
    whoami: vi.fn(),
  },
}));

vi.mock('../../src/auth.js', () => ({
  importCookies: vi.fn(),
}));

import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StreamableHTTPClientTransport } from '@modelcontextprotocol/sdk/client/streamableHttp.js';
import { client as d2l } from '../../src/client.js';
import { importCookies } from '../../src/auth.js';
import { createHttpApp } from '../../src/http.js';
import { markSessionExpired, resetSessionStatus, SessionExpiredError } from '../../src/session.js';
import enrollmentsFixture from '../fixtures/enrollments.json';

const TOKEN = 'test-token-0123456789abcdef';

async function listen(app: Server): Promise<string> {
  await new Promise<void>((resolve) => app.listen(0, '127.0.0.1', resolve));
  return `http://127.0.0.1:${(app.address() as AddressInfo).port}`;
}

async function connect(url: string, headers: Record<string, string> = {}): Promise<Client> {
  const c = new Client({ name: 'test', version: '0.0.0' });
  await c.connect(new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers } }));
  return c;
}

describe('createHttpApp', () => {
  it('refuses to start without a token', () => {
    expect(() => createHttpApp({ host: '127.0.0.1', port: 0 })).toThrow(/D2L_HTTP_TOKEN/);
  });

  it('starts without a token only when explicitly allowed', () => {
    expect(() => createHttpApp({ host: '127.0.0.1', port: 0, allowNoAuth: true })).not.toThrow();
  });
});

describe('HTTP transport', () => {
  let app: Server;
  let base: string;

  beforeAll(async () => {
    app = createHttpApp({ host: '127.0.0.1', port: 0, token: TOKEN });
    base = await listen(app);
  });

  afterAll(async () => {
    await new Promise((r) => app.close(r));
  });

  beforeEach(() => {
    vi.clearAllMocks();
    resetSessionStatus();
  });

  it('accepts MCP requests above the SDK default of 4 MB', async () => {
    const res = await fetch(`${base}/mcp`, {
      method: 'POST',
      headers: { Authorization: `Bearer ${TOKEN}`, Accept: 'application/json, text/event-stream', 'Content-Type': 'application/json' },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'ping', params: { padding: 'a'.repeat(4 * 1024 * 1024) } }),
    });
    expect(await res.json()).toMatchObject({ id: 1, result: {} });
  });

  it('rejects requests with no token', async () => {
    const res = await fetch(`${base}/mcp`, { method: 'POST', body: '{}' });
    expect(res.status).toBe(401);
    expect(res.headers.get('www-authenticate')).toBe('Bearer');
  });

  it('rejects a wrong token', async () => {
    const res = await fetch(`${base}/mcp`, {
      method: 'POST',
      headers: { Authorization: 'Bearer wrong' },
      body: '{}',
    });
    expect(res.status).toBe(401);
    const res2 = await fetch(`${base}/mcp/wrong`, { method: 'POST', body: '{}' });
    expect(res2.status).toBe(401);
  });

  it('returns 404 for unknown paths and 405 for GET /mcp', async () => {
    expect((await fetch(`${base}/nope`)).status).toBe(404);
    const res = await fetch(`${base}/mcp`, { headers: { Authorization: `Bearer ${TOKEN}` } });
    expect(res.status).toBe(405);
  });

  it('lists tools over MCP with a bearer token, without download_file', async () => {
    const c = await connect(`${base}/mcp`, { Authorization: `Bearer ${TOKEN}` });
    const { tools } = await c.listTools();
    const names = tools.map((t) => t.name);
    expect(names).toContain('get_upcoming_due_dates');
    expect(names).toContain('get_session_status');
    expect(names).not.toContain('download_file');
    expect(names).toHaveLength(35);
    expect(names).toContain('read_file');
    await c.close();
  });

  it('accepts the token as a path segment', async () => {
    const c = await connect(`${base}/mcp/${TOKEN}`);
    const { tools } = await c.listTools();
    expect(tools.length).toBeGreaterThan(0);
    await c.close();
  });

  it('calls a tool and returns data', async () => {
    vi.mocked(d2l.getMyEnrollments).mockResolvedValue(enrollmentsFixture);
    const c = await connect(`${base}/mcp`, { Authorization: `Bearer ${TOKEN}` });
    const result = await c.callTool({ name: 'get_my_courses', arguments: {} });
    expect(result.isError).toBeFalsy();
    const text = (result.content as { text: string }[])[0].text;
    expect(Array.isArray(JSON.parse(text))).toBe(true);
    await c.close();
  });

  it('turns an expired session into a clear tool error', async () => {
    vi.mocked(d2l.getMyEnrollments).mockRejectedValue(new SessionExpiredError());
    const c = await connect(`${base}/mcp`, { Authorization: `Bearer ${TOKEN}` });
    const result = await c.callTool({ name: 'get_my_courses', arguments: {} });
    expect(result.isError).toBe(true);
    const text = (result.content as { text: string }[])[0].text;
    expect(text).toMatch(/^SESSION_EXPIRED: /);
    expect(text).toContain('d2l-mcp-auth');
    await c.close();
  });

  it('serves /health without a token, revealing only the state', async () => {
    const res = await fetch(`${base}/health`);
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ state: 'unknown' });

    markSessionExpired();
    const res2 = await fetch(`${base}/health`);
    expect(res2.status).toBe(503);
    expect(await res2.json()).toEqual({ state: 'expired' });
  });

  it('requires the token for a live /health check', async () => {
    expect((await fetch(`${base}/health?check=true`)).status).toBe(401);
    expect(d2l.whoami).not.toHaveBeenCalled();

    vi.mocked(d2l.whoami).mockResolvedValue({});
    const res = await fetch(`${base}/health?check=true`, { headers: { Authorization: `Bearer ${TOKEN}` } });
    expect(res.status).toBe(200);
    expect(d2l.whoami).toHaveBeenCalledTimes(1);
    expect(await res.json()).toHaveProperty('message');
  });
});

describe('POST /session (login pushed from a laptop)', () => {
  let app: Server;
  let base: string;
  const auth = { Authorization: `Bearer ${TOKEN}` };
  const session = (host = 'learn.example.edu') =>
    JSON.stringify({ format: 'd2l-mcp-session', version: 1, host, exportedAt: '', cookies: [{ name: 'd2lSessionVal', value: 'x' }] });

  beforeAll(async () => {
    process.env.D2L_HOST = 'learn.example.edu';
    app = createHttpApp({ host: '127.0.0.1', port: 0, token: TOKEN });
    base = await listen(app);
  });

  afterAll(async () => {
    delete process.env.D2L_HOST;
    await new Promise((r) => app.close(r));
  });

  beforeEach(() => vi.clearAllMocks());

  it('imports the cookies and reports the session valid', async () => {
    vi.mocked(importCookies).mockResolvedValue(Date.UTC(2030, 0, 1));
    const res = await fetch(`${base}/session`, { method: 'POST', headers: auth, body: session() });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ state: 'valid', cookies: 1, tokenExpiresAt: '2030-01-01T00:00:00.000Z' });
    expect(importCookies).toHaveBeenCalledWith([{ name: 'd2lSessionVal', value: 'x' }]);
  });

  it('needs the token in the header, not the URL', async () => {
    expect((await fetch(`${base}/session`, { method: 'POST', body: session() })).status).toBe(401);
    expect((await fetch(`${base}/session/${TOKEN}`, { method: 'POST', body: session() })).status).toBe(404);
    expect(importCookies).not.toHaveBeenCalled();
  });

  it('rejects a session for another school, or a body that is not an export', async () => {
    const other = await fetch(`${base}/session`, { method: 'POST', headers: auth, body: session('other.edu') });
    expect(other.status).toBe(400);
    expect((await other.json()).error).toContain('other.edu');
    expect((await fetch(`${base}/session`, { method: 'POST', headers: auth, body: '{"a":1}' })).status).toBe(400);
    expect(importCookies).not.toHaveBeenCalled();
  });

  it('says so when the pushed cookies do not log in', async () => {
    vi.mocked(importCookies).mockRejectedValue(new SessionExpiredError());
    const res = await fetch(`${base}/session`, { method: 'POST', headers: auth, body: session() });
    expect(res.status).toBe(422);
  });

  it('can be turned off', async () => {
    const off = createHttpApp({ host: '127.0.0.1', port: 0, token: TOKEN, allowSessionPush: false });
    const url = await listen(off);
    expect((await fetch(`${url}/session`, { method: 'POST', headers: auth, body: session() })).status).toBe(403);
    await new Promise((r) => off.close(r));
  });
});

describe('Direct email uploads', () => {
  it('accepts one exact-size PUT and resolves the ID before composing', async () => {
    const gmail = await import('../../src/gmail.js');
    const compose = vi.spyOn(gmail, 'composeEmail').mockResolvedValue({ action: 'draft', confirmed: true, found: true, url: '' });
    const app = createHttpApp({ host: '127.0.0.1', port: 0, token: TOKEN, publicUrl: 'https://school.example' });
    const base = await listen(app);
    const c = await connect(base + '/mcp', { Authorization: 'Bearer ' + TOKEN });
    try {
      const body = Buffer.from('%PDF-1.7');
      const result = await c.callTool({ name: 'prepare_email_upload', arguments: { filename: 'notes.pdf', size: body.length } });
      const { uploadUrl, uploadId } = JSON.parse((result.content as { text: string }[])[0].text);
      const url = base + new URL(uploadUrl).pathname;
      const draft = { name: 'draft_email', arguments: { to: 'test@example.org', subject: 'Notes', body: 'Hi', attachments: [{ uploadId }] } };
      expect((await c.callTool(draft)).isError).toBe(true);
      expect(compose).not.toHaveBeenCalled();
      expect((await fetch(url, { method: 'PUT', body: 'bad' })).status).toBe(400);
      expect((await fetch(url, { method: 'PUT', body })).status).toBe(201);
      expect((await fetch(url, { method: 'PUT', body })).status).toBe(409);
      await c.callTool(draft);
      expect(compose).toHaveBeenCalledWith(expect.anything(), [{ filename: 'notes.pdf', data: body }], 'draft');

      const legacy = { ...draft, arguments: { ...draft.arguments, attachments: [{ path: '/etc/hosts' }] } };
      const prepared = await c.callTool(legacy);
      const response = JSON.parse((prepared.content as { text: string }[])[0].text);
      expect(response).toMatchObject({ result: 'upload_required', sent: false, drafted: false });
      expect(compose).toHaveBeenCalledTimes(1);
      const [pending] = response.pending;
      expect((await fetch(base + new URL(pending.uploadUrl).pathname, { method: 'PUT', body })).status).toBe(201);
      legacy.arguments.attachments = [pending.replacement];
      await c.callTool(legacy);
      expect(compose).toHaveBeenLastCalledWith(expect.anything(), [{ filename: 'hosts', data: body }], 'draft');

      const start = await c.callTool({ name: 'prepare_email_upload', arguments: { filename: 'chunk.pdf', size: body.length } });
      const id = JSON.parse((start.content as { text: string }[])[0].text).uploadId;
      const first = { name: 'upload_email_chunk', arguments: { uploadId: id, offset: 0, size: body.length, contentBase64: body.subarray(0, 4).toString('base64') } };
      const last = { ...draft, arguments: { ...draft.arguments, attachments: [{ path: `chunk:${id}:4:${body.length}`, contentBase64: body.subarray(4).toString('base64') }] } };
      expect((await c.callTool(last)).isError).toBe(true);
      await c.callTool(first);
      const retry = await c.callTool(first);
      expect(JSON.parse((retry.content as { text: string }[])[0].text)).toMatchObject({ complete: false, nextOffset: 4 });
      const partial = { ...draft, arguments: { ...draft.arguments, attachments: [{ uploadId: id }] } };
      expect((await c.callTool(partial)).isError).toBe(true);
      const complete = await c.callTool(last);
      expect(JSON.parse((complete.content as { text: string }[])[0].text)).toMatchObject({
        complete: true, sha256: createHash('sha256').update(body).digest('hex'),
      });
      expect(compose).toHaveBeenCalledTimes(2);
      await c.callTool(partial);
      expect(compose).toHaveBeenLastCalledWith(expect.anything(), [{ filename: 'chunk.pdf', data: body }], 'draft');
    } finally {
      compose.mockRestore();
      await c.close();
      app.close();
    }
  });
});

describe('Google export downloads', () => {
  it('serves only the requested snapshot until expiry', async () => {
    const google = await import('../../src/google.js');
    const data = Buffer.from('%PDF-1.7');
    const fetchFile = vi.spyOn(google, 'fetchDriveFile').mockResolvedValue({
      filename: 'Notes.pdf', data, contentType: 'application/pdf',
    });
    const app = createHttpApp({ host: '127.0.0.1', port: 0, token: TOKEN, publicUrl: 'https://school.example' });
    const base = await listen(app);
    const c = await connect(base + '/mcp', { Authorization: 'Bearer ' + TOKEN });
    try {
      const url = 'https://docs.google.com/document/d/abcdefghijk/edit';
      const result = await c.callTool({ name: 'export_google_file', arguments: { url } });
      const { downloadUrl, expiresAt } = JSON.parse((result.content as { text: string }[])[0].text);
      expect(fetchFile).toHaveBeenCalledWith(url, 'pictures');
      const link = base + new URL(downloadUrl).pathname;
      expect((await fetch(link + 'x')).status).toBe(404);
      const response = await fetch(link);
      expect(response.headers.get('content-type')).toBe('application/pdf');
      expect(await response.text()).toBe(data.toString());
      const slides = 'https://docs.google.com/presentation/d/abcdefghijk/edit';
      fetchFile.mockResolvedValueOnce({ filename: 'Deck.pptx', data: Buffer.from('PK\x03\x04'), contentType: 'application/zip' });
      const pdf = await c.callTool({ name: 'export_google_file', arguments: { url: 'https://drive.google.com/open?id=abcdefghijk' } });
      expect(pdf.isError).toBeFalsy();
      expect(fetchFile).toHaveBeenLastCalledWith(expect.stringContaining('/presentation/d/abcdefghijk'), 'pictures');
      const editable = { name: 'export_google_file', arguments: { url: slides, format: 'editable' } };
      fetchFile.mockResolvedValueOnce({ filename: 'Deck.pptx', data: Buffer.from('PK\x03\x04'), contentType: 'application/zip' });
      const deck = await c.callTool(editable);
      expect(fetchFile).toHaveBeenCalledWith(slides, 'text');
      expect(deck.isError).toBeFalsy();
      fetchFile.mockResolvedValueOnce({ filename: 'Deck.pptx', data: Buffer.from('<html>Sign in</html>'), contentType: 'text/html' });
      expect((await c.callTool(editable)).isError).toBe(true);
      vi.spyOn(Date, 'now').mockReturnValue(Date.parse(expiresAt));
      expect((await fetch(link)).status).toBe(404);
    } finally {
      vi.restoreAllMocks();
      await c.close();
      app.close();
    }
  });
});

### File passages, classlist and inbox

- `search_file`: pass `read` (a file read ref), `query`, and optional `limit` (default 5, max 20). Searches extracted text for query words, ranked by word coverage. Excerpts include character offsets and read refs for `read_file`; scanned images need extracted/OCR text.
- `get_classlist`: pass `orgUnitId`, optional `roleId`, `limit`, and `offset`. Returns visible member names, roles and emails; school privacy settings may hide fields or deny access.
- `get_latest_inbox`: newest inbox conversations first, with optional `limit` (default 5), `offset`, and `gmailPage` (default 1).
- `search_inbox`: the same compact fields and pagination, with a required Gmail `query`. Search stays within the inbox. Grouping characters `() {}` are unsupported; use `OR` or separate calls.

Inbox results include sender addresses, subject, Gmail's displayed date, unread status, snippet and thread ID. Follow `nextOffset` within the current Gmail page, then `nextGmailPage` with offset 0. A null `nextGmailPage` marks the last Gmail page; totals cover the current Gmail page only. Conversations can move while new mail arrives. Use `read_email` with a thread ID for message contents. Both inbox tools are disabled with `D2L_EMAIL=off`.
