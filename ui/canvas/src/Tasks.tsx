import type { Task } from "./workflow/runState";

const marks = { "not started": "·", running: "▶", done: "✓", failed: "✗" };
const took = (seconds: number) => (seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`);

/** What the order will build, ticked off as it goes. */
export function Tasks({ tasks }: { tasks: Task[] }) {
  return (
    <aside className="tasks">
      <h2>
        Tasks {tasks.filter((t) => t.state === "done").length} of {tasks.length}
      </h2>
      <ol>
        {tasks.map((task, i) => (
          <li key={i} className={task.state}>
            <b>{marks[task.state]}</b> {task.title}
            <small>
              {task.used || task.level}
              {task.seconds !== null && ` · ${took(task.seconds)}`}
            </small>
          </li>
        ))}
      </ol>
    </aside>
  );
}
