import { CanvasNode }  from "./Node";
import { Connector }  from "./Connector";
import type { CanvasNodeData } from "./Node";
import type { PortDefinition } from "../ipc/workflow";
import { NODE_IDS } from "../node-ids";
import { validateNodeName } from "../node-names";
import { getNodeDescriptor } from "./node-registry";
import { normalizeTags } from "../workflow-tags";
import { MAX_NOTE_TEXT, MAX_FRAME_TITLE } from "./note-format";
import { NOTE_MAX_SIZE, noteSizeOf, type NoteStyle } from "./note-geometry";

// Populated by app.ts after ALL_NODES is defined
export { registerNodeDescriptors } from "./node-registry";

/**
 * Per-workflow Chat Panel feature toggles. Field names and defaults
 * mirror aerini-engine::model::ChatSettings exactly — this is the wire
 * contract for the "settings.chat" key in workflow JSON.
 */
export interface ChatSettings {
  allow_attachments: boolean;
  allow_image_responses: boolean;
  max_message_length: number;
  session_persistence: boolean;
  show_branding: boolean;
}

export const DEFAULT_CHAT_SETTINGS: ChatSettings = {
  allow_attachments: false,
  allow_image_responses: true,
  max_message_length: 2000,
  session_persistence: true,
  show_branding: true,
};

function chatSettingsEqualDefault(s: ChatSettings): boolean {
  return s.allow_attachments === DEFAULT_CHAT_SETTINGS.allow_attachments
      && s.allow_image_responses === DEFAULT_CHAT_SETTINGS.allow_image_responses
      && s.max_message_length === DEFAULT_CHAT_SETTINGS.max_message_length
      && s.session_persistence === DEFAULT_CHAT_SETTINGS.session_persistence
      && s.show_branding === DEFAULT_CHAT_SETTINGS.show_branding;
}

export interface AnnotationDocument {
  id: string;
  kind: NoteStyle;
  x: number;
  y: number;
  w?: number;
  h?: number;
  text?: string;
  title?: string;
  color?: string;
  size?: string;
}

const ANNOTATION_COLORS = new Set(["default", "yellow", "blue", "green", "red"]);
export const MAX_ANNOTATIONS = 500;

/** Largest coordinate a loaded node or note may have; beyond it camera and bounds arithmetic overflows. */
const MAX_COORD = 1_000_000;

function finiteOr(v: unknown, fallback: number): number {
  return typeof v === "number" && Number.isFinite(v) ? Math.max(-MAX_COORD, Math.min(MAX_COORD, v)) : fallback;
}

const MAX_UINT32 = 4_294_967_295;

function isWholeNumber(v: unknown, max: number): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 0 && v <= max;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function positiveSize(v: unknown): number | null {
  return typeof v === "number" && Number.isFinite(v) && v > 0 ? Math.min(v, NOTE_MAX_SIZE) : null;
}

function annotationToDocument(n: CanvasNode): AnnotationDocument {
  const c = n.data.config;
  const kind = n.noteStyle;
  const text = String(c["text"] ?? "");
  const doc: AnnotationDocument = { id: n.data.id, kind, x: n.data.position.x, y: n.data.position.y };
  const w = positiveSize(c["width"]), h = positiveSize(c["height"]);
  if (w !== null) doc.w = w;
  if (h !== null) doc.h = h;
  if (kind === "frame") {
    if (text) doc.title = text.slice(0, MAX_FRAME_TITLE);
  } else if (text) {
    doc.text = text.slice(0, MAX_NOTE_TEXT);
  }
  const color = String(c["color"] ?? "default");
  if (color !== "default" && ANNOTATION_COLORS.has(color)) doc.color = color;
  const size = noteSizeOf(c);
  if (size !== "m") doc.size = size;
  return doc;
}

