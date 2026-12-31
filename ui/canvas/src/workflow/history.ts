export type History<T> = { past: T[]; now: T; future: T[] };

export const start = <T>(now: T): History<T> => ({ past: [], now, future: [] });

/** Records a change. A change that alters nothing is not an undo step. */
export function change<T>(h: History<T>, next: T): History<T> {
  if (JSON.stringify(next) === JSON.stringify(h.now)) return h;
  return { past: [...h.past, h.now], now: next, future: [] };
}

export function undo<T>(h: History<T>): History<T> {
  if (!h.past.length) return h;
  return { past: h.past.slice(0, -1), now: h.past[h.past.length - 1], future: [h.now, ...h.future] };
}

export function redo<T>(h: History<T>): History<T> {
  if (!h.future.length) return h;
  return { past: [...h.past, h.now], now: h.future[0], future: h.future.slice(1) };
}
