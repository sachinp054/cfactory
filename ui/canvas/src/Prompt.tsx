import { useState } from "react";
import type { Edit } from "./Canvas";
import { withOwnHow } from "./workflow/describe";
import { compileMarkdown, howOf, isFile, stages, type Step, type Workflow } from "./workflow/model";

/** Text that is put in when you leave it, so that one change is one step of undo. */
function Field({ label, value, commit }: { label: string; value: string; commit: (v: string) => void }) {
  const rows = value.split("\n").reduce((all, line) => all + Math.max(1, Math.ceil(line.length / 56)), 0);
  return (
    <label>
      {label}
      <textarea
        key={value}
        rows={Math.max(2, rows)}
        defaultValue={value}
        onBlur={(e) => e.target.value !== value && commit(e.target.value)}
      />
    </label>
  );
}

/** The whole workflow as the agents are given it, beside the drawing. */
export function Prompt({ workflow, edit }: { workflow: Workflow; edit: Edit }) {
  const [exact, setExact] = useState(false);
  const change = (id: string, to: (s: Step) => Step) => edit((w) => ({ ...w, nodes: w.nodes.map((s) => (s.id === id ? to(s) : s)) }));
  const fields = (s: Step) => (
    <>
      <Field label="Goal (yours; kept word for word)" value={s.goal} commit={(goal) => change(s.id, (old) => ({ ...old, goal }))} />
      <Field
        label="How (written by AI when you save; edit freely)"
        value={howOf(s)}
        commit={(how) => change(s.id, (old) => withOwnHow(old, how))}
      />
    </>
  );
  return (
    <aside className="prompt">
      <nav>
        <button disabled={!exact} onClick={() => setExact(false)}>
          Edit
        </button>
        <button disabled={exact} onClick={() => setExact(true)}>
          Exact text
        </button>
      </nav>
      {exact ? (
        <pre>{compileMarkdown(workflow)}</pre>
      ) : (
        <>
          {stages(workflow).map(({ step, number, ways }) => (
            <section key={step.id}>
              <h3>
                {number}. {step.title || "Untitled step"}
              </h3>
              {fields(step)}
              <pre>{ways.join("\n").split("**").join("")}</pre>
            </section>
          ))}
          {workflow.nodes
            .filter((n) => isFile(workflow, n.id))
            .map((file) => (
              <section key={file.id}>
                <h3>File: {file.title || "Untitled file"}</h3>
                {fields(file)}
              </section>
            ))}
          <section>
            <h3>Rules for every step</h3>
            <Field label="One a line" value={workflow.rules ?? ""} commit={(rules) => edit((w) => ({ ...w, rules }))} />
          </section>
        </>
      )}
    </aside>
  );
}
