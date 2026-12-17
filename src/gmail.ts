/**
 * Gmail through the school Google account, with the same saved browser profile as D2L and Drive.
 *
 * Like Drive (google.ts), this uses no Gmail API: that would need a Google Cloud project and,
 * for school accounts, an administrator's approval. Instead it does what a person would: open
 * Gmail's compose window with the recipients and subject filled in, type the body, attach
 * files, and then either leave it as a draft or press Send. Afterwards it looks the message up
 * in Drafts or Sent, so the answer says whether Gmail really has it.
 *
 * This leans on how Gmail's web page works today (the selectors below), so like Drive search
 * it is the part most likely to need fixing if Google changes the page. The selectors are ones
 * that don't depend on the page's language: Gmail is used in many.
 */
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'fs';
import { tmpdir } from 'os';
import { basename, join } from 'path';
import { sel, type Browser as BrowserContext, type BrowserPage, type Selector } from './browser.js';
import { accessRequest, checkAccess } from './gmail-access.js';
import { googleEmail } from './config.js';
import { onSignInPage, SIGNED_OUT, withGoogle } from './google.js';
import { openThread } from './mailbox.js';
import { mailLookup, mailboxUrl, composeUrl, GMAIL_ORIGIN, isGmailPage, MailMessage, searchUrl } from './mail-message.js';

export type MailAction = 'draft' | 'send';

export interface MailAttachment {
  filename: string;
  data: Buffer;
}

export interface MailResult {
  action: MailAction;
  driveLinks?: string[];
  /** Gmail confirmed it: the draft saved, or the message left the compose window. */
  confirmed: boolean;
  /** Found afterwards in Drafts (draft) or Sent (send). */
  found: boolean;
  /** Where to see it in Gmail. */
  url: string;
}

const COMPOSE_WAIT_MS = 30_000;
const UPLOAD_WAIT_MS = 90_000;
const SAVE_WAIT_MS = 20_000;
const SEND_WAIT_MS = 20_000;
const UNDO_WAIT_MS = 40_000;
/** At least this long after the compose window closes, for Gmail's "Undo send" delay. */
const MIN_AFTER_SEND_MS = 6_000;
const FIND_WAIT_MS = 20_000;

const SUBJECT = sel('input[name="subjectbox"]');
const BODY: Selector = [sel('div[g_editable="true"][contenteditable="true"]'), sel('div[role="textbox"][contenteditable="true"]')];
const SEND: Selector = [sel('div[role="button"].aoO'), sel('[role="button"][data-tooltip*="Enter"]')];
const FILE_INPUT = 'input[type="file"][name="Filedata"], input[type="file"]';
/** The "Undo" link in the toast Gmail shows while a sent message can still be called back. */
const UNDO = sel('#link_undo');
/**
 * Gmail's dialogs: a bad address, "Did you mean to attach files?", a blocked file type. Not
 * role="dialog": the compose window itself can be one.
 */
const DIALOG = sel('[role="alertdialog"]');
/** The Save request Gmail's page makes for drafts and sends. */
const SAVE_REQUEST = /^https:\/\/mail\.google\.com\/sync\/u\/\d+\/i\/s\b/;

export interface ReplyTarget {
  threadId: string;
  messageId: string;
}

async function checkReply(page: BrowserPage, to: string): Promise<void> {
  const ok = await page.evaluate<boolean>(`
    const editors = [...document.querySelectorAll('[g_editable=true][contenteditable=true]')].filter(e => e.getClientRects().length);
    if (editors.length !== 1) return false;
    if (editors[0].closest('.a3s')) return false;
    const form = editors[0].closest('.M9, .ip, form');
    if (!form) return false;
    const fields = [...form.querySelectorAll('input[name=to], input[name=cc], input[name=bcc]')].filter(e => e.value);
    if (fields.length !== 1 || fields[0].name !== 'to') return false;
    const value = fields[0].value.trim().toLowerCase();
    return (value === arguments[0] || value.endsWith('<' + arguments[0] + '>')) && !/[,;]/.test(value);`, to.toLowerCase());
  if (!ok) throw new Error('Could not confirm the sole reply recipient. Review the thread in Gmail. Nothing was sent.');
}

