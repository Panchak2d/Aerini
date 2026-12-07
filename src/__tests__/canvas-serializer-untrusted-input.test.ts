/* @vitest-environment jsdom */
import { describe, it, expect, vi, afterEach } from "vitest";
import { deserialize, serialize, registerNodeDescriptors, MAX_ANNOTATIONS } from "../canvas/CanvasSerializer";
import { getNodeDescriptor } from "../canvas/node-registry";
import type { NodeDescriptor } from "../ipc/workflow";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  convertFileSrc: vi.fn((p: string) => p),
}));

afterEach(() => registerNodeDescriptors([]));

const load = (doc: unknown) => deserialize(JSON.stringify(doc));
const node = (over: Record<string, unknown> = {}) => ({ id: "n1", name: "One", node_type_id: "http_request", ...over });
const edge = (from: string, to: string, id = "e1") => ({ id, from_node: from, from_port: "output", to_node: to, to_port: "input" });

function descriptor(over: Partial<NodeDescriptor> = {}): NodeDescriptor {
  return {
    type_id: "http_request", display_name: "HTTP", node_type: "action", version: "1",
    input_schema: {}, output_schema: {},
    ports: { inputs: [{ id: "input", label: "In", position: "left" }], outputs: [{ id: "output", label: "Out", position: "right" }] },
    ...over,
  };
}

describe("deserialize — wires survive a replaced node id", () => {
  it("keeps the edge and the fallback reference when ids like 'Fetch Data' are replaced", () => {
    const rt = load({
      nodes: [node({ id: "Fetch Data", name: "Fetch" }), node({ id: "node:2", name: "Parse", fallback_node: "Fetch Data" })],
      edges: [edge("Fetch Data", "node:2")],
    });
    const [fetch, parse] = [...rt.nodes.values()];
    expect(fetch.data.id).toMatch(/^node_/);
    expect(rt.connectors.size).toBe(1);
    const wire = [...rt.connectors.values()][0];
    expect([wire.data.from_node, wire.data.to_node]).toEqual([fetch.data.id, parse.data.id]);
    expect(parse.data.fallback_node).toBe(fetch.data.id);
    expect(rt.importWarnings.join(" ")).not.toContain("dropped");
  });

  it("sends an edge that names a duplicated id to the first node that held it", () => {
    const rt = load({
      nodes: [node({ id: "dup", name: "First" }), node({ id: "dup", name: "Second" }), node({ id: "n3", name: "Third" })],
      edges: [edge("dup", "n3")],
    });
    expect([...rt.connectors.values()][0].data.from_node).toBe("dup");
    expect(rt.nodes.get("dup")?.data.name).toBe("First");
  });
});

describe("deserialize — node positions", () => {
  it("replaces a position without finite coordinates and reports the repair", () => {
    for (const position of [{}, { x: "abc", y: 4 }, { x: 1e999, y: 1e999 }, "left", []]) {
      const rt = load({ nodes: [node({ position })], edges: [] });
      const { x, y } = rt.nodes.get("n1")!.data.position;
      expect(Number.isFinite(x) && Number.isFinite(y)).toBe(true);
      expect(rt.importWarnings.join(" ")).toContain("reset to defaults");
    }
  });

  it("keeps a valid position unchanged and silent", () => {
    const rt = load({ nodes: [node({ position: { x: -40, y: 250.5 } })], edges: [] });
    expect(rt.nodes.get("n1")!.data.position).toEqual({ x: -40, y: 250.5 });
    expect(rt.importWarnings.filter(w => w.includes("reset"))).toEqual([]);
  });

  it("clamps an absurdly large coordinate so camera arithmetic cannot overflow", () => {
    const rt = load({ nodes: [node({ position: { x: 1e300, y: -1e300 } })], edges: [] });
    const { x, y } = rt.nodes.get("n1")!.data.position;
    expect(Math.abs(x)).toBeLessThanOrEqual(1_000_000);
    expect(Math.abs(y)).toBeLessThanOrEqual(1_000_000);
  });
});

describe("deserialize — malformed nodes and file shape", () => {
  it("rebuilds ports from the registry when a node's ports are not input/output arrays", () => {
    registerNodeDescriptors([descriptor()]);
    const rt = load({ nodes: [node({ ports: { inputs: "x" } })], edges: [] });
    expect(rt.nodes.get("n1")!.data.ports.inputs.map(p => p.id)).toEqual(["input"]);
    expect(rt.importWarnings.join(" ")).toContain("reset to defaults");
  });

  it("drops only the unusable port entries and keeps the node", () => {
    const rt = load({ nodes: [node({ ports: { inputs: [null, { id: "in" }], outputs: [] } })], edges: [] });
    const ports = rt.nodes.get("n1")!.data.ports;
    expect(ports.inputs).toEqual([{ id: "in", label: "in", position: "left" }]);
  });

  it("loads a dynamic-port node whose slot list is not an array of objects", () => {
    registerNodeDescriptors([descriptor({ type_id: "save_to_folder", dynamic_ports: true })]);
    const bad = load({ nodes: [node({ node_type_id: "save_to_folder", config: { subfolders: "abc", sources: [null, { id: "s", name: "S" }] } })], edges: [] });
    const n = bad.nodes.get("n1")!;
    expect(n.data.config["subfolders"]).toBeUndefined();
    expect(n.data.ports.inputs.map(p => p.id)).toEqual(["s"]);
  });

  it("does not share the registry's port objects with a loaded node", () => {
    registerNodeDescriptors([descriptor({ type_id: "save_to_folder", dynamic_ports: true })]);
    const rt = load({ nodes: [node({ node_type_id: "save_to_folder", config: { subfolders: [{ id: "a", name: "A" }] } })], edges: [] });
    expect(rt.nodes.get("n1")!.data.ports.inputs.map(p => p.id)).toEqual(["a"]);
    expect(getNodeDescriptor("save_to_folder")!.ports.inputs.map(p => p.id)).toEqual(["input"]);
  });

  it("skips non-object node entries and counts them instead of rejecting the file", () => {
    const rt = load({ nodes: [null, 7, "x", node()], edges: [null, edge("n1", "n1")] });
    expect([...rt.nodes.keys()]).toEqual(["n1"]);
    expect(rt.importWarnings.join(" ")).toContain("3 nodes could not be read");
  });

  it("ignores a nodes or edges value that is not a list, and says so", () => {
    const rt = load({ nodes: "abc", edges: { a: 1 } });
    expect(rt.nodes.size).toBe(0);
    expect(rt.importWarnings.join(" ")).toContain("2 sections");
  });

  it("rejects a file whose top level is not an object with a clear message", () => {
    for (const text of ["null", "[]", "5", '"x"']) expect(() => deserialize(text)).toThrow(/expected a JSON object/);
  });
});

