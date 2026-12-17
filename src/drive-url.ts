/**
 * Google Drive links: what a link points at, and which URL fetches its contents.
 *
 * Pure functions with no browser or network, so the content tree and the tests can use them.
 * Only Google's Docs/Drive hosts are accepted: requests run with the signed-in browser's
 * cookies, so an arbitrary URL would let a caller make this machine fetch other sites.
 */

export type DriveKind = 'document' | 'spreadsheets' | 'presentation' | 'drawings' | 'form' | 'file' | 'folder' | 'unknown';

export interface DriveRef {
  kind: DriveKind;
  id: string;
  /** A "Publish to the web" link (…/d/e/<id>/pub): its id is not the file's id. */
  published?: boolean;
}

export const DRIVE_HOSTS: ReadonlySet<string> = new Set(['docs.google.com', 'drive.google.com', 'drive.usercontent.google.com']);

const ID = /^[A-Za-z0-9_-]{10,}$/;
const DOC_PATH = /^\/(document|spreadsheets|presentation|drawings|forms)\/d\/(e\/)?([A-Za-z0-9_-]{10,})/;

/**
 * What a Google Drive or Docs link points at. Accepts a bare file id too (its kind is then
 * "unknown" and is worked out when it is fetched). Throws for anything else.
 */
export function parseDriveUrl(input: string): DriveRef {
  const s = input.trim();
  if (ID.test(s)) return { kind: 'unknown', id: s };

  let url: URL;
  try {
    url = new URL(s);
  } catch {
    throw new Error(`Not a Google Drive link: ${s}`);
  }
  if (url.protocol !== 'https:' || !DRIVE_HOSTS.has(url.hostname.toLowerCase())) {
    throw new Error(`Only Google Drive and Docs links (https://${[...DRIVE_HOSTS].join(', https://')}) are allowed, not ${url.origin}.`);
  }

  // Signed-in links carry the account number: /drive/u/1/folders/…, /document/u/0/d/…
  const path = url.pathname.replace(/\/u\/\d+(?=\/)/, '');
  const queryId = url.searchParams.get('id');

  const doc = DOC_PATH.exec(path);
  if (doc) {
    const kind = doc[1] === 'forms' ? 'form' : (doc[1] as DriveKind);
    return doc[2] ? { kind, id: doc[3], published: true } : { kind, id: doc[3] };
  }
  let m = /^\/file\/d\/([A-Za-z0-9_-]{10,})/.exec(path);
  if (m) return { kind: 'file', id: m[1] };
  m = /^\/drive\/(?:mobile\/)?folders\/([A-Za-z0-9_-]{10,})/.exec(path);
  if (m) return { kind: 'folder', id: m[1] };
  if (queryId && ID.test(queryId)) {
    if (path === '/embeddedfolderview') return { kind: 'folder', id: queryId };
    if (path === '/uc' || path === '/download') return { kind: 'file', id: queryId };
    if (path === '/open') return { kind: 'unknown', id: queryId };
  }
  throw new Error(`Not a link to a Google Drive file or folder: ${s}`);
}

