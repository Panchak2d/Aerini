import type { NodeDescriptor } from "./ipc/workflow";
import type { Canvas } from "./canvas/Canvas";
import { getAllNodeDescriptors, isTriggerNodeType } from "./canvas/node-registry";
import { NODE_IDS } from "./node-ids";
import { escapeHtml } from "./utils";
import { getIconSvg } from "./icon-cache";
import { getPluginIconSvg } from "./plugin-icon";
import { NODE_DESCRIPTION_FALLBACK, firstSentence, isAdvancedNode, isBeginnerNode } from "./node-descriptions";
import { displayPortLabel } from "./port-labels";

interface Category { label: string; nodes: NodeDescriptor[] }
interface Preset { label: string; baseTypeId: string; config: Record<string, unknown> }

const NODE_KINDS: ReadonlySet<string> = new Set(["action", "ai", "logic", "utility"]);

/** The descriptor's category, limited to the known set so it is safe in a class name; anything else is Utility. */
function nodeKind(desc: NodeDescriptor): NodeDescriptor["node_type"] {
  return NODE_KINDS.has(desc.node_type) ? desc.node_type : "utility";
}

const PRESETS: readonly Preset[] = [
  {
    label: "Claude (Anthropic)",
    baseTypeId: NODE_IDS.AI_PROMPT,
    config: { provider: "anthropic", model: "claude-sonnet-5-5", temperature: 0.7, max_tokens: 2048 },
  },
  {
    label: "GPT (OpenAI)",
    baseTypeId: NODE_IDS.AI_PROMPT,
    config: { provider: "openai", model: "gpt-5.6", temperature: 0.7, max_tokens: 2048 },
  },
  {
    label: "Gemini (Google)",
    baseTypeId: NODE_IDS.AI_PROMPT,
    config: { provider: "gemini", model: "gemini-3.8-flash", temperature: 0.7, max_tokens: 2048 },
  },
  {
    label: "Ollama (Local)",
    baseTypeId: NODE_IDS.AI_PROMPT,
    config: { provider: "auto", model: "llama3", base_url: "http://localhost:11434/v1", temperature: 0.7, max_tokens: 2048 },
  },
  {
    label: "Save to Folder",
    baseTypeId: NODE_IDS.SAVE_TO_FOLDER,
    config: { overwrite: true, filename_prefix: "", subfolders: [] },
  },
  {
    label: "Collect Files",
    baseTypeId: NODE_IDS.COLLECT_FILES,
    config: { sources: [{ id: "src_1", name: "Source 1", source_expr: "" }] },
  },
  {
    label: "Upload to YouTube",
    baseTypeId: NODE_IDS.SOCIAL_UPLOAD,
    config: { platform: "youtube", privacy: "private" },
  },
  {
    label: "Upload to Instagram",
    baseTypeId: NODE_IDS.SOCIAL_UPLOAD,
    config: { platform: "instagram" },
  },
  {
    label: "Upload to TikTok",
    baseTypeId: NODE_IDS.SOCIAL_UPLOAD,
    config: { platform: "tiktok", privacy: "self_only" },
  },
];

/** Hands the canvas a private copy of the preset's name and config for the next placement. */
function stagePreset(canvas: Canvas, preset: Preset): void {
  canvas._pendingPresetConfig = JSON.parse(JSON.stringify(preset.config));
  canvas._pendingPresetName = preset.label;
}

/** Extra words that find a node whose name does not contain them. */
const NODE_SEARCH_ALIASES: Readonly<Record<string, string>> = {
  [NODE_IDS.FEED_PARSER]: "rss atom",
};

function nodeSearchText(desc: NodeDescriptor): string {
  const alias = NODE_SEARCH_ALIASES[desc.type_id];
  return `${desc.display_name} ${desc.node_type} ${desc.type_id}${alias ? ` ${alias}` : ""}`.toLowerCase();
}

function makeCategoryHeader(label: string): HTMLButtonElement {
  const h = document.createElement("button");
  h.type = "button";
  h.className = "palette-category";
  h.setAttribute("aria-expanded", "true");
  const chev = document.createElement("span");
  chev.className = "palette-category-chev";
  chev.innerHTML = '<svg width="9" height="9" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><polyline points="6 9 12 15 18 9"/></svg>';
  const lbl = document.createElement("span");
  lbl.className = "palette-category-label";
  lbl.textContent = label;
  h.append(chev, lbl);
  h.addEventListener("click", () => togglePaletteCategory(h));
  return h;
}

