// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn((_cmd: string): Promise<unknown> => Promise.resolve([]));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (cmd: string) => invoke(cmd), convertFileSrc: (p: string) => p }));

const cancelRun = vi.fn((_id: string) => Promise.resolve());
vi.mock("../ipc/workflow", () => ({ runWorkflow: () => new Promise(() => {}), cancelRun: (id: string) => cancelRun(id) }));

let watchers = 0;
vi.mock("../data-sources", async (importOriginal) => {
  const real = await importOriginal<typeof import("../data-sources")>();
  return {
    ...real,
    onRunOutputsChange: (fn: () => void) => {
      watchers++;
      const stop = real.onRunOutputsChange(fn);
      return () => { watchers--; stop(); };
    },
  };
});

import { CanvasNode } from "../canvas/Node";
import type { Canvas } from "../canvas/Canvas";
import type { ExtensionContext } from "../node-configs/popover-utils";
import { closePopover, showPopover } from "../popover/lifecycle";
import { renderConfigFieldsLoop, renderCredentialSection, type PropSchema } from "../popover/field-renderer";

function makeNode(nodeTypeId: string, config: Record<string, unknown> = {}, properties: Record<string, PropSchema> = {}): CanvasNode {
  return new CanvasNode({
    id: "cur", node_type_id: nodeTypeId, node_type: "action", name: "Step", config, credentials: {},
    position: { x: 0, y: 0 }, ports: { inputs: [], outputs: [] },
    input_schema: { properties }, output_schema: {},
    retry: { max_attempts: 3, backoff_ms: 500 }, fallback_node: null, dynamic_ports: false,
  });
}

function makeCtx(node: CanvasNode): ExtensionContext {
  return {
    node, body: document.createElement("div"), canvasEl: document.createElement("canvas"),
    onChange: () => {}, creds: [], rerender: () => {},
  };
}

function fields(node: CanvasNode, props: Record<string, PropSchema>): HTMLElement {
  const ctx = makeCtx(node);
  renderConfigFieldsLoop(ctx, Object.entries(props), []);
  return ctx.body;
}

function keydown(el: Element, key: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const e = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  el.dispatchEvent(e);
  return e;
}

beforeEach(() => { document.body.innerHTML = ""; invoke.mockClear(); cancelRun.mockClear(); });

describe("a popover with a text field", () => {
  const canvasEl = document.createElement("canvas");
  const upstream = { data: { id: "up", name: "Feed", node_type_id: "feed_parser", config: {}, ports: {}, input_schema: {}, output_schema: {} } };
  const ai = { data: { id: "ai", name: "Ask", node_type_id: "ai_prompt", config: { provider: "local", model: "llama3", base_url: "http://localhost:11434/v1" }, credentials: {}, ports: {}, input_schema: {}, output_schema: {} } };

  async function open(): Promise<HTMLElement> {
    const node = makeNode("notification", {}, { message: { type: "string" } });
    const graph = {
      nodes: new Map<string, unknown>([["up", upstream], ["ai", ai], ["cur", node]]),
      connectors: new Map([["e", { data: { from_node: "up", to_node: "cur" } }]]),
      panX: 0, panY: 0, zoom: 1,
    };
    (canvasEl as unknown as { __canvas: unknown }).__canvas = graph;
    const canvas = { ...graph, beginNodeEdit: () => {}, commitNodeEdit: () => {} } as unknown as Canvas;
    const shown = showPopover(node, canvasEl, () => {}, canvas);
    await vi.advanceTimersByTimeAsync(200);
    await shown;
    return document.getElementById("node-popover")!;
  }

  function startDescribe(pop: HTMLElement): HTMLTextAreaElement {
    pop.querySelector<HTMLButtonElement>(".field-describe")!.click();
    const input = pop.querySelector<HTMLTextAreaElement>(".field-describe-input")!;
    input.value = "a summary";
    pop.querySelector<HTMLButtonElement>(".field-describe-primary")!.click();
    return input;
  }

  beforeEach(() => vi.useFakeTimers());
  afterEach(() => { closePopover(false); vi.useRealTimers(); });

  it("closing it cancels a describe request and drops the run-output watch", async () => {
    startDescribe(await open());
    expect(watchers).toBe(1);
    closePopover(false);
    expect(cancelRun).toHaveBeenCalledTimes(1);
    expect(watchers).toBe(0);
  });

  it("Escape in the describe panel closes the panel and keeps the popover", async () => {
    const pop = await open();
    keydown(startDescribe(pop), "Escape");
    await vi.advanceTimersByTimeAsync(200);
    expect(pop.querySelector<HTMLElement>(".field-describe-panel")!.hidden).toBe(true);
    expect(document.getElementById("node-popover")).toBe(pop);
  });

  it("Tries shows the stored value again after 0 is committed", async () => {
    const pop = await open();
    const tries = pop.querySelector<HTMLInputElement>('.popover-advanced input[type="number"]')!;
    tries.value = "0";
    tries.dispatchEvent(new Event("input"));
    tries.dispatchEvent(new Event("change"));
    expect(tries.value).toBe("1");
  });
});

