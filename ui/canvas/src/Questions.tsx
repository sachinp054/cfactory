import { useState } from "react";
import type { Workflow } from "./workflow/model";
import type { Notes, Question } from "./workflow/notes";

type Props = { questions: Question[]; workflow: Workflow; done: (notes: Notes | null) => void };

/** Asks about unclear arrows. Each answer is that arrow's note. */
export function Questions({ questions, workflow, done }: Props) {
  const arrow = (id: string) => workflow.edges.find((e) => e.id === id)!;
  const title = (id: string) => workflow.nodes.find((n) => n.id === id)?.title || "Untitled step";
  const [notes, setNotes] = useState<Notes>(() => Object.fromEntries(questions.map((q) => [q.arrow, arrow(q.arrow).label])));
  return (
    <div className="veil">
      <form className="questions" onSubmit={(e) => (e.preventDefault(), done(notes))} onKeyDown={(e) => e.key === "Escape" && done(null)}>
        {questions.map((q, i) => (
          <label key={i}>
            {q.question}
            <small>
              Note on {title(arrow(q.arrow).from)} → {title(arrow(q.arrow).to)}
            </small>
            <input autoFocus={i === 0} value={notes[q.arrow]} onChange={(e) => setNotes({ ...notes, [q.arrow]: e.target.value })} />
          </label>
        ))}
        <div>
          <button type="button" onClick={() => done(null)}>
            Cancel
          </button>
          <button type="submit">Save</button>
        </div>
      </form>
    </div>
  );
}