/** Returns null for an unknown `kind`, so a file from a newer build never turns an unrecognised annotation into a note. */
function annotationFromDocument(raw: Record<string, unknown>, used: Set<string>): { node: CanvasNode; replaced: boolean } | null {
  if (raw.kind !== undefined && raw.kind !== "note" && raw.kind !== "frame") return null;
  const style: NoteStyle = raw.kind === "frame" ? "frame" : "note";
  const id = resolveImportedId(raw.id, "note", used);
  const text = style === "frame"
    ? (typeof raw.title === "string" ? raw.title : typeof raw.text === "string" ? raw.text : "").slice(0, MAX_FRAME_TITLE)
    : (typeof raw.text === "string" ? raw.text : "").slice(0, MAX_NOTE_TEXT);
  const config: Record<string, unknown> = {
    style,
    text,
    color: typeof raw.color === "string" && ANNOTATION_COLORS.has(raw.color) ? raw.color : "default",
  };
  const size = noteSizeOf({ size: raw.size });
  if (size !== "m") config.size = size;
  const w = positiveSize(raw.w), h = positiveSize(raw.h);
  if (w !== null) config.width = w;
  if (h !== null) config.height = h;
  const node = new CanvasNode({
    id: id.id,
    node_type_id: NODE_IDS.NOTE,
    node_type: "utility",
    name: style === "frame" ? "Group" : "Note",
    config,
    credentials: {},
    position: { x: finiteOr(raw.x, 0), y: finiteOr(raw.y, 0) },
    ports: { inputs: [], outputs: [] },
    input_schema: {},
    output_schema: {},
    retry: { max_attempts: 1, backoff_ms: 500 },
    fallback_node: null,
    dynamic_ports: false,
  });
  return { node, replaced: id.replaced };
}

export interface WorkflowDocument {
  schema_version: string;
  id: string;
  name: string;
  description: string;
  nodes: object[];
  edges: object[];
  annotations?: AnnotationDocument[];
  metadata: {
    author: string;
    created_at: string;
    updated_at: string;
    version: string;
    tags: string[];
    /** Exclusive Workflows-sidebar collection membership. `null`/absent = Uncategorized. */
    collection_id?: string | null;
  };
  /** When true, independent branches run concurrently. Default: false (sequential). */
  parallel_execution?: boolean;
  /** Max concurrent node tasks when parallel_execution is true. Default: 8. */
  max_concurrent_nodes?: number;
  /** When true, a desktop manual run skips the 24h server ceiling. Default: false. */
  unlimited_duration?: boolean;
  /** Wall-clock limit for the whole run, in seconds. Absent = no limit. */
  max_duration_secs?: number;
  /** Workflow-scoped feature settings — currently only the Chat panel toggles. */
  settings?: { chat?: Partial<ChatSettings> };
}

export function serialize(
  id: string,
  name: string,
  nodes: Map<string, CanvasNode>,
  connectors: Map<string, Connector>,
  parallelExecution?: boolean,
  maxConcurrentNodes?: number,
  chatSettings?: ChatSettings,
  tags?: string[],
  unlimitedDuration?: boolean,
  collectionId?: string | null,
  maxDurationSecs?: number,
): string {
  const doc: WorkflowDocument = {
    schema_version: "1.0",
    id,
    name,
    description: "",
    // Notes and frames are canvas annotations with no Rust implementation, so
    // they are written to `annotations` and never to `nodes`. Any connector
    // attached to one is excluded too.
    nodes: Array.from(nodes.values())
      .filter(n => n.data.node_type_id !== NODE_IDS.NOTE)
      .map(n => n.toWorkflowNode()),
    edges: Array.from(connectors.values())
      .filter(c => {
        const from = nodes.get(c.data.from_node);
        const to   = nodes.get(c.data.to_node);
        // A missing endpoint means the edge is dangling — never ship it to
        // the engine, whatever produced it. This is a hard filter,
        // independent of the NOTE-exclusion check below.
        if (!from || !to) return false;
        return from.data.node_type_id !== NODE_IDS.NOTE && to.data.node_type_id !== NODE_IDS.NOTE;
      })
      .map(c => c.toWorkflowEdge()),
    metadata: {
      author: "user",
      created_at: new Date().toISOString(),
      updated_at: new Date().toISOString(),
      version: "1.0.0",
      tags: tags ?? [],
      collection_id: collectionId ?? null,
    },
  };
  const annotations = Array.from(nodes.values()).filter(n => n.data.node_type_id === NODE_IDS.NOTE);
  if (annotations.length) doc.annotations = annotations.map(annotationToDocument);
  if (parallelExecution) {
    doc.parallel_execution = true;
    if (maxConcurrentNodes !== undefined && maxConcurrentNodes !== 8) {
      doc.max_concurrent_nodes = maxConcurrentNodes;
    }
  }
  if (unlimitedDuration) {
    doc.unlimited_duration = true;
  }
  if (maxDurationSecs !== undefined) {
    doc.max_duration_secs = maxDurationSecs;
  }
  if (chatSettings && !chatSettingsEqualDefault(chatSettings)) {
    doc.settings = { chat: chatSettings };
  }
  return JSON.stringify(doc, null, 2);
}