async function beginReply(page: BrowserPage, target: ReplyTarget, message: MailMessage) {
  const thread = await openThread(page, target.threadId);
  if (thread === SIGNED_OUT) throw new Error('Gmail signed out before replying.');
  const last = thread.messages.at(-1);
  if (!last || last.messageId !== target.messageId || last.from.toLowerCase() !== message.to[0].toLowerCase() || thread.subject !== message.subject) {
    throw new Error('The latest message, sender or subject changed. Read the thread again before replying.');
  }
  const clicked = await page.evaluate<boolean>(`
    if ([...document.querySelectorAll('[g_editable=true]')].some(e => e.getClientRects().length)) return false;
    const last = [...document.querySelectorAll('[data-legacy-message-id]')].find(el => el.getAttribute('data-legacy-message-id') === arguments[0]);
    const button = last?.closest('.adn')?.querySelector('.aaq[role=button], [role=button][aria-label="Reply"]');
    if (!button || button.closest('.a3s') || !button.getClientRects().length) return false;
    button.click();
    return true;`, target.messageId);
  if (!clicked) throw new Error('No unique reply editor available. Check for existing drafts in Gmail.');
  for (let i = 0; i < 20 && !(await page.isVisible(BODY)); i++) await page.wait(250);
  await checkReply(page, message.to[0]);
}

/**
 * Open Gmail's compose window for `message`, attach `attachments`, then save it as a draft or
 * send it. Throws, before anything is sent, if Gmail doesn't take the recipients, the body or
 * a file, or shows a dialog instead of sending.
 */
export async function composeEmail(message: MailMessage, attachments: MailAttachment[], action: MailAction, reply?: ReplyTarget): Promise<MailResult> {
  const account = googleEmail();
  const dir = attachments.length ? mkdtempSync(join(tmpdir(), 'd2l-mail-')) : null;
  try {
    // Each file in its own folder, so two files with the same name both keep it.
    const paths = attachments.map((a, i) => {
      const folder = join(dir!, String(i));
      mkdirSync(folder);
      const file = join(folder, basename(a.filename.replace(/\\/g, '/')) || `attachment-${i + 1}`);
      writeFileSync(file, a.data, { mode: 0o600 });
      return file;
    });
    return await withGoogle<MailResult>(async (context) => {
      await context.useNormalUserAgent();
      const page = await context.newPage();
      await page.goto(reply ? mailboxUrl(reply, account) : composeUrl(message, account));
      if (onSignInPage(await page.url())) return SIGNED_OUT;
      if (reply) await beginReply(page, reply, message);
      else {
        await waitForCompose(page);
        await checkRecipients(page, message);
      }
      if (paths.length) await attach(page, paths);
      await context.networkEvents(); // from here on: requests made because of the body and the send
      const driveLinks = await typeBody(page, message.body, paths.map((path) => basename(path)));
      if (reply) await checkReply(page, message.to[0]);
      const result = action === 'draft'
        ? await finishDraft(context, page, message, account)
        : await finishSend(context, page, message, driveLinks, account, !!reply);
      return driveLinks.length ? { ...result, driveLinks } : result;
    });
  } finally {
    if (dir) rmSync(dir, { recursive: true, force: true });
  }
}

async function waitForCompose(page: BrowserPage): Promise<void> {
  const deadline = Date.now() + COMPOSE_WAIT_MS;
  while (Date.now() < deadline) {
    if ((await page.isVisible(SUBJECT)) && (await page.isVisible(BODY))) return;
    const url = await page.url();
    if (!isGmailPage(url) && !onSignInPage(url) && !url.startsWith('about:')) {
      const u = new URL(url);
      throw new Error(
        `Gmail did not open for the school Google account (it went to ${u.origin}${u.pathname}). ` +
          'The school may have turned Gmail off for students.'
      );
    }
    await page.wait(500);
  }
  const title = await page.evaluate<string>('return document.title').catch(() => '');
  throw new Error(`Gmail's compose window did not open within ${COMPOSE_WAIT_MS / 1000}s (page: "${title}").`);
}

/** Gmail turns each address into a chip carrying it; one that is missing was not taken. */
async function checkRecipients(page: BrowserPage, message: MailMessage): Promise<void> {
  const html = (await page.evaluate<string>('return document.body.innerHTML')).toLowerCase();
  const missing = [...message.to, ...message.cc, ...message.bcc].filter((a) => !html.includes(a.toLowerCase()));
  if (missing.length) throw new Error(`Gmail's compose window did not take ${missing.join(', ')}. Nothing was sent or saved.`);
}

async function dialogText(page: BrowserPage): Promise<string | null> {
  const texts = (await page.texts(DIALOG)).map((t) => t.replace(/\s+/g, ' ').trim()).filter(Boolean);
  return texts.length ? texts.join(' / ') : null;
}

