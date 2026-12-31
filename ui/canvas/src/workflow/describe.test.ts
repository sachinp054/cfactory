import { expect, it } from "vitest";
import { toDescribe, withHow, withOwnHow } from "./describe";
import { compileMarkdown, type Workflow } from "./model";

const one: Workflow = {
  name: "w",
  edges: [],
  nodes: [{ id: "a", title: "Build", goal: "Build it. Test it.", x: 0, y: 0, kind: "agent", details: {} }],
};
const regoal = (w: Workflow, goal: string): Workflow => ({ ...w, nodes: w.nodes.map((s) => ({ ...s, goal })) });

it("describes a step again only when its goal changes, and never over the author's own words", () => {
  expect(toDescribe(one)).toHaveLength(1);
  const described = withHow(one, [{ step: "a", how: "Start small." }]);
  expect(toDescribe(described)).toHaveLength(0);
  expect(toDescribe(regoal(described, "Ship it."))).toHaveLength(1);
  const mine = { ...described, nodes: [withOwnHow(described.nodes[0], "My way.")] };
  expect(toDescribe(regoal(mine, "Ship it."))).toHaveLength(0);
});

it("keeps the goal word for word and puts the description and the author's rules beside it", () => {
  const text = compileMarkdown({ ...withHow(one, [{ step: "a", how: "Start small." }]), rules: "Never push." });
  expect(text).toContain("- **Goal:** Build it. Test it.\n- **How:** Start small.\n- **Next:** End");
  expect(text).toContain("Each Goal is binding.");
  expect(text).toContain("- Never push.");
});
