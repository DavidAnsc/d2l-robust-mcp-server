import { describe, it, expect } from 'vitest';
import { readFileSync } from 'fs';
import { join } from 'path';
import {
  exportUrl,
  findDriveLinks,
  isDriveUrl,
  kindFromMimeType,
  parseDriveUrl,
  parseFolderView,
  parseSearchResponse,
} from '../../src/drive-url.js';
import { classifyTopic } from '../../src/content-tree.js';
import { topicReadRef } from '../../src/tools/refs.js';
import { googleSignInUrl, isGoogleLogin, isLoginPage, isMicrosoftLogin, isSignedInGooglePage, pageLabel } from '../../src/login-page.js';
import { googleEmail } from '../../src/config.js';

const ID = '1AbCdEfGhIjKlMnOpQrStUvWxYz012345';

describe('parseDriveUrl', () => {
  it.each([
    [`https://docs.google.com/document/d/${ID}/edit?usp=sharing`, 'document'],
    [`https://docs.google.com/document/u/1/d/${ID}/edit`, 'document'],
    [`https://docs.google.com/spreadsheets/d/${ID}/edit#gid=0`, 'spreadsheets'],
    [`https://docs.google.com/presentation/d/${ID}/edit#slide=id.p`, 'presentation'],
    [`https://docs.google.com/drawings/d/${ID}/edit`, 'drawings'],
    [`https://docs.google.com/forms/d/${ID}/viewform`, 'form'],
    [`https://drive.google.com/file/d/${ID}/view?usp=sharing`, 'file'],
    [`https://drive.google.com/drive/folders/${ID}?usp=sharing`, 'folder'],
    [`https://drive.google.com/drive/u/0/folders/${ID}`, 'folder'],
    [`https://drive.google.com/embeddedfolderview?id=${ID}#list`, 'folder'],
    [`https://drive.google.com/uc?export=download&id=${ID}`, 'file'],
    [`https://drive.google.com/open?id=${ID}`, 'unknown'],
    [ID, 'unknown'],
  ])('%s → %s', (url, kind) => {
    const ref = parseDriveUrl(url);
    expect(ref.kind).toBe(kind);
    expect(ref.id).toBe(ID);
  });

  it('marks "publish to the web" links', () => {
    expect(parseDriveUrl(`https://docs.google.com/document/d/e/2PACX-${ID}/pub`)).toEqual({ kind: 'document', id: `2PACX-${ID}`, published: true });
  });

  it('refuses other hosts and plain http', () => {
    expect(() => parseDriveUrl(`https://evil.example/document/d/${ID}/edit`)).toThrow(/Only Google Drive/);
    expect(() => parseDriveUrl(`http://docs.google.com/document/d/${ID}/edit`)).toThrow(/Only Google Drive/);
    expect(() => parseDriveUrl('https://docs.google.com/')).toThrow(/Not a link/);
    expect(isDriveUrl('https://www.youtube.com/watch?v=abc')).toBe(false);
    expect(isDriveUrl('/content/enforced/1-X/a.pdf')).toBe(false);
    expect(isDriveUrl(undefined)).toBe(false);
    expect(isDriveUrl(`https://docs.google.com/document/d/${ID}/edit`)).toBe(true);
  });
});

describe('exportUrl', () => {
  it('asks for formats the extractor reads, or PDF for pictures', () => {
    expect(exportUrl({ kind: 'document', id: ID })).toEqual({ url: `https://docs.google.com/document/d/${ID}/export?format=docx`, ext: '.docx' });
    expect(exportUrl({ kind: 'document', id: ID }, 'pictures')!.url).toContain('format=pdf');
    expect(exportUrl({ kind: 'spreadsheets', id: ID })!.url).toBe(`https://docs.google.com/spreadsheets/d/${ID}/export?format=xlsx`);
    expect(exportUrl({ kind: 'presentation', id: ID })!.url).toBe(`https://docs.google.com/presentation/d/${ID}/export/pptx`);
    expect(exportUrl({ kind: 'presentation', id: ID }, 'pictures')!.url).toBe(`https://docs.google.com/presentation/d/${ID}/export/pdf`);
    expect(exportUrl({ kind: 'file', id: ID })!.url).toBe(`https://drive.usercontent.google.com/download?id=${ID}&export=download&confirm=t`);
    expect(exportUrl({ kind: 'folder', id: ID })).toBeNull();
    expect(exportUrl({ kind: 'unknown', id: ID })).toBeNull();
  });
});

