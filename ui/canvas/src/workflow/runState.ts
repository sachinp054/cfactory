import { isFile, type Workflow } from "./model";

export type BoxState = "queued" | "running" | "done" | "paused" | "failed";
export type Status = "Idle" | "Queued" | "Running" | "Paused" | "Stopped" | "Completed" | "Failed";
export type TaskState = "not started" | "running" | "done" | "failed";
export type Task = { title: string; state: TaskState; level: string; used: string; seconds: number | null; since: number };
export type Run = {
  status: Status;
  boxes: Record<string, BoxState>;
  activeEdge: string | null;
  loops: Record<string, number>; // times each loop arrow has been taken
  waiting: { step: string; choices: string[] } | null;
  tasks: Task[]; // the latest list, in the order they are done
};

export const idle: Run = { status: "Idle", boxes: {}, activeEdge: null, loops: {}, waiting: null, tasks: [] };

/** What an order looks like on the canvas, read back from its events. */
export function runState(log: string, alive: boolean, w: Workflow): Run {
  const run: Run = { ...idle, boxes: {}, loops: {}, tasks: [] };
  let next: string | null = null;
  const move = (from: BoxState, to: BoxState) => {
    for (const id in run.boxes) if (run.boxes[id] === from) run.boxes[id] = to;
  };
  for (const line of log.split("\n")) {
    let e;
    try {
      e = JSON.parse(line);
    } catch {
      continue; // empty, or still being written
    }
    if (e.event === "tasks.planned") {
      run.tasks = e.tasks.map((t: { title: string; level?: string }) => {
        return { title: t.title, state: "not started", level: t.level ?? "local", used: "", seconds: null, since: 0 };
      });
    } else if (e.event.startsWith("task.")) {
      const task = run.tasks[e.task - 1];
      if (!task) continue;
      const at = Date.parse(e.ts) / 1000;
      if (e.tool) task.used = `${e.tool} ${e.model ?? ""}`.trim();
      if (e.event === "task.started") {
        task.state = "running";
        task.since = at;
      } else if (e.event === "task.done" || e.event === "task.failed") {
        task.state = e.event === "task.done" ? "done" : "failed";
        task.seconds = at - task.since;
      }
    } else if (e.event === "order.queued") run.status = "Queued";
    else if (e.event === "order.started") {
      run.status = "Running";
      for (const n of w.nodes) if (!isFile(w, n.id)) run.boxes[n.id] = "queued";
    } else if (e.event === "step.started") run.boxes[e.step] = "running";
    else if (e.event === "step.done") {
      run.boxes[e.step] = "done";
      run.activeEdge = e.edge;
      next = e.next;
      if (e.loop) run.loops[e.edge] = (run.loops[e.edge] ?? 0) + 1;
    } else if (e.event === "step.failed") run.boxes[e.step] = "failed";
    else if (e.event === "approval.waiting") {
      run.waiting = { step: e.step, choices: e.choices };
      next = e.step;
    } else if (e.event === "approval.answered") run.waiting = null;
    else if (e.event === "order.paused") {
      run.status = "Paused";
      move("running", "paused");
      const held = run.waiting?.step ?? next;
      if (held) run.boxes[held] = "paused";
    } else if (e.event === "order.resumed") {
      run.status = "Running";
      move("paused", "queued");
      move("failed", "queued");
    } else if (e.event === "order.stopped") {
      run.status = "Stopped";
      move("running", "queued");
      run.waiting = null;
    } else if (e.event === "order.completed") {
      run.status = "Completed";
      run.activeEdge = null;
    } else if (e.event === "order.failed") run.status = "Failed";
  }
  if (run.status === "Running" && !alive) {
    run.status = "Stopped"; // the engine went away without saying so
    move("running", "queued");
  }
  return run;
}
