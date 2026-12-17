import { client } from '../client.js';
import { courseIdParam, resolveCourseId, toJson, ToolSet } from './common.js';
import { marshalGrades, RawGrade } from '../utils/marshal.js';

export const gradeTools = {
  get_my_grades: {
    description: `Check scores and feedback for individual grade items. Use get_grade_breakdown for category weights and the released final grade.`,
    schema: {
      orgUnitId: courseIdParam,
    },
    handler: async (args: { orgUnitId?: number }): Promise<string> => {
      const orgUnitId = resolveCourseId(args.orgUnitId);
      const grades = await client.getMyGradeValues(orgUnitId) as RawGrade[];
      return toJson(marshalGrades(grades));
    },
  },
} satisfies ToolSet;