describe('Drive listings', () => {
  it('parses a folder view', () => {
    const html = readFileSync(join(__dirname, '../fixtures/drive/folderview.html'), 'utf-8');
    const { title, entries } = parseFolderView(html);
    expect(title).toBe('SNC2D Handouts');
    expect(entries.map((e) => [e.title, e.kind, e.modified])).toEqual([
      ['Chemistry Lab & Safety', 'document', 'Nov 3'],
      ['Periodic table.pdf', 'file', 'Oct 1'],
      ['Unit 2', 'folder', undefined],
    ]);
    expect(entries[0].url).toBe(`https://docs.google.com/document/d/${ID}/edit`);
  });

  it('parses search responses, plain and batched', () => {
    const json = JSON.stringify({
      kind: 'drive#fileList',
      items: [{ id: ID, title: 'Lab report', mimeType: 'application/vnd.google-apps.document', modifiedDate: '2026-11-03T10:00:00Z', ownerNames: ['Ms Bryson'] }],
    });
    const expected = { title: 'Lab report', id: ID, kind: 'document', url: `https://docs.google.com/document/d/${ID}/edit`, modified: '2026-11-03T10:00:00Z', owner: 'Ms Bryson' };
    expect(parseSearchResponse(json)).toEqual([expected]);
    const batch = `--batch_abc\r\nContent-Type: application/http\r\n\r\nHTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n${json}\r\n--batch_abc--`;
    expect(parseSearchResponse(batch)).toEqual([expected]);
    expect(parseSearchResponse('not json')).toEqual([]);
  });

  it('maps MIME types', () => {
    expect(kindFromMimeType('application/vnd.google-apps.spreadsheet')).toBe('spreadsheets');
    expect(kindFromMimeType('application/pdf')).toBe('file');
    expect(kindFromMimeType('application/vnd.google-apps.folder')).toBe('folder');
  });

  it('finds Drive links in a page', () => {
    const html = `<p><a href="https://docs.google.com/document/d/${ID}/edit?usp=sharing&amp;x=1">Notes</a> and https://www.youtube.com/watch?v=a and https://docs.google.com/document/d/${ID}/edit?usp=sharing&x=1.</p>`;
    expect(findDriveLinks(html)).toEqual([`https://docs.google.com/document/d/${ID}/edit?usp=sharing&x=1`]);
  });
});

describe('Drive links in course content', () => {
  const topic = { TopicId: 9, Title: 'Lab handout', Url: `https://docs.google.com/document/d/${ID}/edit`, ActivityType: 2 };

  it('classifies a Drive link topic as readable google_drive', () => {
    expect(classifyTopic(topic)).toBe('google_drive');
    expect(classifyTopic({ ...topic, Url: 'https://publisher.example/book' })).toBe('link');
  });

  it('reads it from Drive, and anything else through D2L', () => {
    expect(topicReadRef(100, topic)).toEqual({ source: 'google_drive', url: topic.Url });
    expect(topicReadRef(100, { TopicId: 5, Url: '/content/enforced/1-X/a.pdf' })).toEqual({ source: 'topic', orgUnitId: 100, topicId: 5 });
  });
});

describe('Google sign-in pages', () => {
  it('tells Google sign-in apart from D2L and Microsoft', () => {
    expect(isGoogleLogin('https://accounts.google.com/v3/signin/identifier?continue=x')).toBe(true);
    expect(isGoogleLogin('https://login.microsoftonline.com/abc/saml2')).toBe(false);
    expect(isGoogleLogin('https://docs.google.com/document/d/x/edit')).toBe(false);
    expect(isMicrosoftLogin('https://accounts.google.com/ServiceLogin')).toBe(false);
    expect(isLoginPage('https://accounts.google.com/v3/signin/identifier')).toBe(false);
  });

  it('counts only Drive/Docs as signed in, not the hand-over pages to the school sign-in', () => {
    expect(isSignedInGooglePage('https://drive.google.com/drive/my-drive')).toBe(true);
    expect(isSignedInGooglePage('https://docs.google.com/document/d/x/edit')).toBe(true);
    expect(isSignedInGooglePage('https://www.google.com/a/wcdsb.ca/ServiceLogin?service=wise')).toBe(false);
    expect(isSignedInGooglePage('https://accounts.google.com/samlredirect?x=1')).toBe(false);
    expect(isSignedInGooglePage('https://accounts.google.com/v3/signin/identifier')).toBe(false);
    expect(isSignedInGooglePage('https://drive.google.com/ServiceLogin?x')).toBe(false);
  });

  it('labels pages without their query strings', () => {
    expect(pageLabel('https://login.microsoftonline.com/abc/saml2?SAMLRequest=secret')).toBe('login.microsoftonline.com/abc/saml2');
  });

  it('builds a sign-in URL that returns to Drive with the email filled in', () => {
    const url = new URL(googleSignInUrl('123abc@wcdsb.ca'));
    expect(url.host).toBe('accounts.google.com');
    expect(url.searchParams.get('continue')).toBe('https://drive.google.com/drive/my-drive');
    expect(url.searchParams.get('Email')).toBe('123abc@wcdsb.ca');
  });

  it('uses D2L_GOOGLE_EMAIL, else D2L_USERNAME', () => {
    expect(googleEmail({ D2L_USERNAME: 'a@school.ca' })).toBe('a@school.ca');
    expect(googleEmail({ D2L_USERNAME: 'a@school.ca', D2L_GOOGLE_EMAIL: 'b@school.ca' })).toBe('b@school.ca');
    expect(googleEmail({})).toBeUndefined();
  });
});
