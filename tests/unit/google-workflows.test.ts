/** Exercise Google workflows through the MCP boundary without accessing an account. */
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js';
import { createServer } from '../../src/server.js';
import { mailboxUrl } from '../../src/mail-message.js';

const api = vi.hoisted(() => ({
  searchMail: vi.fn(), readThread: vi.fn(), mailAttachment: vi.fn(), composeEmail: vi.fn(),
  searchDrive: vi.fn(), listDriveFolder: vi.fn(), resolveDriveLink: vi.fn(), fetchDriveFile: vi.fn(),
  findContacts: vi.fn(), getDropboxAttachment: vi.fn(),
}));
vi.mock('../../src/mailbox.js', () => api);
vi.mock('../../src/gmail.js', () => api);
vi.mock('../../src/google.js', () => api);
vi.mock('../../src/client.js', () => ({ client: api }));
vi.mock('../../src/contacts.js', async (original) => ({ ...(await original<typeof import('../../src/contacts.js')>()), findContacts: api.findContacts }));

const threadId = '1234567890abcdef';
const messageId = '1234567890abcdee';
const to = 'teacher@school.ca';
const subject = 'Lab results';
const after = '2026-12-01T10:15:00Z';
const mail = { threadId, subject, snippet: 'Preview' };
const drive = { id: '1234567890ab', url: 'https://docs.google.com/document/d/1234567890ab/edit', title: 'Lab', kind: 'document' };
let client: Client;

beforeEach(async () => {
  vi.resetAllMocks();
  vi.stubEnv('D2L_EMAIL', 'on');
  client = new Client({ name: 'google-workflow-tests', version: '1' });
  const [a, b] = InMemoryTransport.createLinkedPair();
  await Promise.all([createServer().connect(a), client.connect(b)]);
});

afterEach(async () => {
  vi.unstubAllEnvs();
  await client.close();
});

async function call(name: string, args: Record<string, unknown>) {
  const result = await client.callTool({ name, arguments: args });
  expect(result.isError, JSON.stringify(result.content)).toBeFalsy();
  expect(result.structuredContent).toEqual(JSON.parse((result.content as { text: string }[])[0].text));
  return result.structuredContent;
}

describe('independent verification', () => {
  it('only searches Sent, with all recipients, timestamp and exact subject', async () => {
    api.searchMail.mockResolvedValue([mail, { ...mail, subject: subject + ' from last term' }]);
    expect(await call('verify_sent_email', { to: [to, 'second@school.ca'], subject, after })).toMatchObject({
      verified: true, status: 'sent', matches: [mail],
    });
    expect(api.searchMail).toHaveBeenCalledWith('in:sent to:' + to + ' to:second@school.ca subject:"Lab results" after:' + Date.parse(after) / 1000);
    expect(api.readThread).not.toHaveBeenCalled();
    expect(api.composeEmail).not.toHaveBeenCalled();
  });

  it('does not infer a send from a similar subject or two matching conversations', async () => {
    api.searchMail.mockResolvedValueOnce([{ ...mail, subject: 'Re: Lab results' }]).mockResolvedValueOnce([mail, { ...mail, threadId: messageId }]);
    expect(await call('verify_sent_email', { to, subject })).toMatchObject({ status: 'unverified', verified: false });
    expect(await call('verify_sent_email', { to, subject })).toMatchObject({ status: 'ambiguous', verified: false });
    expect(api.composeEmail).not.toHaveBeenCalled();
  });

  it('can narrow a grouped conversation by an Internet Message-ID', async () => {
    api.searchMail.mockResolvedValue([{ ...mail, grouped: true }]);
    expect(await call('verify_sent_email', { to, subject })).toMatchObject({ status: 'ambiguous' });
    expect(await call('verify_sent_email', { to, subject, rfc822MessageId: 'unique@school.ca' })).toMatchObject({ verified: true });
    expect(api.searchMail).toHaveBeenLastCalledWith(expect.stringContaining('rfc822msgid:unique@school.ca'));
  });

  it('checks a send receipt without composing a second time', async () => {
    api.composeEmail.mockResolvedValue({ confirmed: true, found: false, url: 'https://mail.google.com/mail/#sent' });
    const receipt = await call('send_email', { to, subject, body: 'Hello' });
    expect(receipt).toMatchObject({ status: 'unverified', verify: { tool: 'verify_sent_email', arguments: { to: [to], subject } } });
    api.searchMail.mockResolvedValue([mail]);
    const check = receipt?.verify as { tool: string; arguments: Record<string, unknown> };
    expect(await call(check.tool, check.arguments)).toMatchObject({ verified: true });
    expect(api.composeEmail).toHaveBeenCalledTimes(1);
  });

  it('checks Drafts separately', async () => {
    api.searchMail.mockResolvedValue([mail]);
    expect(await call('get_email_status', { to, subject, folder: 'drafts' })).toMatchObject({ status: 'drafted' });
    expect(api.searchMail).toHaveBeenCalledWith(expect.stringMatching(/^in:drafts /));
  });
});

