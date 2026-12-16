import type { MailUploads } from './tools/upload.js';
import { createRequire } from 'module';
import { McpServer } from '@modelcontextprotocol/sdk/server/mcp.js';
import type { CallToolResult } from '@modelcontextprotocol/sdk/types.js';
import { assignmentTools, submitTool } from './tools/dropbox.js';
import { contentTools } from './tools/content.js';
import { gradeTools } from './tools/grades.js';
import { calendarTools } from './tools/calendar.js';
import { newsTools } from './tools/news.js';
import { enrollmentTools } from './tools/enrollments.js';
import { fileTools } from './tools/files.js';
import { sessionTools } from './tools/session.js';
import { readTools } from './tools/read.js';
import type { ToolDef, ToolSet } from './tools/common.js';
import { studyTools } from './tools/study.js';
import { courseworkTools } from './tools/coursework.js';
import { acrossTools } from './tools/across.js';
import { driveTools } from './tools/drive.js';
import { interactiveTools } from './tools/interactive.js';
import { emailTools } from './tools/gmail.js';
import { emailEnabled } from './config.js';
import { GoogleSignInNeededError, SessionExpiredError } from './session.js';
import { registerPrompts, registerResources } from './prompts.js';

const pkg = createRequire(import.meta.url)('../package.json') as { version: string };
export const VERSION = pkg.version;

export interface ServerOptions {
  /** Register download_file (it writes files to this machine's disk). Default true. */
  enableDownload?: boolean;
  exportTool?: ToolDef;
  uploads?: MailUploads;
}

/** Every tool that only reads from Brightspace. */
const readOnlyTools: ToolSet = {
  ...assignmentTools,
  ...contentTools,
  ...gradeTools,
  ...calendarTools,
  ...newsTools,
  ...enrollmentTools,
  ...sessionTools,
  ...readTools,
  ...studyTools,
  ...courseworkTools,
  ...acrossTools,
  ...driveTools,
  ...interactiveTools,
};

/** First line of an error, without terminal colour codes (browser drivers add call logs and ANSI codes). */
export function cleanMessage(message: string): string {
  // eslint-disable-next-line no-control-regex
  return message.replace(/\u001b\[[0-9;]*m/g, '').split('\nCall log:')[0].trim();
}

/**
 * Turn a thrown error into a tool result the model can read and relay.
 * An expired session gets a fixed prefix so a scheduled task can detect it.
 */
export function errorResult(error: unknown): CallToolResult {
  if (error instanceof GoogleSignInNeededError) {
    return { isError: true, content: [{ type: 'text', text: `GOOGLE_SIGN_IN_NEEDED: ${error.message}` }] };
  }
  if (error instanceof SessionExpiredError) {
    return { isError: true, content: [{ type: 'text', text: `SESSION_EXPIRED: ${error.message}` }] };
  }
  const message = cleanMessage(error instanceof Error ? error.message : String(error));
  return { isError: true, content: [{ type: 'text', text: `Error: ${message}` }] };
}

function register(server: McpServer, name: string, tool: ToolDef): void {
  server.tool(name, tool.description, tool.schema, async (args: unknown): Promise<CallToolResult> => {
    try {
      const out = await tool.handler(args);
      return { content: typeof out === 'string' ? [{ type: 'text', text: out }] : out };
    } catch (error) {
      return errorResult(error);
    }
  });
}

/** Sent to every client when it connects: how the tools fit together. */
export const INSTRUCTIONS = `Access to the user's D2L Brightspace courses: reading everything, submitting files to assignments, and drafting or sending email from the school Gmail.

How the tools fit together:
- Find: get_active_courses (this term) gives orgUnitIds. get_course_content or list_unit_items show what a course or unit holds; get_assignments, get_announcements, get_quizzes, get_discussions list those areas; search_course finds where something is mentioned; whats_new shows recent changes across courses.
- Read: anything with text carries a "read" ref. Pass refs to read_files (up to 20 per call) or read_file (one file, long ones in parts, or asImages=true for pictures of slides and pages). Read what is relevant rather than everything.
- Interactive content (SCORM, e.g. Articulate Rise/Storyline; topics of kind "scorm") has no file: read it with read_interactive, using steps to go through multi-screen content.
- Submitting: submit_assignment hands in files for real. Only use it when the user asks, after confirming the assignment and files with them.
- Assignment guides: get_assignment (instructions, rubric, weight, attachments) + find_related (content and announcements about it) + get_assignment_submissions (feedback).
- Google Drive: course items that link to Google Docs/Sheets/Slides/Drive files have read refs with source "google_drive"; use read_file with asImages=true for layout, or export_google_file when available for a downloadable PDF or editable copy. list_drive_folder lists a Drive folder; search_drive searches the user's school Drive. Google sign-in is automatic. If Drive, Gmail or contacts return GOOGLE_SIGN_IN_NEEDED, call google_sign_in. While it returns in_progress, call it again. After signed_in, retry the original call. If Gmail could already have sent the message, check Sent before any retry.
- Email: draft_email saves a message in the user's school Gmail Drafts for them to review; send_email sends it for real. Only send when the user asks, after confirming recipients, subject, body and attachments with them. A recipient can be given by name; find_contacts looks names up in the school Gmail contacts and directory (check the address with the user before sending). For local attachments use prepare_email_upload when available, PUT the raw file, then attach its uploadId. For Drive attachments use driveUrl with a file URL or ID from search_drive or list_drive_folder. Teachers' addresses are also often in course announcements or the course overview.
- Study guides: list_unit_items for the units, then read_files on the lecture slides, notes and worksheets; get_course_overview and get_quizzes for what a test covers.
Parts of the API can be off for students at some schools; tools then say "not available to students at this school" and carry on. If a tool fails with SESSION_EXPIRED, times out or returns nothing, call sign_in_again before giving up: on "signed_in" retry the failed call; on "in_progress" call sign_in_again again. Only if sign_in_again itself fails with SESSION_EXPIRED must the user log in again (d2l-mcp-auth); pass on its message.`;

export function createServer(options: ServerOptions = {}): McpServer {
  const server = new McpServer({ name: 'd2l-brightspace', version: VERSION }, { instructions: INSTRUCTIONS });
  for (const [name, tool] of Object.entries(readOnlyTools)) register(server, name, tool);
  if (options.exportTool) register(server, 'export_google_file', options.exportTool);
  if (options.enableDownload ?? true) register(server, 'download_file', fileTools.download_file);
  register(server, 'submit_assignment', submitTool(options.enableDownload ?? true));
  if (emailEnabled()) {
    if (options.uploads) register(server, 'prepare_email_upload', options.uploads.tool);
    for (const [name, tool] of Object.entries(emailTools(options.enableDownload ?? true, options.uploads))) register(server, name, tool);
  }
  registerPrompts(server);
  registerResources(server);
  return server;
}
