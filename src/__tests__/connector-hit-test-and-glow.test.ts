/* @vitest-environment jsdom */
import { describe, it, expect, vi } from "vitest";
import { Connector } from "../canvas/Connector";
import type { CanvasNode } from "../canvas/Node";
import { getCanvasColors } from "../canvas/theme-colors";

function endpoint(id: string, port: { id: string; isInput: boolean; x: number; y: number }): CanvasNode {
  return { data: { id }, ports: [port] } as unknown as CanvasNode;
}

function wireBetween(from: [number, number], to: [number, number]) {
  const nodes = new Map<string, CanvasNode>([
    ["a", endpoint("a", { id: "output", isInput: false, x: from[0], y: from[1] })],
    ["b", endpoint("b", { id: "input", isInput: true, x: to[0], y: to[1] })],
  ]);
  const conn = new Connector({ id: "w", from_node: "a", from_port: "output", to_node: "b", to_port: "input", condition: null, on_success: null, on_failure: null });
  return { conn, nodes };
}

const bezier = (p0: number, p1: number, p2: number, p3: number, t: number) => {
  const m = 1 - t;
  return m * m * m * p0 + 3 * m * m * t * p1 + 3 * m * t * t * p2 + t * t * t * p3;
};

describe("wire hit test", () => {
  it.each([
    ["a short wire", [0, 0], [400, 200], 8],
    ["a long wire at zoom 1", [0, 0], [900, 300], 8],
    ["a long wire at zoom 2", [0, 0], [900, 300], 4],
    ["a very long wire at zoom 4", [0, 0], [1600, 600], 2],
  ] as const)("hits every point along %s, including the last 4%%", (_label, from, to, tol) => {
    const { conn, nodes } = wireBetween([from[0], from[1]], [to[0], to[1]]);
    const cp = Math.max(Math.abs(to[0] - from[0]) * 0.55, 80);
    for (let t = 0; t <= 1.0001; t += 0.005) {
      const x = bezier(from[0], from[0] + cp, to[0] - cp, to[0], Math.min(t, 1));
      const y = bezier(from[1], from[1], to[1], to[1], Math.min(t, 1));
      expect(conn.containsPoint(x, y, nodes, tol)).toBe(true);
    }
  });

  it("still rejects points far from the curve, even inside its bounding box", () => {
    const { conn, nodes } = wireBetween([0, 0], [900, 300]);
    expect(conn.containsPoint(450, 300, nodes, 8)).toBe(false);
    expect(conn.containsPoint(100, 300, nodes, 8)).toBe(false);
  });

  it("answers false for non-finite pointer coordinates and a non-positive tolerance", () => {
    const { conn, nodes } = wireBetween([0, 0], [400, 200]);
    expect(conn.containsPoint(NaN, 10, nodes)).toBe(false);
    expect(conn.containsPoint(10, Infinity, nodes)).toBe(false);
    expect(conn.containsPoint(0, 0, nodes, 0)).toBe(false);
    expect(conn.containsPoint(0, 0, nodes, NaN)).toBe(false);
  });
});

function fakeContext(addColorStop: (offset: number, color: string) => void) {
  const alphaAtFill: number[] = [];
  const saved: number[] = [];
  const ctx = {
    globalAlpha: 1,
    save: vi.fn(() => saved.push(ctx.globalAlpha)),
    restore: vi.fn(() => { ctx.globalAlpha = saved.pop() ?? 1; }),
    beginPath: vi.fn(), moveTo: vi.fn(), lineTo: vi.fn(), closePath: vi.fn(),
    bezierCurveTo: vi.fn(), stroke: vi.fn(), setLineDash: vi.fn(), translate: vi.fn(), rotate: vi.fn(),
    arc: vi.fn(), fill: vi.fn(() => alphaAtFill.push(ctx.globalAlpha)),
    createRadialGradient: vi.fn(() => ({ addColorStop })),
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, raw: ctx, alphaAtFill, saved };
}

describe("running wire glow", () => {
  it("fades the theme's run colour with the context alpha instead of editing the colour string", () => {
    const stops: Array<[number, string]> = [];
    const { ctx, raw, alphaAtFill, saved } = fakeContext((o, c) => { stops.push([o, c]); });
    const { conn, nodes } = wireBetween([0, 0], [300, 100]);
    conn.active = true;
    conn.draw(ctx, nodes, 0.1);

    expect(stops[0]).toEqual([0, getCanvasColors().actionRun]);
    expect(alphaAtFill).toContain(0.8);
    expect(raw.globalAlpha).toBe(1);
    expect(saved).toEqual([]);
  });

  it("draws the dot without the glow when the browser rejects the colour", () => {
    const { ctx, raw, saved } = fakeContext(() => { throw new SyntaxError("unparseable colour"); });
    const { conn, nodes } = wireBetween([0, 0], [300, 100]);
    conn.active = true;
    expect(() => conn.draw(ctx, nodes, 0.1)).not.toThrow();
    expect(raw.arc.mock.calls.some(c => c[2] === 3)).toBe(true);
    expect(raw.globalAlpha).toBe(1);
    expect(saved).toEqual([]);
  });
});
