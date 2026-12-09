// @vitest-environment jsdom

import { describe, it, expect, beforeAll, beforeEach } from "vitest";
import type { Canvas } from "../canvas/Canvas";
import { initInterpolationAutocomplete } from "../interpolation";
import { setRunOutputs } from "../data-sources";

function typeInPopover(text: string, nodeId = "c", caret = text.length): void {
  const pop = document.createElement("div");
  pop.className = "node-popover";
  pop.dataset.nodeId = nodeId;
  const input = document.createElement("input");
  pop.appendChild(input);
  document.body.appendChild(pop);
  input.value = text;
  input.setSelectionRange(caret, caret);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

function press(key: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const e = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  document.dispatchEvent(e);
  return e;
}

function row(path: string): HTMLElement {
  return [...document.querySelectorAll<HTMLElement>(".interp-item")].find(i => i.textContent === path)!;
}

function popoverInput(): HTMLInputElement {
  return document.querySelector<HTMLInputElement>(".node-popover input")!;
}

function shownPaths(): string[] {
  return [...document.querySelectorAll(".interp-path")].map(e => e.textContent ?? "");
}

function activeIndex(): number {
  const items = [...document.querySelectorAll(".interp-item")];
  return items.findIndex(i => i.classList.contains("active"));
}

function makeGraph(): Canvas {
  const node = (id: string, name: string, output_schema?: Record<string, unknown>) =>
    [id, { data: { id, name, output_schema } }] as const;
  const nodes = new Map([
    node("a", "A"),
    node("b", "Code (JS)", { properties: { total: { type: "number" } } }),
    node("c", "C"),
    node("d", "Downstream"),
    node("x", "Unconnected"),
  ]);
  const connectors = new Map([
    ["1", { data: { from_node: "a", to_node: "c" } }],
    ["2", { data: { from_node: "b", to_node: "c" } }],
    ["3", { data: { from_node: "c", to_node: "d" } }],
  ]);
  return { nodes, connectors } as unknown as Canvas;
}

describe("interpolation dropdown keyboard navigation", () => {
  beforeAll(() => {
    initInterpolationAutocomplete(makeGraph());
  });

  beforeEach(() => {
    document.body.innerHTML = "";
    typeInPopover("{{");
  });

  it("moves the highlight down one item at a time", () => {
    press("ArrowDown");
    expect(activeIndex()).toBe(0);
    press("ArrowDown");
    expect(activeIndex()).toBe(1);
  });

  it("keeps the last item highlighted when ArrowDown is pressed at the end", () => {
    const last = document.querySelectorAll(".interp-item").length - 1;
    for (let i = 0; i <= last + 2; i++) press("ArrowDown");
    expect(activeIndex()).toBe(last);
  });

  it("keeps the first item highlighted when ArrowUp is pressed at the top", () => {
    press("ArrowDown");
    press("ArrowUp");
    expect(activeIndex()).toBe(0);
  });
});

describe("interpolation dropdown contents", () => {
  beforeAll(() => { initInterpolationAutocomplete(makeGraph()); });
  beforeEach(() => { document.body.innerHTML = ""; setRunOutputs(null); });

  it("offers upstream nodes only, never downstream or unconnected ones", () => {
    typeInPopover("{{");
    const text = shownPaths().join("\n");
    expect(text).toContain("A.output");
    expect(text).not.toContain("Downstream");
    expect(text).not.toContain("Unconnected");
    expect(text).not.toContain("C.output");
  });

  it("lists schema fields and real nested keys from the last run, with no invented result/content/value", () => {
    setRunOutputs({ a: { latest: { title: "Hi" } } });
    typeInPopover("{{");
    const paths = shownPaths();
    expect(paths).toContain("A.output.latest.title");
    expect(paths).toContain("Code (JS).output.total");
    expect(paths.some(p => /\.output\.(result|content|value)$/.test(p))).toBe(false);
  });

  it("inserts the full node name when it contains parentheses", () => {
    typeInPopover("{{Code");
    const item = [...document.querySelectorAll<HTMLElement>(".interp-item")]
      .find(i => i.textContent === "Code (JS).output")!;
    item.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    const input = document.querySelector<HTMLInputElement>(".node-popover input")!;
    expect(input.value).toBe("{{Code (JS).output}}");
  });

  it("shows nothing when the popover does not say which node is open", () => {
    const pop = document.createElement("div");
    pop.className = "node-popover";
    const input = document.createElement("input");
    pop.appendChild(input);
    document.body.appendChild(pop);
    input.value = "{{";
    input.setSelectionRange(2, 2);
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(document.querySelectorAll(".interp-item").length).toBe(0);
  });
});

describe("interpolation dropdown selection", () => {
  beforeAll(() => { initInterpolationAutocomplete(makeGraph()); });
  beforeEach(() => { document.body.innerHTML = ""; setRunOutputs(null); });

  it("enter_inserts_the_first_path_when_none_is_highlighted_and_closes_the_list", () => {
    typeInPopover("{{");
    const first = shownPaths()[0];
    expect(press("Enter").defaultPrevented).toBe(true);
    expect(popoverInput().value).toBe(`{{${first}}}`);
    expect(document.getElementById("interp-dropdown")!.classList.contains("hidden")).toBe(true);
  });

  it("tab_inserts_the_highlighted_path", () => {
    typeInPopover("{{");
    press("ArrowDown");
    press("ArrowDown");
    const second = shownPaths()[1];
    press("Tab");
    expect(popoverInput().value).toBe(`{{${second}}}`);
  });

  it("shift_tab_and_enter_during_ime_composition_are_left_to_the_browser", () => {
    typeInPopover("{{");
    expect(press("Tab", { shiftKey: true }).defaultPrevented).toBe(false);
    expect(press("Enter", { isComposing: true }).defaultPrevented).toBe(false);
    expect(popoverInput().value).toBe("{{");
  });

  it("picking_with_the_caret_inside_a_finished_reference_replaces_that_reference", () => {
    typeInPopover("{{A.output.x}}", "c", 2);
    row("A.output").dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    expect(popoverInput().value).toBe("{{A.output}}");
    expect(popoverInput().selectionStart).toBe(12);
  });

  it("picking_keeps_a_later_reference_in_the_same_value", () => {
    typeInPopover("{{ then {{A.output}}", "c", 2);
    row("Code (JS).output").dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    expect(popoverInput().value).toBe("{{Code (JS).output}} then {{A.output}}");
  });

  it("a_right_click_on_a_row_inserts_nothing_and_a_left_click_does", () => {
    typeInPopover("{{");
    row("A.output").dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 2 }));
    expect(popoverInput().value).toBe("{{");
    row("A.output").dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 }));
    expect(popoverInput().value).toBe("{{A.output}}");
  });

  it("calling_init_again_does_not_add_a_second_set_of_listeners", () => {
    initInterpolationAutocomplete(makeGraph());
    typeInPopover("{{");
    press("ArrowDown");
    expect(activeIndex()).toBe(0);
  });

  it("escape_in_the_field_hides_only_the_list_and_the_next_escape_passes_through", () => {
    typeInPopover("{{");
    const seen: boolean[] = [];
    const popoverEsc = (e: KeyboardEvent) => { if (e.key === "Escape") seen.push(true); };
    document.addEventListener("keydown", popoverEsc, true);
    const esc = () => popoverInput().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    esc();
    expect(document.getElementById("interp-dropdown")!.classList.contains("hidden")).toBe(true);
    expect(seen).toEqual([]);
    esc();
    expect(seen).toEqual([true]);
    document.removeEventListener("keydown", popoverEsc, true);
  });
});
