// The factory on a phone. Lists come from the same views as the screen's commands.
import { FormEvent, ReactNode, StrictMode, useCallback, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import "./style.css";

type Table = { columns: string[]; rows: string[][] };
type Action = { name: string; icon: string; usage: string; confirm: string; help: string };
type View = { tables: Table[]; opens: string; actions: Action[] };
type At = { c: string; project?: string; order?: string; step?: string; task?: string; name?: string };
type Go = (to: At) => void;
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

const query = ({ name: _, ...of }: Record<string, string | undefined>) =>
  new URLSearchParams(Object.entries(of).filter((pair): pair is [string, string] => !!pair[1])).toString();

/** The rows of a list by the names of their columns. */
const named = (table?: Table) =>
  (table?.rows ?? []).map((row) => Object.fromEntries(table!.columns.map((name, i) => [name, row[i] ?? ""])) as Record<string, string>);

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

/** The things that can be done to an order, and what came of the last one. */
function useActions(at: At, load: () => void, back: () => void) {
  const [said, setSaid] = useState("");
  const act = async (action: Action) => {
    let line = action.name;
    if (action.confirm && !window.confirm(action.confirm)) return;
    if (action.name === "/stop" && !window.confirm("Stop this order? A stopped order cannot be carried on.")) return;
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
  const buttons = (actions: Action[]) =>
    actions.map((action) => (
      <button key={action.name} className="action" onClick={() => act(action)}>
        {action.icon} {action.name.slice(1)}
      </button>
    ));
  return { said, buttons };
}

/** Words cut short until they are tapped. */
function Long({ children }: { children: string }) {
  const [open, setOpen] = useState(false);
  if (!children) return null;
  return (
    <p className={open ? "long" : "long short"} onClick={() => setOpen(!open)}>
      {children}
    </p>
  );
}

/** One line that leads somewhere: a mark, what it is, a few words more, and how long it took. */
function Row({ mark, name, more, time, open }: { mark: string; name: string; more?: string; time?: string; open?: () => void }) {
  return (
    <button className="row" onClick={open} disabled={!open}>
      <span className="mark">{mark}</span>
      <span className="name">
        {name}
        {more && <small>{more}</small>}
      </span>
      <span className="time">{time}</span>
      <span className="leads">{open ? "›" : ""}</span>
    </button>
  );
}

const markOf = (state: string) => state.split(" ")[0];
const short = (time: string) => time.replace(/^0:/, "").replace(/^0(\d:)/, "$1");
const AT_WORK = ["running", "trying again"];

/** An order on one screen: what is going on now, then its steps. */
function OrderPage({ at, go, back }: { at: At; go: Go; back: () => void }) {
  const { answer, error, load } = useAnswer<View>(`/api/view?${query(at)}`, 5000);
  const { said, buttons } = useActions(at, load, back);
  const [order, ...steps] = named(answer?.tables[0]);
  if (!order) return <p className={error ? "error" : "quiet"}>{error || "Looking…"}</p>;
  const actions = answer?.actions ?? [];
  const these = (...names: string[]) => buttons(actions.filter((a) => names.includes(a.name)));
  const now = steps.find((step) => step._state === "running");
  const open = (step: Record<string, string>) => () =>
    go({ c: step._opens || "/monitor", project: at.project, order: at.order, step: step._step, name: step._name });
  // Straight to the task at hand; work on a step that came back is its task 0.
  const live = (step: Record<string, string>) => () => {
    const task = step._now ? step._now.split(".")[0] : Number(step._tasks) > 0 ? "0" : undefined;
    go({ c: "/monitor", project: at.project, order: at.order, step: step._step, task, name: step._now || step._name });
  };
  const about = (step: Record<string, string>) => {
    const left = Number(step._tasks) - Number(step._finished);
    const parts = [
      Number(step._tasks) > 0 && (left ? `${left} of ${step._tasks} tasks left` : `all ${step._tasks} tasks done`),
      Number(step._round) > 1 && `round ${step._round}`,
      !["done", "running", "not started"].includes(step._state) && step._state,
    ];
    return parts.filter(Boolean).join(" · ");
  };
  return (
    <>
      <h2>{order.detail}</h2>
      <p className="quiet">
        {order.state} · {short(order.time)}
      </p>
      {these("/answer", "/resume")}
      {said && <pre className="said">{said}</pre>}
      {error && <p className="error">{error}</p>}
      {now && (
        <div className="now">
          <button onClick={live(now)}>
            <em>NOW</em>
            <strong>
              {now._name}
              {Number(now._round) > 1 && ` · round ${now._round}`}
            </strong>
            {now._now && <span>{now._now}</span>}
            <small>{[order._tool, `${short(now.time)} on this step`, "tap to see it live"].filter(Boolean).join(" · ")}</small>
          </button>
          {!now._now && now._said && <Long>{`Sent back because: ${now._said}`}</Long>}
          {order._asked && (
            <p className="asked">
              Is it getting anywhere? {order._asked}.<br />
              {these("/keep", "/switch")}
            </p>
          )}
        </div>
      )}
      {steps
        .filter((step) => ["failed", "waiting for you"].includes(step._state))
        .map((step) => (
          <Long key={step._step}>{`${step._name} ${step._state === "failed" ? "failed" : "waits for you"}: ${step.detail}`}</Long>
        ))}
      <div className="rows">
        {steps.map((step) => (
          <Row
            key={step._step}
            mark={markOf(step.state)}
            name={step._name}
            more={about(step)}
            time={step._state === "not started" ? "" : short(step.time)}
            open={step._state === "not started" ? undefined : open(step)}
          />
        ))}
      </div>
      <details>
        <summary>What was ordered</summary>
        <p className="long">{order._said}</p>
      </details>
      <details>
        <summary>More</summary>
        <p className="quiet">
          {at.order}
          {order.cost !== "-" && ` · ${order.cost}`}
        </p>
        {these("/stop", "/delete")}
        <button className="action" onClick={() => go({ c: "/monitor", project: at.project, order: at.order, name: "Whole log" })}>
          📡 whole log
        </button>
      </details>
    </>
  );
}

/** The tasks of a step in their order: now, next, and those done folded away. */
function TasksPage({ at, go }: { at: At; go: Go }) {
  const { answer, error } = useAnswer<View>(`/api/view?${query(at)}`, 5000);
  const rows = named(answer?.tables[0]);
  if (!answer) return <p className={error ? "error" : "quiet"}>{error || "Looking…"}</p>;
  const tasks = rows.filter((row) => row._task !== "0");
  const done = tasks.filter((row) => row._state === "done");
  const next = tasks.filter((row) => row._state === "not started");
  const now = rows.filter((row) => !["done", "not started"].includes(row._state));
  const came = rows.filter((row) => row._task === "0" && row._state === "done");
  const show = (list: typeof rows) => (
    <div className="rows">
      {list.map((row) => (
        <Row
          key={row._task}
          mark={markOf(row.state)}
          name={row.step}
          more={[!["done", "not started"].includes(row._state) && row._state, row.model].filter(Boolean).join(" · ")}
          time={short(row.time)}
          open={
            row._state === "not started"
              ? undefined
              : () => go({ c: "/monitor", project: at.project, order: at.order, step: row._step, task: row._task, name: row.step })
          }
        />
      ))}
    </div>
  );
  const part = (title: string, list: typeof rows): ReactNode =>
    list.length > 0 && (
      <>
        <h3>{title}</h3>
        {show(list)}
      </>
    );
  return (
    <>
      <p className="quiet">
        {done.length} of {tasks.length} done
      </p>
      <progress value={done.length} max={tasks.length || 1} />
      {part(now.some((row) => AT_WORK.includes(row._state)) ? "Now" : "Stopped here", now)}
      {part("Next", next)}
      {part("After the review", came)}
      {done.length > 0 && (
        <details open={now.length + next.length === 0}>
          <summary>Done ({done.length})</summary>
          {show(done)}
        </details>
      )}
    </>
  );
}

const TAIL = 80;

/** A log as it was written. A long one starts near its end, where the news is. */
function Log({ lines }: { lines: string[] }) {
  const [all, setAll] = useState(false);
  const hidden = all ? 0 : Math.max(0, lines.length - TAIL);
  return (
    <>
      {hidden > 0 && (
        <button className="action" onClick={() => setAll(true)}>
          Show {hidden} earlier lines
        </button>
      )}
      <pre className="log">{lines.slice(hidden).join("\n")}</pre>
    </>
  );
}

/** One step or task: how it stands, who had a go at it, and what they did. */
function PartPage({ at }: { at: At }) {
  const { answer: tries } = useAnswer<View>(`/api/view?${query({ ...at, c: "/tries" })}`, 5000);
  const { answer, error } = useAnswer<View>(`/api/view?${query(at)}`, 5000);
  const goes = named(tries?.tables[0]);
  return (
    <>
      {goes.length > 0 && <h3>{goes.length > 1 ? `${goes.length} goes, the latest first` : "How it went"}</h3>}
      {goes.map((go, i) => (
        <div key={goes.length - i} className="go">
          <strong>{go.result}</strong>
          <small>{[go.who, short(go.time)].filter(Boolean).join(" · ")}</small>
          <Long>{go.why}</Long>
        </div>
      ))}
      <h3>What was done</h3>
      {error && <p className="error">{error}</p>}
      {!answer && !error && <p className="quiet">Looking…</p>}
      {answer && <Log lines={(answer.tables[0]?.rows ?? []).map((row) => row[0])} />}
    </>
  );
}

/** Every project's orders as they are worked: now, next in their order, and those that are over folded away. */
function OrdersPage({ at, go }: { at: At; go: Go }) {
  const { answer, error } = useAnswer<View>(`/api/view?${query(at)}`, 5000);
  if (!answer) return <p className={error ? "error" : "quiet"}>{error || "Looking…"}</p>;
  const all = named(answer.tables[0]);
  const projects = [...new Set(all.map((row) => row._project))].map((path) => all.filter((row) => row._project === path));
  // Those with work at hand or waiting come first.
  projects.sort((a, b) => Number(a[0]._part) - Number(b[0]._part));
  const show = (rows: typeof all) => (
    <div className="rows">
      {rows.map((row) => (
        <Row
          key={row._order}
          mark={row._part === "1" ? row.turn.split(" ")[0] : markOf(row.status)}
          name={row.what}
          more={row._part === "1" ? "" : row.status.replace(/^\S+ /, "")}
          time={row._part === "1" ? "" : short(row.time)}
          open={() => go({ c: answer.opens, project: row._project, order: row._order })}
        />
      ))}
    </div>
  );
  return (
    <>
      {all.length === 0 && <p className="quiet">Nothing here yet.</p>}
      {projects.map((rows) => {
        const [hand, queue, over] = ["0", "1", "2"].map((part) => rows.filter((row) => row._part === part));
        const held = hand.find((row) => !row.status.endsWith("running"));
        return (
          <section key={rows[0]._project}>
            <h2>{rows[0].project}</h2>
            {hand.length > 0 && <h3>{held ? "Needs attention" : "Now"}</h3>}
            {hand.length > 0 && show(hand)}
            {queue.length > 0 && <h3>{held ? "Next, once that is settled" : "Next, in this order"}</h3>}
            {queue.length > 0 && show(queue)}
            {over.length > 0 && (
              <details open={hand.length + queue.length === 0 && projects.length === 1}>
                <summary>Finished ({over.length})</summary>
                {show(over)}
              </details>
            )}
          </section>
        );
      })}
    </>
  );
}

function List({ at, go }: { at: At; go: Go }) {
  const { answer, error } = useAnswer<View>(`/api/view?${query(at)}`, 5000);

  const opening = (columns: string[], row: string[]) => {
    const of = (name: string) => row[columns.indexOf(name)] || undefined;
    if (!answer?.opens) return undefined;
    return () => go({ c: answer.opens, project: of("_project") ?? at.project, order: of("_order") ?? at.order, name: of("what") });
  };

  return (
    <>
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
        if (table.columns.filter((c) => !c.startsWith("_")).length === 1) return <Log key={t} lines={table.rows.map((row) => row[0])} />;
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
  const key = query(at);
  return (
    <>
      <header>
        {trail.length > 1 && <button onClick={back}>‹ Back</button>}
        <h1>{trail.length === 1 ? "Orders" : at.c === "/show" ? "Order" : (at.name ?? "Order")}</h1>
      </header>
      {at.c === "/orders" ? (
        <OrdersPage key={key} at={at} go={go} />
      ) : at.c === "/show" ? (
        <OrderPage key={key} at={at} go={go} back={back} />
      ) : at.c === "/tasks" ? (
        <TasksPage key={key} at={at} go={go} />
      ) : at.step ? (
        <PartPage key={key} at={at} />
      ) : (
        <List key={key} at={at} go={go} />
      )}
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
