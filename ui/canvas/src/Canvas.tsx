import {
  Background,
  BackgroundVariant,
  ConnectionMode,
  MarkerType,
  ReactFlow,
  ReactFlowProvider,
  useEdgesState,
  useNodesState,
  useReactFlow,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { Arrow, StepBox, type ArrowEdge, type StepNode } from "./Boxes";
import { change, redo, start, undo } from "./workflow/history";
import { fileName, isFile, markLoops, type Side, type Workflow } from "./workflow/model";
import type { Run } from "./workflow/runState";
import { nearestSide, sidesOf } from "./workflow/sides";

const nodeTypes = { step: StepBox };
const edgeTypes = { arrow: Arrow };
const newId = () => crypto.randomUUID().slice(0, 8);

export type Edit = (make: (w: Workflow) => Workflow) => void;
type Props = { initial: Workflow; onChange: (w: Workflow) => void; run: Run; editor: RefObject<Edit | null>; narrow: boolean };

/** Which dots an arrow is drawn between. */
function handles(e: Workflow["edges"][number], graph: Workflow) {
  const [from, to] = [e.from, e.to].map((id) => graph.nodes.find((n) => n.id === id));
  if (!from || !to) return {};
  const [sourceHandle, targetHandle] = sidesOf(e, from, to);
  return { sourceHandle, targetHandle };
}

function Board({ initial, onChange, run, editor, narrow }: Props) {
  const [history, setHistory] = useState(() => start(initial));
  const [nodes, setNodes, onNodesChange] = useNodesState<StepNode>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<ArrowEdge>([]);
  const { screenToFlowPosition, fitView } = useReactFlow();
  // Keep the whole drawing in sight when the prompt opens or closes beside it.
  useEffect(() => void setTimeout(() => fitView({ maxZoom: 1 }), 50), [narrow, fitView]);
  const graph = history.now;
  const [from, setFrom] = useState<string | null>(null); // the step clicked first, waiting for a second
  const pending = graph.nodes.some((n) => n.id === from) ? from : null;
  const joined = useRef(false); // whether the last click drew an arrow

  /** Every edit goes through here, so that each one can be undone. */
  const edit = useCallback((make: (w: Workflow) => Workflow) => setHistory((h) => change(h, markLoops(make(h.now)))), []);

  /** Draws an arrow. One that is already there only moves to the sides now asked for. */
  const connect = (from: string, to: string, sides: { fromSide?: Side; toSide?: Side } = {}) => {
    if (from === to) return false;
    const there = graph.edges.find((e) => e.from === from && e.to === to);
    const dotted = isFile(graph, from) || isFile(graph, to); // a file is only ever written or read
    if (!there)
      edit((w) => ({ ...w, edges: [...w.edges, { id: newId(), from, to, label: "", loop: false, ...(dotted && { dotted }), ...sides }] }));
    else if (sides.fromSide) edit((w) => ({ ...w, edges: w.edges.map((e) => (e.id === there.id ? { ...e, ...sides } : e)) }));
    return !there;
  };

  useEffect(() => onChange(graph), [graph, onChange]);
  useEffect(() => void (editor.current = edit), [editor, edit]);

  // The saved graph is the truth; React Flow's own state keeps selection and measured sizes.
  useEffect(() => {
    setNodes((old) =>
      graph.nodes.map((n) => ({
        ...old.find((o) => o.id === n.id),
        id: n.id,
        type: "step" as const,
        position: { x: n.x, y: n.y },
        data: {
          title: n.title,
          goal: n.goal,
          file: isFile(graph, n.id) ? fileName(n) : undefined,
          state: run.boxes[n.id],
          onEdit: (field: "title" | "goal", value: string) =>
            edit((w) => ({ ...w, nodes: w.nodes.map((m) => (m.id === n.id ? { ...m, [field]: value } : m)) })),
        },
      })),
    );
    setEdges((old) =>
      graph.edges.map((e) => ({
        ...old.find((o) => o.id === e.id),
        id: e.id,
        type: "arrow" as const,
        source: e.from,
        target: e.to,
        ...handles(e, graph),
        markerEnd: { type: MarkerType.ArrowClosed, color: "#555" },
        animated: run.activeEdge === e.id,
        className: [run.activeEdge === e.id && "active", e.dotted && "dotted"].filter(Boolean).join(" "),
        data: {
          label: e.label,
          loop: e.loop,
          dotted: e.dotted,
          count: run.loops[e.id] ? `↻ ${run.loops[e.id]}/${e.maxRetries}` : undefined,
          onEdit: (label: string) => edit((w) => ({ ...w, edges: w.edges.map((f) => (f.id === e.id ? { ...f, label } : f)) })),
        },
      })),
    );
  }, [graph, run, edit, setNodes, setEdges]);

  useEffect(() => {
    const keys = (event: KeyboardEvent) => {
      if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement) return;
      if (event.key === "Escape") setFrom(null);
      const command = event.metaKey || event.ctrlKey;
      // D makes the chosen arrows dotted, or solid again.
      if (!command && event.key.toLowerCase() === "d") {
        const chosen = new Set(edges.filter((e) => e.selected).map((e) => e.id));
        const turned = (e: Workflow["edges"][number]) => ({ ...e, dotted: !e.dotted, label: e.dotted ? e.label : "" });
        if (chosen.size) edit((w) => ({ ...w, edges: w.edges.map((e) => (chosen.has(e.id) ? turned(e) : e)) }));
      }
      if (!command || event.key.toLowerCase() !== "z") return;
      event.preventDefault();
      setHistory(event.shiftKey ? redo : undo);
    };
    window.addEventListener("keydown", keys);
    return () => window.removeEventListener("keydown", keys);
  }, [edges, edit]);

  return (
    <div
      className="board"
      onDoubleClick={(event) => {
        if (!(event.target as Element).classList.contains("react-flow__pane")) return;
        const at = screenToFlowPosition({ x: event.clientX, y: event.clientY });
        const node = { id: newId(), title: "", goal: "", x: at.x - 110, y: at.y - 35, kind: "agent" as const, details: {} };
        edit((w) => ({ ...w, nodes: [...w.nodes, node] }));
      }}
    >
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={nodeTypes}
        edgeTypes={edgeTypes}
        onNodesChange={onNodesChange}
        onEdgesChange={onEdgesChange}
        connectionMode={ConnectionMode.Loose} // every dot can start or end an arrow
        onConnect={(c) => connect(c.source, c.target, { fromSide: c.sourceHandle as Side, toSide: c.targetHandle as Side })}
        // Click one step, then another, to join them.
        onNodeClick={(event, node) => {
          // The second click of a double-click is for editing; a dot and a text field do their own thing.
          if (event.detail > 1 || (event.target as Element).closest("input, .react-flow__handle")) return;
          joined.current = pending !== null && pending !== node.id && connect(pending, node.id);
          setFrom(pending === null ? node.id : null);
        }}
        onNodeDoubleClick={() => {
          if (joined.current) setHistory(undo); // its first click drew an arrow nobody meant
          joined.current = false;
          setFrom(null);
        }}
        onPaneClick={() => setFrom(null)}
        // Letting go anywhere on a box joins it, not only on its dot.
        onConnectEnd={(event, { isValid, fromNode, fromHandle }) => {
          const box = (event.target as Element).closest(".react-flow__node");
          const other = box?.getAttribute("data-id");
          if (isValid || !fromNode || !box || !other) return;
          const { clientX, clientY } = event as MouseEvent;
          connect(fromNode.id, other, {
            fromSide: fromHandle?.id as Side,
            toSide: nearestSide(box.getBoundingClientRect(), clientX, clientY),
          });
        }}
        onNodeDragStop={(_, __, moved) =>
          edit((w) => ({
            ...w,
            nodes: w.nodes.map((n) => {
              const to = moved.find((m) => m.id === n.id)?.position;
              return to ? { ...n, x: to.x, y: to.y } : n;
            }),
          }))
        }
        onDelete={(gone) => {
          const ids = new Set([...gone.nodes, ...gone.edges].map((x) => x.id));
          edit((w) => ({ ...w, nodes: w.nodes.filter((n) => !ids.has(n.id)), edges: w.edges.filter((e) => !ids.has(e.id)) }));
        }}
        forceColorMode="light" // like the rest of the app; in dark mode the arrows all but vanish
        deleteKeyCode={["Delete", "Backspace"]}
        zoomOnDoubleClick={false}
        minZoom={0.1}
        fitView={initial.nodes.length > 0} // an opened workflow is centred; a new one must not jump
        fitViewOptions={{ maxZoom: 1 }}
      >
        <Background variant={BackgroundVariant.Dots} gap={20} />
      </ReactFlow>
      {graph.nodes.length === 0 && (
        <p className="hint">Double-click to add a step. Click one step, then another, to join them with an arrow.</p>
      )}
      {pending && <p className="hint top">Now click the step the arrow goes to. Esc cancels.</p>}
      {!pending && edges.some((e) => e.selected) && <p className="hint top">Press D to make this arrow dotted or solid.</p>}
    </div>
  );
}

/** The embeddable canvas. Give it a new `key` to open another workflow. */
export function Canvas(props: Props) {
  return (
    <ReactFlowProvider>
      <Board {...props} />
    </ReactFlowProvider>
  );
}