function togglePaletteCategory(header: HTMLElement): void {
  const collapsed = header.classList.toggle("collapsed");
  header.setAttribute("aria-expanded", String(!collapsed));
  let sib = header.nextElementSibling as HTMLElement | null;
  while (sib && !sib.classList.contains("palette-category")) {
    sib.classList.toggle("collapsed", collapsed);
    sib = sib.nextElementSibling as HTMLElement | null;
  }
}

const CATEGORY_ORDER = ["action", "ai", "logic", "utility"];

// The palette splits the backend's single "action" type into sections; an
// action node listed in none of these falls under "Core Actions".
const INTEGRATION_NODE_IDS = new Set([
  "slack", "discord", "github", "google_sheets", "notion", "telegram", "stripe", "sendgrid",
]);
const FILES_STORAGE_NODE_IDS = new Set(["file", "save_to_folder", "s3_storage", "social_upload"]);
const ACTION_SUBHEADER_ORDER = ["Triggers", "Core Actions", "Files & Storage", "Integrations"];

// A descriptor can be trigger-capable before the registry holds it, so check both.
function isTriggerDescriptor(d: NodeDescriptor): boolean {
  return isTriggerNodeType(d.type_id) || d.trigger_capable === true;
}

function actionSubheader(typeId: string): string {
  if (isTriggerNodeType(typeId)) return "Triggers";
  if (INTEGRATION_NODE_IDS.has(typeId)) return "Integrations";
  if (FILES_STORAGE_NODE_IDS.has(typeId)) return "Files & Storage";
  return "Core Actions";
}

function buildCategories(nodes: NodeDescriptor[]): Category[] {
  const groups = new Map<string, NodeDescriptor[]>();
  for (const node of nodes) {
    const cat = node.trigger_capable === true ? "action" : nodeKind(node);
    if (!groups.has(cat)) groups.set(cat, []);
    groups.get(cat)!.push(node);
  }

  const categories: Category[] = [];
  for (const key of CATEGORY_ORDER) {
    const nodesInCat = groups.get(key);
    if (!nodesInCat) continue;
    if (key !== "action") {
      categories.push({ label: key.charAt(0).toUpperCase() + key.slice(1), nodes: nodesInCat });
      continue;
    }
    const buckets = new Map<string, NodeDescriptor[]>();
    for (const n of nodesInCat) {
      const label = isTriggerDescriptor(n) ? "Triggers" : actionSubheader(n.type_id);
      if (!buckets.has(label)) buckets.set(label, []);
      buckets.get(label)!.push(n);
    }
    for (const label of ACTION_SUBHEADER_ORDER) {
      const bucketNodes = buckets.get(label);
      if (bucketNodes?.length) categories.push({ label, nodes: bucketNodes });
    }
  }
  return categories;
}

const CAT_NAMES: Record<string, string> = {
  action: "Actions", ai: "AI", logic: "Logic", utility: "Utility",
};