const NODE_KINDS: ReadonlySet<unknown> = new Set(["action", "ai", "logic", "utility"]);
const PORT_POSITIONS: ReadonlySet<unknown> = new Set(["left", "right", "top", "bottom"]);
const DYNAMIC_SLOT_KEYS = ["subfolders", "sources"] as const;

type NodePorts = { inputs: PortDefinition[]; outputs: PortDefinition[] };

function cleanPorts(list: unknown[], side: "left" | "right", dropped: () => void): PortDefinition[] {
  const out: PortDefinition[] = [];
  for (const p of list) {
    if (!isPlainObject(p) || typeof p.id !== "string" || !p.id) { dropped(); continue; }
    out.push({
      ...p,
      id: p.id,
      label: typeof p.label === "string" ? p.label : p.id,
      position: PORT_POSITIONS.has(p.position) ? p.position as PortDefinition["position"] : side,
    });
  }
  return out;
}

/** Dynamic-port nodes read `subfolders`/`sources` as arrays of objects; anything else would throw while ports are derived. */
function cleanSlotConfig(config: Record<string, unknown>, changed: () => void): Record<string, unknown> {
  let out = config;
  for (const key of DYNAMIC_SLOT_KEYS) {
    const v = config[key];
    if (v === undefined) continue;
    if (out === config) out = { ...config };
    if (!Array.isArray(v)) { delete out[key]; changed(); continue; }
    const kept = v.filter(isPlainObject);
    if (kept.length !== v.length) { out[key] = kept; changed(); }
  }
  return out;
}

/**
 * Builds a node's data from untrusted JSON. Every field is checked for the
 * type the canvas relies on; an invalid value is replaced by the default a
 * new node would get, and `repaired` reports that at least one was.
 */
