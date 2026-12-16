/** Short-lived, unguessable links to Google exports, scoped to one HTTP server. */
import { randomBytes } from 'node:crypto';
import type { ServerResponse } from 'node:http';
import { z } from 'zod';
import { parseDriveUrl, viewUrl } from '../drive-url.js';
import { fetchDriveFile } from '../google.js';
import { maxFileBytes } from '../config.js';
import { MIME_BY_EXTENSION } from './files.js';
import { toJson, type ToolDef } from './common.js';

const lifetime = 5 * 60 * 1000;

export function driveExports(base: string) {
  const files = new Map<string, { data: Buffer; filename: string; type: string; expires: number }>();
  const tool: ToolDef = {
    description: 'Download a Google Doc or Slides deck. Default PDF preserves Google print layout. Use editable for DOCX or PPTX. Fetch downloadUrl with HTTPS GET within five minutes. Anyone with the link can download it, so keep it private. For inline page images use read_file with asImages=true.',
    schema: {
      url: z.string().describe('Google Docs or Slides link from search_drive or the user.'),
      format: z.enum(['pdf', 'editable']).optional(),
    },
    handler: async ({ url, format = 'pdf' }: { url: string; format?: 'pdf' | 'editable' }) => {
      const ref = parseDriveUrl(url);
      if (ref.published || (ref.kind !== 'document' && ref.kind !== 'presentation' && ref.kind !== 'unknown')) {
        throw new Error('Use a regular docs.google.com document or presentation link from search_drive.');
      }
      const pdf = format === 'pdf';
      let file = await fetchDriveFile(url, pdf ? 'pictures' : 'text');
      // Drive's open?id links can return the original Office file even for a PDF request.
      if (pdf && ref.kind === 'unknown' && typeof file !== 'string' && /\.(docx|pptx)$/i.test(file.filename)) {
        const kind = /\.pptx$/i.test(file.filename) ? 'presentation' : 'document';
        file = await fetchDriveFile(viewUrl({ kind, id: ref.id }), 'pictures');
      }
      if (typeof file === 'string' || !file.data.subarray(0, pdf ? 5 : 4).equals(Buffer.from(pdf ? '%PDF-' : 'PK\x03\x04'))) {
        throw new Error('Google did not return the requested export. Check sign-in and download permissions.');
      }
      const { data, filename } = file;
      const ext = filename.slice(filename.lastIndexOf('.')).toLowerCase();
      if (pdf ? ext !== '.pdf' : !['.docx', '.pptx'].includes(ext)) {
        throw new Error('Expected a Google document or presentation.');
      }
      let bytes = data.length;
      for (const entry of files.values()) bytes += entry.data.length;
      if (files.size >= 32 || bytes > 2 * maxFileBytes()) {
        throw new Error('Temporary download space is full. Retry in five minutes.');
      }
      const path = '/exports/' + randomBytes(32).toString('hex');
      const expires = Date.now() + lifetime;
      files.set(path, { data, filename, type: MIME_BY_EXTENSION[ext], expires });
      setTimeout(() => files.delete(path), lifetime).unref();
      return toJson({ filename, size: data.length, downloadUrl: new URL(path, base).href, expiresAt: new Date(expires).toISOString() });
    },
  };

  function serve(path: string, res: ServerResponse): void {
    const file = files.get(path);
    res.setHeader('Cache-Control', 'private, no-store');
    if (!file || Date.now() >= file.expires) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, {
      'Content-Type': file.type,
      'Content-Length': file.data.length,
      'Content-Disposition': "attachment; filename*=UTF-8''" + encodeURIComponent(file.filename).replace(/'/g, '%27'),
      'X-Content-Type-Options': 'nosniff',
    });
    res.end(file.data);
  }
  return { tool, serve };
}