export function buildSidebarPalette(
  allNodes: NodeDescriptor[],
  canvas: Canvas,
  onStatus: (msg: string) => void
): void {
  _activeCategory = "all";
  document.querySelectorAll<HTMLElement>(".cat-chip").forEach(chip => {
    chip.classList.toggle("active", chip.dataset.cat === "all");
  });
  const pal = document.getElementById("node-palette")!;
  const collapsedLabels = new Set<string | null>(
    Array.from(pal.querySelectorAll(".palette-category.collapsed .palette-category-label"), l => l.textContent),
  );
  pal.innerHTML = "";

  const nodeDescMap = new Map(allNodes.map(n => [n.type_id, n]));
  const hasAnyPreset = PRESETS.some(p => nodeDescMap.has(p.baseTypeId));
  if (hasAnyPreset) {
    pal.appendChild(makeCategoryHeader("Templates"));

    for (const preset of PRESETS) {
      const base = nodeDescMap.get(preset.baseTypeId);
      if (!base) continue;
      const desc: NodeDescriptor = { ...base, display_name: preset.label };
      const kind = nodeKind(base);
      const iconSvg = getIconSvg(base.type_id);
      const iconHtml = iconSvg
        ? `<span class="palette-icon palette-icon--${kind}">${iconSvg}</span>`
        : `<span class="palette-dot dot-${kind}"></span>`;
      const item = document.createElement("div");
      item.className = "palette-item palette-preset";
      item.dataset.search = preset.label.toLowerCase();
      item.dataset.cat = "preset";
      item.innerHTML = `${iconHtml}<span class="palette-name">${escapeHtml(preset.label)}</span><span class="palette-preset-tag">preset</span>`;

      item.addEventListener("click", () => {
        blurSearch();
        stagePreset(canvas, preset);
        canvas.placeNode(desc);
        onStatus(`Placed ${preset.label} preset — double-click to configure`);
      });
      armDragOnThreshold(item, canvas, () => {
        stagePreset(canvas, preset);
        return desc;
      });
      const tooltipData = { label: preset.label, nodeType: kind, config: preset.config };
      item.addEventListener("mouseenter", (e) => showPresetTooltip(e, tooltipData));
      item.addEventListener("mouseleave", hidePresetTooltip);
      item.addEventListener("mousemove", (e) => repositionTooltip(e));
      pal.appendChild(item);
    }
  }

  for (const cat of buildCategories(allNodes)) {
    if (!cat.nodes.length) continue;
    pal.appendChild(makeCategoryHeader(cat.label));

    for (const desc of cat.nodes) {
      const item = document.createElement("div");
      item.className = "palette-item";
      item.dataset.search = nodeSearchText(desc);
      // Triggers keep their category header; only the chip filter and dot colour use "trigger".
      const catKey = isTriggerDescriptor(desc) ? "trigger" : nodeKind(desc);
      item.dataset.cat = catKey;
      // Plugins are not in the static icon map, so they draw their own declared icon.
      const iconSvg = desc.is_plugin ? getPluginIconSvg(desc.icon) : getIconSvg(desc.type_id);
      const iconHtml = iconSvg
        ? `<span class="palette-icon palette-icon--${catKey}"${desc.is_plugin ? ' title="Plugin node" data-tooltip="Plugin node"' : ""}>${iconSvg}</span>`
        : `<span class="palette-dot dot-${catKey}"></span>`;
      const pluginTagHtml = desc.is_plugin ? `<span class="palette-plugin-tag">Plugin</span>` : "";
      const oneLine = firstSentence(resolveDescription(desc));
      const descHtml = oneLine ? `<span class="palette-desc">${escapeHtml(oneLine)}</span>` : "";
      const advancedTagHtml = isAdvancedNode(desc.type_id) ? `<span class="palette-advanced-tag">Advanced</span>` : "";
      if (isBeginnerNode(desc.type_id)) item.dataset.beginner = "1";
      item.innerHTML = `${iconHtml}<span class="palette-text"><span class="palette-name">${escapeHtml(desc.display_name)}</span>${descHtml}</span>${advancedTagHtml}${pluginTagHtml}`;

      item.addEventListener("click", () => {
        blurSearch();
        canvas.placeNode(desc);
        onStatus(`Placed ${desc.display_name} — double-click to configure`);
      });
      armDragOnThreshold(item, canvas, () => desc);
      item.addEventListener("mouseenter", (e) => showNodeInfoTooltip(e, desc));
      item.addEventListener("mouseleave", hideNodeInfoTooltip);
      item.addEventListener("mousemove",  (e) => repositionNodeInfoTooltip(e));
      item.addEventListener("mousedown",  hideNodeInfoTooltip);
      pal.appendChild(item);
    }
  }

  pal.querySelectorAll<HTMLElement>(".palette-category").forEach(header => {
    if (collapsedLabels.has(header.querySelector(".palette-category-label")?.textContent ?? null)) togglePaletteCategory(header);
  });
  applyFilters();
}

function applyFilters(): void {
  const q = ((document.getElementById("node-search") as HTMLInputElement)?.value ?? "").toLowerCase().trim();
  document.querySelectorAll<HTMLElement>(".palette-item").forEach(el => {
    const cat = el.dataset.cat ?? "";
    const search = el.dataset.search ?? "";
    const isPreset = cat === "preset";
    const catMatch = _activeCategory === "beginner"
      ? el.dataset.beginner === "1"
      : _activeCategory === "all" || isPreset || cat === _activeCategory;
    const textMatch = !q || search.includes(q);
    el.classList.toggle("hidden", !(catMatch && textMatch));
  });
  document.querySelectorAll<HTMLElement>(".palette-category").forEach(cat => {
    let sib = cat.nextElementSibling;
    let any = false;
    while (sib && !sib.classList.contains("palette-category")) {
      if (!(sib as HTMLElement).classList.contains("hidden")) { any = true; break; }
      sib = sib.nextElementSibling;
    }
    cat.classList.toggle("hidden", !any);
  });
}

