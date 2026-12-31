import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { Canvas, type Edit } from "./Canvas";
import { Prompt } from "./Prompt";
import { Questions } from "./Questions";
import { RunBar, useRun } from "./RunBar";
import { Tasks } from "./Tasks";
import { toDescribe, withHow, type Written } from "./workflow/describe";
import { compileMarkdown, markLoops, validate, type Workflow } from "./workflow/model";
import { arrowsOf, withNotes, worthChecking, type Notes, type Question } from "./workflow/notes";

const blank: Workflow = { name: "", nodes: [], edges: [] };
/** What has to be saved: the steps and arrows. */
const drawing = (w: Workflow) => {
  const { nodes, edges, rules } = markLoops(w);
  return JSON.stringify([nodes, edges, rules ?? ""]);
};

export default function App() {
  const [opened, setOpened] = useState({ key: 0, workflow: blank });
  const [name, setName] = useState("");
  const [saved, setSaved] = useState<string[]>([]);
  const [message, setMessage] = useState("");
  const [onDisk, setOnDisk] = useState(""); // the workflow that is open, as saved
  const current = useRef(blank);
  const edit = useRef<Edit>(null);
  const saving = useRef(false);
  const checked = useRef(arrowsOf(blank)); // the arrows as last checked
  const kept = useRef(drawing(blank)); // the drawing as last saved or opened
  const warned = useRef(""); // the unsaved drawing New has already warned about
  const [waiting, setWaiting] = useState(""); // what an AI is being asked, while it is
  const [graph, setGraph] = useState(blank); // the drawing, for the prompt beside it
  const [beside, setBeside] = useState(false);
  const [asking, setAsking] = useState<{ questions: Question[]; workflow: Workflow; done: (n: Notes | null) => void } | null>(null);
  const order = useRun(onDisk, current);
  const onChange = useCallback((w: Workflow) => {
    current.current = w;
    setGraph(w);
  }, []);

  const refresh = () =>
    invoke<string[]>("list_workflows")
      .then(setSaved)
      .catch((e) => setMessage(String(e)));
  useEffect(() => void refresh(), []);

  const checkAndSave = async () => {
    let workflow = markLoops({ ...current.current, name: name.trim() });
    const errors = validate(workflow);
    if (!workflow.name) errors.unshift("Give the workflow a name");
    if (errors.length) {
      setMessage(errors.join(". "));
      return false;
    }
    let unchecked = false;
    let undescribed = false;
    let described = false;
    if (worthChecking(workflow) && arrowsOf(workflow) !== checked.current) {
      setWaiting("Checking the arrows…");
      try {
        const questions: Question[] = JSON.parse(await invoke<string>("notes", { workflow: JSON.stringify(workflow) }));
        if (questions.length) {
          const notes = await new Promise<Notes | null>((done) => setAsking({ questions, workflow, done }));
          setAsking(null);
          if (!notes) {
            setMessage("Not saved");
            return false;
          }
          edit.current?.((w) => withNotes(w, notes));
          workflow = withNotes(workflow, notes);
        }
      } catch {
        unchecked = true; // the engine still refuses an unclear workflow when it is run
      } finally {
        setWaiting("");
      }
    }
    const wanted = toDescribe(workflow);
    if (wanted.length) {
      setWaiting("Writing how to carry out the steps…");
      try {
        const written: Written = JSON.parse(
          await invoke<string>("describe", { workflow: JSON.stringify({ ...workflow, write: wanted.map((s) => s.id) }) }),
        );
        described = written.length > 0;
        edit.current?.((w) => withHow(w, written));
        workflow = withHow(workflow, written);
      } catch {
        undescribed = true; // saved as drawn; the next save tries again
      } finally {
        setWaiting("");
      }
    }
    try {
      await invoke("save_workflow", {
        name: workflow.name,
        json: JSON.stringify(workflow, null, 2) + "\n",
        markdown: compileMarkdown(workflow),
      });
      const notes = [
        unchecked && "The arrows were not checked",
        undescribed && "No descriptions were written",
        described && "Read the new descriptions and change what you like",
      ];
      setMessage([`Saved ${workflow.name}`, ...notes.filter(Boolean)].join(". "));
      if (described) setBeside(true);
      if (!unchecked) checked.current = arrowsOf(workflow);
      kept.current = drawing(workflow);
      setOnDisk(workflow.name);
      refresh();
      return true;
    } catch (e) {
      setMessage(String(e));
      return false;
    }
  };

  /** One save at a time; a second Cmd+S while questions are up does nothing. */
  const save = async () => {
    if (saving.current) return false;
    saving.current = true;
    try {
      return await checkAndSave();
    } finally {
      saving.current = false;
    }
  };

  /** Puts a workflow on the canvas, under the name it is saved as, if it is. */
  const show = (workflow: Workflow, savedAs: string) => {
    current.current = workflow;
    checked.current = arrowsOf(workflow);
    kept.current = drawing(workflow);
    setOpened((o) => ({ key: o.key + 1, workflow }));
    setName(savedAs);
    setOnDisk(savedAs);
    setMessage("");
  };

  const open = async (wanted: string) => {
    try {
      show(JSON.parse(await invoke<string>("load_workflow", { name: wanted })), wanted);
    } catch (e) {
      setMessage(String(e));
    }
  };

  /** A blank canvas. Unsaved work goes only when New is pressed a second time. */
  const create = () => {
    const now = drawing(current.current);
    if (now !== kept.current && now !== warned.current) {
      warned.current = now;
      setMessage("Unsaved changes. Press New again to discard them");
      return;
    }
    warned.current = "";
    show(blank, "");
  };

  useEffect(() => {
    const keys = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || event.key !== "s") return;
      event.preventDefault();
      // Leaving the field first commits an edit that is still open.
      (document.activeElement as HTMLElement | null)?.blur();
      setTimeout(save);
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  });

  return (
    <>
      <header>
        <button onClick={create}>New</button>
        <select value="" onChange={(e) => open(e.target.value)}>
          <option value="" disabled>
            Open…
          </option>
          {saved.map((s) => (
            <option key={s}>{s}</option>
          ))}
        </select>
        <input placeholder="workflow-name" value={name} onChange={(e) => setName(e.target.value)} />
        <button onClick={save}>Save</button>
        <button onClick={() => setBeside((b) => !b)}>{beside ? "Hide prompt" : "Show prompt"}</button>
        <span role="status">{message}</span>
      </header>
      <main className={beside ? "split" : "split alone"}>
        <Canvas key={opened.key} initial={opened.workflow} onChange={onChange} run={order.run} editor={edit} narrow={beside} />
        {beside && <Prompt workflow={graph} edit={(make) => edit.current?.(make)} />}
        {order.run.tasks.length > 0 && <Tasks tasks={order.run.tasks} />}
      </main>
      <RunBar order={order} name={onDisk} save={save} report={setMessage} />
      {asking ? (
        <Questions {...asking} />
      ) : (
        waiting && (
          <div className="veil">
            <p>{waiting}</p>
          </div>
        )
      )}
    </>
  );
}
