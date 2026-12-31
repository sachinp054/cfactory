import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState, type RefObject } from "react";
import type { Workflow } from "./workflow/model";
import { idle, runState, type Run } from "./workflow/runState";

type Latest = { id: string; events: string; alive: boolean };

/** Follows the newest order of a workflow, whether it was started here or in a terminal. */
export function useRun(name: string, workflow: RefObject<Workflow>) {
  const [order, setOrder] = useState<{ id: string; run: Run }>({ id: "", run: idle });
  useEffect(() => {
    setOrder({ id: "", run: idle });
    if (!name) return;
    let seen = "";
    const look = async () => {
      const latest = await invoke<Latest | null>("latest_order", { name }).catch(() => null);
      const now = JSON.stringify(latest);
      if (now === seen) return;
      seen = now;
      setOrder(latest ? { id: latest.id, run: runState(latest.events, latest.alive, workflow.current) } : { id: "", run: idle });
    };
    look();
    const timer = setInterval(look, 500);
    return () => clearInterval(timer);
  }, [name, workflow]);
  return order;
}

type Props = {
  order: { id: string; run: Run };
  name: string;
  save: () => Promise<boolean>;
  report: (message: string) => void;
};

export function RunBar({ order: { id, run }, name, save, report }: Props) {
  const [description, setDescription] = useState("");
  const engine = (...args: string[]) => invoke("engine", { args }).catch((e) => report(String(e)));
  const running = run.status === "Running";
  const resumable = (run.status === "Paused" && !run.waiting) || run.status === "Failed" || run.status === "Queued";
  const busy = !["Idle", "Completed", "Stopped"].includes(run.status); // a new order would wait its turn

  return (
    <footer>
      <input placeholder="What should this order do?" value={description} onChange={(e) => setDescription(e.target.value)} />
      <button
        disabled={!name || !description.trim()}
        // Saved first, so that what runs is what is on screen.
        onClick={async () => (await save()) && engine("run", name, description.trim())}
      >
        {busy ? "Queue" : "Run"}
      </button>
      {resumable ? (
        <button onClick={() => engine("resume", id)}>Resume</button>
      ) : (
        <button disabled={!running} onClick={() => engine("pause", id)}>
          Pause
        </button>
      )}
      <button disabled={!running && run.status !== "Paused" && run.status !== "Queued"} onClick={() => engine("stop", id)}>
        Stop
      </button>
      <span className={`pill ${run.status.toLowerCase()}`}>{run.status}</span>
      {run.status === "Paused" &&
        run.waiting?.choices.map((choice) => (
          <button key={choice} onClick={() => engine("answer", id, choice)}>
            {choice}
          </button>
        ))}
    </footer>
  );
}
