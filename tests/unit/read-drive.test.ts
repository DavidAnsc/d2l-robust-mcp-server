import { describe, it, expect, vi, beforeEach } from 'vitest';

vi.mock('../../src/client.js', async (importOriginal) => {
  const real = await importOriginal<typeof import('../../src/client.js')>();
  return { D2LApiError: real.D2LApiError, client: { getTopicFile: vi.fn(), getContentTopic: vi.fn() } };
});
vi.mock('../../src/tools/files.js', () => ({ fetchWithSession: vi.fn() }));
vi.mock('../../src/google.js', () => ({ fetchDriveFile: vi.fn() }));

import { client, D2LApiError } from '../../src/client.js';
import { fetchWithSession } from '../../src/tools/files.js';
import { fetchDriveFile } from '../../src/google.js';
import { clearReadCache, readFile } from '../../src/tools/read.js';
import { errorResult } from '../../src/server.js';
import { GoogleSignInNeededError } from '../../src/session.js';

const DOC = 'https://docs.google.com/document/d/1AbCdEfGhIjKlMnOpQrStUvWxYz012345/edit';
const file = (data: Buffer, filename: string, contentType: string) => ({ data, filename, contentType });
const text = (r: { type: string; text?: string }[]) => r[0].text!;

describe('read_file with Google Drive', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    clearReadCache();
    process.env.D2L_COURSE_ID = '100';
  });

  it('reads source "google_drive" through the Drive fetcher', async () => {
    vi.mocked(fetchDriveFile).mockResolvedValue(file(Buffer.from('Lab steps: 1. goggles'), 'Lab.txt', 'text/plain'));
    const out = text(await readFile({ source: 'google_drive', url: DOC }));
    expect(fetchDriveFile).toHaveBeenCalledWith(DOC, 'text');
    expect(out).toContain('Lab steps');
  });

  it('asks for a PDF when pictures are wanted', async () => {
    vi.mocked(fetchDriveFile).mockResolvedValue('Google Drive folder "x" (0 items)');
    await readFile({ source: 'google_drive', url: DOC, asImages: true });
    expect(fetchDriveFile).toHaveBeenCalledWith(DOC, 'pictures');
  });

  it('follows a Link topic that points at Google Drive', async () => {
    vi.mocked(client.getTopicFile).mockRejectedValue(new D2LApiError(404, 'Not Found'));
    vi.mocked(client.getContentTopic).mockResolvedValue({ TopicId: 6, Title: 'Handout', Url: DOC });
    vi.mocked(fetchDriveFile).mockResolvedValue(file(Buffer.from('handout text'), 'Handout.txt', 'text/plain'));
    expect(text(await readFile({ source: 'topic', topicId: 6 }))).toContain('handout text');
  });

  it('lists Drive links found on a D2L page', async () => {
    vi.mocked(fetchWithSession).mockResolvedValue(file(Buffer.from(`<p>See <a href="${DOC}">the doc</a></p>`), 'page.html', 'text/html'));
    const out = text(await readFile({ source: 'url', url: '/content/enforced/100-X/page.html' }));
    expect(out).toContain('Google Drive links on this page');
    expect(out).toContain(JSON.stringify({ source: 'google_drive', url: DOC }));
  });

  it('reports a needed Google sign-in with its own prefix', () => {
    const r = errorResult(new GoogleSignInNeededError('two-step verification'));
    expect(r.content[0]).toEqual({ type: 'text', text: 'GOOGLE_SIGN_IN_NEEDED: two-step verification' });
  });
});