export function filterByCategory(cat: string): void {
  _activeCategory = cat;
  document.querySelectorAll<HTMLElement>(".cat-chip").forEach(chip => {
    chip.classList.toggle("active", chip.dataset.cat === cat);
  });
  applyFilters();
}

export function bindSidebarSearch(): void {
  document.getElementById("node-search")!.addEventListener("input", () => applyFilters());
}

export function blurSearch(): void {
  (document.getElementById("node-search") as HTMLInputElement)?.blur();
}

let paletteActive   = 0;
let paletteFiltered: NodeDescriptor[] = [];
let _canvas:   Canvas | null = null;
let _onStatus: ((msg: string) => void) | null = null;
let _activeCategory = "all";

export function initCommandPalette(
  canvas: Canvas,
  onStatus: (msg: string) => void
): void {
  _canvas   = canvas;
  _onStatus = onStatus;

  const overlay = document.getElementById("command-palette-overlay")!;
  const inp = document.getElementById("palette-search") as HTMLInputElement;

  inp.addEventListener("input", () => { paletteActive = 0; renderPaletteResults(inp.value); });
  inp.addEventListener("keydown", e => {
    const total = paletteFiltered.length;
    if (e.key === "ArrowDown")  { e.preventDefault(); paletteActive = Math.min(paletteActive + 1, total - 1); highlightPalette(); document.querySelector(".palette-result.active")?.scrollIntoView({ block: "nearest" }); }
    else if (e.key === "ArrowUp")   { e.preventDefault(); paletteActive = Math.max(paletteActive - 1, 0); highlightPalette(); document.querySelector(".palette-result.active")?.scrollIntoView({ block: "nearest" }); }
    else if (e.key === "Enter")     { const d = paletteFiltered[paletteActive]; if (d) insertFromPalette(d); }
    else if (e.key === "Escape")    { closePalette(); }
  });
  overlay.addEventListener("click", e => { if (e.target === overlay) closePalette(); });
}

export function openPalette(): void {
  const overlay = document.getElementById("command-palette-overlay")!;
  const inp = document.getElementById("palette-search") as HTMLInputElement;
  overlay.classList.remove("hidden");
  inp.value = ""; paletteActive = 0;
  renderPaletteResults("");
  requestAnimationFrame(() => inp.focus());
}

export function closePalette(): void {
  const overlay = document.getElementById("command-palette-overlay")!;
  overlay.classList.add("hidden");
  overlay.dispatchEvent(new CustomEvent("palette-closed"));
}

function renderPaletteResults(q: string): void {
  const resultsEl = document.getElementById("palette-results")!;
  resultsEl.innerHTML = "";
  const lower = q.toLowerCase().trim();
  const allNodes = getAllNodeDescriptors();
  paletteFiltered = lower
    ? allNodes.filter(t => t.display_name.toLowerCase().includes(lower) || t.type_id.includes(lower) || (NODE_SEARCH_ALIASES[t.type_id] ?? "").includes(lower))
    : allNodes;

  if (!paletteFiltered.length) {
    resultsEl.innerHTML = `<div class="palette-empty">No nodes match "${escapeHtml(q)}"</div>`;
    return;
  }

  const grouped: Record<string, NodeDescriptor[]> = {};
  for (const d of paletteFiltered) (grouped[nodeKind(d)] ??= []).push(d);

  let idx = 0;
  for (const [cat, items] of Object.entries(grouped)) {
    const gl = document.createElement("div");
    gl.className = "palette-group-label";
    gl.textContent = CAT_NAMES[cat] ?? cat;
    resultsEl.appendChild(gl);

    for (const desc of items) {
      const i = idx++;
      const row = document.createElement("div");
      row.className = "palette-result";
      if (i === paletteActive) row.classList.add("active");
      row.dataset.idx = String(i);
      const iconSvg = desc.is_plugin ? getPluginIconSvg(desc.icon) : getIconSvg(desc.type_id);
      const kind = nodeKind(desc);
      const pluginTagHtml = desc.is_plugin ? `<span class="palette-plugin-tag">Plugin</span>` : "";
      row.innerHTML = `
        <div class="palette-result-icon palette-result-icon--${kind}"${desc.is_plugin ? ' title="Plugin node" data-tooltip="Plugin node"' : ""}>${iconSvg || "·"}</div>
        <div>
          <div class="palette-result-name">${escapeHtml(desc.display_name)}</div>
          <div class="palette-result-cat">${CAT_NAMES[kind]}</div>
        </div>
        ${pluginTagHtml}
        <kbd class="palette-result-kbd">Enter</kbd>`;

      const inOutputWireDrop = _canvas?._pendingWireDrop != null;
      const inInputWireDrop  = _canvas?._pendingInputWireDrop != null;
      const inWireDrop = inOutputWireDrop || inInputWireDrop;
      const cannotConnect = inOutputWireDrop
        ? !desc.ports.inputs.length
        : inInputWireDrop
        ? !desc.ports.outputs.length
        : false;
      if (inWireDrop && cannotConnect) {
        row.classList.add("palette-result--disabled");
        row.title = inInputWireDrop
          ? "This node has no output ports — cannot connect"
          : "This node has no input ports — cannot connect";
        row.setAttribute("data-tooltip", row.title);
      }
      row.addEventListener("click", () => insertFromPalette(desc));
      row.addEventListener("mouseover", () => { paletteActive = i; highlightPalette(); });
      armDragOnThreshold(row, _canvas!, () => desc);
      resultsEl.appendChild(row);
    }
  }
}

