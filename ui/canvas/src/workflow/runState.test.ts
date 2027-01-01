import { expect, it } from "vitest";
import sample from "../../../../examples/review-loop/review-loop.json";
import type { Workflow } from "./model";
import { runState } from "./runState";

const flow = sample as Workflow;
const log = (...events: object[]) => events.map((e) => JSON.stringify(e)).join("\n") + "\n";
const done = (step: string, edge: string, next: string, loop = false) => ({ event: "step.done", step, edge, next, loop });
const looping = [
  { event: "order.started" },
  done("plan", "e1", "build"),
  done("build", "e2", "review"),
  done("review", "e4", "build", true),
  { event: "step.started", step: "build" },
];

it("shows the running step, the arrow that led there and the loop count", () => {
  const run = runState(log(...looping) + '{"event": "half', true, flow);
  expect(run).toMatchObject({ status: "Running", activeEdge: "e4", loops: { e4: 1 } });
  expect(run.boxes).toEqual({ plan: "done", build: "running", review: "done", ship: "queued" });
});

it("marks the next step paused, and queued again on resume", () => {
  const paused = [{ event: "order.started" }, done("plan", "e1", "build"), { event: "order.paused" }];
  expect(runState(log(...paused), false, flow).boxes.build).toBe("paused");
  expect(runState(log(...paused, { event: "order.resumed" }), true, flow).boxes.build).toBe("queued");
});

it("shows an order as queued until the engine begins it", () => {
  const queued = { event: "order.queued" };
  expect(runState(log(queued), false, flow).status).toBe("Queued");
  expect(runState(log(queued, { event: "order.started" }), true, flow).status).toBe("Running");
});

it("calls an order whose engine vanished stopped", () => {
  const run = runState(log(...looping), false, flow);
  expect([run.status, run.boxes.build]).toEqual(["Stopped", "queued"]);
});

it("ticks off the tasks of the latest list, with who did each and how long it took", () => {
  const at = (seconds: number) => new Date(seconds * 1000).toISOString();
  const run = runState(
    log(
      { event: "tasks.planned", tasks: [{ title: "old" }] },
      { event: "tasks.planned", tasks: [{ title: "one" }, { title: "two", level: "standard" }] },
      { event: "task.started", task: 1, ts: at(10) },
      { event: "task.done", task: 1, ts: at(100), tool: "local", model: "qwen" },
      { event: "task.started", task: 2, ts: at(100) },
    ),
    true,
    flow,
  );
  expect(run.tasks).toMatchObject([
    { title: "one", state: "done", used: "local qwen", seconds: 90 },
    { title: "two", state: "running", level: "standard", seconds: null },
  ]);
});
