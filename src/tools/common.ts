/**
 * What every tool module shares: the shape of a tool, the course parameter, and output helpers.
 *
 * A tool module exports one object of named tools (`export const fooTools = { ... } satisfies
 * ToolSet`); server.ts registers every entry under its key, which is the tool's MCP name.
 */
import { z, type ZodRawShape } from 'zod';

export { resolveCourseId } from '../config.js';

/** Text or image blocks, as an MCP tool result carries them. */
export type ToolContent =
  | { type: 'text'; text: string }
  | { type: 'image'; data: string; mimeType: string };

/** One MCP tool: what the model reads, the arguments it takes, and what runs. */
export interface ToolDef {
  description: string;
  schema: ZodRawShape;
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
