import { describe, it, expect, vi, beforeEach } from 'vitest';
import { mkdtempSync, writeFileSync } from 'fs';
import { tmpdir } from 'os';
import { join } from 'path';

vi.mock('../../src/google.js', () => ({ fetchDriveFile: vi.fn() }));
vi.mock('../../src/gmail.js', () => ({ composeEmail: vi.fn() }));
vi.mock('../../src/contacts.js', async (original) => ({ ...(await original<typeof import('../../src/contacts.js')>()), findContacts: vi.fn() }));

import { findContacts } from '../../src/contacts.js';
import { fetchDriveFile } from '../../src/google.js';
import { composeEmail } from '../../src/gmail.js';
import { bodyHtml, composeUrl, isGmailPage, mailMessage, parseAddresses, searchUrl } from '../../src/mail-message.js';
import { emailTools } from '../../src/tools/gmail.js';

const base = { to: 'teacher@school.ca', subject: 'Lab 2', body: 'Hello,\nmy lab is attached.' };

describe('parseAddresses', () => {
  it('splits lists, takes the address out of "Name <a@b>", drops repeats', () => {
    expect(parseAddresses('a@x.ca, Ms Smith <b@y.ca>; A@x.ca', 'to')).toEqual(['a@x.ca', 'b@y.ca']);
    expect(parseAddresses(['a@x.ca', 'c@z.org'], 'cc')).toEqual(['a@x.ca', 'c@z.org']);
    expect(parseAddresses(undefined, 'bcc')).toEqual([]);
  });

  it('refuses what is not an address', () => {
    expect(() => parseAddresses('teacher', 'to')).toThrow('"teacher" in to is not an email address.');
    expect(() => parseAddresses('a@b', 'to')).toThrow(/not an email address/);
    expect(() => parseAddresses('a b@c.com', 'to')).toThrow(/not an email address/);
  });
});

describe('mailMessage', () => {
  it('tidies the message', () => {
    expect(mailMessage({ ...base, subject: ' Lab\n2 ', body: 'a\r\nb' })).toEqual({
      to: ['teacher@school.ca'],
      cc: [],
      bcc: [],
      subject: 'Lab 2',
      body: 'a\nb',
    });
  });

  it('needs a recipient, a subject and a body', () => {
    expect(() => mailMessage({ ...base, to: '' })).toThrow(/at least one address/);
    expect(() => mailMessage({ ...base, subject: '  ' })).toThrow(/subject/);
    expect(() => mailMessage({ ...base, body: ' \n ' })).toThrow(/body is empty/);
    const many = Array.from({ length: 51 }, (_, i) => `p${i}@x.ca`);
    expect(() => mailMessage({ ...base, to: many })).toThrow(/Too many recipients/);
  });
});

describe('Gmail addresses', () => {
  const message = mailMessage({ ...base, cc: 'c@x.ca' });

  it('opens compose on mail.google.com with the fields filled in', () => {
    const url = new URL(composeUrl(message, 'me@school.ca'));
    expect(url.origin).toBe('https://mail.google.com');
    expect(Object.fromEntries(url.searchParams)).toEqual({
      authuser: 'me@school.ca',
      view: 'cm',
      fs: '1',
      to: 'teacher@school.ca',
      cc: 'c@x.ca',
      su: 'Lab 2',
    });
  });

  it('searches Sent or Drafts for it', () => {
    const url = searchUrl({ ...message, subject: 'Say "hi"' }, 'sent');
    expect(decodeURIComponent(new URL(url).hash)).toBe('#search/in:sent to:teacher@school.ca newer_than:1d subject:"Say hi"');
  });

  it('escapes the body and keeps line breaks', () => {
    expect(bodyHtml('a < b & "c"\nnext')).toBe('a &lt; b &amp; &quot;c&quot;<br>next');
  });

  it('tells Gmail from other pages', () => {
    expect(isGmailPage('https://mail.google.com/mail/u/0/#inbox')).toBe(true);
    expect(isGmailPage('https://accounts.google.com/signin')).toBe(false);
    expect(isGmailPage('https://www.google.com/a/school.ca/ServiceNotAllowed')).toBe(false);
    expect(isGmailPage('not a url')).toBe(false);
  });
});

