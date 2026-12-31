export type Kind = "agent" | "command" | "approval";

export type Step = {
  id: string;
  title: string;
  goal: string;
  x: number;
  y: number;
  kind: Kind;
  details: Record<string, unknown>;
};

export type Side = "left" | "top" | "right" | "bottom";

export type Arrow = {
  id: string;
  from: string;
  to: string;
  label: string;
  loop: boolean;
  maxRetries?: number;
  /** A write to a file or a read of it, never the way on. */
  dotted?: boolean;
  /** The sides of the boxes it was drawn between; how it looks, not what it does. */
  fromSide?: Side;
  toSide?: Side;
};

export type Workflow = { name: string; nodes: Step[]; edges: Arrow[]; /** The author's own rules for every step. */ rules?: string };

/** The fuller description of how to meet a step's goal, if there is one. */
export const howOf = (s: Step) => (typeof s.details.how === "string" ? s.details.how.trim() : "");

export const DEFAULT_RETRIES = 3;

/** A box with a dotted line coming in and no solid one is a file that steps write to, not a step. */
export const isFile = (w: Workflow, id: string) =>
  w.edges.some((e) => e.dotted && e.to === id) && !w.edges.some((e) => !e.dotted && (e.from === id || e.to === id));

const stem = (s: Step) =>
  s.title
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean)
    .join("-")
    .toLowerCase() || s.id;
export const fileName = (s: Step) => `${stem(s)}.md`;

/** The drawing without its files and dotted lines: what runs, and in what order. */
const flowOf = (w: Workflow): Workflow => ({
  ...w,
  nodes: w.nodes.filter((n) => !isFile(w, n.id)),
  edges: w.edges.filter((e) => !e.dotted),
});

/** The steps nothing leads to; when every step is led to, the first one drawn. */
const entries = (w: Workflow) => {
  const free = w.nodes.filter((n) => !w.edges.some((e) => e.to === n.id));
  return free.length ? free : w.nodes.slice(0, 1);
};

/** Walks from the entry steps. An arrow back to a step still being walked closes a loop. */
function walk(drawing: Workflow) {
  const w = flowOf(drawing);
  const loops = new Set<string>();
  const done: string[] = [];
  const state = new Map<string, "open" | "done">();
  const visit = (id: string) => {
    state.set(id, "open");
    for (const e of w.edges.filter((e) => e.from === id)) {
      if (state.get(e.to) === "open") loops.add(e.id);
      else if (!state.has(e.to)) visit(e.to);
    }
    state.set(id, "done");
    done.push(id);
  };
  // Reversed, so that the reversed finishing order follows the order the boxes and arrows were drawn.
  for (const n of entries(w).reverse()) if (!state.has(n.id)) visit(n.id);
  return { loops, order: done.reverse(), reached: state };
}

export function validate(w: Workflow): string[] {
  const errors: string[] = [];
  const ids = [...w.nodes, ...w.edges].map((x) => x.id);
  for (const id of new Set(ids.filter((id, i) => ids.indexOf(id) !== i))) errors.push(`Duplicate id: ${id}`);
  const known = new Set(w.nodes.map((n) => n.id));
  for (const e of w.edges) {
    if (!known.has(e.from) || !known.has(e.to)) errors.push(`Arrow ${e.id} does not join two steps`);
  }
  if (errors.length) return errors;
  const flow = flowOf(w);
  if (!entries(flow).length) return ["Add a step first"];
  const named = (id: string) => w.nodes.find((n) => n.id === id)!.title || id;
  for (const e of w.edges.filter((e) => e.dotted && isFile(w, e.from) === isFile(w, e.to))) {
    errors.push(`The dotted line from "${named(e.from)}" to "${named(e.to)}" must join a step and a file (a box with only dotted lines)`);
  }
  for (const file of w.nodes.filter((n) => isFile(w, n.id))) {
    // These are taken: by the order itself, by a step's handover, and by the reply.
    if (["order", "outcome", "summary"].includes(stem(file)) || flow.nodes.some((n) => n.id === stem(file))) {
      errors.push(`Give "${file.title || file.id}" another name`);
    }
  }
  const { reached } = walk(w);
  for (const n of flow.nodes) {
    if (!reached.has(n.id)) errors.push(`Step "${n.title || n.id}" cannot be reached from an entry step`);
  }
  return errors;
}

