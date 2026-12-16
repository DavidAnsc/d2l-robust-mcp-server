/**
 * draft_email and send_email: email from the school Gmail account, through the browser (gmail.ts).
 * find_contacts: Gmail's address suggestions (contacts.ts), which also fill in recipients
 * given by name.
 *
 * Like submit_assignment, draft and send act as the user, so server.ts registers these apart
 * from the read-only tools, and D2L_EMAIL=off leaves them out. `allowLocalFiles`: whether
 * attachments may be read from this machine's disk by path (off for remote HTTP clients).
 */
import { basename } from 'node:path';
import { z } from 'zod';
import { Contact, findContacts, MAX_CONTACTS, pickContact } from '../contacts.js';
import { composeEmail, MailAction, type MailAttachment } from '../gmail.js';
import { describeMessage, mailMessage, MAX_RECIPIENTS, splitRecipients } from '../mail-message.js';
import { fetchDriveFile } from '../google.js';
import type { MailUploads } from './upload.js';
import { GivenFile, givenFileSchema, loadGivenFiles, toJson, ToolDef } from './common.js';

type EmailAttachment = GivenFile & { driveUrl?: string; uploadId?: string };

interface EmailArgs {
  to: string | string[];
  cc?: string | string[];
  bcc?: string | string[];
  subject: string;
  body: string;
  attachments?: EmailAttachment[];
}

const addresses = (what: string) =>
  z
    .union([z.string(), z.array(z.string())])
    .describe(
      `${what}: one address, a comma-separated list, or an array. "Name <a@b.com>" is fine, and a bare name ` +
        `(e.g. "Kristy Miller") is filled in from the school Gmail contacts when exactly one person matches.`
    );

const describeContact = (c: Contact) => `${c.name} <${c.emails[0]}>`;

/**
 * Recipients given by name (no @) swapped for their address, looked up like Gmail's To box
 * does. Throws, before anything is written, when a name matches nobody or more than one person.
 */
async function fillAddresses(args: EmailArgs): Promise<{ to: string[]; cc: string[]; bcc: string[]; filled: Record<string, string> }> {
  const fields = { to: splitRecipients(args.to), cc: splitRecipients(args.cc), bcc: splitRecipients(args.bcc) };
  // One lookup per name, however it is capitalised.
  const byKey = new Map<string, string>();
  for (const r of Object.values(fields).flat()) if (!r.includes('@') && !byKey.has(r.toLowerCase())) byKey.set(r.toLowerCase(), r);
  const names = [...byKey.values()];
  const filled: Record<string, string> = {};
  if (names.length) {
    const found = await findContacts(names);
    names.forEach((name, i) => {
      const contacts = found[i];
      const one = pickContact(name, contacts);
      if (one) {
        filled[name] = describeContact(one);
        return;
      }
      if (!contacts.length) throw new Error(`No contact matches "${name}". Give the email address, or try find_contacts with another spelling.`);
      throw new Error(`"${name}" matches more than one contact: ${contacts.map(describeContact).join(', ')}. Give the address of the one meant.`);
    });
  }
  const fill = (list: string[]) => list.map((r) => (r.includes('@') ? r : filled[byKey.get(r.toLowerCase())!]));
  return { to: fill(fields.to), cc: fill(fields.cc), bcc: fill(fields.bcc), filled };
}

function emailSchema(allowLocalFiles: boolean, uploads?: MailUploads) {
  const file = givenFileSchema('attach');
  const attachment = uploads || allowLocalFiles
    ? file.omit({ contentBase64: true }).extend({ filename: z.string().optional().describe('Optional attachment name for a path.') }).strict()
    : file;
  return {
    to: addresses('Recipients'),
    cc: addresses('Cc').optional(),
    bcc: addresses('Bcc').optional(),
    subject: z.string().min(1).describe('Subject line.'),
    body: z.string().min(1).describe('The message, as plain text. Line breaks are kept; the Gmail signature stays below it.'),
    attachments: z
      .array(attachment.extend({
        ...(uploads ? { uploadId: z.string().min(1).optional().describe('Use alone after prepare_email_upload and successful PUT. Preferred for local files.') } : {}),
        driveUrl: z.string().trim().min(1).optional().describe('File URL or ID from search_drive or list_drive_folder. Docs, Sheets and Slides export as PDF. Other files keep their format.'),
      }))
      .max(10)
      .optional()
      .describe(
        uploads && !allowLocalFiles
          ? 'Use {uploadId} after prepare_email_upload and a successful PUT, or {driveUrl} for a Drive file. A client path only requests upload instructions.'
          : allowLocalFiles
          ? 'Use driveUrl or a local path per attachment.'
          : 'Use driveUrl or filename + contentBase64 per attachment. Local paths are off.'
      ),
  };
}

/** Older connectors can submit a client path to request an upload link. */
function prepareClientUploads(attachments: EmailAttachment[], uploads: MailUploads) {
  const pending = [];
  for (const [index, file] of attachments.entries()) {
    if (!file.path || file.contentBase64 !== undefined || file.driveUrl !== undefined || file.uploadId !== undefined) continue;
    if (file.path.startsWith('upload:')) continue;
    const filename = file.filename || basename(file.path.replace(/\\/g, '/'));
    const { uploadUrl, uploadId, expiresAt } = uploads.prepare(filename);
    pending.push({ index, filename, uploadUrl, uploadId, expiresAt, replacement: { path: 'upload:' + uploadId } });
  }
  if (!pending.length) return undefined;
  return {
    result: 'upload_required',
    sent: false,
    drafted: false,
    pending,
    next: 'Nothing was sent or drafted. PUT each raw file to its private uploadUrl with curl --fail --upload-file. After HTTP 201 replace each attachment at its zero-based index with its replacement object and call the same tool again. Keep URLs and IDs private.',
  };
}

