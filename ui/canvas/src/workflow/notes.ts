import type { Workflow } from "./model";

export type Question = { arrow: string; question: string };
export type Notes = Record<string, string>; // arrow id to its note

/** The arrows from step to step; dotted lines cannot be unclear. */
const ways = (w: Workflow) => w.edges.filter((e) => !e.dotted);

/** What the arrows say, to tell whether they changed since they were last checked. */
export const arrowsOf = (w: Workflow) =>
  JSON.stringify(
    ways(w)
      .map((e) => [e.from, e.to, e.label.trim()])
      .sort(),
  );

/** Only a choice or a loop can be unclear. */
export const worthChecking = (w: Workflow) => ways(w).some((e) => e.loop || ways(w).some((f) => f !== e && f.from === e.from));

export const withNotes = (w: Workflow, notes: Notes): Workflow => ({
  ...w,
  edges: w.edges.map((e) => (e.id in notes ? { ...e, label: notes[e.id].trim() } : e)),
});
