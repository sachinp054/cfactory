type Point = { x: number; y: number };

const REACH = 80; // how far the curve swings out beside the boxes
const DROP = 110; // how far below the lower anchor it runs

/** A backward arrow: out of the right side, under both boxes, into the left side. */
export function loopPath(from: Point, to: Point) {
  const low = Math.max(from.y, to.y) + DROP;
  const mid = (from.x + to.x) / 2;
  const path =
    `M ${from.x},${from.y} C ${from.x + REACH},${from.y} ${from.x + REACH},${low} ${mid},${low} ` +
    `C ${to.x - REACH},${low} ${to.x - REACH},${to.y} ${to.x},${to.y}`;
  return { path, label: { x: mid, y: low } };
}
