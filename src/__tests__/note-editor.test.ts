// @vitest-environment jsdom
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { showNoteEditor } from "../panels/NoteEditor";
import type { CanvasNode } from "../canvas/Node";

function note(id: string, style: "note" | "frame" = "note"): CanvasNode {
  return { noteStyle: style, width: 200, height: 100, data: { id, config: {}, position: { x: 0, y: 0 } } } as unknown as CanvasNode;
}

function setup(...nodes: CanvasNode[]) {
  const canvas = {
    zoom: 1, panX: 0, panY: 0,
    nodes: new Map(nodes.map(n => [n.data.id, n])),
    beginNodeEdit: vi.fn(), commitNodeEdit: vi.fn(), clearSelection: vi.fn(), selectNode: vi.fn(), deleteSelected: vi.fn(),
  };
  const el = document.createElement("canvas");
  Object.assign(el, { __canvas: canvas });
  return { canvas, open: (n: CanvasNode) => showNoteEditor(n, el, () => {}) };
}

const editor = () => document.getElementById("note-inline-editor");
const field = () => editor()!.querySelector<HTMLElement>(".note-inline-textarea")!;
const outsideClick = () => document.body.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));

beforeEach(() => { document.body.innerHTML = ""; });
afterEach(() => { outsideClick(); });

describe("showNoteEditor", () => {
  it.each([
    ["Escape", { isComposing: true }],
    ["Enter", { isComposing: true }],
    ["Enter", { keyCode: 229 }],
  ])("stays open when %s belongs to an input method (%o)", (key, init) => {
    const n = note("a", "frame");
    setup(n).open(n);
    field().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, ...init }));
    expect(editor()).not.toBeNull();
  });

  it("keeps an empty new note when it is reopened while already being edited", () => {
    const n = note("a");
    const { canvas, open } = setup(n);
    open(n);
    open(n);
    expect(canvas.deleteSelected).not.toHaveBeenCalled();
    expect(document.querySelectorAll("#note-inline-editor")).toHaveLength(1);
  });

  it("closes the previous editor fully before opening another note", () => {
    const a = note("a"), b = note("b");
    const { canvas, open } = setup(a, b);
    open(a);
    open(b);
    expect(canvas.deleteSelected).toHaveBeenCalledTimes(1); // the abandoned empty note
    field().dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    expect(canvas.deleteSelected).toHaveBeenCalledTimes(1); // its outside-click listener is gone
  });
});