export function isDriveUrl(url: string | null | undefined): boolean {
  if (!url || !/^https:\/\//i.test(url.trim())) return false;
  try {
    return parseDriveUrl(url).kind !== 'unknown' || /[?&]id=/.test(url);
  } catch {
    return false;
  }
}

/** "text": a format the text extractor reads well. "pictures": a PDF, for pictures of pages. */
export type FetchPurpose = 'text' | 'pictures';

/**
 * The URL that downloads a file's contents with the browser's cookies, and the extension
 * to give it when Google doesn't name it. Null for a folder or an unknown kind.
 */
export function exportUrl(ref: DriveRef, purpose: FetchPurpose = 'text'): { url: string; ext: string } | null {
  const { kind, id } = ref;
  const pdf = purpose === 'pictures';
  if (ref.published) {
    const base = `https://docs.google.com/${kind === 'form' ? 'forms' : kind}/d/e/${id}`;
    if (kind === 'spreadsheets') return { url: `${base}/pub?output=${pdf ? 'pdf' : 'xlsx'}`, ext: pdf ? '.pdf' : '.xlsx' };
    if (kind === 'form') return { url: `${base}/viewform`, ext: '.html' };
    return { url: `${base}/pub`, ext: '.html' };
  }
  switch (kind) {
    case 'document':
      return { url: `https://docs.google.com/document/d/${id}/export?format=${pdf ? 'pdf' : 'docx'}`, ext: pdf ? '.pdf' : '.docx' };
    case 'spreadsheets':
      return { url: `https://docs.google.com/spreadsheets/d/${id}/export?format=${pdf ? 'pdf' : 'xlsx'}`, ext: pdf ? '.pdf' : '.xlsx' };
    case 'presentation':
      return { url: `https://docs.google.com/presentation/d/${id}/export/${pdf ? 'pdf' : 'pptx'}`, ext: pdf ? '.pdf' : '.pptx' };
    case 'drawings':
      return { url: `https://docs.google.com/drawings/d/${id}/export/pdf`, ext: '.pdf' };
    case 'form':
      return { url: `https://docs.google.com/forms/d/${id}/viewform`, ext: '.html' };
    case 'file':
      return { url: `https://drive.usercontent.google.com/download?id=${id}&export=download&confirm=t`, ext: '' };
    default:
      return null;
  }
}

/** A link a person can open, for listings. */
export function viewUrl(ref: DriveRef): string {
  switch (ref.kind) {
    case 'folder':
      return `https://drive.google.com/drive/folders/${ref.id}`;
    case 'file':
      return `https://drive.google.com/file/d/${ref.id}/view`;
    case 'unknown':
      return `https://drive.google.com/open?id=${ref.id}`;
    case 'form':
      return `https://docs.google.com/forms/d/${ref.id}/viewform`;
    default:
      return `https://docs.google.com/${ref.kind}/d/${ref.id}/edit`;
  }
}

/** Drive's MIME types for its own formats, and folders. */
export function kindFromMimeType(mime: string | undefined): DriveKind {
  switch (mime) {
    case 'application/vnd.google-apps.document':
      return 'document';
    case 'application/vnd.google-apps.spreadsheet':
      return 'spreadsheets';
    case 'application/vnd.google-apps.presentation':
      return 'presentation';
    case 'application/vnd.google-apps.drawing':
      return 'drawings';
    case 'application/vnd.google-apps.form':
      return 'form';
    case 'application/vnd.google-apps.folder':
      return 'folder';
    case undefined:
    case '':
      return 'unknown';
    default:
      return 'file';
  }
}

/** Every distinct Drive link in some HTML or text (e.g. a content page or an announcement). */
export function findDriveLinks(text: string): string[] {
  const found = new Set<string>();
  const decoded = text.replace(/&amp;/g, '&');
  for (const m of decoded.matchAll(/https:\/\/(?:docs|drive)\.google\.com\/[^\s"'<>)\]]+/g)) {
    const url = m[0].replace(/[.,;]+$/, '');
    if (isDriveUrl(url)) found.add(url);
  }
  return [...found];
}

export interface DriveEntry {
  parent?: string;
  title: string;
  id: string;
  kind: DriveKind;
  url: string;
  modified?: string;
  owner?: string;
}

function decodeHtml(s: string): string {
  return s
    .replace(/<[^>]+>/g, '')
    .replace(/&amp;/g, '&')
    .replace(/&quot;/g, '"')
    .replace(/&#39;|&#x27;/g, "'")
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .trim();
}

/** The files in a folder, from drive.google.com/embeddedfolderview?id=… */
export function parseFolderView(html: string): { title: string; entries: DriveEntry[] } {
  const title = decodeHtml(/<title>([\s\S]*?)<\/title>/i.exec(html)?.[1] ?? '');
  const entries: DriveEntry[] = [];
  const entry = /<div class="flip-entry" id="entry-([A-Za-z0-9_-]+)"[\s\S]*?<a href="([^"]+)"[\s\S]*?<div class="flip-entry-title">([\s\S]*?)<\/div>([\s\S]*?)(?=<div class="flip-entry" id="entry-|$)/g;
  for (const m of html.matchAll(entry)) {
    const href = m[2].replace(/&amp;/g, '&');
    let kind: DriveKind = 'unknown';
    try {
      kind = parseDriveUrl(href).kind;
    } catch {
      // keep "unknown"
    }
    const modified = /<div class="flip-entry-last-modified"><div>([\s\S]*?)<\/div>/.exec(m[4])?.[1];
    const ref: DriveRef = { kind, id: m[1] };
    entries.push({ title: decodeHtml(m[3]), id: m[1], kind, url: kind === 'unknown' ? href : viewUrl(ref), ...(modified ? { modified: decodeHtml(modified) } : {}) });
  }
  return { title, entries };
}

interface RawDriveItem {
  id?: string;
  title?: string;
  name?: string;
  mimeType?: string;
  modifiedDate?: string;
  modifiedTime?: string;
  alternateLink?: string;
  ownerNames?: string[];
  owners?: Array<{ displayName?: string }>;
}

/**
 * Files from the responses the Drive web page gets while searching. They are JSON, or a
 * multipart batch of JSON parts; anything that isn't a file list is ignored.
 */
export function parseSearchResponse(body: string): DriveEntry[] {
  const out: DriveEntry[] = [];
  const parts = body.includes('\n--') ? body.split(/\r?\n--[^\r\n]*/) : [body];
  for (const part of parts) {
    const start = part.indexOf('{');
    const end = part.lastIndexOf('}');
    if (start < 0 || end <= start) continue;
    let data: { items?: RawDriveItem[]; files?: RawDriveItem[] };
    try {
      data = JSON.parse(part.slice(start, end + 1));
    } catch {
      continue;
    }
    for (const item of data.items ?? data.files ?? []) {
      if (!item.id) continue;
      const kind = kindFromMimeType(item.mimeType);
      const owner = item.ownerNames?.[0] ?? item.owners?.[0]?.displayName;
      const modified = item.modifiedDate ?? item.modifiedTime;
      out.push({
        title: item.title ?? item.name ?? item.id,
        id: item.id,
        kind,
        url: item.alternateLink ?? viewUrl({ kind, id: item.id }),
        ...(modified ? { modified } : {}),
        ...(owner ? { owner } : {}),
      });
    }
  }
  return out;
}
