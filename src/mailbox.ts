/** Read Gmail's search list without opening conversations. Only explicit reads open a thread. */
import type { BrowserPage } from './browser.js';
import { emailEnabled, fileTooLargeError, googleEmail, maxFileBytes } from './config.js';
import { onSignInPage, SIGNED_OUT, withGoogle } from './google.js';
import { isGmailPage, mailboxUrl } from './mail-message.js';
import { gmailAttachmentRef } from './tools/refs.js';

export interface MailRow {
  threadId: string;
  subject: string;
  participants: string[];
  snippet: string;
  date: string;
  unread: boolean;
  grouped: boolean;
}

async function mailbox<T>(route: Parameters<typeof mailboxUrl>[0], read: (page: BrowserPage) => Promise<T>): Promise<T> {
  if (!emailEnabled()) throw new Error('Email is disabled.');
  return withGoogle<T>(async (context) => {
    await context.useNormalUserAgent();
    const page = await context.newPage();
    await page.goto(mailboxUrl(route, googleEmail()));
    if (onSignInPage(await page.url())) return SIGNED_OUT;
    if (!isGmailPage(await page.url())) throw new Error('Gmail did not open.');
    return read(page);
  });
}

export interface MailSearchPage {
  rows: MailRow[];
  hasMore: boolean;
}

export async function searchMail(query: string): Promise<MailRow[]> {
  return (await searchMailPage(query)).rows;
}

/** Gmail's initial /p2 URL can show page-one rows. Navigate with its real Next button. */
export async function searchMailPage(query: string, gmailPage = 1): Promise<MailSearchPage> {
  if (!Number.isInteger(gmailPage) || gmailPage < 1) throw new Error('Invalid Gmail page.');
  return mailbox({ query }, async (page) => {
    let previous = '';
    for (let current = 1; current <= gmailPage; current++) {
      let result: MailSearchPage | null = null;
      for (let i = 0; i < 30; i++) {
        await page.wait(500);
        result = await page.evaluate<MailSearchPage | null>(`
          const visible = el => el.getClientRects().length > 0;
          if (arguments[1] > 1 && !location.hash.endsWith('/p' + arguments[1])) return null;
          if (![...document.querySelectorAll('input')].some(el => visible(el) && el.value.trim() === arguments[0])) return null;
          const main = [...document.querySelectorAll('[role=main]')].find(visible);
          if (!main || main.querySelector('[aria-busy=true]')) return null;
          const rows = [...main.querySelectorAll('tr.zA')].filter(visible);
          if (!rows.length && ![...main.querySelectorAll('td.TC, .v1')].some(visible)) return null;
          const next = [...document.querySelectorAll('.amD.T-I-Js-Gs')].find(visible);
          return {
            hasMore: !!next && next.getAttribute('aria-disabled') !== 'true' && !next.classList.contains('T-I-JE'),
            rows: rows.map(row => ({
              threadId: row.querySelector('[data-legacy-thread-id]')?.getAttribute('data-legacy-thread-id') || '',
              subject: row.querySelector('.bog')?.innerText.trim() || '',
              participants: [...new Set([...row.querySelectorAll('[email]')].map(e => e.getAttribute('email')))],
              snippet: row.querySelector('.y2')?.innerText.trim() || '',
              date: row.querySelector('td.xW [title]')?.title || '',
              unread: row.classList.contains('zE'),
              grouped: /\\(\\d+\\)/.test(row.querySelector('.yW')?.innerText || '')
            }))
          };`, query, current);
        const signature = result?.rows.map((r) => r.threadId).join(',');
        if (result && (result.rows.length || i >= 3) && (!previous || signature !== previous)) break;
        result = null;
      }
      if (!result) throw new Error('Gmail search timed out. Results are unverified. Do not resend.');
      if (current === gmailPage) return result;
      if (!result.hasMore) return { rows: [], hasMore: false };
      previous = result.rows.map((r) => r.threadId).join(',');
      await page.click({ css: '.amD.T-I-Js-Gs' });
    }
    throw new Error('Invalid Gmail page.');
  });
}

export interface MailPart {
  messageId: string;
  from: string;
  date: string;
  body: string;
  files: Array<{ name: string; part: string }>;
}