describe("number field bounds", () => {
  it("stores a value inside the bounds while a longer number is still being typed", () => {
    const props: Record<string, PropSchema> = { count: { type: "number", minimum: 10, maximum: 50 } };
    const node = makeNode("plugin_x");
    const inp = fields(node, props).querySelector("input")!;
    inp.value = "1";
    inp.dispatchEvent(new Event("input"));
    expect(node.data.config.count).toBe(10);
    expect(inp.value).toBe("1");
    inp.value = "99";
    inp.dispatchEvent(new Event("input"));
    expect([node.data.config.count, inp.value]).toEqual([50, "50"]);
  });
});

describe("saved credential picker", () => {
  const options = (body: HTMLElement) => [...body.querySelectorAll(".csel-option")].map(o => o.textContent);

  it("keeps an attached credential for another provider listed, with a warning", () => {
    const node = makeNode("ai_prompt", { provider: "anthropic" });
    node.data.credentials.api_key = "c1";
    const ctx = makeCtx(node);
    ctx.creds.push({ id: "c1", name: "Work", cred_type: "api_key" });
    renderCredentialSection(ctx, { api_key: { type: "string" } }, undefined, () => {}, new Map([["c1", "openai"]]));
    expect(ctx.body.querySelector(".csel-label")!.textContent).toBe("Work — Openai");
    expect(ctx.body.querySelector(".config-hint-warn[role=alert]")!.textContent).toContain("saved for Openai, not Anthropic");
  });

  it("attaches the second of two credentials that share a name", () => {
    const node = makeNode("http_request");
    const ctx = makeCtx(node);
    ctx.creds.push({ id: "c1", name: "Work", cred_type: "api_key" }, { id: "c2", name: "Work", cred_type: "api_key" });
    renderCredentialSection(ctx, { api_key: { type: "string" } }, undefined, () => {});
    expect(options(ctx.body)).toEqual(["— none —", "Work", "Work (2)"]);
    ctx.body.querySelectorAll(".csel-option")[2].dispatchEvent(new MouseEvent("mousedown"));
    expect(node.data.credentials.api_key).toBe("c2");
  });
});

describe("code field", () => {
  const props: Record<string, PropSchema> = { code: { type: "string", description: "JavaScript" } };

  it("Tab indents until Ctrl+M hands Tab back to focus movement", () => {
    const node = makeNode("code", { code: "x" });
    const ta = fields(node, props).querySelector("textarea")!;
    ta.selectionStart = ta.selectionEnd = 0;
    expect(keydown(ta, "Tab").defaultPrevented).toBe(true);
    expect(node.data.config.code).toBe("  x");
    keydown(ta, "m", { ctrlKey: true });
    expect(keydown(ta, "Tab").defaultPrevented).toBe(false);
    expect(ta.getAttribute("aria-describedby")!.split(" ")).toHaveLength(2);
  });

  it("refuses a TypeScript file and says why", () => {
    const node = makeNode("code", { code: "x" });
    const body = fields(node, props);
    const create = vi.spyOn(document, "createElement");
    vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(() => {});
    body.querySelector<HTMLButtonElement>(".code-load-btn")!.click();
    const picker = create.mock.results[create.mock.results.length - 1].value as HTMLInputElement;
    vi.restoreAllMocks();
    Object.defineProperty(picker, "files", { value: [new File(["let a: number"], "a.ts")] });
    picker.dispatchEvent(new Event("change"));
    expect(body.querySelector("[role=alert]")!.textContent).toContain("TypeScript");
    expect(node.data.config.code).toBe("x");
  });
});

describe("path picker", () => {
  it("reports a dialog that fails to open", async () => {
    invoke.mockImplementationOnce(() => Promise.reject(new Error("no dialog")));
    const body = fields(makeNode("plugin_x"), { path: { type: "string", "x-aerini-path-picker": "file" } });
    const pick = body.querySelector<HTMLButtonElement>(".folder-pick-btn")!;
    pick.click();
    await vi.waitFor(() => expect(body.querySelector("[role=alert]")!.textContent).toContain("no dialog"));
    expect(pick.disabled).toBe(false);
  });
});
