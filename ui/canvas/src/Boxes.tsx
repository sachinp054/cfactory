import {
  BaseEdge,
  EdgeLabelRenderer,
  getBezierPath,
  getSmoothStepPath,
  Handle,
  Position,
  type Edge,
  type EdgeProps,
  type Node,
  type NodeProps,
} from "@xyflow/react";
import { useState } from "react";
import { loopPath } from "./workflow/loopPath";
import type { BoxState } from "./workflow/runState";

export type StepNode = Node<
  { title: string; goal: string; file?: string; state?: BoxState; onEdit: (field: "title" | "goal", value: string) => void },
  "step"
>;
export type ArrowEdge = Edge<{ label: string; loop: boolean; dotted?: boolean; count?: string; onEdit: (value: string) => void }, "arrow">;

/** Text that turns into a one-line input on double click. */
function Inline({ value, placeholder, onCommit }: { value: string; placeholder: string; onCommit: (v: string) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const commit = () => {
    if (draft !== null) onCommit(draft);
    setDraft(null);
  };
  if (draft === null) {
    return (
      <div className={value ? "text" : "text empty"} onDoubleClick={() => setDraft(value)}>
        {value || placeholder}
      </div>
    );
  }
  return (
    <input
      className="nodrag nopan"
      autoFocus
      value={draft}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => {
        if (e.key === "Enter") commit();
        if (e.key === "Escape") setDraft(null);
      }}
    />
  );
}

export function StepBox({ data, selected }: NodeProps<StepNode>) {
  return (
    <div className={["step", data.file && "file", data.state, selected && "selected"].filter(Boolean).join(" ")}>
      {/* One dot a side. An arrow may start or end at any of them. */}
      {Object.values(Position).map((side) => (
        <Handle key={side} id={side} type="source" position={side} />
      ))}
      <div className="title">
        <Inline value={data.title} placeholder="Title" onCommit={(v) => data.onEdit("title", v)} />
      </div>
      <Inline value={data.goal} placeholder="Goal" onCommit={(v) => data.onEdit("goal", v)} />
      {data.state && <div className="state">{data.state}</div>}
      {data.file && <div className="state">file: {data.file}</div>}
    </div>
  );
}

export function Arrow(props: EdgeProps<ArrowEdge>) {
  const { sourceX, sourceY, targetX, targetY, data, selected, markerEnd } = props;
  let path: string, x: number, y: number;
  if (props.sourcePosition === props.targetPosition) {
    [path, x, y] = getSmoothStepPath({ ...props, offset: 30 }); // out, along and back in
  } else if (data?.loop && props.sourcePosition === Position.Right && props.targetPosition === Position.Left) {
    const curve = loopPath({ x: sourceX, y: sourceY }, { x: targetX, y: targetY });
    [path, x, y] = [curve.path, curve.label.x, curve.label.y];
  } else {
    [path, x, y] = getBezierPath(props);
  }
  return (
    <>
      <BaseEdge path={path} markerEnd={markerEnd} />
      <EdgeLabelRenderer>
        {!data?.dotted && (data?.label || data?.count || selected) && (
          <div className="label nodrag nopan" style={{ transform: `translate(-50%, -50%) translate(${x}px, ${y}px)` }}>
            <Inline value={data?.label ?? ""} placeholder="Label" onCommit={(v) => data?.onEdit(v)} />
            {data?.count && <span className="badge">{data.count}</span>}
          </div>
        )}
      </EdgeLabelRenderer>
    </>
  );
}
