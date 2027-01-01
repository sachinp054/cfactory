import { expect, it } from "vitest";
import sample from "../../../../examples/review-loop/review-loop.json";
import type { Workflow } from "./model";
import { arrowsOf, withNotes, worthChecking } from "./notes";

const flow = sample as Workflow;

it("checks only a choice or a loop, and again only when an arrow changes", () => {
  const chain = { ...flow, edges: flow.edges.slice(0, 2) };
  expect([worthChecking(chain), worthChecking(flow)]).toEqual([false, true]);
  const moved = { ...flow, nodes: flow.nodes.map((n) => ({ ...n, x: n.x + 50 })) };
  expect(arrowsOf(moved)).toBe(arrowsOf(flow));
  const answered = withNotes(flow, { e3: " it is good " });
  expect(answered.edges[2].label).toBe("it is good");
  expect(arrowsOf(answered)).not.toBe(arrowsOf(flow));
});
