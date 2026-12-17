import { client } from '../client.js';
import { toJson, ToolSet } from './common.js';
import { marshalEnrollments, RawEnrollment } from '../utils/marshal.js';

export const enrollmentTools = {
  get_my_courses: {
    description: `Find past or inactive enrollments. Returns course IDs, names, codes, dates and access status. Use get_active_courses for this term.`,
    schema: {},
    handler: async (): Promise<string> => {
      const enrollments = await client.getMyEnrollments() as { Items: RawEnrollment[] };
      return toJson(marshalEnrollments(enrollments));
    },
  },
} satisfies ToolSet;
