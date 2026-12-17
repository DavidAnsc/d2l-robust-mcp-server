/**
 * File references: the one shape every listing tool uses to point at something readable.
 *
 * A ref is exactly the arguments read_file and read_files take, so an agent can copy it from
 * any listing (course content, a unit, an assignment's attachments, an announcement, a
 * search hit, a submission) straight into a read call, without working out which ids go where.
 *
 * To add a new kind of readable file: add its source to READ_SOURCES and ReadRef, give it a
 * builder below, then teach read.ts's download() and keyFor() how to fetch and cache it.
 */
import { z } from 'zod';
import { isDriveUrl } from '../drive-url.js';

/** Every place a file can be read from. read_file's `source` parameter takes one of these. */
export const READ_SOURCES = [
  'topic',
  'assignment_attachment',
  'submission_file',
  'feedback_file',
  'announcement_attachment',
  'overview_attachment',
  'url',
  'google_drive',
  'gmail_attachment',
] as const;

export type ReadSource = (typeof READ_SOURCES)[number];

export type ReadRef =
  | { source: 'topic'; orgUnitId: number; topicId: number }
  | { source: 'assignment_attachment'; orgUnitId: number; assignmentId: number; fileId: number }
  | { source: 'submission_file'; orgUnitId: number; assignmentId: number; submissionId: number; fileId: number }
  | { source: 'feedback_file'; orgUnitId: number; assignmentId: number; fileId: number; entityType?: 'user' | 'group'; entityId?: number }
  | { source: 'announcement_attachment'; orgUnitId: number; announcementId: number; fileId: number }
  | { source: 'overview_attachment'; orgUnitId: number }
  | { source: 'url'; url: string }
  | { source: 'google_drive'; url: string }
  | { source: 'gmail_attachment'; threadId: string; messageId: string; part: string };

export const gmailAttachmentRef = (threadId: string, messageId: string, part: string): ReadRef => ({
  source: 'gmail_attachment', threadId, messageId, part,
});

export const mailRefFields = {
  threadId: z.string().regex(/^[a-f0-9]{10,32}$/i).optional(),
  messageId: z.string().regex(/^[a-f0-9]{10,32}$/i).optional(),
  part: z.string().regex(/^\d+(?:\.\d+)*$/).optional(),
};

export const topicRef = (orgUnitId: number, topicId: number): ReadRef => ({ source: 'topic', orgUnitId, topicId });

export const driveRef = (url: string): ReadRef => ({ source: 'google_drive', url });

export const assignmentAttachmentRef = (orgUnitId: number, assignmentId: number, fileId: number): ReadRef => ({
  source: 'assignment_attachment',
  orgUnitId,
  assignmentId,
  fileId,
});

export const submissionFileRef = (orgUnitId: number, assignmentId: number, submissionId: number, fileId: number): ReadRef => ({
  source: 'submission_file',
  orgUnitId,
  assignmentId,
  submissionId,
  fileId,
});

/** `group` only for group assignments; a user's own feedback needs no entity. */
export const feedbackFileRef = (
  orgUnitId: number,
  assignmentId: number,
  fileId: number,
  group?: { entityType: 'group'; entityId?: number }
): ReadRef => ({ source: 'feedback_file', orgUnitId, assignmentId, fileId, ...group });

export const announcementAttachmentRef = (orgUnitId: number, announcementId: number, fileId: number): ReadRef => ({
  source: 'announcement_attachment',
  orgUnitId,
  announcementId,
  fileId,
});

export const overviewRef = (orgUnitId: number): ReadRef => ({ source: 'overview_attachment', orgUnitId });

/** How to read a content topic: a link to Google Drive is read from Drive, anything else through D2L. */
export function topicReadRef(orgUnitId: number, topic: { TopicId: number; Url?: string | null }): ReadRef {
  return isDriveUrl(topic.Url) ? driveRef(topic.Url!) : topicRef(orgUnitId, topic.TopicId);
}

const id = z.number().int().positive();

/** The zod shape of a ref, for tools that take one or many. */
export const readRefSchema = z
  .object({
    source: z.enum(READ_SOURCES),
    ...mailRefFields,
    orgUnitId: id.optional(),
    topicId: id.optional(),
    assignmentId: id.optional(),
    submissionId: id.optional(),
    fileId: id.optional(),
    entityId: id.optional(),
    entityType: z.enum(['user', 'group']).optional(),
    announcementId: id.optional(),
    url: z.string().optional(),
  })
  .describe('A file reference, copied from the "read" field of any listing tool.');
