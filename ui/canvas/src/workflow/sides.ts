import type { Arrow, Side, Step } from "./model";

const WIDE = 220; // a step box, roughly
const TALL = 70;

/** The sides an arrow leaves and enters by: those it was drawn between, else the two that face each other. */
export function sidesOf(arrow: Arrow, from: Step, to: Step): [Side, Side] {
  const [dx, dy] = [to.x - from.x, to.y - from.y];
  const beside = Math.abs(dx) - WIDE >= Math.abs(dy) - TALL; // the wider gap is sideways
  let out: Side, into: Side;
  // A loop goes round the outside, clear of the arrow going forward.
  if (arrow.loop) [out, into] = beside ? ["right", "left"] : ["right", "right"];
  else if (beside) [out, into] = dx >= 0 ? ["right", "left"] : ["left", "right"];
  else [out, into] = dy >= 0 ? ["bottom", "top"] : ["top", "bottom"];
  return [arrow.fromSide ?? out, arrow.toSide ?? into];
}

/** The side of a box nearest to a point. */
export function nearestSide(box: { left: number; right: number; top: number; bottom: number }, x: number, y: number): Side {
  const away: [number, Side][] = [
    [x - box.left, "left"],
    [box.right - x, "right"],
    [y - box.top, "top"],
    [box.bottom - y, "bottom"],
  ];
  return away.sort((a, b) => a[0] - b[0])[0][1];
}