async function attach(page: BrowserPage, paths: string[]): Promise<void> {
  await page.setFiles(FILE_INPUT, paths);
  const names = paths.map((p) => basename(p));
  const deadline = Date.now() + UPLOAD_WAIT_MS;
  while (Date.now() < deadline) {
    await page.wait(1000);
    const dialog = await dialogText(page);
    if (dialog) throw new Error(`Gmail refused an attachment: ${dialog}. Nothing was sent or saved.`);
    const state = await page.evaluate<{ text: string; uploading: number }>(
      `return { text: document.body.innerText, uploading: [...document.querySelectorAll('[role="progressbar"]')]` +
        `.filter((e) => e.getClientRects().length > 0).length }`
    );
    if (!state.uploading && names.every((n) => state.text.includes(n))) return;
  }
  throw new Error(`Gmail did not finish uploading the attachments within ${UPLOAD_WAIT_MS / 1000}s. Nothing was sent.`);
}

/**
 * Put the body at the top of the editor (above any signature), as if typed.
 * Gmail enforces Trusted Types, so `insertHTML` (an HTML sink) is refused;
 * `insertText` and `insertLineBreak` take plain text and are allowed.
 */
async function typeBody(page: BrowserPage, body: string, filenames: string[]): Promise<string[]> {
  const [editor] = await page.find(BODY);
  if (!editor) throw new Error("Gmail's compose window has no message box. Nothing was sent or saved.");
  const { text, links } = await page.evaluate<{ text: string; links: string[] }>(
    `const [el, lines] = arguments;
     el.focus();
     const range = document.createRange();
     range.setStart(el, 0);
     range.collapse(true);
     const s = window.getSelection();
     s.removeAllRanges();
     s.addRange(range);
     lines.forEach((line, i) => {
       if (i > 0) document.execCommand('insertLineBreak');
       if (line) document.execCommand('insertText', false, line);
     });
     const links = [...el.querySelectorAll('a')].filter(a => a.hostname === 'drive.google.com');
     return { text: el.innerText, links: links.map(a => a.innerText.trim()) };`,
    editor,
    // A blank line after it, so it doesn't run into the signature.
    [...body.replace(/\r\n?/g, '\n').split('\n'), '', '']
  );
  const squash = (s: string) => s.replace(/\s+/g, ' ').trim();
  const firstLine = squash(body.split('\n').find((l) => l.trim()) ?? '');
  if (!squash(text).includes(firstLine)) throw new Error('Could not type the message into Gmail. Nothing was sent or saved.');
  return filenames.filter((name) => links.includes(name));
}

/** Gmail's Save requests seen since the last look: which started, and which got an answer. */
async function saveRequests(context: BrowserContext, seen: { started: Set<string>; ok: Set<string>; done: Set<string> }): Promise<void> {
  for (const { method, params } of await context.networkEvents()) {
    if (method === 'Network.requestWillBeSent' && SAVE_REQUEST.test(String(params.request?.url ?? ''))) seen.started.add(params.requestId);
    if (method === 'Network.responseReceived' && seen.started.has(params.requestId) && params.response?.status === 200) seen.ok.add(params.requestId);
    if ((method === 'Network.loadingFinished' || method === 'Network.loadingFailed') && seen.started.has(params.requestId)) seen.done.add(params.requestId);
  }
}

async function finishDraft(context: BrowserContext, page: BrowserPage, message: MailMessage, account?: string): Promise<MailResult> {
  const seen = { started: new Set<string>(), ok: new Set<string>(), done: new Set<string>() };
  const deadline = Date.now() + SAVE_WAIT_MS;
  while (Date.now() < deadline && !seen.ok.size) {
    await page.wait(1000);
    await saveRequests(context, seen);
  }
  const saved = seen.ok.size > 0;
  await page.wait(1000);
  const found = await findMessage(page, message, 'drafts', account);
  if (!saved && !found) {
    throw new Error('Gmail did not confirm the draft was saved, and it is not in Drafts. Try again, or check Drafts in Gmail.');
  }
  return { action: 'draft', confirmed: saved, found, url: `${GMAIL_ORIGIN}/mail/#drafts` };
}