function highlightPalette(): void {
  document.querySelectorAll<HTMLElement>(".palette-result").forEach(el =>
    el.classList.toggle("active", parseInt(el.dataset.idx ?? "-1", 10) === paletteActive)
  );
}

function flashRejectedRow(): void {
  const row = document.querySelector<HTMLElement>(".palette-result.active");
  if (!row) return;
  row.classList.add("palette-result--flash-error");
  setTimeout(() => row.classList.remove("palette-result--flash-error"), 600);
}

function insertFromPalette(desc: NodeDescriptor): void {
  const canvas = _canvas;
  if (!canvas) return;
  const hasIn = desc.ports.inputs.length > 0;
  const hasOut = desc.ports.outputs.length > 0;
  const pending = canvas._pendingWireDrop
    ? { event: "wire-drop-pick", accepts: hasIn }
    : canvas._pendingInputWireDrop
    ? { event: "input-wire-drop-pick", accepts: hasOut }
    : canvas._pendingPlacement
    ? { event: "place-pick", accepts: canvas._pendingPlacement.onto === null || (hasIn && hasOut) }
    : null;

  if (!pending) {
    canvas.placeNode(desc);
    _onStatus?.(`Placed ${desc.display_name} — double-click to configure`);
    closePalette();
    return;
  }
  if (!pending.accepts) {
    flashRejectedRow();
    return;
  }
  document.getElementById("command-palette-overlay")!.dispatchEvent(new CustomEvent(pending.event, { detail: desc }));
  closePalette();
}

// ── Preset preview tooltip ───────────────────────────────────────────────────

const CONFIG_LABELS: Record<string, string> = {
  provider: "Provider", model: "Model", temperature: "Temp",
  max_tokens: "Max tokens", platform: "Platform",
  base_url: "Base URL", privacy: "Privacy",
};

function buildConfigLines(config: Record<string, unknown>): string {
  const lines: string[] = [];
  for (const [k, v] of Object.entries(config)) {
    if (v === undefined || v === null || v === "" || Array.isArray(v) || typeof v === "object") continue;
    const label = CONFIG_LABELS[k] ?? k;
    lines.push(`<div class="tpt-row"><span class="tpt-label">${escapeHtml(label)}</span><span class="tpt-val" title="${escapeHtml(String(v))}">${escapeHtml(String(v))}</span></div>`);
    if (lines.length >= 4) break;
  }
  return lines.join("");
}

let _ptTimer: ReturnType<typeof setTimeout> | null = null;

function showPresetTooltip(
  e: MouseEvent,
  data: { label: string; nodeType: string; config: Record<string, unknown> }
): void {
  if (_ptTimer) clearTimeout(_ptTimer);
  _ptTimer = setTimeout(() => {
    const tip = document.getElementById("template-preview-tooltip");
    if (!tip) return;
    const dot = tip.querySelector<HTMLElement>(".tpt-dot");
    const name = tip.querySelector<HTMLElement>(".tpt-name");
    const cfg  = tip.querySelector<HTMLElement>(".tpt-config");
    if (dot)  dot.className = `tpt-dot dot-${data.nodeType}`;
    if (name) name.textContent = data.label;
    if (cfg)  cfg.innerHTML = buildConfigLines(data.config);
    tip.classList.remove("hidden");
    repositionTooltip(e);
  }, 500);
}

