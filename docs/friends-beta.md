# Friends beta — feature ideas

The first win should be answering **“What do I still have to do this week?”** within five minutes of setup. If friends trust that answer, they have a reason to come back tomorrow.

Start with one local install per person. The current HTTP server uses a single school session. Sharing its URL and credentials would give friends access to the same account.

## Before inviting anyone

1. **Make the first install read-only for school accounts.** The README opens with “read-only,” but the server registers assignment submission and enables email by default. Give the starter configuration separate switches for email and submission, both off. Show which actions are enabled at setup and make the README match. Verify disabled tools are absent from the client's tool list.
2. **Walk through setup once.** Ask for the school's Brightspace address, open Chrome for sign-in, then show the detected courses and timezone. Let students uncheck old courses using the existing active-course override. Generate a client configuration they can copy. Finish with a live query for this week's deadlines.
3. **Make support easy.** Add a `doctor` command that checks Node, Chrome, the saved login and course access. Give one next step for each failure. Include a shareable report with only versions, check results and error codes. Keep names, course titles, paths, cookies and tokens out.

## Build first — a weekly work list

`whats_new` already finds deadlines across courses. The missing piece is separating work that needs attention from work already handed in.

> **Illustrative result for Wednesday**
>
> - **Start today** · Biology lab report due Friday at 4 pm. No submission found. [Open assignment]
> - **Check date** · English essay due Thursday in D2L. Tuesday's announcement says Monday. [Compare sources]
> - **Submitted** · Physics worksheet handed in yesterday at 8:14 pm. [View attempt]
> - **Couldn’t verify** · Chemistry quiz attempts are hidden. [Open quiz]

Prototype this as a prompt using `whats_new`, `get_assignment_submissions`, `get_quiz` and `find_related`. Check only items in the requested window. Group duplicate calendar and assignment entries by linked ID. Show due dates separately from closing times. Treat hidden attempts, blocked courses and offline hand-ins as unknown. Never silently replace a posted deadline with a date inferred from prose.

Add a dedicated tool only if the prompt repeatedly misses items or makes too many calls. Test against a week with a resubmission, an extension, a blocked course and two similarly named assignments.

## Try next

| Student question | Smallest useful version | Effort |
| --- | --- | --- |
| “Did anything change since I last checked?” | Extend `whats_new` with a local snapshot of due dates and attachment IDs. Show old and new values. Preserve the last good snapshot when a course fails to load. | Medium |
| “I missed Tuesday. Where do I start?” | Extend `catch-up` with a time budget. Pick the most relevant reading, slides and practice task. Cite pages and label estimated times. | Small |
| “Am I making the same mistake again?” | Add a prompt that compares feedback from two graded assignments with the next rubric. Turn recurring comments into a short checklist linked to the original feedback. | Small |
| “Can I put these dates on my phone?” | Export a local calendar file with stable event IDs, course names and source links. Explain that imported dates can go stale. | Medium |

## Pilot with three friends

Watch each person set up from scratch without coaching. Time the first useful answer, then compare the weekly list with Brightspace together. Ask what they checked manually afterward and which question they came back to ask later. Collect observations without saving anyone's coursework or chat history.

**Decision after one week** — If setup takes longer than five minutes, fix the step where people stalled. If the list misses a deadline or wrongly marks work complete, fix that before adding features. Otherwise, build the next idea friends actually asked for twice.
