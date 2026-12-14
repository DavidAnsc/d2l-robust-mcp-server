/**
 * Contact lookup for email: turn a name like "Ms Miller" into an address, the way Gmail's
 * To box suggests people as you type.
 *
 * Rather than typing into Gmail's compose window and reading its suggestion list, this calls
 * the same service that list comes from (Google's "people stack" autocomplete), with the
 * signed-in profile's cookies. It needs no Gmail page at all, so it is quick (well under a
 * second once the browser is up) and can't leave a stray draft behind. For a school account it
 * covers the school directory as well as the user's own contacts.
 *
 * Google signs these requests the way its own pages do: an "SAPISIDHASH" built from the
 * SAPISID cookie, the time and the page's origin. Like the Gmail selectors in gmail.ts, the
 * request and answer shapes are Google's own and may need fixing if Google changes them.
 */
import { createHash } from 'crypto';
import { cookieHeader } from './browser.js';
import { SIGNED_OUT, withGoogle } from './google.js';

export interface Contact {
  name: string;
  /** The first is the one Gmail suggests first. */
  emails: string[];
}

const AUTOCOMPLETE_URL = 'https://peoplestack-pa.clients6.google.com/$rpc/peoplestack.PeopleStackAutocompleteService/Autocomplete';
const ORIGIN = 'https://mail.google.com';
/** The public key Gmail's web page sends with this request (the same for every user; not a secret). */
const API_KEY = 'AIzaSyBm7aDMG9actsWSlx-MvrYsepwdnLgz69I';
/** Gmail's client number in the request: suggestions ranked the way Gmail ranks them. */
const GMAIL_CLIENT = 134;
export const MAX_CONTACTS = 20;

const EMAIL = /^[^\s@<>()",;]+@[^\s@<>()",;]+\.[^\s@<>()",;]+$/;

/** The Authorization header Google's pages send: "SAPISIDHASH <time>_<sha1(time sapisid origin)>". */
export function sapisidHash(sapisid: string, origin: string, now: number = Date.now()): string {
  const ts = Math.floor(now / 1000);
  return `SAPISIDHASH ${ts}_${createHash('sha1').update(`${ts} ${sapisid} ${origin}`).digest('hex')}`;
}

/** The request body: [client, query, [people, groups], how many]. */
export function autocompleteBody(query: string, limit: number): string {
  return JSON.stringify([GMAIL_CLIENT, query, [1, 2], limit]);
}

function walk(node: unknown, visit: (a: unknown[]) => void): void {
  if (!Array.isArray(node)) return;
  visit(node);
  for (const child of node) walk(child, visit);
}

/**
 * The people in an autocomplete answer. The answer is nested arrays without field names, so
 * this looks for the shapes rather than fixed positions: an address is an array starting with
 * one, a name is ["Full Name", "Given", "Family", n], and a person's id is ["<digits>"]. One
 * person can come back more than once (one entry per address); those are merged.
 */
export function parseAutocomplete(text: string): Contact[] {
  const data: unknown = JSON.parse(text.replace(/^\)\]\}'\s*/, ''));
  const results = Array.isArray(data) && Array.isArray(data[0]) ? (data[0] as unknown[]) : [];
  const byKey = new Map<string, Contact>();
  for (const result of results) {
    let name = '';
    let id = '';
    const emails: string[] = [];
    walk(result, (a) => {
      const first = a[0];
      if (typeof first !== 'string') return;
      if (EMAIL.test(first)) {
        if (!emails.some((e) => e.toLowerCase() === first.toLowerCase())) emails.push(first);
      } else if (!name && a.length >= 4 && typeof a[1] === 'string' && typeof a[3] === 'number' && !/^https?:/.test(first)) {
        name = first;
      } else if (!id && a.length === 1 && /^\d{10,}$/.test(first)) {
        id = first;
      }
    });
    if (!emails.length) continue;
    const key = id || name.toLowerCase() || emails[0].toLowerCase();
    const known = byKey.get(key);
    if (!known) {
      byKey.set(key, { name: name || emails[0], emails });
      continue;
    }
    for (const e of emails) if (!known.emails.some((k) => k.toLowerCase() === e.toLowerCase())) known.emails.push(e);
  }
  return [...byKey.values()];
}

/**
 * The one contact `query` means, or null when it is unclear: the only match, or the only one
 * whose whole name is `query`.
 */
export function pickContact(query: string, contacts: Contact[]): Contact | null {
  if (contacts.length === 1) return contacts[0];
  const q = query.trim().replace(/\s+/g, ' ').toLowerCase();
  const exact = contacts.filter((c) => c.name.replace(/\s+/g, ' ').toLowerCase() === q);
  return exact.length === 1 ? exact[0] : null;
}

/**
 * Look up each of `queries` (a name, or part of one or of an address) in the school Google
 * account's contacts and directory. One browser start for all of them.
 */
export async function findContacts(queries: string[], limit = 8): Promise<Contact[][]> {
  const size = Math.min(Math.max(1, Math.floor(limit)), MAX_CONTACTS);
  return withGoogle<Contact[][]>(async (context) => {
    const jar = await context.cookies();
    const sapisid = jar.find((c) => c.name === 'SAPISID' && /(^|\.)google\.com$/.test(c.domain))?.value;
    if (!sapisid) return SIGNED_OUT;
    const out: Contact[][] = [];
    for (const query of queries) {
      const response = await fetch(AUTOCOMPLETE_URL, {
        method: 'POST',
        headers: {
          authorization: sapisidHash(sapisid, ORIGIN),
          'content-type': 'application/json+protobuf',
          'x-goog-api-key': API_KEY,
          // The account's place in the profile, not its address (Google refuses an address
          // here). The profile is normally signed into the school account only.
          'x-goog-authuser': '0',
          'x-user-agent': 'grpc-web-javascript/0.1',
          origin: ORIGIN,
          referer: `${ORIGIN}/`,
          cookie: cookieHeader(jar, AUTOCOMPLETE_URL),
        },
        body: autocompleteBody(query, size),
      });
      const text = await response.text();
      if (response.status === 401) return SIGNED_OUT;
      if (!response.ok) throw new Error(`Google's contact lookup answered ${response.status}. Give the email address instead.`);
      out.push(parseAutocomplete(text).slice(0, size));
    }
    return out;
  });
}