function hidePresetTooltip(): void {
  if (_ptTimer) { clearTimeout(_ptTimer); _ptTimer = null; }
  const tip = document.getElementById("template-preview-tooltip");
  if (tip) tip.classList.add("hidden");
}

function positionBesideSidebar(tipId: string, e: MouseEvent, fallbackWidth: number, fallbackHeight: number): void {
  const tip = document.getElementById(tipId);
  if (!tip || tip.classList.contains("hidden")) return;
  const sidebar = document.getElementById("sidebar");
  const sidebarRight = sidebar ? sidebar.getBoundingClientRect().right : 300;
  const width = tip.offsetWidth || fallbackWidth;
  const height = tip.offsetHeight || fallbackHeight;
  const top = Math.max(8, Math.min(e.clientY - height / 2, window.innerHeight - height - 8));
  let left = sidebarRight + 8;
  if (left + width > window.innerWidth - 8) left = sidebarRight - width - 8;
  tip.style.left = `${left}px`;
  tip.style.top = `${top}px`;
}

function repositionTooltip(e: MouseEvent): void {
  positionBesideSidebar("template-preview-tooltip", e, 180, 80);
}

const DRAG_THRESHOLD = 6; // px

/** Arms a drag-to-place only once the pointer has moved DRAG_THRESHOLD px, so a plain click stays a click. */
function armDragOnThreshold(
  el: HTMLElement,
  canvas: Canvas,
  getDesc: () => NodeDescriptor,
): void {
  el.addEventListener("mousedown", e => {
    if (e.button !== 0) return;
    const startX = e.clientX;
    const startY = e.clientY;
    let armed = false;

    const onMove = (me: MouseEvent) => {
      if (armed) return;
      const dx = me.clientX - startX;
      const dy = me.clientY - startY;
      if (Math.hypot(dx, dy) >= DRAG_THRESHOLD) {
        armed = true;
        canvas.pendingInsert = getDesc();
        canvas.insertGhost = null;
        cleanup();
      }
    };

    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    };

    const onUp = () => {
      if (!armed) {
        canvas.pendingInsert = null;
        canvas.insertGhost = null;
      }
      cleanup();
    };

    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
  });
}

// ── Node info tooltip ─────────────────────────────────────────────────────────

let _nitTimer: ReturnType<typeof setTimeout> | null = null;

function resolveDescription(desc: NodeDescriptor): string {
  if (desc.description) return desc.description;
  return NODE_DESCRIPTION_FALLBACK[desc.type_id] ?? "";
}

function showNodeInfoTooltip(e: MouseEvent, desc: NodeDescriptor): void {
  if (_nitTimer) clearTimeout(_nitTimer);
  _nitTimer = setTimeout(() => {
    const description = resolveDescription(desc);
    if (!description) return;
    const tip   = document.getElementById("node-info-tooltip");
    if (!tip) return;
    const dot   = tip.querySelector<HTMLElement>(".nit-dot");
    const name  = tip.querySelector<HTMLElement>(".nit-name");
    const tag   = tip.querySelector<HTMLElement>(".nit-plugin-tag");
    const d     = tip.querySelector<HTMLElement>(".nit-desc");
    const ports = tip.querySelector<HTMLElement>(".nit-ports");
    if (dot)   dot.className   = `nit-dot dot-${nodeKind(desc)}`;
    if (name)  name.textContent = desc.display_name;
    if (tag)   tag.classList.toggle("hidden", !desc.is_plugin);
    if (d)     d.textContent    = description;
    if (ports) {
      const labels = desc.ports.outputs
        .filter(p => p.id !== "on_error")
        .map(p => displayPortLabel(desc.type_id, p.id, p.label));
      ports.textContent = labels.length ? `Outputs: ${labels.join(" · ")}` : "";
    }
    tip.classList.remove("hidden");
    repositionNodeInfoTooltip(e);
  }, 500);
}

function hideNodeInfoTooltip(): void {
  if (_nitTimer) { clearTimeout(_nitTimer); _nitTimer = null; }
  const tip = document.getElementById("node-info-tooltip");
  if (tip) tip.classList.add("hidden");
}

function repositionNodeInfoTooltip(e: MouseEvent): void {
  positionBesideSidebar("node-info-tooltip", e, 220, 100);
}