describe('Gmail navigation and attachments', () => {
  it('locks routes to Gmail and rejects arbitrary thread paths', () => {
    expect(new URL(mailboxUrl({ query: 'https://example.org/#inbox' })).origin).toBe('https://mail.google.com');
    expect(() => mailboxUrl({ threadId: '../other' })).toThrow();
  });

  it('lists, opens and replies to a selected thread in draft mode by default', async () => {
    api.searchMail.mockResolvedValue([mail]);
    api.readThread.mockResolvedValue({ threadId, subject, messages: [{ messageId, from: to, body: 'Details' }] });
    api.composeEmail.mockResolvedValue({ confirmed: true, found: true, url: 'https://mail.google.com/mail/#drafts' });
    expect(await call('search_emails', { query: 'from:' + to })).toMatchObject({ items: [mail] });
    expect(await call('list_drafts', {})).toMatchObject({ total: 1 });
    expect(api.searchMail).toHaveBeenLastCalledWith('in:drafts');
    expect(await call('get_email_thread', { threadId })).toMatchObject({ messages: [{ messageId }] });
    expect(await call('read_email', { threadId, messageId })).toMatchObject({ message: { body: 'Details' } });
    expect(await call('reply_email', { to, subject, threadId, messageId, body: 'Thanks!' })).toMatchObject({ status: 'drafted' });
    expect(api.composeEmail).toHaveBeenCalledWith(expect.objectContaining({ to: [to] }), [], 'draft', { threadId, messageId });
  });

  it('passes D2L, Gmail and Drive attachments through the same read references', async () => {
    const file = { data: Buffer.from('%PDF-x'), contentType: 'application/pdf', filename: 'lab.pdf' };
    api.fetchDriveFile.mockResolvedValue(file);
    api.mailAttachment.mockResolvedValue(file);
    api.getDropboxAttachment.mockResolvedValue(file);
    api.composeEmail.mockResolvedValue({ found: true });
    await call('draft_email', { to, subject, body: 'Hello', attachments: [
      { read: { source: 'google_drive', url: drive.url } },
      { read: { source: 'gmail_attachment', threadId, messageId, part: '0.1' } },
      { read: { source: 'assignment_attachment', orgUnitId: 1, assignmentId: 2, fileId: 3 } },
    ] });
    expect(api.getDropboxAttachment).toHaveBeenCalledWith(1, 2, 3);
    expect(api.fetchDriveFile).toHaveBeenCalledWith(drive.url, 'pictures');
    expect(api.mailAttachment).toHaveBeenCalledWith(threadId, messageId, '0.1');
    expect(api.composeEmail.mock.calls[0][1]).toHaveLength(3);
  });

  it('returns structured recipient candidates before writing', async () => {
    const candidates = [{ name: 'J Doe', emails: [to] }, { name: 'A Doe', emails: ['a@school.ca'] }];
    api.findContacts.mockResolvedValue([candidates]);
    const result = await client.callTool({ name: 'send_email', arguments: { to: 'Doe', subject, body: 'Hello' } });
    expect(result.structuredContent).toMatchObject({ code: 'RECIPIENT_AMBIGUOUS', candidates });
    expect(api.composeEmail).not.toHaveBeenCalled();
  });
});

describe('Drive workflows', () => {
  it('allows Drive-only search without looking up enrollments', async () => {
    api.searchDrive.mockResolvedValue([drive]);
    expect(await call('search_everything', { query: 'Lab', sources: ['google_drive'] })).toMatchObject({
      matches: [{ source: 'google_drive', read: { source: 'google_drive', url: drive.url } }],
    });
  });

  it('filters within a folder by type and modification time and supports depth', async () => {
    api.listDriveFolder.mockResolvedValue({ title: 'School', url: 'folder', entries: [drive] });
    api.searchDrive.mockResolvedValue([{ ...drive, modified: '2026-12-03' }, { ...drive, id: 'elsewhere', modified: '2026-12-03' }]);
    expect(await call('search_drive', { query: 'Lab', folder: 'folder', kind: 'document', modifiedAfter: after })).toMatchObject({ total: 1 });
    expect(await call('list_drive_folder', { url: 'folder', depth: 3 })).toMatchObject({ total: 1 });
    expect(api.listDriveFolder).toHaveBeenLastCalledWith('folder', 3);
  });

  it('returns export choices and pages the extracted file text', async () => {
    api.resolveDriveLink.mockResolvedValue({ kind: drive.kind, id: drive.id });
    api.fetchDriveFile.mockResolvedValue({ filename: 'lab.txt', contentType: 'text/plain', data: Buffer.from('lesson') });
    expect(await call('get_drive_context', { url: drive.url, maxChars: 3 })).toMatchObject({
      text: 'les', nextOffset: 3, formats: ['docx', 'pdf'],
    });
  });
});
