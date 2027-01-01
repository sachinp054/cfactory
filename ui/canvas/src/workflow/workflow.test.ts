import { expect, it } from "vitest";
import sample from "../../../../examples/review-loop/review-loop.json";
import cases from "../../../../testdata/validation.json";
import expected from "../../../../examples/review-loop/review-loop.md?raw";
import { change, redo, start, undo } from "./history";
import { loopPath } from "./loopPath";
import { compileMarkdown, markLoops, validate, type Workflow } from "./model";

const graph = (ids: string, arrows: string[]): Workflow => ({
  name: "t",
  nodes: ids.split("").map((id) => ({ id, title: id, goal: "", x: 0, y: 0, kind: "agent", details: {} })),
  edges: arrows.map((a) => ({ id: a, from: a[0], to: a[a.length - 1], label: "", loop: false, dotted: a[1] === "~" })),
});
const loops = (w: Workflow) =>
  markLoops(w)
    .edges.filter((e) => e.loop)
    .map((e) => e.id);

// The engine runs the same cases, so that the two sets of rules cannot drift apart.
it.each(cases)("validates $case", (c) => {
  const w = graph(c.steps, c.arrows);
  expect(validate(w)).toEqual(c.errors);
  if (c.loops) expect(loops(w)).toEqual(c.loops);
});

it("gives only loop arrows a retry limit", () => {
  const [forward, , back] = markLoops(graph("abc", ["ab", "bc", "cb"])).edges;
  expect(forward.maxRetries).toBeUndefined();
  expect(back.maxRetries).toBe(3);
});

it("compiles the sample to the template", () => expect(compileMarkdown(sample as Workflow)).toBe(expected));

it("undoes and redoes, ignoring changes that alter nothing", () => {
  let h = change(change(start(1), 2), 2);
  expect(h.past).toEqual([1]);
  h = undo(h);
  expect([h.now, redo(h).now]).toEqual([1, 2]);
  expect(change(h, 3).future).toEqual([]);
});

it("keeps a backward arrow clear of its boxes", () => {
  // Boxes 220 by 80; the arrow leaves the right of one and enters the left of an earlier one.
  const boxes = [
    { x: 0, y: 0 },
    { x: 320, y: 0 },
  ];
  const from = { x: 540, y: 40 };
  const to = { x: 0, y: 40 };
  const n = loopPath(from, to)
    .path.match(/-?[\d.]+/g)!
    .map(Number);
  const curve = (p: number[], t: number, axis: number) =>
    [0, 1, 2, 3].reduce((sum, i) => sum + [1, 3, 3, 1][i] * (1 - t) ** (3 - i) * t ** i * p[i * 2 + axis], 0);
  for (const part of [n.slice(0, 8), [...n.slice(6, 8), ...n.slice(8)]]) {
    for (let t = 0.05; t < 0.96; t += 0.05) {
      const [x, y] = [curve(part, t, 0), curve(part, t, 1)];
      expect(boxes.some((b) => x > b.x && x < b.x + 220 && y > b.y && y < b.y + 80)).toBe(false);
    }
  }
});

it("leaves a file out of the stages and says who writes and reads it", () => {
  const w = graph("abs", ["ab", "a~s", "s~b"]);
  w.nodes[2].title = "Signals";
  const text = compileMarkdown(w);
  expect(text).toContain("- **Stages:** 2");
  expect(text).toContain("- **Writes:** Signals\n- **Next:** → Stage 2");
  expect(text).toContain("- **Reads:** Signals\n- **Next:** End");
});
