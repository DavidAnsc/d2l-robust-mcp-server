/**
 * What every tool module shares: the shape of a tool, the course parameter, and output helpers.
 *
 * A tool module exports one object of named tools (`export const fooTools = { ... } satisfies
 * ToolSet`); server.ts registers every entry under its key, which is the tool's MCP name.
 */
import * as fs from 'fs';
import * as path from 'path';
import { z, type ZodRawShape } from 'zod';
import { fileTooLargeError, maxFileBytes } from '../config.js';

export { resolveCourseId } from '../config.js';

/** Text or image blocks, as an MCP tool result carries them. */
export type ToolContent =
  | { type: 'text'; text: string }
  | { type: 'image'; data: string; mimeType: string };

/** One MCP tool: what the model reads, the arguments it takes, and what runs. */
export interface ToolDef {
  description: string;
  schema: ZodRawShape;
  outputSchema?: ZodRawShape;
  // Each module types its own args; the SDK validates them against `schema` before the call.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  handler: (args: any) => Promise<string | ToolContent[]>;
}

/** A module's tools, keyed by tool name. */
export type ToolSet = Record<string, ToolDef>;

/** One day, in milliseconds. */
export const DAY_MS = 24 * 60 * 60 * 1000;

/** The optional course parameter every course-scoped tool takes. */
export const courseIdParam = z
  .number()
  .int()
  .positive()
  .optional()
  .describe('The course ID (orgUnitId from get_my_courses). Optional if D2L_COURSE_ID is set.');

/** Pretty JSON for tool output. */
export const toJson = (value: unknown): string => JSON.stringify(value, null, 2);

/** A file a caller hands over: a path on this machine, or its bytes as base64 with a name. */
export interface GivenFile {
  path?: string;
  filename?: string;
  contentBase64?: string;
}

/** The schema for one GivenFile; `what` says what the file is for ("submit", "attach"). */
export const givenFileSchema = (what: string) =>
  z.object({
    path: z.string().optional().describe('Path of a file on this machine.'),
    filename: z.string().optional().describe(`Name to ${what} the file as (required with contentBase64; defaults to the path's name).`),
    contentBase64: z.string().optional().describe("The file's bytes, base64-encoded, instead of a path."),
  });

/**
 * Read files given by path or as base64, refusing empty ones and ones over D2L_MAX_FILE_MB.
 * `allowLocalFiles`: whether paths on this machine may be read (off for remote HTTP clients).
 */
export function loadGivenFiles(files: GivenFile[], allowLocalFiles: boolean): Array<{ filename: string; data: Buffer }> {
  const limit = maxFileBytes();
  return files.map((f) => {
    let data: Buffer;
    let filename: string;
    if (f.contentBase64 !== undefined) {
      if (!f.filename) throw new Error('A file given as contentBase64 needs a filename.');
      data = Buffer.from(f.contentBase64, 'base64');
      filename = f.filename;
    } else if (f.path) {
      if (!allowLocalFiles) throw new Error('Local file paths are off on this server; send the file as filename + contentBase64.');
      data = fs.readFileSync(f.path);
      filename = f.filename || path.basename(f.path);
    } else {
      throw new Error('Each file needs a path or contentBase64.');
    }
    if (!data.length) throw new Error(`${filename} is empty.`);
    if (data.length > limit) throw fileTooLargeError(filename);
    return { filename, data };
  });
}
