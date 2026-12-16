/** Short-lived, single-use PUT links keep attachment bytes out of the MCP client. */
import { randomBytes } from 'node:crypto';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { z } from 'zod';
import { maxFileBytes } from '../config.js';
import { toJson, type ToolDef } from './common.js';

interface Slot {
  filename: string;
  size?: number;
  expires: number;
  busy?: boolean;
  data?: Buffer;
}

export type MailUploads = ReturnType<typeof mailUploads>;

export function mailUploads(base: string) {
  const slots = new Map<string, Slot>();
  function prepare(filename: string, size?: number) {
    if (!filename || filename.length > 255 || /[/\\\x00-\x1f]/.test(filename) || filename === '.' || filename === '..') {
      throw new Error('Provide a valid attachment filename.');
    }
    let reserved = size ?? 0;
    for (const slot of slots.values()) reserved += slot.size ?? 0;
    if (slots.size >= 32 || reserved > 2 * maxFileBytes()) throw new Error('Temporary upload space is full. Retry in 15 minutes.');
    const uploadId = randomBytes(32).toString('hex');
    const lifetime = 15 * 60 * 1000;
    const expires = Date.now() + lifetime;
    slots.set(uploadId, { filename, size, expires });
    setTimeout(() => slots.delete(uploadId), lifetime).unref();
    return { uploadId, uploadUrl: new URL('/mail-uploads/' + uploadId, base).href, expiresAt: new Date(expires).toISOString() };
  }

  const tool: ToolDef = {
    description: 'Prepare a local email attachment without Base64. PUT the raw file with Content-Length to the private uploadUrl using an HTTP client (e.g. curl --upload-file). After HTTP 201 pass only {uploadId} in draft_email or send_email attachments. Expires in 15 minutes. Does not send mail.',
    schema: {
      filename: z.string().min(1).max(255),
      size: z.number().int().positive().max(maxFileBytes()).describe('Exact file size in bytes.'),
    },
    handler: async ({ filename, size }: { filename: string; size: number }) => toJson(prepare(filename, size)),
  };

  function reserve(slot: Slot, size: number): boolean {
    if (!Number.isSafeInteger(size) || size <= 0 || size > maxFileBytes()) return false;
    if (slot.size !== undefined) return slot.size === size;
    let reserved = size;
    for (const other of slots.values()) reserved += other.size ?? 0;
    if (reserved > 2 * maxFileBytes()) return false;
    slot.size = size;
    return true;
  }

  async function put(id: string, req: IncomingMessage, res: ServerResponse): Promise<void> {
    const slot = slots.get(id);
    if (!slot || slot.expires <= Date.now()) {
      res.writeHead(404).end();
      return;
    }
    const size = Number(req.headers['content-length']);
    if (slot.busy || slot.data || !Number.isSafeInteger(size) || size <= 0 || (slot.size !== undefined && size !== slot.size)) {
      res.writeHead(slot.busy || slot.data ? 409 : 400).end();
      return;
    }
    if (!reserve(slot, size)) {
      res.writeHead(413).end();
      return;
    }
    slot.busy = true;
    try {
      const data = Buffer.alloc(size);
      let offset = 0;
      for await (const chunk of req) offset += chunk.copy(data, offset);
      if (offset !== slot.size || slot.expires <= Date.now()) {
        res.writeHead(400).end();
        return;
      }
      slot.data = data;
      res.writeHead(201).end();
    } finally {
      slot.busy = false;
    }
  }

  function get(id: string) {
    const slot = slots.get(id);
    if (!slot?.data || slot.expires <= Date.now()) throw new Error('Email upload missing, incomplete or expired. Use prepare_email_upload again.');
    return { filename: slot.filename, data: slot.data };
  }

  return { tool, prepare, put, get };
}
