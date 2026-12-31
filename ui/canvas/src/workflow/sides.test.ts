import { describe, expect, it } from "vitest";
import type { Arrow, Step } from "./model";
import { nearestSide, sidesOf } from "./sides";

const at = (x: number, y: number): Step => ({ id: `${x},${y}`, title: "", goal: "", x, y, kind: "agent", details: {} });
const arrow: Arrow = { id: "e", from: "a", to: "b", label: "", loop: false };

describe("the sides of an arrow", () => {
  it("face each other when none were chosen", () => {
    expect(sidesOf(arrow, at(0, 0), at(320, 0))).toEqual(["right", "left"]);
    expect(sidesOf(arrow, at(320, 0), at(0, 0))).toEqual(["left", "right"]);
    expect(sidesOf(arrow, at(0, 0), at(60, 200))).toEqual(["bottom", "top"]);
  });

  it("take a loop round the outside", () => {
    const back = { ...arrow, loop: true };
    expect(sidesOf(back, at(320, 0), at(0, 0))).toEqual(["right", "left"]);
    expect(sidesOf(back, at(0, 200), at(0, 0))).toEqual(["right", "right"]);
  });

  it("are the ones it was drawn between", () => {
    expect(sidesOf({ ...arrow, fromSide: "bottom", toSide: "bottom" }, at(0, 0), at(320, 0))).toEqual(["bottom", "bottom"]);
    expect(nearestSide({ left: 0, right: 220, top: 0, bottom: 70 }, 100, 65)).toBe("bottom");
  });
});
