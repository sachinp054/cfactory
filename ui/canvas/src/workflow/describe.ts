import { howOf, type Step, type Workflow } from "./model";

export type Written = { step: string; how: string }[];

const aboutOf = (s: Step) => `${s.title.trim()}\n${s.goal.trim()}`;

/** The boxes to write a How for: none yet, or written for a goal that has since changed. */
export const toDescribe = (w: Workflow) =>
  w.nodes.filter((s) => {
    if (s.kind !== "agent" || !(s.title.trim() || s.goal.trim())) return false;
    return !howOf(s) || (s.details.howFor !== undefined && s.details.howFor !== aboutOf(s));
  });

/** Puts in what the AI wrote, noting which goal each was written for. */
export const withHow = (w: Workflow, written: Written): Workflow => ({
  ...w,
  nodes: w.nodes.map((s) => {
    const found = written.find((x) => x.step === s.id);
    return found ? { ...s, details: { ...s.details, how: found.how.trim(), howFor: aboutOf(s) } } : s;
  }),
});

/** A How the author typed. It is theirs: it is never written over. Cleared, it is written afresh. */
export const withOwnHow = (s: Step, how: string): Step => {
  const details = { ...s.details, how };
  delete (details as Record<string, unknown>).howFor;
  return { ...s, details };
};