export async function openThread(page: BrowserPage, threadId: string) {
  if (onSignInPage(await page.url())) return SIGNED_OUT;
  if (!isGmailPage(await page.url())) throw new Error('Gmail did not open.');
  for (let i = 0; i < 30; i++) {
    await page.wait(500);
    const thread = await page.evaluate<{ subject: string; messages: MailPart[] } | null>(`
      const main = [...document.querySelectorAll('[role=main]')].find(e => e.getClientRects().length);
      if (!main || !location.hash.endsWith('/' + arguments[0])) return null;
      const subject = main.querySelector('h2.hP');
      if (!subject) return null;
      const collapsed = [...main.querySelectorAll('.kv .gE, .kQ .gE, .adx[role=button]')].find(e => e.getClientRects().length && !e.closest('.a3s'));
      if (collapsed) { collapsed.click(); return null; }
      const messages = [...main.querySelectorAll('[data-legacy-message-id]')].filter(e => !e.closest('.a3s')).map(el => {
        const messageId = el.getAttribute('data-legacy-message-id');
        const root = el.closest('.adn') || el;
        const body = root.querySelector('.a3s');
        if (!body) return null;
        const files = [...root.querySelectorAll('.aQH [download_url], .aQH a[href*="attid="]')].flatMap(a => {
          if (a.closest('.a3s')) return [];
          const href = a.getAttribute('download_url')?.match(/https:\\/\\/.+$/)?.[0] || a.href;
          if (!href) return [];
          const u = new URL(href, location.href);
          const part = u.searchParams.get('attid');
          if (u.origin !== location.origin || u.searchParams.get('th') !== messageId || !/^[0-9.]+$/.test(part)) return [];
          return [{part, name: a.closest('.aZo')?.querySelector('.aV3')?.innerText || 'attachment-' + part}];
        });
        return {messageId, from: root.querySelector('.gD[email]')?.getAttribute('email') || '',
          date: root.querySelector('.g3')?.title || '', body: body.innerText, files};
      });
      return messages.length && messages.every(Boolean) ? {subject: subject.innerText, messages} : null;`, threadId);
    if (thread) return thread;
  }
  throw new Error('Gmail could not load the conversation. Check the threadId with search_emails.');
}

export async function readThread(threadId: string) {
  return mailbox({ threadId }, async (page) => {
    const thread = await openThread(page, threadId);
    if (thread === SIGNED_OUT) throw new Error('Gmail closed the conversation.');
    return {
      threadId, subject: thread.subject,
      messages: thread.messages.map(({ files, ...message }) => ({
        ...message,
        attachments: files.map(({ name, part }) => ({ name, read: gmailAttachmentRef(threadId, message.messageId, part) })),
      })),
    };
  });
}

/** Only request an attachment actually listed on this Gmail message. Never fetch a caller URL. */
export async function mailAttachment(threadId: string, messageId: string, part: string) {
  return mailbox({ threadId }, async (page) => {
    const thread = await openThread(page, threadId);
    if (thread === SIGNED_OUT) throw new Error('Gmail closed the conversation.');
    const file = thread.messages.find((m) => m.messageId === messageId)?.files.find((f) => f.part === part);
    if (!file) throw new Error('Attachment not found. Refresh the message with read_email.');
    const got = await page.evaluate<{ data: string; type: string } | null>(`
      const [messageId, part, max] = arguments;
      return (async () => {
        if (location.origin !== 'https://mail.google.com') throw Error('Expected Gmail.');
        const url = new URL(location.pathname, location.origin);
        url.search = new URLSearchParams({view:'att', th:messageId, attid:part, disp:'safe'});
        const res = await fetch(url, {mode:'same-origin', redirect:'error'});
        const type = res.headers.get('content-type') || 'application/octet-stream';
        if (!res.ok || type.includes('text/html')) throw Error('Gmail did not return the attachment.');
        if (Number(res.headers.get('content-length')) > max) return null;
        const reader = res.body.getReader();
        const chunks = [];
        let size = 0;
        while (true) {
          const {done, value} = await reader.read();
          if (done) break;
          size += value.length;
          if (size > max) { await reader.cancel(); return null; }
          chunks.push(value);
        }
        const data = await new Promise((resolve, reject) => {
          const r = new FileReader();
          r.onload = () => resolve(r.result.split(',')[1]);
          r.onerror = reject;
          r.readAsDataURL(new Blob(chunks));
        });
        return {data, type};
      })();`, messageId, part, maxFileBytes());
    if (!got) throw fileTooLargeError(file.name);
    return { filename: file.name, contentType: got.type, data: Buffer.from(got.data, 'base64') };
  });
}
