import { z } from 'zod';
import { courseIdParam, resolveCourseId } from './common.js';
import { listOptions, page } from './paged.js';
import { client } from '../client.js';
import { toJson, ToolSet } from './common.js';
import { marshalEnrollments, RawEnrollment } from '../utils/marshal.js';

export const enrollmentTools = {
  get_classlist: {
    description: 'List course members visible to the student, with names, roles and emails when permitted. Filter by roleId and continue with nextOffset.',
    schema: { orgUnitId: courseIdParam, roleId: z.number().int().positive().optional(), ...listOptions },
    handler: async (args: { orgUnitId?: number; roleId?: number; offset?: number; limit?: number }): Promise<string> => {
      const rows = await client.getClasslist(resolveCourseId(args.orgUnitId)) as Array<{
        Identifier: string; DisplayName: string; Email?: string | null; RoleId?: number | null; ClasslistRoleDisplayName: string;
      }>;
      const members = rows.filter((r) => args.roleId === undefined || r.RoleId === args.roleId).map((r) => ({
        id: r.Identifier, name: r.DisplayName, roleId: r.RoleId, role: r.ClasslistRoleDisplayName, email: r.Email,
      }));
      return toJson(page(members, args));
    },
  },
  get_my_courses: {
    description: `Find past or inactive enrollments. Returns course IDs, names, codes, dates and access status. Use get_active_courses for this term.`,
    schema: {},
    handler: async (): Promise<string> => {
      const enrollments = await client.getMyEnrollments() as { Items: RawEnrollment[] };
      return toJson(marshalEnrollments(enrollments));
    },
  },
} satisfies ToolSet;