function nodeDataFromDocument(raw: Record<string, unknown>, id: string): { data: CanvasNodeData; repaired: boolean } {
  let repaired = false;
  const flag = () => { repaired = true; };
  const absent = (v: unknown) => v === undefined || v === null;
  const typeKey = String(raw.node_type_id ?? "");
  const descriptor = getNodeDescriptor(typeKey);
  const dynamicPorts = descriptor?.dynamic_ports ?? (typeof raw.dynamic_ports === "boolean" ? raw.dynamic_ports : false);

  const objectField = (v: unknown): Record<string, unknown> => {
    if (absent(v)) return {};
    if (isPlainObject(v)) return v;
    flag();
    return {};
  };

  const nodeType = absent(raw.node_type) ? "action" : NODE_KINDS.has(raw.node_type) ? raw.node_type as CanvasNodeData["node_type"] : (flag(), "action" as const);

  let config = objectField(raw.config);
  if (dynamicPorts) config = cleanSlotConfig(config, flag);

  const credentials: Record<string, string> = {};
  if (!absent(raw.credentials)) {
    if (isPlainObject(raw.credentials)) {
      for (const [k, v] of Object.entries(raw.credentials)) {
        if (typeof v === "string") credentials[k] = v; else flag();
      }
    } else flag();
  }

  let position = { x: 100, y: 100 };
  if (!absent(raw.position)) {
    if (isPlainObject(raw.position)) {
      position = { x: finiteOr(raw.position.x, 100), y: finiteOr(raw.position.y, 100) };
      if (position.x !== raw.position.x || position.y !== raw.position.y) flag();
    } else flag();
  }

  const registryPorts = (): NodePorts => descriptor
    ? { inputs: descriptor.ports.inputs.map(p => ({ ...p })), outputs: descriptor.ports.outputs.map(p => ({ ...p })) }
    : { inputs: [], outputs: [] };
  let ports: NodePorts;
  if (absent(raw.ports)) {
    ports = registryPorts();
  } else if (isPlainObject(raw.ports) && Array.isArray(raw.ports.inputs) && Array.isArray(raw.ports.outputs)) {
    ports = { inputs: cleanPorts(raw.ports.inputs, "left", flag), outputs: cleanPorts(raw.ports.outputs, "right", flag) };
  } else {
    flag();
    ports = registryPorts();
  }

  const retry = { max_attempts: 1, backoff_ms: 500 };
  if (!absent(raw.retry)) {
    if (isPlainObject(raw.retry)) {
      const { max_attempts, backoff_ms } = raw.retry;
      if (isWholeNumber(max_attempts, MAX_UINT32)) retry.max_attempts = max_attempts; else flag();
      if (isWholeNumber(backoff_ms, Number.MAX_SAFE_INTEGER)) retry.backoff_ms = backoff_ms; else flag();
    } else flag();
  }

  if (!absent(raw.fallback_node) && typeof raw.fallback_node !== "string") flag();
  if (!absent(raw.disabled) && typeof raw.disabled !== "boolean") flag();

  return {
    repaired,
    data: {
      id,
      node_type_id:  String(raw.node_type_id ?? NODE_IDS.MANUAL_TRIGGER),
      node_type:     nodeType,
      name:          String(raw.name ?? "Node"),
      config,
      credentials,
      position,
      ports,
      input_schema:  objectField(raw.input_schema),
      output_schema: objectField(raw.output_schema),
      retry,
      fallback_node: typeof raw.fallback_node === "string" ? raw.fallback_node : null,
      // Old saved workflows predate this field — absent means enabled.
      disabled:      raw.disabled === true,
      // Prefer the live registry value (authoritative) over saved JSON, since
      // saved files may predate the dynamic_ports field.
      dynamic_ports: dynamicPorts,
    },
  };
}

// Matches every id already produced in this codebase (node_..., e_..., wf_...,
// hand-authored ones like "n1"/"wf-1" in docs and fixtures) while excluding
// HTML/JS metacharacters and unbounded length — defense in depth on top of
// the escaping already done at every render site, not a replacement for it.
const IMPORTED_ID_RE = /^[\w.-]{1,256}$/;

// Accepts `raw` as an id only if it's a non-empty string matching
// IMPORTED_ID_RE and not already used in this document; otherwise generates
// a fresh one with the existing `${prefix}_${Date.now()}_${random}` scheme.
// A genuinely absent id (undefined/null) isn't flagged as `replaced` — that's
// the normal case for a hand-built or freshly-created node, not bad input.
function resolveImportedId(raw: unknown, prefix: string, used: Set<string>): { id: string; replaced: boolean } {
  const present  = raw !== undefined && raw !== null;
  const candidate = present ? String(raw) : "";
  const valid = present && IMPORTED_ID_RE.test(candidate) && !used.has(candidate);
  const id = valid ? candidate : `${prefix}_${Date.now()}_${Math.random().toString(36).slice(2)}`;
  used.add(id);
  return { id, replaced: present && !valid };
}