describe("deserialize — node field validation", () => {
  it("resets values of the wrong type and keeps the valid ones", () => {
    const rt = load({
      nodes: [node({
        node_type: "weird", config: [], credentials: { ok: "k", bad: 3 }, retry: { max_attempts: 4, backoff_ms: -5 },
        disabled: "yes", fallback_node: 5, input_schema: "s", dynamic_ports: "yes",
      })],
      edges: [],
    });
    const d = rt.nodes.get("n1")!.data;
    expect(d.node_type).toBe("action");
    expect(d.config).toEqual({});
    expect(d.credentials).toEqual({ ok: "k" });
    expect(d.retry).toEqual({ max_attempts: 4, backoff_ms: 500 });
    expect(d.disabled).toBe(false);
    expect(d.fallback_node).toBeNull();
    expect(d.input_schema).toEqual({});
    expect(d.dynamic_ports).toBe(false);
    expect(rt.importWarnings.join(" ")).toContain("1 node had invalid settings");
  });

  it("resets a retry count that is fractional, negative or beyond what the engine stores", () => {
    for (const retry of [{ max_attempts: 1.5, backoff_ms: 10 }, { max_attempts: -1, backoff_ms: 10 }, { max_attempts: 2 ** 32, backoff_ms: 10 }]) {
      const rt = load({ nodes: [node({ retry })], edges: [] });
      expect(rt.nodes.get("n1")!.data.retry).toEqual({ max_attempts: 1, backoff_ms: 10 });
    }
  });

  it("round-trips a fully valid node without a repair warning", () => {
    const rt = load({ nodes: [node({ node_type: "ai", retry: { max_attempts: 3, backoff_ms: 1000 }, disabled: true, credentials: { a: "b" } })], edges: [] });
    const again = deserialize(serialize("wf", "W", rt.nodes, rt.connectors));
    const d = again.nodes.get("n1")!.data;
    expect([d.node_type, d.retry, d.disabled, d.credentials]).toEqual(["ai", { max_attempts: 3, backoff_ms: 1000 }, true, { a: "b" }]);
    expect(again.importWarnings).toEqual([]);
  });
});

describe("deserialize — node names", () => {
  it("warns about duplicate and unusable names without renaming anything", () => {
    const rt = load({
      nodes: [node({ id: "a", name: "Twin" }), node({ id: "b", name: "Twin" }), node({ id: "c", name: "Get user's data" })],
      edges: [],
    });
    expect([...rt.nodes.values()].map(n => n.data.name)).toEqual(["Twin", "Twin", "Get user's data"]);
    expect(rt.importWarnings.join(" ")).toContain("1 node shares a name with another node");
    expect(rt.importWarnings.join(" ")).toContain("1 node name can't be used");
  });

  it("stays silent for unique, usable names and ignores note names", () => {
    const rt = load({ nodes: [node({ id: "a", name: "A" }), { id: "n", node_type_id: "note", config: { text: "hi" } }, { id: "m", node_type_id: "note" }], edges: [] });
    expect(rt.importWarnings).toEqual([]);
  });
});

describe("deserialize — annotation limit", () => {
  const notes = (count: number) => Array.from({ length: count }, (_, i) => ({ id: `a${i}`, kind: "note", x: i, y: 0 }));

  it("keeps exactly the limit and says what will be lost beyond it", () => {
    const rt = load({ nodes: [], edges: [], annotations: notes(MAX_ANNOTATIONS + 2) });
    expect(rt.nodes.size).toBe(MAX_ANNOTATIONS);
    expect(rt.importWarnings).toEqual([`2 notes or frames beyond the limit of ${MAX_ANNOTATIONS} were not loaded and will be lost if you save.`]);
  });

  it("does not call an over-limit note unreadable", () => {
    const rt = load({ nodes: [], edges: [], annotations: [...notes(MAX_ANNOTATIONS), { kind: "banner" }] });
    expect(rt.importWarnings.join(" ")).toContain("beyond the limit");
    expect(rt.importWarnings.join(" ")).not.toContain("could not be read");
  });
});