async function loadEmailAttachments(
  attachments: EmailAttachment[],
  allowLocalFiles: boolean,
  uploads?: MailUploads
): Promise<MailAttachment[]> {
  const files: MailAttachment[] = [];
  for (const attachment of attachments) {
    if (uploads && !allowLocalFiles && attachment.path?.startsWith('upload:') && attachment.contentBase64 === undefined && attachment.driveUrl === undefined && attachment.uploadId === undefined) {
      files.push(uploads.get(attachment.path.slice('upload:'.length)));
      continue;
    }
    if (attachment.uploadId !== undefined) {
      if (!uploads || Object.keys(attachment).length !== 1) throw new Error('Use uploadId alone on a server with email uploads enabled.');
      files.push(uploads.get(attachment.uploadId));
      continue;
    }
    if (attachment.driveUrl === undefined) {
      files.push(...loadGivenFiles([attachment], allowLocalFiles));
      continue;
    }
    if (attachment.path !== undefined || attachment.contentBase64 !== undefined) {
      throw new Error('Use driveUrl alone, without path or contentBase64.');
    }
    const file = await fetchDriveFile(attachment.driveUrl, 'pictures');
    if (typeof file === 'string' || !file.data.length || /^text\/html/i.test(file.contentType)) {
      throw new Error('Drive did not return a downloadable attachment. Check the file link and permissions.');
    }
    const filename = attachment.filename || file.filename;
    if (/\.pdf$/i.test(filename) && file.data.subarray(0, 5).toString() !== '%PDF-') {
      throw new Error('Drive did not return a PDF. Try the direct Google Docs or Slides link.');
    }
    files.push({ filename, data: file.data });
  }
  return files;
}

function emailHandler(action: MailAction, allowLocalFiles: boolean, uploads?: MailUploads) {
  return async (args: EmailArgs): Promise<string> => {
    const attachments = args.attachments ?? [];
    if (uploads && !allowLocalFiles) {
      const uploadRequest = prepareClientUploads(attachments, uploads);
      if (uploadRequest) return toJson(uploadRequest);
    }
    const files = await loadEmailAttachments(attachments, allowLocalFiles, uploads);
    const { filled, ...recipients } = await fillAddresses(args);
    const message = mailMessage({ ...args, ...recipients });
    const result = await composeEmail(message, files, action);
    const attached = files.filter((f) => !result.driveLinks?.includes(f.filename)).map((f) => `${f.filename} (${(f.data.length / 1024).toFixed(1)} KB)`);
    const summary = {
      ...describeMessage(message),
      ...(Object.keys(filled).length ? { filledFromContacts: filled } : {}),
      ...(result.driveLinks?.length ? { convertedToDriveLinks: result.driveLinks } : {}),
      ...(attached.length ? { attachments: attached } : {}),
    };
    if (action === 'draft') {
      return toJson({
        result: 'drafted',
        ...summary,
        inDrafts: result.found,
        gmail: result.url,
        next: 'The draft is in Gmail\'s Drafts for the user to review and send. Call send_email only if they ask you to send it.',
      });
    }
    return toJson({
      result: 'sent',
      ...summary,
      inSent: result.found,
      gmail: result.url,
      ...(result.found
        ? {}
        : { note: 'Gmail took the message, but it did not show in Sent yet. Ask the user to check Sent before sending it again.' }),
    });
  };
}

/** The email tools, keyed by MCP name. */
export function emailTools(allowLocalFiles: boolean, uploads?: MailUploads): Record<'find_contacts' | 'draft_email' | 'send_email', ToolDef> {
  return {
    find_contacts: {
      description:
        `Look up email addresses in the user's school Gmail: their contacts and the school directory, the same ` +
        `suggestions Gmail's To box shows. Give a name or part of one (e.g. "Miller"). Returns each person's name ` +
        `and addresses, best match first. Use it to check who a name means before draft_email or send_email.`,
      schema: {
        query: z.string().min(1).describe('A name, or the start of a name or address.'),
        limit: z.number().int().min(1).max(MAX_CONTACTS).optional().describe('Most people to return (default 8).'),
      },
      handler: async (args: { query: string; limit?: number }): Promise<string> => {
        const [contacts] = await findContacts([args.query.trim()], args.limit ?? 8);
        return toJson({
          query: args.query,
          contacts,
          ...(contacts.length ? {} : { note: 'Nobody matched. Try a shorter part of the name, or ask the user for the address.' }),
        });
      },
    },
    draft_email: {
      description:
        `Write an email in the user's school Gmail and save it in Drafts without sending it, so they can review it ` +
        `(e.g. a message to a teacher about an assignment). Up to ${MAX_RECIPIENTS} recipients and 10 attachments. ` +
        `Returns whether Gmail shows it in Drafts. Prefer this over send_email unless the user asked to send.`,
      schema: emailSchema(allowLocalFiles, uploads),
      handler: emailHandler('draft', allowLocalFiles, uploads),
    },
    send_email: {
      description:
        `Send an email from the user's school Gmail account. This really sends it and can't be undone, so only call it ` +
        `when the user has asked to send, after showing them the recipients, subject, body and attachments and getting ` +
        `their OK. If Gmail converts an attachment to Drive, Send may grant the sole recipient Viewer access to that file. ` +
        `A recipient given by name is filled in from contacts: look it up with find_contacts first and show the ` +
        `user the address. To let them review first, use draft_email. Returns whether the message shows in Sent; if it doesn't, ` +
        `don't send again without asking.`,
      schema: emailSchema(allowLocalFiles, uploads),
      handler: emailHandler('send', allowLocalFiles, uploads),
    },
  };
}