export function deserialize(json: string): {
  id: string;
  name: string;
  nodes: Map<string, CanvasNode>;
  connectors: Map<string, Connector>;
  parallelExecution: boolean;
  maxConcurrentNodes: number;
  unlimitedDuration: boolean;
  chatSettings: ChatSettings;
  tags: string[];
  collectionId: string | null;
  maxDurationSecs: number | undefined;
  /** Human-readable notes on data this import had to correct (invalid/duplicate ids, dropped dangling edges, unreadable nodes). Empty when nothing needed fixing. */
  importWarnings: string[];
} {
  const parsed: unknown = JSON.parse(json);
  if (!isPlainObject(parsed)) throw new Error("This is not a workflow file: expected a JSON object.");
  const doc = parsed as {
    id?: string; name?: string;
    nodes?: unknown; edges?: unknown; annotations?: unknown[];
    parallel_execution?: boolean;
    max_concurrent_nodes?: number;
    unlimited_duration?: boolean;
    max_duration_secs?: number | null;
    settings?: { chat?: Partial<ChatSettings> };
    metadata?: { tags?: string[]; collection_id?: string | null };
  };

  const id   = doc.id   ?? `wf_${Date.now()}`;
  const name = doc.name ?? "Untitled";
  const nodes      = new Map<string, CanvasNode>();
  const connectors = new Map<string, Connector>();
  const usedNodeIds = new Set<string>();
  const usedEdgeIds = new Set<string>();
  // A replaced node id is remembered by its original text so edges and
  // fallback references written against that text still find the node.
  const replacedNodeIds = new Map<string, string>();
  let fixedNodeIds = 0;
  let fixedEdgeIds = 0;
  let droppedEdges = 0;
  let skippedNodes = 0;
  let repairedNodes = 0;
  let unreadableLists = 0;
  let skippedAnnotations = 0;
  let droppedOverLimit = 0;
  let keptAnnotations = 0;
  const annotationIds = new Set<string>();

  const listOf = (v: unknown): unknown[] => {
    if (Array.isArray(v)) return v;
    if (v !== undefined && v !== null) unreadableLists++;
    return [];
  };

  const addAnnotation = (rawAnnotation: Record<string, unknown>): void => {
    if (keptAnnotations >= MAX_ANNOTATIONS) { droppedOverLimit++; return; }
    try {
      const made = annotationFromDocument(rawAnnotation, usedNodeIds);
      if (!made) { skippedAnnotations++; return; }
      if (made.replaced) fixedNodeIds++;
      nodes.set(made.node.data.id, made.node);
      annotationIds.add(made.node.data.id);
      keptAnnotations++;
    } catch { skippedAnnotations++; }
  };

  for (const raw of listOf(doc.nodes)) {
    if (!isPlainObject(raw)) { skippedNodes++; continue; }
    if (raw.node_type_id === NODE_IDS.NOTE) {
      const cfg = (raw.config as Record<string, unknown> | undefined) ?? {};
      const pos = (raw.position as { x?: unknown; y?: unknown } | undefined) ?? {};
      addAnnotation({ id: raw.id, kind: cfg["style"] === "frame" ? "frame" : "note", x: pos.x, y: pos.y, w: cfg["width"], h: cfg["height"], text: cfg["text"], color: cfg["color"] });
      continue;
    }
    try {
      const nodeId = resolveImportedId(raw.id, "node", usedNodeIds);
      if (nodeId.replaced) {
        fixedNodeIds++;
        const original = String(raw.id);
        if (!IMPORTED_ID_RE.test(original) && !replacedNodeIds.has(original)) replacedNodeIds.set(original, nodeId.id);
      }
      const { data, repaired } = nodeDataFromDocument(raw, nodeId.id);
      const n = new CanvasNode(data);
      nodes.set(n.data.id, n);
      if (repaired) repairedNodes++;
    } catch { skippedNodes++; }
  }

  if (Array.isArray(doc.annotations)) {
    for (const raw of doc.annotations as unknown[]) {
      if (!isPlainObject(raw)) { skippedAnnotations++; continue; }
      addAnnotation(raw);
    }
  }

  const resolveNodeId = (ref: string): string => replacedNodeIds.get(ref) ?? ref;
  for (const n of nodes.values()) {
    const fallback = n.data.fallback_node;
    if (fallback !== null) n.data.fallback_node = resolveNodeId(fallback);
  }

  const asText = (v: unknown): string | null => (typeof v === "string" ? v : null);
  for (const raw of listOf(doc.edges)) {
    if (!isPlainObject(raw)) { droppedEdges++; continue; }
    try {
      const edgeId = resolveImportedId(raw.id, "e", usedEdgeIds);
      if (edgeId.replaced) fixedEdgeIds++;
      const c = new Connector({
        id:         edgeId.id,
        from_node:  resolveNodeId(String(raw.from_node ?? "")),
        from_port:  String(raw.from_port ?? "output"),
        to_node:    resolveNodeId(String(raw.to_node   ?? "")),
        to_port:    String(raw.to_port   ?? "input"),
        condition:  asText(raw.condition),
        on_success: asText(raw.on_success),
        on_failure: asText(raw.on_failure),
      });
      const ends = [c.data.from_node, c.data.to_node];
      if (ends.every(end => nodes.has(end) && !annotationIds.has(end))) {
        connectors.set(c.data.id, c);
      } else {
        droppedEdges++;
      }
    } catch { droppedEdges++; }
  }

  const seenNames = new Set<string>();
  let duplicateNames = 0;
  let unusableNames = 0;
  for (const n of nodes.values()) {
    if (annotationIds.has(n.data.id)) continue;
    if (seenNames.has(n.data.name)) duplicateNames++;
    seenNames.add(n.data.name);
    if (validateNodeName(n.data.name) !== null) unusableNames++;
  }

  const plural = (count: number, word: string): string => `${count} ${word}${count === 1 ? "" : "s"}`;
  const importWarnings: string[] = [];
  if (fixedNodeIds) importWarnings.push(`${plural(fixedNodeIds, "node id")} had an invalid or duplicate format and ${fixedNodeIds === 1 ? "was" : "were"} replaced.`);
  if (fixedEdgeIds) importWarnings.push(`${plural(fixedEdgeIds, "edge id")} had an invalid or duplicate format and ${fixedEdgeIds === 1 ? "was" : "were"} replaced.`);
  if (droppedEdges) importWarnings.push(`${plural(droppedEdges, "edge")} referencing a missing node ${droppedEdges === 1 ? "was" : "were"} dropped.`);
  if (skippedNodes) importWarnings.push(`${plural(skippedNodes, "node")} could not be read and ${skippedNodes === 1 ? "was" : "were"} skipped.`);
  if (repairedNodes) importWarnings.push(`${plural(repairedNodes, "node")} had invalid settings that were reset to defaults.`);
  if (unreadableLists) importWarnings.push(`${plural(unreadableLists, "section")} of the file (nodes or edges) ${unreadableLists === 1 ? "was" : "were"} not a list and ${unreadableLists === 1 ? "was" : "were"} ignored.`);
  if (duplicateNames) importWarnings.push(`${plural(duplicateNames, "node")} share${duplicateNames === 1 ? "s" : ""} a name with another node, so {{ }} references to that name may point at the wrong one.`);
  if (unusableNames) importWarnings.push(`${plural(unusableNames, "node name")} can't be used in {{ }} references. Rename ${unusableNames === 1 ? "it" : "them"} to fix.`);
  if (skippedAnnotations) importWarnings.push(`${plural(skippedAnnotations, "note")} or frame${skippedAnnotations === 1 ? "" : "s"} could not be read and ${skippedAnnotations === 1 ? "was" : "were"} skipped.`);
  if (droppedOverLimit) importWarnings.push(`${plural(droppedOverLimit, "note")} or frame${droppedOverLimit === 1 ? "" : "s"} beyond the limit of ${MAX_ANNOTATIONS} ${droppedOverLimit === 1 ? "was" : "were"} not loaded and will be lost if you save.`);

  return {
    id,
    name,
    nodes,
    connectors,
    parallelExecution: doc.parallel_execution ?? false,
    maxConcurrentNodes: doc.max_concurrent_nodes ?? 8,
    unlimitedDuration: doc.unlimited_duration ?? false,
    chatSettings: { ...DEFAULT_CHAT_SETTINGS, ...(doc.settings?.chat ?? {}) },
    tags: normalizeTags(doc.metadata?.tags),
    collectionId: typeof doc.metadata?.collection_id === "string" ? doc.metadata.collection_id : null,
    maxDurationSecs: typeof doc.max_duration_secs === "number" ? doc.max_duration_secs : undefined,
    importWarnings,
  };
}
