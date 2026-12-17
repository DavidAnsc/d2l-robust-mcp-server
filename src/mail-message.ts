/**
 * An email to draft or send through Gmail: checking it, and the Gmail addresses that open it.
 *
 * Pure functions with no browser or network, so the tests can use them. gmail.ts does the
 * browser part. The compose page is always on mail.google.com: nothing here takes a URL from
 * the caller, because the browser that opens it carries the user's cookies.
 */

export interface MailMessage {
  to: string[];
  cc: string[];
  bcc: string[];
  subject: string;
  /** Plain text; line breaks are kept. */
  body: string;
}

export interface MailInput {
  to: string | string[];
  cc?: string | string[];
  bcc?: string | string[];
  subject: string;
  body: string;
}

export const GMAIL_ORIGIN = 'https://mail.google.com';

/** Most recipients across to, cc and bcc: a guard against a runaway list, not Gmail's own limit. */
export const MAX_RECIPIENTS = 50;

// Deliberately plain: one @, no spaces, a dot in the domain. Gmail does the real check.
const ADDRESS = /^[^\s@<>(),;:"[\]\\]+@[^\s@<>(),;:"[\]\\]+\.[^\s@<>(),;:"[\]\\]+$/;

/** "a@x.com; Ms Smith" or ["a@x.com", "Name <b@y.com>"] → each recipient as given, trimmed. */
export function splitRecipients(value: string | string[] | undefined): string[] {
  if (value === undefined) return [];
  return (Array.isArray(value) ? value : [value])
    .flatMap((v) => v.split(/[,;]/))
    .map((p) => p.trim())
    .filter(Boolean);
}

/** "a@x.com, b@y.com" or ["a@x.com", "Name <b@y.com>"] → ["a@x.com", "b@y.com"]. Throws on a bad one. */
export function parseAddresses(value: string | string[] | undefined, field: string): string[] {
  const out: string[] = [];
  for (const raw of splitRecipients(value)) {
    const address = (/<([^<>]+)>\s*$/.exec(raw)?.[1] ?? raw).trim();
    if (!ADDRESS.test(address)) throw new Error(`"${raw}" in ${field} is not an email address.`);
    if (!out.some((a) => a.toLowerCase() === address.toLowerCase())) out.push(address);
  }
  return out;
}

/** Check and tidy what the caller gave. Throws with a message the model can relay. */
export function mailMessage(input: MailInput): MailMessage {
  const message: MailMessage = {
    to: parseAddresses(input.to, 'to'),
    cc: parseAddresses(input.cc, 'cc'),
    bcc: parseAddresses(input.bcc, 'bcc'),
    subject: input.subject.replace(/[\r\n]+/g, ' ').trim(),
    body: input.body.replace(/\r\n?/g, '\n'),
  };
  if (!message.to.length) throw new Error('Give at least one address in "to".');
  const count = message.to.length + message.cc.length + message.bcc.length;
  if (count > MAX_RECIPIENTS) throw new Error(`Too many recipients (${count}); the most is ${MAX_RECIPIENTS}.`);
  // Gmail stops to ask before sending without one, and teachers filter on it.
  if (!message.subject) throw new Error('Give the email a subject.');
  if (!message.body.trim()) throw new Error('The email body is empty.');
  return message;
}

/**
 * The page that opens Gmail's compose window with the recipients and subject filled in.
 * The body is typed in afterwards (a long body does not fit in an address). `account`
 * picks the signed-in Google account when the profile has more than one.
 */
export function composeUrl(message: MailMessage, account?: string): string {
  const url = new URL('/mail/', GMAIL_ORIGIN);
  if (account) url.searchParams.set('authuser', account);
  url.searchParams.set('view', 'cm');
  url.searchParams.set('fs', '1');
  if (message.to.length) url.searchParams.set('to', message.to.join(','));
  if (message.cc.length) url.searchParams.set('cc', message.cc.join(','));
  if (message.bcc.length) url.searchParams.set('bcc', message.bcc.join(','));
  url.searchParams.set('su', message.subject);
  return url.toString();
}

/** Gmail's search, to find the message afterwards in Sent or Drafts. */
export function searchUrl(message: MailMessage, folder: 'sent' | 'drafts', account?: string): string {
  const terms = [`in:${folder}`, `to:${message.to[0]}`, 'newer_than:1d', `subject:"${message.subject.replace(/"/g, '')}"`];
  const url = new URL('/mail/', GMAIL_ORIGIN);
  if (account) url.searchParams.set('authuser', account);
  return `${url.toString()}#search/${encodeURIComponent(terms.join(' '))}`;
}

const ESCAPES: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' };

/** Plain text as HTML for Gmail's editor: escaped, line breaks as <br>. */
export function bodyHtml(text: string): string {
  return text.replace(/[&<>"']/g, (c) => ESCAPES[c]).replace(/\n/g, '<br>');
}

/** True when a page address is Gmail itself, not a sign-in page or a "service not available" page. */
export function isGmailPage(url: string): boolean {
  try {
    const u = new URL(url);
    return u.origin === GMAIL_ORIGIN && u.pathname.startsWith('/mail/');
  } catch {
    return false;
  }
}

/** A short summary of a message for tool output. */
export function describeMessage(message: MailMessage): Record<string, unknown> {
  return {
    to: message.to,
    ...(message.cc.length ? { cc: message.cc } : {}),
    ...(message.bcc.length ? { bcc: message.bcc } : {}),
    subject: message.subject,
  };
}

/** Only navigate to Gmail routes, even when the query contains a URL or a hash. */
export function mailboxUrl(route: { query: string } | { threadId: string }, account?: string): string {
  const url = new URL('/mail/', GMAIL_ORIGIN);
  if (account) url.searchParams.set('authuser', account);
  if ('query' in route) url.hash = 'search/' + encodeURIComponent(route.query);
  else {
    if (!/^[a-f0-9]{10,32}$/i.test(route.threadId)) throw new Error('Use a threadId returned by search_emails.');
    url.hash = 'all/' + route.threadId;
  }
  return url.toString();
}

export function mailLookup(to: string[], subject: string, after: string, folder: 'sent' | 'drafts'): string {
  const addresses = parseAddresses(to, 'to');
  const phrase = subject.replace(/["\r\n\\]/g, ' ').trim();
  if (!addresses.length || !phrase || !Number.isFinite(Date.parse(after))) throw new Error('Give a recipient, subject and valid start time.');
  return [`in:${folder}`, ...addresses.map((email) => 'to:' + email), `subject:"${phrase}"`, 'after:' + Math.floor(Date.parse(after) / 1000)].join(' ');
}
