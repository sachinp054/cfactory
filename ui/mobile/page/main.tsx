// The factory on a phone. Lists come from the same views as the screen's commands.
import { FormEvent, StrictMode, useCallback, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "./style.css";

type Table = { columns: string[]; rows: string[][] };
type Action = { name: string; icon: string; usage: string; confirm: string; help: string };
type View = { tables: Table[]; opens: string; actions: Action[] };
type At = { c: string; project?: string; order?: string; step?: string; task?: string };
type Start = { projects: { name: string; path: string }[]; workflows: string[] };
type Entry = { name: string; path: string; kind: string; size: number; changed: number };

let signedOut = () => {};

async function ask<T>(url: string, body?: unknown): Promise<T> {
  const response = await fetch(url, {
    method: body ? "POST" : "GET",
    headers: body ? { "Content-Type": "application/json", "X-CFactory": "1" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  const said = await response.json();
  if (response.status === 401) signedOut();
  if (!response.ok) throw new Error(said.error);
  return said;
}

const query = (of: Record<string, string | undefined>) =>
  new URLSearchParams(Object.entries(of).filter((pair): pair is [string, string] => !!pair[1])).toString();

/** What was last answered to a question, asked again every few seconds while you look. */
function useAnswer<T>(url: string, again = 0) {
  const [answer, setAnswer] = useState<T>();
  const [error, setError] = useState("");
  const load = useCallback(() => {
    if (!url) return;
    ask<T>(url).then(
      (said) => (setAnswer(said), setError("")),
      (why: Error) => setError(why.message),
    );
  }, [url]);
  useEffect(() => {
    setAnswer(undefined);
    load();
    if (!again) return;
    const timer = setInterval(() => document.visibilityState === "visible" && load(), again);
    return () => clearInterval(timer);
  }, [load, again]);
  return { answer, error, load };
}

function SignIn({ done }: { done: () => void }) {
  const [code, setCode] = useState("");
  const [error, setError] = useState("");
  const send = (event: FormEvent) => {
    event.preventDefault();
    ask("/api/login", { code }).then(done, (why: Error) => setError(why.message));
  };
  return (
    <form className="sign-in" onSubmit={send}>
      <h1>🏭 CFactory</h1>
      <p>Type the code shown on your Mac.</p>
      <input value={code} onChange={(e) => setCode(e.target.value)} autoCapitalize="none" autoCorrect="off" />
      <button>Open</button>
      <p className="error">{error}</p>
    </form>
  );
}

/** A row as a card: its main words first, the rest with their names. */
function Card({ columns, row, open }: { columns: string[]; row: string[]; open?: () => void }) {
  const cells = columns.map((name, i) => [name, row[i]]).filter(([name, value]) => !name.startsWith("_") && value);
  const head = cells.find(([name]) => name === "what" || name === "step") ?? cells[0];
  return (
    <button className="card" onClick={open} disabled={!open}>
      <strong>{head?.[1]}</strong>
      {cells
        .filter((cell) => cell !== head)
        .map(([name, value]) => (
          <span key={name}>
            <em>{name}</em> {value}
          </span>
        ))}
    </button>
  );
}

function List({ at, go, back }: { at: At; go: (to: At) => void; back: () => void }) {
  const { answer, error, load } = useAnswer<View>(`/api/view?${query(at)}`, 5000);
  const [said, setSaid] = useState("");

  const act = async (action: Action) => {
    let line = action.name;
    if (action.confirm && !window.confirm(action.confirm)) return;
    if (action.usage.includes(" ")) {
      // It takes something after its name: advice may be left empty, a choice may not.
      const more = window.prompt(action.help);
      if (more === null || (!more && !action.usage.includes("["))) return;
      line = `${line} ${more}`.trim();
    }
    const body = { line, project: at.project, order: at.order, yes: !!action.confirm };
    const reply = await ask<{ said: string }>("/api/do", body).catch((why: Error) => ({ said: why.message }));
    setSaid(reply.said.trim() || "Done");
    if (action.name === "/delete") back();
    else load();
  };

  const opening = (columns: string[], row: string[]) => {
    const of = (name: string) => row[columns.indexOf(name)] || undefined;
    if (!answer?.opens) return undefined;
    return () =>
      go({
        c: answer.opens,
        project: of("_project") ?? at.project,
        order: of("_order") ?? at.order,
        step: of("_step"),
        task: of("_task"),
      });
  };

  return (
    <>
      {answer?.actions.map((action) => (
        <button key={action.name} className="action" onClick={() => act(action)}>
          {action.icon} {action.name.slice(1)}
        </button>
      ))}
      {said && <pre className="said">{said}</pre>}
      {error && <p className="error">{error}</p>}
      {!answer && !error && <p className="quiet">Looking…</p>}
      {answer?.tables.map((table, t) => {
        if (table.rows.length === 0)
          return (
            <p key={t} className="quiet">
              Nothing here yet.
            </p>
          );
        // One column is a log, to be read as it was written.
        if (table.columns.filter((c) => !c.startsWith("_")).length === 1)
          return (
            <pre key={t} className="log">
              {table.rows.map((row) => row[0]).join("\n")}
            </pre>
          );
        return table.rows.map((row, i) => <Card key={`${t}-${i}`} columns={table.columns} row={row} open={opening(table.columns, row)} />);
      })}
    </>
  );
}

function Orders() {
  const [trail, setTrail] = useState<At[]>([{ c: "/orders" }]);
  const at = trail[trail.length - 1];
  const back = () => setTrail((t) => (t.length > 1 ? t.slice(0, -1) : t));
  const go = (to: At) => (setTrail((t) => [...t, to]), window.scrollTo(0, 0));
  return (
    <>
      <header>
        {trail.length > 1 && <button onClick={back}>‹ Back</button>}
        <h1>{trail.length > 1 ? (at.order ?? "Order") : "Orders"}</h1>
      </header>
      <List key={query(at)} at={at} go={go} back={back} />
    </>
  );
}

function NewOrder({ start }: { start?: Start }) {
  const [project, setProject] = useState("");
  const [workflow, setWorkflow] = useState("");
  const [text, setText] = useState("");
  const [said, setSaid] = useState("");
  const [sending, setSending] = useState(false);
  const chosen = { project: project || start?.projects[0]?.path, workflow: workflow || start?.workflows[0] };

  const send = async (event: FormEvent) => {
    event.preventDefault();
    setSending(true);
    const line = `/order ${chosen.workflow} ${text.trim()}`;
    try {
      const reply = await ask<{ done: boolean; said: string }>("/api/do", { line, project: chosen.project });
      setSaid(reply.said.trim() || "Sent");
      if (reply.done) setText("");
    } catch (why) {
      setSaid((why as Error).message);
    }
    setSending(false);
  };

  return (
    <form onSubmit={send}>
      <header>
        <h1>New order</h1>
      </header>
      <label>
        Project
        <select value={chosen.project} onChange={(e) => setProject(e.target.value)}>
          {start?.projects.map((p) => (
            <option key={p.path} value={p.path}>
              {p.name}
            </option>
          ))}
        </select>
      </label>
      <label>
        Workflow
        <select value={chosen.workflow} onChange={(e) => setWorkflow(e.target.value)}>
          {start?.workflows.map((w) => (
            <option key={w}>{w}</option>
          ))}
        </select>
      </label>
      <label>
        What you want
        <textarea rows={6} value={text} onChange={(e) => setText(e.target.value)} />
      </label>
      <button className="send" disabled={sending || !text.trim() || !chosen.project}>
        {sending ? "Sending…" : "🚀 Submit order"}
      </button>
      {said && <pre className="said">{said}</pre>}
    </form>
  );
}

function Shown({ project, file }: { project: string; file: Entry }) {
  const src = `/file?${query({ project, path: file.path })}`;
  const [text, setText] = useState("");
  useEffect(() => {
    if (file.kind === "text")
      fetch(src)
        .then((r) => r.text())
        .then(setText);
  }, [src, file.kind]);
  if (file.kind === "video") return <video src={src} controls playsInline preload="metadata" />;
  if (file.kind === "audio") return <audio src={src} controls />;
  if (file.kind === "image") return <img src={src} alt={file.name} />;
  if (file.kind === "text") return <pre className="log">{text}</pre>;
  return <a href={src}>Open {file.name}</a>;
}

function Files({ start }: { start?: Start }) {
  const [project, setProject] = useState("");
  const [dir, setDir] = useState<string>();
  const [open, setOpen] = useState("");
  const chosen = project || start?.projects[0]?.path || "";
  // No folder chosen is the newest videos, pictures and sounds.
  const url = chosen ? `/api/files?${query({ project: chosen, dir, recent: dir === undefined ? "1" : "" })}` : "";
  const { answer, error } = useAnswer<{ files: Entry[] }>(url);
  const up = dir?.includes("/") ? dir.slice(0, dir.lastIndexOf("/")) : "";

  return (
    <>
      <header>
        <h1>Files</h1>
      </header>
      <select value={chosen} onChange={(e) => (setProject(e.target.value), setDir(undefined))}>
        {start?.projects.map((p) => (
          <option key={p.path} value={p.path}>
            {p.name}
          </option>
        ))}
      </select>
      <div className="switch">
        <button className={dir === undefined ? "on" : ""} onClick={() => setDir(undefined)}>
          Newest media
        </button>
        <button className={dir === undefined ? "" : "on"} onClick={() => setDir("")}>
          All folders
        </button>
      </div>
      {dir && (
        <button className="card" onClick={() => setDir(up)}>
          ‹ {dir}
        </button>
      )}
      {error && <p className="error">{error}</p>}
      {answer?.files.length === 0 && <p className="quiet">Nothing here yet.</p>}
      {answer?.files.map((file) => (
        <div key={file.path}>
          <button
            className="card"
            onClick={() => (file.kind === "folder" ? setDir(file.path) : setOpen(open === file.path ? "" : file.path))}
          >
            <strong>
              {{ folder: "📁", video: "🎬", audio: "🔊", image: "🖼️" }[file.kind] ?? "📄"} {file.name}
            </strong>
            <span>
              <em>{file.path}</em>
              {file.kind !== "folder" && ` · ${new Date(file.changed * 1000).toLocaleString()}`}
            </span>
          </button>
          {open === file.path && <Shown project={chosen} file={file} />}
        </div>
      ))}
    </>
  );
}

const TABS = [
  ["orders", "📦 Orders"],
  ["new", "🚀 New"],
  ["files", "🎬 Files"],
] as const;

function App() {
  const [signed, setSigned] = useState(true);
  const [tab, setTab] = useState<(typeof TABS)[number][0]>("orders");
  signedOut = () => setSigned(false);
  const { answer: start, load } = useAnswer<Start>(signed ? "/api/start" : "");
  if (!signed) return <SignIn done={() => (setSigned(true), load())} />;
  return (
    <>
      <main>
        {tab === "orders" && <Orders />}
        {tab === "new" && <NewOrder start={start} />}
        {tab === "files" && <Files start={start} />}
      </main>
      <nav>
        {TABS.map(([name, label]) => (
          <button key={name} className={tab === name ? "on" : ""} onClick={() => setTab(name)}>
            {label}
          </button>
        ))}
      </nav>
    </>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
