import { z } from 'zod';
import { exportUrl } from '../drive-url.js';
import { sliceText } from '../extract.js';
import { loadFile } from './read.js';
import { listOptions, page, pageMetadata } from './paged.js';
import { googleSignIn, resolveDriveLink, listDriveFolder, searchDrive } from '../google.js';
import { getGoogleStatus } from '../session.js';
import { driveRef, readRefSchema } from './refs.js';
import { toJson, ToolSet } from './common.js';
import { SIGN_IN_WAIT_MS } from './session.js';
import type { DriveEntry } from '../drive-url.js';

/** A Drive listing entry with what to do next: open a folder, or read a file. */
function withNextStep(e: DriveEntry) {
  return { ...e, ...(e.kind === 'folder' ? { next: 'Call list_drive_folder with this item’s url.' } : { read: driveRef(e.url) }) };
}

const listing = {
  ...pageMetadata, count: z.number(), items: z.array(z.record(z.unknown())), warnings: z.array(z.string()),
};
const folderSchema = {
  url: z.string().trim().min(1).describe('Drive folder link or ID.'),
  depth: z.number().int().min(1).max(4).optional().describe('Levels to include. Default 1, at most 20 folders.'),
  ...listOptions,
};
const searchSchema = {
  query: z.string().trim().min(1).describe('Words to find in Drive titles or text.'),
  kind: z.enum(['document', 'spreadsheets', 'presentation', 'folder', 'file', 'drawings', 'form']).optional(),
  folder: z.string().optional().describe('Only files directly in this folder URL or ID.'),
  modifiedAfter: z.string().datetime({ offset: true }).optional(),
  ...listOptions,
  limit: z.number().int().min(1).max(50).optional().describe('Default 25. Searches the first 50 Drive results.'),
};
const contextSchema = {
  url: z.string().trim().min(1).describe('Drive file URL or ID.'),
  detail: listOptions.detail,
  offset: z.number().int().nonnegative().optional().describe('Character offset in extracted text.'),
  maxChars: z.number().int().min(1).max(100000).optional(),
};

function entry(e: DriveEntry, summary: boolean) {
  return withNextStep(summary ? { id: e.id, title: e.title, kind: e.kind, url: e.url } : e);
}

export const driveTools = {
  get_drive_context: {
    description: 'Read a Drive file with its metadata, export formats and reusable read ref. Summary skips extraction. For folders use list_drive_folder.',
    schema: contextSchema,
    outputSchema: { id: z.string(), kind: z.string(), read: readRefSchema, formats: z.array(z.string()), text: z.string().optional(), ...pageMetadata },
    handler: async ({ url, detail, offset = 0, maxChars }: z.infer<z.ZodObject<typeof contextSchema>>) => {
      const ref = await resolveDriveLink(url);
      if (ref.kind === 'folder') throw new Error('Use list_drive_folder for folders.');
      const read = driveRef(url);
      const formats = [...new Set([exportUrl(ref), exportUrl(ref, 'pictures')].map((f) => f?.ext.slice(1) || 'original'))];
      const file = detail === 'summary' ? undefined : await loadFile(read, { preferCache: offset > 0 });
      if (typeof file === 'string') throw new Error(file);
      const text = file?.extracted.text ?? '';
      const { slice, next } = sliceText(text, offset, maxChars ?? (detail === 'full' ? 40000 : 8000));
      return toJson({
        ...ref, read, formats, filename: file?.filename, size: file?.size, parts: file?.extracted.parts,
        text: file && slice, total: text.length, returned: slice.length, hasMore: next !== null, nextOffset: next,
        next: 'Use read_file with asImages=true for layout or pass the read ref as an email attachment.',
      });
    },
  },
  list_drive_folder: {
    description: 'List Drive files and subfolders. Set depth for nested files. Use read refs with read_files or get_drive_context for one file.',
    schema: folderSchema,
    outputSchema: { ...listing, folder: z.string(), url: z.string() },
    handler: async (args: z.infer<z.ZodObject<typeof folderSchema>>) => {
      const folder = await listDriveFolder(args.url, args.depth);
      const legacy = args.limit === undefined && args.offset === undefined && args.detail === undefined && args.depth === undefined;
      const { items, ...meta } = page(folder.entries, legacy ? { limit: folder.entries.length } : args);
      return toJson({
        folder: folder.title, url: folder.url, ...meta, count: items.length, warnings: folder.warnings ?? [],
        items: items.map((e) => entry(e, args.detail === 'summary')),
      });
    },
  },
  search_drive: {
    description: 'Search school Drive by title or content. Filters and offsets apply to the first 50 results. Use get_drive_context, list_drive_folder or attach a read ref to an email.',
    schema: searchSchema, outputSchema: { ...listing, query: z.string() },
    handler: async (args: z.infer<z.ZodObject<typeof searchSchema>>) => {
      const ids = args.folder ? new Set((await listDriveFolder(args.folder)).entries.map((e) => e.id)) : undefined;
      const found = await searchDrive(args.query, 50);
      const warnings = found.length === 50 ? ['Only the first 50 results were searched. Narrow the query.'] : [];
      if (args.modifiedAfter && found.some((e) => !Number.isFinite(Date.parse(e.modified ?? '')))) warnings.push('Excluded results with unknown modification dates.');
      const filtered = found.filter((e) => (!ids || ids.has(e.id)) && (!args.kind || args.kind === e.kind)
        && (!args.modifiedAfter || Date.parse(e.modified ?? '') > Date.parse(args.modifiedAfter)));
      const { items, ...meta } = page(filtered, { ...args, limit: args.limit ?? 25 });
      return toJson({ query: args.query, ...meta, count: items.length, warnings, items: items.map((e) => entry(e, args.detail === 'summary')),
        note: filtered.length ? undefined : 'Nothing matched. Try fewer words or filters.' });
    },
  },

  google_sign_in: {
    description:
      `Sign in to the school Google account used by Drive, Gmail and contacts. Call it ` +
      `when a Google tool returns GOOGLE_SIGN_IN_NEEDED. "signed_in": retry the failed read. Check Sent before retrying a send. "in_progress": ` +
      `call google_sign_in again. If it fails, tell the user its message.`,
    schema: {},
    handler: async (): Promise<string> => {
      const result = await googleSignIn(SIGN_IN_WAIT_MS);
      return toJson({
        result,
        ...getGoogleStatus(),
        next: result === 'signed_in' ? 'Signed in to Google. Retry failed reads. Check Sent before retrying a send.' : 'Still signing in. Call google_sign_in again.',
      });
    },
  },
} satisfies ToolSet;