export function markLoops(w: Workflow): Workflow {
  const { loops } = walk(w);
  return {
    ...w,
    edges: w.edges.map(({ maxRetries, ...e }) =>
      loops.has(e.id) ? { ...e, loop: true, maxRetries: maxRetries ?? DEFAULT_RETRIES } : { ...e, loop: false },
    ),
  };
}

const line = (text: string) => text.replace(/\s+/g, " ").trim();

/** The steps in the order they run, each with what the drawing says about it. */
export function stages(input: Workflow) {
  const marked = markLoops(input);
  const w = flowOf(marked);
  const { order } = walk(w);
  const step = new Map(w.nodes.map((n) => [n.id, n]));
  const stage = new Map(order.map((id, i) => [id, i + 1]));

  const next = (id: string): string[] => {
    const out = w.edges.filter((e) => e.from === id);
    if (!out.length) return ["- **Next:** End"];
    if (out.length === 1 && !out[0].loop && !line(out[0].label)) {
      return [`- **Next:** → Stage ${stage.get(out[0].to)}`];
    }
    const exits = out
      .filter((e) => !e.loop)
      .map((e) => line(e.label))
      .filter(Boolean);
    return [
      "- **Next:**",
      ...out.map((e) => {
        const to = `Stage ${stage.get(e.to)}`;
        const label = line(e.label);
        if (!e.loop) return `  - ${label ? `If ${label}: ` : ""}→ ${to}`;
        const until = exits.length ? ` until ${exits.join(" or ")}` : "";
        const when = label ? `when ${label}, ` : "";
        return `  - Loop → ${to}${until} (${when}at most ${e.maxRetries} retries)`;
      }),
    ];
  };

  /** The files a step writes to or reads, by the dotted lines. */
  const files = (id: string, end: "from" | "to") =>
    marked.edges
      .filter((e) => e.dotted && e[end] === id)
      .map((e) => marked.nodes.find((n) => n.id === (end === "from" ? e.to : e.from))!)
      .filter((n) => isFile(marked, n.id))
      .map((n) => line(n.title) || n.id);
  const listed = (what: string, names: string[]) => (names.length ? [`- **${what}:** ${names.join(", ")}`] : []);

  return order.map((id, i) => ({
    step: step.get(id)!,
    number: i + 1,
    ways: [...listed("Writes", files(id, "from")), ...listed("Reads", files(id, "to")), ...next(id)],
  }));
}

export function compileMarkdown(input: Workflow): string {
  const w = flowOf(markLoops(input));
  const list = stages(input);
  const title = (id: string) => line(w.nodes.find((n) => n.id === id)!.title) || "Untitled step";
  const loops = w.edges
    .filter((e) => e.loop)
    .map((e) => `${title(e.from)} → ${title(e.to)} (${line(e.label) || "repeat"}, at most ${e.maxRetries} retries)`);
  const how = (s: Step) => (howOf(s) ? [`- **How:** ${howOf(s).replace(/\n\s*/g, "\n  ")}`] : []);
  const rules = (input.rules ?? "").split("\n").map(line).filter(Boolean);

  return [
    `# Workflow: ${w.name}`,
    "",
    "## Order",
    "{{ORDER_DESCRIPTION}}",
    "",
    "## Overview",
    `- **Stages:** ${list.length}`,
    `- **Entry:** ${entries(w)
      .map((n) => title(n.id))
      .join(", ")}`,
    `- **Loops:** ${loops.join("; ") || "None"}`,
    "",
    "## Stages",
    "",
    ...list.flatMap(({ step, number, ways }) => [
      `### ${number}. ${title(step.id)}`,
      `- **Goal:** ${line(step.goal)}`,
      ...how(step),
      ...ways,
      "",
    ]),
    "## Execution Rules",
    "- Anchor every stage to the Order above; keep scope tight.",
    "- On a loop edge, return to the target stage with feedback from the current stage.",
    ...(list.some((s) => howOf(s.step)) ? ["- Each Goal is binding. How only helps to carry it out and never overrides it."] : []),
    ...rules.map((r) => `- ${r.replace(/^-\s*/, "")}`),
    "",
  ].join("\n");
}