describe('draft_email and send_email', () => {
  beforeEach(() => {
    vi.mocked(composeEmail).mockReset();
    vi.mocked(findContacts).mockReset();
  });

  it('attaches Drive PDFs remotely without passing bytes through MCP', async () => {
    const data = Buffer.from('%PDF-1.7');
    vi.mocked(fetchDriveFile).mockResolvedValueOnce({ filename: 'lab.pdf', contentType: 'application/pdf', data });
    vi.mocked(composeEmail).mockResolvedValueOnce({ action: 'draft', confirmed: true, found: true, url: '' });
    await emailTools(false).draft_email.handler({ ...base, attachments: [{ driveUrl: 'abcdefghijk' }] });
    expect(fetchDriveFile).toHaveBeenCalledWith('abcdefghijk', 'pictures');
    expect(vi.mocked(composeEmail).mock.calls[0][1]).toEqual([{ filename: 'lab.pdf', data }]);
  });

  it('stops before composing when Drive returns a folder or invalid PDF', async () => {
    vi.mocked(fetchDriveFile).mockResolvedValueOnce('folder').mockResolvedValueOnce({
      filename: 'lab.pdf', contentType: 'application/octet-stream', data: Buffer.from('error'),
    });
    const args = { ...base, attachments: [{ driveUrl: 'abcdefghijk' }] };
    await expect(emailTools(false).send_email.handler(args)).rejects.toThrow(/downloadable attachment/);
    await expect(emailTools(false).send_email.handler(args)).rejects.toThrow(/PDF/);
    expect(composeEmail).not.toHaveBeenCalled();
  });

  it('drafts with attachments read from disk', async () => {
    vi.mocked(composeEmail).mockResolvedValue({ action: 'draft', confirmed: true, found: true, url: 'https://mail.google.com/mail/#drafts' });
    const dir = mkdtempSync(join(tmpdir(), 'gmail-test-'));
    writeFileSync(join(dir, 'lab.pdf'), 'pdf bytes');
    const out = JSON.parse(
      (await emailTools(true).draft_email.handler({ ...base, attachments: [{ path: join(dir, 'lab.pdf') }] })) as string
    );
    expect(out).toMatchObject({ result: 'drafted', to: ['teacher@school.ca'], subject: 'Lab 2', inDrafts: true });
    expect(out.attachments[0]).toMatch(/^lab\.pdf/);
    const [message, files, action] = vi.mocked(composeEmail).mock.calls[0];
    expect(message.body).toBe(base.body);
    expect(files[0].filename).toBe('lab.pdf');
    expect(files[0].data.toString()).toBe('pdf bytes');
    expect(action).toBe('draft');
  });

  it('reports converted Drive links separately from file attachments', async () => {
    vi.mocked(composeEmail).mockResolvedValueOnce({ action: 'draft', confirmed: true, found: true, url: '', driveLinks: ['lab.pdf'] });
    const out = JSON.parse(await emailTools(false).draft_email.handler({
      ...base, attachments: [{ filename: 'lab.pdf', contentBase64: 'YWJj' }],
    }) as string);
    expect(out.convertedToDriveLinks).toEqual(['lab.pdf']);
    expect(out.attachments).toBeUndefined();
  });

  it('sends, and warns when the message is not in Sent yet', async () => {
    vi.mocked(composeEmail).mockResolvedValue({ action: 'send', confirmed: true, found: false, url: 'https://mail.google.com/mail/#sent' });
    const out = JSON.parse((await emailTools(true).send_email.handler(base)) as string);
    expect(out).toMatchObject({ result: 'sent', inSent: false });
    expect(out.note).toMatch(/check Sent before sending it again/);
    expect(vi.mocked(composeEmail).mock.calls[0][2]).toBe('send');
  });

  it('refuses local paths when they are off, and bad addresses, before opening Gmail', async () => {
    await expect(emailTools(false).send_email.handler({ ...base, attachments: [{ path: '/etc/hosts' }] })).rejects.toThrow(/Local file paths are off/);
    await expect(emailTools(true).send_email.handler({ ...base, to: 'a@b' })).rejects.toThrow(/not an email address/);
    expect(composeEmail).not.toHaveBeenCalled();
    expect(findContacts).not.toHaveBeenCalled();
  });

  it('fills in recipients given by name, in one lookup', async () => {
    vi.mocked(composeEmail).mockResolvedValue({ action: 'draft', confirmed: true, found: true, url: '' });
    vi.mocked(findContacts).mockResolvedValue([
      [
        { name: 'Kristy Miller', emails: ['kmiller@school.ca'] },
        { name: 'Kristy Millerson', emails: ['km2@school.ca'] },
      ],
      [{ name: 'Amy Lee', emails: ['alee@school.ca', 'alee@cloud.school.ca'] }],
    ]);
    const out = JSON.parse(
      (await emailTools(true).draft_email.handler({ ...base, to: 'Kristy Miller, teacher@school.ca', cc: ['Amy'], bcc: 'kristy miller' })) as string
    );
    expect(vi.mocked(findContacts).mock.calls[0][0]).toEqual(['Kristy Miller', 'Amy']);
    const [message] = vi.mocked(composeEmail).mock.calls[0];
    expect(message.to).toEqual(['kmiller@school.ca', 'teacher@school.ca']);
    expect(message.cc).toEqual(['alee@school.ca']);
    expect(message.bcc).toEqual(['kmiller@school.ca']);
    expect(out.filledFromContacts).toEqual({ 'Kristy Miller': 'Kristy Miller <kmiller@school.ca>', Amy: 'Amy Lee <alee@school.ca>' });
  });

  it('stops on a name that matches nobody or several people', async () => {
    vi.mocked(findContacts).mockResolvedValueOnce([[]]);
    await expect(emailTools(true).send_email.handler({ ...base, to: 'Zed' })).rejects.toThrow('No contact matches "Zed"');
    vi.mocked(findContacts).mockResolvedValueOnce([[{ name: 'Kristy Miller', emails: ['k@s.ca'] }, { name: 'Amy Miller', emails: ['a@s.ca'] }]]);
    await expect(emailTools(true).send_email.handler({ ...base, to: 'Miller' })).rejects.toThrow(
      '"Miller" matches more than one contact: Kristy Miller <k@s.ca>, Amy Miller <a@s.ca>.'
    );
    expect(composeEmail).not.toHaveBeenCalled();
  });

  it('find_contacts lists matches', async () => {
    vi.mocked(findContacts).mockResolvedValue([[{ name: 'Amy Lee', emails: ['alee@school.ca'] }]]);
    const out = JSON.parse((await emailTools(true).find_contacts.handler({ query: ' Amy ', limit: 3 })) as string);
    expect(vi.mocked(findContacts).mock.calls[0]).toEqual([['Amy'], 3]);
    expect(out.contacts).toEqual([{ name: 'Amy Lee', emails: ['alee@school.ca'] }]);
  });

  it('takes base64 attachments', async () => {
    vi.mocked(composeEmail).mockResolvedValue({ action: 'draft', confirmed: true, found: true, url: '' });
    await emailTools(false).draft_email.handler({ ...base, attachments: [{ filename: 'a.txt', contentBase64: Buffer.from('hi').toString('base64') }] });
    expect(vi.mocked(composeEmail).mock.calls[0][1]).toEqual([{ filename: 'a.txt', data: Buffer.from('hi') }]);
  });
});