async function finishSend(context: BrowserContext, page: BrowserPage, message: MailMessage, driveLinks: string[], account?: string, reply = false): Promise<MailResult> {
  const seen = { started: new Set<string>(), ok: new Set<string>(), done: new Set<string>() };
  const after = new Date().toISOString();
  const request = driveLinks.length ? await accessRequest(page, message, driveLinks) : null;
  if (reply) {
    await checkReply(page, message.to[0]);
    const sent = await page.evaluate<boolean>(`
      const editor = [...document.querySelectorAll('[g_editable=true][contenteditable=true]')].find(e => e.getClientRects().length);
      const form = editor?.closest('.M9, .ip, form');
      const buttons = [...(form?.querySelectorAll('[role=button].aoO') ?? [])].filter(e => e.getClientRects().length && !e.closest('.a3s'));
      if (buttons.length !== 1) return false;
      buttons[0].click();
      return true;`);
    if (!sent) throw new Error('Could not isolate the reply Send button. Check Drafts.');
  } else if (await page.isVisible(SEND)) await page.click(SEND);
  else await page.press(BODY, ['Control', 'Enter']);

  // Usually the compose window closes, or Gmail shows its "Undo" toast, once it takes the
  // message; a dialog means it did not. On the full-page compose (tf=cm) the Subject box can
  // stay on screen after sending, so neither showing is not proof of failure: Sent decides below.
  const conversion = driveLinks.length ? `Gmail converted ${driveLinks.join(', ')} to Google Drive links. ` : '';
  let taken = false;
  let shared = false;
  let sendDeadline = Date.now() + SEND_WAIT_MS;
  while (Date.now() < sendDeadline) {
    await page.wait(500);
    if (driveLinks.length) {
      const access = await checkAccess(page, request, shared);
      if (access === 'confirmed') {
        shared = true;
        sendDeadline = Date.now() + SEND_WAIT_MS;
        continue;
      }
      if (access === 'waiting') continue;
      if (access === 'review') {
        throw new Error(`${conversion}Gmail needs Drive access approval. Could not verify recipient-only Viewer access for this file. Review the draft in Gmail instead of resending: ${searchUrl(message, 'drafts', account)}`);
      }
    }
    const dialog = await dialogText(page);
    if (dialog) throw new Error(`${conversion}Gmail did not send the message: ${dialog}. It was left unsent (Gmail may keep it in Drafts).`);
    if ((await page.isVisible(UNDO)) || (!driveLinks.length && !(await page.isVisible(reply ? BODY : SUBJECT)))) {
      taken = true;
      break;
    }
  }

  // Gmail holds a sent message for a few seconds so it can be undone, and only then sends it
  // from the page. Closing the browser before that would cancel it, so wait it out.
  const closedAt = Date.now();
  const deadline = closedAt + UNDO_WAIT_MS;
  while (Date.now() < deadline) {
    await page.wait(1000);
    await saveRequests(context, seen);
    const undoShowing = await page.isVisible(UNDO);
    const pending = [...seen.started].some((id) => !seen.done.has(id));
    if (!undoShowing && !pending && Date.now() - closedAt >= MIN_AFTER_SEND_MS) break;
  }

  const found = await findMessage(page, message, 'sent', account, after);
  if (!found && (!taken || driveLinks.length)) {
    const draft = await findMessage(page, message, 'drafts', account);
    const status = draft ? 'A matching draft exists.' : 'Check Sent and Drafts before retrying.';
    const advice = shared ? ' The Viewer access prompt was accepted. Check Sent before taking any further action.'
      : driveLinks.length ? ' Review the recipient’s Drive access in Gmail.' : '';
    throw new Error(`Gmail did not confirm sending or find a Sent match. ${conversion}${status}${advice} Do not resend automatically. ${searchUrl(message, 'drafts', account)}`);
  }
  return { action: 'send', confirmed: taken, found, url: `${GMAIL_ORIGIN}/mail/#sent` };
}

/**
 * Look the message up with Gmail's search. Inside Gmail's app this only changes the part of
 * the address after #, so the page is not reloaded (which could cut off a send still going).
 */
async function findMessage(page: BrowserPage, message: MailMessage, folder: 'sent' | 'drafts', account?: string, after?: string): Promise<boolean> {
  try {
    const query = mailLookup(message.to, message.subject, after ?? new Date(Date.now() - 86400000).toISOString(), folder);
    const target = mailboxUrl({ query }, account);
    const current = await page.url();
    // Gmail turns the compose address (view=cm) into tf=cm; a hash change on that page doesn't search.
    if (isGmailPage(current) && !/[?&](view|tf)=cm\b/.test(current)) {
      await page.evaluate('location.hash = arguments[0]', new URL(target).hash);
    } else {
      await page.goto(target);
    }
    const deadline = Date.now() + FIND_WAIT_MS;
    while (Date.now() < deadline) {
      await page.wait(1000);
      const hit = await page.evaluate<boolean>(
        `const ready = [...document.querySelectorAll('input')].some(i => i.getClientRects().length && i.value.trim() === arguments[1]);
         return ready && [...document.querySelectorAll('tr.zA')].filter(r => r.getClientRects().length && r.querySelector('.bog')?.innerText.trim() === arguments[0]).length === 1;`,
        message.subject, query
      );
      if (hit) return true;
    }
  } catch {
    // Looking it up is a check only; the answer says it wasn't found.
  }
  return false;
}
