import { invoke } from "@tauri-apps/api/core";
import { NODE_IDS } from "../node-ids";
import type { CanvasNode } from "../canvas/Node";
import { disposeExpressionUi, mountExpressionUi } from "./expression-field";
import { blankRequiredFields } from "../validation";
import { dataSwitchEligible, isDataValue } from "../data-switch";
import { describeModelFetchError, type OllamaTarget } from "../ipc/providers";
import { mountOllamaModelControl } from "../ollama-model-control";
import { renderToolBuilderField } from "./tool-builder";
import { isImeKey } from "../utils";
import {
  mk, mkSection, mkField, mkCustomSelect, bindNumberInput, CRON_PRESETS,
  type ExtensionContext, type NodeConfigExtension,
} from "../node-configs/popover-utils";

export interface PropSchema {
  type?: string;
  description?: string;
  enum?: string[];
  minimum?: number;
  maximum?: number;
  maxLength?: number;
  /** Credential picker. `true` takes any type; `cred_type` ("api_key", "bearer", "basic",
   *  "oauth" or "other") filters the list; `inline` keeps a direct-entry box under it. */
  "x-aerini-credential"?: true | { cred_type?: string; inline?: boolean };
  /** Adds "Fetch Models" beside the free-text input. */
  "x-aerini-model-picker"?: true;
  /** Only `type` and `enum` are read. Arrays of objects need their own node-configs
   *  extension and an entry in CUSTOM_UI_KEYS (lifecycle.ts). */
  items?: { type?: string; enum?: string[] };
  "x-aerini-path-picker"?: "file" | "directory" | "file-or-directory";
  /** Multi-line box for a field whose name is not in `MULTILINE_KEYS`. */
  "x-aerini-multiline"?: true;
  /** Form editor over a JSON array of tool definitions, with a raw JSON mode. */
  "x-aerini-tool-builder"?: true;
  "x-aerini-primary-input"?: boolean;
}

const NO_CREDENTIAL = "— none —";
const CREDENTIAL_KEYS = new Set(["api_key", "password"]);
export const AI_NODE_IDS: Set<string> = new Set([NODE_IDS.AI_PROMPT, NODE_IDS.AI_AGENT, NODE_IDS.IMAGE_GEN]);
const OLLAMA_NODE_IDS: Set<string> = new Set([NODE_IDS.AI_PROMPT, NODE_IDS.AI_AGENT]);

/** The server the Pull and Delete buttons would act on, or `null` when the
 *  node isn't pointed at a local server yet. Whether it is really Ollama is
 *  decided by the backend probe, never here. */
function ollamaTargetFor(node: CanvasNode): OllamaTarget | null {
  const config = node.data.config as Record<string, unknown>;
  const provider = String(config["provider"] ?? "auto");
  const base_url = String(config["base_url"] ?? "").trim();
  if ((provider !== "local" && provider !== "auto") || !base_url) return null;
  const credential_id = node.data.credentials["api_key"];
  if (credential_id) return { provider, base_url, credential_id };
  const api_key = String(config["api_key"] ?? "");
  return api_key ? { provider, base_url, api_key } : { provider, base_url };
}

interface CredentialFieldInfo { key: string; credType?: string; inline?: boolean; }

function credentialFieldInfo(key: string, prop: PropSchema): CredentialFieldInfo | null {
  const ann = prop["x-aerini-credential"];
  if (ann === true) return { key };
  if (ann && typeof ann === "object") return { key, credType: ann.cred_type, inline: ann.inline === true };
  if (CREDENTIAL_KEYS.has(key)) return { key };
  return null;
}

/** Schema keys edited by the Connection section instead of the generic field loop. */
export function getCredentialFieldKeys(props: Record<string, PropSchema>): Set<string> {
  const keys = new Set<string>();
  for (const [key, prop] of Object.entries(props)) {
    if (credentialFieldInfo(key, prop)) keys.add(key);
  }
  return keys;
}

function formatLabel(key: string): string {
  const OVERRIDES: Record<string, string> = {
    api_key: "API Key", base_url: "Base URL", cron_expr: "Cron Expression",
    rate_limit_rpm: "Rate Limit (RPM)", smtp_host: "SMTP Host", smtp_port: "SMTP Port",
    db_path: "Database Path", max_tokens: "Max Tokens", mock_payload: "Mock Payload",
    timeout_secs: "Timeout (seconds)", duration_secs: "Duration (seconds)",
    poll_interval_secs: "Poll Interval (seconds)", backoff_ms: "Backoff (ms)",
    max_attempts: "Max Attempts", source_node: "Source Node", array_field: "Array Field",
    item_var: "Item Variable", index_var: "Index Variable", chunk_size: "Chunk Size",
    input_text: "Input Text", run_at: "Run At (ISO timestamp)", interval_secs: "Interval (seconds)",
    max_messages: "Max Messages", max_iterations: "Max Iterations", session_id: "Session ID",
    lhs: "Left Value", op: "Operator", rhs: "Right Value",
  };
  if (OVERRIDES[key]) return OVERRIDES[key];
  return key.replace(/_/g, " ").replace(/\b\w/g, c => c.toUpperCase())
    .replace(/\bUrl\b/g, "URL").replace(/\bId\b/g, "ID").replace(/\bJson\b/g, "JSON")
    .replace(/\bSql\b/g, "SQL").replace(/\bHtml\b/g, "HTML").replace(/\bRpm\b/g, "RPM")
    .replace(/\bSmtp\b/g, "SMTP").replace(/\bApi\b/g, "API");
}

/** Provider is free text the user typed, so it cannot go through a lookup table. */
function formatProviderLabel(provider: string): string {
  return provider.charAt(0).toUpperCase() + provider.slice(1);
}

function renderTextField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const inp = mk<HTMLInputElement>("input");
  inp.type = "text"; inp.value = cur;
  inp.placeholder = prop.description ? prop.description + " · {{ for data" : "Value or {{ for data";
  inp.autocomplete = "off"; inp.spellcheck = false;
  // Caps typed text only; an expression can still resolve longer.
  if (prop.maxLength !== undefined) inp.maxLength = prop.maxLength;
  inp.addEventListener("input", () => { node.data.config[key] = inp.value; onChange(); syncRequired(); });

  // Number and enum fields don't accept {{}} expressions.
  if (!prop.enum && prop.type !== "number") {
    const wrap = document.createElement("div");
    wrap.className = "field-expr-wrap";
    wrap.appendChild(inp);
    mountExpressionUi(inp, wrap, node, canvasEl, prop["x-aerini-primary-input"] === true, key);
    return wrap;
  }
  return inp;
}

/** The text input stays the stored value; "Fetch Models" only offers ids to write into it,
 *  so a failed fetch never blocks typing. AI Prompt and AI Agent also get Ollama pull/delete. */
function renderModelPickerField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
  fetchModels: (() => Promise<string[]>) | undefined,
  ctx?: ExtensionContext,
): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "field-multiline-wrap"; // vertical stack, same gap as other composite fields

  wrap.appendChild(renderTextField(key, prop, cur, node, canvasEl, onChange, syncRequired));

  if (!fetchModels) return wrap;

  const FETCH_LABEL = "Fetch Models";
  const fetchBtn = document.createElement("button");
  fetchBtn.type = "button";
  fetchBtn.className = "code-load-btn";
  fetchBtn.textContent = FETCH_LABEL;
  wrap.appendChild(fetchBtn);

  const ollamaSlot = document.createElement("div");
  wrap.appendChild(ollamaSlot);

  const listSlot = document.createElement("div");
  wrap.appendChild(listSlot);

  let fetchSeq = 0;
  async function runFetch(afterChange = false): Promise<void> {
    const seq = ++fetchSeq;
    fetchBtn.disabled = true;
    fetchBtn.textContent = "Fetching…";
    try {
      const models = await fetchModels!();
      if (seq !== fetchSeq) return;
      if (!models.length && afterChange) {
        listSlot.innerHTML = "";
        const none = document.createElement("div");
        none.className = "config-hint";
        none.textContent = "No models are installed on this server.";
        listSlot.appendChild(none);
        fetchBtn.textContent = FETCH_LABEL;
        return;
      }
      if (!models.length) throw new Error("no models returned");

      listSlot.innerHTML = "";
      const hint = document.createElement("div");
      hint.className = "config-hint";
      hint.textContent = `${models.length} model${models.length === 1 ? "" : "s"} found — select one, or keep typing above.`;
      listSlot.appendChild(hint);

      // Read live: the text field may have changed since render.
      const liveValue = String(node.data.config[key] ?? "");
      listSlot.appendChild(mkCustomSelect(models, liveValue, (v) => {
        node.data.config[key] = v;
        const input = wrap.querySelector<HTMLInputElement>("input");
        if (input) input.value = v;
        onChange(); syncRequired();
      }));

      fetchBtn.textContent = FETCH_LABEL;
    } catch (err) {
      if (seq !== fetchSeq) return;
      fetchBtn.textContent = "Couldn't fetch — try again";
      listSlot.innerHTML = "";
      const errHint = document.createElement("div");
      errHint.className = "config-hint config-hint-warn";
      errHint.textContent = describeModelFetchError(err);
      listSlot.appendChild(errHint);
      setTimeout(() => { if (seq === fetchSeq) fetchBtn.textContent = FETCH_LABEL; }, 2500);
    } finally {
      if (seq === fetchSeq) fetchBtn.disabled = false;
    }
  }
  fetchBtn.addEventListener("click", () => { void runFetch(); });

  if (ctx?.onClose && ctx.onFieldChange && OLLAMA_NODE_IDS.has(node.data.node_type_id)) {
    const config = node.data.config as Record<string, unknown>;
    const control = mountOllamaModelControl({
      getTarget: () => ollamaTargetFor(node),
      getModel: () => String(config[key] ?? ""),
      onModelsChanged: () => { void runFetch(true); },
    });
    ollamaSlot.appendChild(control.el);
    let lastTarget = JSON.stringify(ollamaTargetFor(node));
    ctx.onFieldChange(() => {
      const now = JSON.stringify(ollamaTargetFor(node));
      if (now === lastTarget) return;
      lastTarget = now;
      control.refresh();
    });
    ctx.onClose(() => control.dispose());
  }

  return wrap;
}

const OLLAMA_DEFAULT_BASE_URL = "http://localhost:11434/v1";

/** Provider "local" has no default URL (records.rs), so offer the Ollama one. */
function renderBaseUrlField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const field = renderTextField(key, prop, cur, node, canvasEl, onChange, syncRequired);
  const provider = String(node.data.config["provider"] ?? "");
  if (provider !== "local") return field;

  const inp = field.querySelector<HTMLInputElement>("input");
  if (inp) inp.placeholder = `e.g. ${OLLAMA_DEFAULT_BASE_URL} (Ollama)`;

  const fillBtn = document.createElement("button");
  fillBtn.type = "button";
  fillBtn.className = "code-load-btn";
  fillBtn.textContent = "Use Ollama defaults";
  fillBtn.addEventListener("click", () => {
    if (inp) inp.value = OLLAMA_DEFAULT_BASE_URL;
    node.data.config[key] = OLLAMA_DEFAULT_BASE_URL;
    onChange(); syncRequired();
  });

  const wrap = document.createElement("div");
  wrap.className = "field-multiline-wrap";
  wrap.appendChild(field);
  wrap.appendChild(fillBtn);
  return wrap;
}

function renderEnumField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const effective = cur || prop.enum![0] || "";
  if (!cur && effective) node.data.config[key] = effective;
  return mkCustomSelect(prop.enum!, effective, (v) => { node.data.config[key] = v; onChange(); syncRequired(); });
}

function renderNumberField(
  key: string, prop: PropSchema,
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const inp = mk<HTMLInputElement>("input");
  inp.type = "number"; inp.autocomplete = "off";
  inp.value = String(node.data.config[key] ?? "");
  inp.placeholder = prop.description ?? "";
  bindNumberInput(inp, prop.minimum, prop.maximum, (v) => {
    // A stored "" would reach the engine as a string and fail to deserialize.
    if (v === undefined) delete node.data.config[key];
    else node.data.config[key] = v;
    onChange(); syncRequired();
  }, () => node.data.config[key]);
  return inp;
}

function renderBoolField(
  key: string,
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const wrap = document.createElement("label");
  wrap.className = "field-bool-wrap";

  const cb = mk<HTMLInputElement>("input");
  cb.type = "checkbox";
  cb.className = "ui-check";
  // A hand-edited file may hold the boolean as "true" or 1.
  const stored = node.data.config[key];
  cb.checked = stored === true || stored === "true" || stored === 1 || stored === "1";

  cb.addEventListener("change", () => {
    node.data.config[key] = cb.checked;
    onChange(); syncRequired();
  });

  wrap.appendChild(cb);
  return wrap;
}

function formatEnumOption(value: string): string {
  return value.replace(/_/g, " ").replace(/\b\w/g, c => c.toUpperCase());
}

function currentStringArray(node: CanvasNode, key: string): string[] {
  const v = node.data.config[key];
  return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
}

function renderArrayEnumField(
  key: string, options: string[],
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const fieldset = document.createElement("fieldset");
  fieldset.className = "field-checkbox-group";

  const legend = document.createElement("legend");
  legend.className = "sr-only";
  legend.textContent = formatLabel(key);
  fieldset.appendChild(legend);

  for (const opt of options) {
    const optLabel = document.createElement("label");
    optLabel.className = "field-checkbox-option";

    const cb = mk<HTMLInputElement>("input");
    cb.type = "checkbox";
    cb.className = "ui-check";
    cb.value = opt;
    cb.checked = currentStringArray(node, key).includes(opt);
    cb.addEventListener("change", () => {
      const next = new Set(currentStringArray(node, key));
      if (cb.checked) next.add(opt); else next.delete(opt);
      // Stored in schema order, not in the order the boxes were ticked.
      node.data.config[key] = options.filter(o => next.has(o));
      onChange(); syncRequired();
    });

    const text = document.createElement("span");
    text.textContent = formatEnumOption(opt);

    optLabel.appendChild(cb);
    optLabel.appendChild(text);
    fieldset.appendChild(optLabel);
  }

  return fieldset;
}

function renderArrayStringListField(
  key: string,
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "field-chiplist-wrap";

  const chipsEl = document.createElement("div");
  chipsEl.className = "field-chiplist";

  const renderChips = () => {
    chipsEl.innerHTML = "";
    currentStringArray(node, key).forEach((val, idx) => {
      const chip = document.createElement("span");
      chip.className = "field-chip";

      const text = document.createElement("span");
      text.className = "field-chip-text";
      text.textContent = val;
      text.title = val;

      const del = document.createElement("button");
      del.type = "button";
      del.className = "field-chip-remove";
      del.setAttribute("aria-label", `Remove ${val}`);
      del.textContent = "×";
      del.addEventListener("click", () => {
        const next = currentStringArray(node, key);
        next.splice(idx, 1);
        node.data.config[key] = next;
        renderChips();
        onChange(); syncRequired();
      });

      chip.appendChild(text);
      chip.appendChild(del);
      chipsEl.appendChild(chip);
    });
  };
  renderChips();

  const addRow = document.createElement("div");
  addRow.className = "field-chiplist-add-row";

  const addInp = mk<HTMLInputElement>("input");
  addInp.type = "text";
  addInp.autocomplete = "off";
  addInp.spellcheck = false;
  addInp.placeholder = "Add and press Enter";
  addInp.setAttribute("aria-label", `Add to ${formatLabel(key)}`);

  const commit = () => {
    const val = addInp.value.trim();
    if (!val) return;
    const next = currentStringArray(node, key);
    if (!next.includes(val)) {
      next.push(val);
      node.data.config[key] = next;
      renderChips();
      onChange(); syncRequired();
    }
    addInp.value = "";
  };
  addInp.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !isImeKey(e)) { e.preventDefault(); commit(); }
  });

  const addBtn = document.createElement("button");
  addBtn.type = "button";
  addBtn.className = "field-chiplist-add-btn";
  addBtn.textContent = "Add";
  addBtn.addEventListener("click", commit);

  addRow.appendChild(addInp);
  addRow.appendChild(addBtn);
  wrap.appendChild(chipsEl);
  wrap.appendChild(addRow);
  return wrap;
}

function renderArrayField(
  key: string, prop: PropSchema,
  node: CanvasNode, onChange: () => void, syncRequired: () => void,
): HTMLElement {
  return prop.items?.enum
    ? renderArrayEnumField(key, prop.items.enum, node, onChange, syncRequired)
    : renderArrayStringListField(key, node, onChange, syncRequired);
}

function renderPathPickerField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "field-multiline-wrap"; // vertical stack, same gap as other composite fields

  wrap.appendChild(renderTextField(key, prop, cur, node, canvasEl, onChange, syncRequired));

  const row = document.createElement("div");
  row.className = "path-picker-row";
  const problem = mkProblem();

  const addPickBtn = (label: string, command: "pick_file_dialog" | "pick_folder_dialog") => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "folder-pick-btn";
    btn.textContent = label;
    btn.addEventListener("click", async () => {
      btn.disabled = true;
      problem.hidden = true;
      try {
        const picked = await invoke<string | null>(command);
        if (!picked) return;
        node.data.config[key] = picked;
        const input = wrap.querySelector<HTMLInputElement>("input[type='text']");
        if (input) input.value = picked;
        onChange(); syncRequired();
      } catch (err) {
        problem.textContent = `Could not open the dialog: ${String(err)}`;
        problem.hidden = false;
      } finally {
        btn.disabled = false;
      }
    });
    row.appendChild(btn);
  };

  const mode = prop["x-aerini-path-picker"];
  if (mode === "file" || mode === "file-or-directory") addPickBtn("Choose File…", "pick_file_dialog");
  if (mode === "directory" || mode === "file-or-directory") addPickBtn("Choose Folder…", "pick_folder_dialog");

  wrap.append(row, problem);
  return wrap;
}

function renderCronField(
  key: string, cur: string, node: CanvasNode,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "cron-wrap";

  const presetsRow = document.createElement("div");
  presetsRow.className = "cron-presets";

  const inp = mk<HTMLInputElement>("input");

  CRON_PRESETS.forEach(p => {
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "cron-preset-btn";
    btn.textContent = p.label;
    btn.title = p.value;
    btn.setAttribute("data-tooltip", p.value);
    btn.addEventListener("click", () => {
      inp.value = p.value;
      node.data.config[key] = p.value;
      onChange(); syncRequired();
    });
    presetsRow.appendChild(btn);
  });

  inp.value = cur;
  inp.placeholder = "e.g. 0 9 * * 1-5";
  inp.addEventListener("input", () => { node.data.config[key] = inp.value; onChange(); syncRequired(); });

  const hint = document.createElement("div");
  hint.className = "cron-hint";
  hint.textContent = "min hour day month weekday (0=Sun)";

  wrap.appendChild(presetsRow);
  wrap.appendChild(inp);
  wrap.appendChild(hint);
  return wrap;
}

const MULTILINE_KEYS = ["body", "command", "prompt", "system", "condition",
  "mock_payload", "cases", "mappings", "content", "code", "goal", "tools", "context"];

const CODE_FILE_MAX_BYTES = 1024 * 1024;
const TAB_INDENTS_HINT = "Tab indents. Press Ctrl+M to make Tab move to the next control.";
const TAB_MOVES_HINT = "Tab moves to the next control. Press Ctrl+M to indent with Tab again.";

function mkProblem(): HTMLElement {
  const el = document.createElement("div");
  el.className = "config-hint config-hint-warn";
  el.setAttribute("role", "alert");
  el.hidden = true;
  return el;
}

function renderMultilineField(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const wrap = document.createElement("div");
  wrap.className = "field-multiline-wrap";

  const ta = mk<HTMLTextAreaElement>("textarea");
  ta.value = cur;
  ta.rows = key === "code" ? 12 : 3;
  ta.placeholder = prop.description ?? "";
  if (key === "code") ta.className = "code-editor";
  ta.addEventListener("input", () => { node.data.config[key] = ta.value; onChange(); syncRequired(); });
  wrap.appendChild(ta);

  if (key !== "code") {
    mountExpressionUi(ta, wrap, node, canvasEl, prop["x-aerini-primary-input"] === true, key);
    return wrap;
  }

  // Tab indents here, so Ctrl+M is the way to move forward with the keyboard (WCAG 2.1.2).
  const tabHint = document.createElement("div");
  tabHint.className = "field-hint";
  tabHint.id = "code-tab-hint";
  tabHint.setAttribute("aria-live", "polite");
  tabHint.textContent = TAB_INDENTS_HINT;
  ta.setAttribute("aria-describedby", tabHint.id);
  let tabMovesFocus = false;
  ta.addEventListener("keydown", (e) => {
    if (e.altKey || e.metaKey) return;
    const isM = /^[a-z]$/i.test(e.key) ? e.key.toLowerCase() === "m" : e.code === "KeyM";
    if (e.ctrlKey && isM) {
      e.preventDefault();
      tabMovesFocus = !tabMovesFocus;
      tabHint.textContent = tabMovesFocus ? TAB_MOVES_HINT : TAB_INDENTS_HINT;
      return;
    }
    if (e.key !== "Tab" || tabMovesFocus || e.shiftKey || e.ctrlKey) return;
    e.preventDefault();
    // execCommand is deprecated, but nothing else keeps the browser's undo history.
    if (!document.execCommand?.("insertText", false, "  ")) {
      ta.setRangeText("  ", ta.selectionStart, ta.selectionEnd, "end");
      ta.dispatchEvent(new Event("input", { bubbles: true }));
    }
  });

  const interpHint = document.createElement("div");
  interpHint.className = "field-interp-hint";
  interpHint.title = "Type {{ to insert data from another node\nExample: {{HTTP Request.output.body}}";
  interpHint.setAttribute("data-tooltip", "Insert data from another node");
  interpHint.textContent = "{{ }}";

  const problem = mkProblem();
  const loadBtn = document.createElement("button");
  loadBtn.type = "button";
  loadBtn.className = "code-load-btn";
  loadBtn.textContent = "Load .js file";
  loadBtn.addEventListener("click", () => {
    const inp = document.createElement("input");
    inp.type = "file"; inp.accept = ".js,.txt";
    inp.addEventListener("change", () => {
      const file = inp.files?.[0]; if (!file) return;
      const refuse = (reason: string) => { problem.textContent = reason; problem.hidden = false; };
      problem.hidden = true;
      if (/\.[cm]?tsx?$/i.test(file.name)) return refuse("TypeScript does not run in this node. Choose a JavaScript file.");
      if (file.size > CODE_FILE_MAX_BYTES) return refuse(`${file.name} is larger than 1 MB.`);
      const reader = new FileReader();
      reader.onload = () => {
        ta.value = String(reader.result ?? "");
        node.data.config[key] = ta.value; onChange(); syncRequired();
      };
      reader.onerror = () => refuse(`Could not read ${file.name}.`);
      reader.readAsText(file);
    });
    inp.click();
  });
  wrap.append(tabHint, interpHint, loadBtn, problem);

  return wrap;
}

/** False for objects and non-string arrays, which the text input would turn into a string.
 *  Keep in step with `renderFieldPlain`. */
export function isGenericallyEditable(prop: PropSchema): boolean {
  if (prop.enum) return true;
  if (prop.type === "object") return false;
  if (prop.type === "array") return !prop.items?.type || prop.items.type === "string";
  return true;
}

/** False when the stored object or array would be corrupted by this property's control.
 *  Only a string list under a string-list schema survives. */
export function storedValueFitsField(prop: PropSchema, value: unknown): boolean {
  if (value === null || typeof value !== "object") return true;
  const isStringList = prop.type === "array" && !prop.enum && (!prop.items?.type || prop.items.type === "string");
  return isStringList && Array.isArray(value) && value.every(x => typeof x === "string");
}

/** Check order matters: a key or schema flag wins over the property type. */
function renderFieldPlain(
  key: string, prop: PropSchema, cur: string,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
  fetchModels: (() => Promise<string[]>) | undefined,
  ctx?: ExtensionContext,
): HTMLElement {
  if (key === "cron_expr") return renderCronField(key, cur, node, onChange, syncRequired);
  if (prop["x-aerini-model-picker"]) return renderModelPickerField(key, prop, cur, node, canvasEl, onChange, syncRequired, fetchModels, ctx);
  if (key === "base_url" && AI_NODE_IDS.has(node.data.node_type_id)) return renderBaseUrlField(key, prop, cur, node, canvasEl, onChange, syncRequired);
  if (prop["x-aerini-path-picker"]) return renderPathPickerField(key, prop, cur, node, canvasEl, onChange, syncRequired);
  if (prop["x-aerini-tool-builder"]) {
    return renderToolBuilderField(key, node, onChange, syncRequired,
      (text) => renderMultilineField(key, prop, text, node, canvasEl, onChange, syncRequired));
  }
  if (prop.enum)            return renderEnumField(key, prop, cur, node, onChange, syncRequired);
  if (prop["x-aerini-multiline"] || MULTILINE_KEYS.includes(key)) return renderMultilineField(key, prop, cur, node, canvasEl, onChange, syncRequired);
  if (prop.type === "array" && (!prop.items?.type || prop.items.type === "string")) {
    return renderArrayField(key, prop, node, onChange, syncRequired);
  }
  if (prop.type === "number") return renderNumberField(key, prop, node, onChange, syncRequired);
  if (prop.type === "boolean") return renderBoolField(key, node, onChange, syncRequired);
  return renderTextField(key, prop, cur, node, canvasEl, onChange, syncRequired);
}

function renderDataInput(
  key: string, node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
): HTMLElement {
  const inp = mk<HTMLInputElement>("input");
  inp.type = "text"; inp.autocomplete = "off"; inp.spellcheck = false;
  inp.placeholder = "Pick data from an earlier step, or type {{";
  const stored = node.data.config[key];
  inp.value = typeof stored === "string" ? stored : "";
  inp.addEventListener("input", () => {
    if (inp.value.trim() === "") delete node.data.config[key];
    else node.data.config[key] = inp.value;
    onChange(); syncRequired();
  });
  const wrap = document.createElement("div");
  wrap.className = "field-expr-wrap";
  wrap.appendChild(inp);
  mountExpressionUi(inp, wrap, node, canvasEl, false, key);
  return wrap;
}

const DATA_SWITCH_ICON =
  '<svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M6.5 9.5l3-3"/><path d="M7 4.5l1-1a2.5 2.5 0 013.5 3.5l-1 1"/><path d="M9 11.5l-1 1A2.5 2.5 0 014.5 9l1-1"/></svg>';

/** Number, true-or-false and dropdown fields: a labelled switch changes the fixed control into a data box. */
function renderField(
  key: string, prop: PropSchema,
  node: CanvasNode, canvasEl: HTMLCanvasElement,
  onChange: () => void, syncRequired: () => void,
  fetchModels: (() => Promise<string[]>) | undefined,
  ctx?: ExtensionContext,
): HTMLElement {
  const plain = () => renderFieldPlain(key, prop, String(node.data.config[key] ?? ""), node, canvasEl, onChange, syncRequired, fetchModels, ctx);
  if (!dataSwitchEligible(node.data.node_type_id, key, prop)) return plain();

  const wrap = document.createElement("div");
  wrap.className = "field-data-switch-wrap";
  const slot = document.createElement("div");
  slot.className = "field-data-switch-slot";
  const btn = document.createElement("button");
  btn.type = "button"; btn.className = "field-data-switch";
  btn.innerHTML = DATA_SWITCH_ICON;
  const label = document.createElement("span");
  label.textContent = "Use data";
  btn.appendChild(label);
  btn.title = "Use a value from an earlier step instead of a fixed one";

  let dataMode = isDataValue(node.data.config[key]);
  let lastFixed: unknown = dataMode ? undefined : node.data.config[key];

  const show = () => {
    btn.setAttribute("aria-pressed", String(dataMode));
    btn.classList.toggle("field-data-switch--on", dataMode);
    disposeExpressionUi(slot);
    slot.replaceChildren(dataMode ? renderDataInput(key, node, canvasEl, onChange, syncRequired) : plain());
  };
  btn.addEventListener("click", () => {
    if (dataMode) {
      delete node.data.config[key];
      if (lastFixed !== undefined) node.data.config[key] = lastFixed;
      dataMode = false;
    } else {
      lastFixed = node.data.config[key];
      delete node.data.config[key];
      dataMode = true;
    }
    show();
    onChange(); syncRequired();
  });
  show();
  wrap.append(slot, btn);
  return wrap;
}

function isLinuxPlatform(): boolean {
  return typeof navigator !== "undefined" && /linux/i.test(`${navigator.platform} ${navigator.userAgent}`) && !/android/i.test(navigator.userAgent);
}

/** Appends one field group per key to ctx.body. */
export function renderConfigFieldsLoop(
  ctx: ExtensionContext,
  cfgKeys: Array<[string, PropSchema]>,
  requiredKeys: string[],
): void {
  const { node, body, canvasEl, onChange, fetchModels, rerender } = ctx;

  for (const [key, prop] of cfgKeys) {
    // "(Linux only)" fields do nothing on other systems, so they are hidden there.
    if (/\(Linux only\)/.test(prop.description ?? "") && !isLinuxPlatform()) continue;
    const isRequired = requiredKeys.includes(key);
    let fieldEl: HTMLElement;
    const syncRequired = () => {
      if (!isRequired) return;
      fieldEl.classList.toggle("field-required-empty", blankRequiredFields(node.data).includes(key));
    };

    const hint = prop.maxLength !== undefined
      ? `${prop.description ? prop.description + " · " : ""}Max ${prop.maxLength} characters`
      : prop.description;

    // Provider filters the credential list, so changing it rebuilds the popover.
    const fieldOnChange = (key === "provider" && AI_NODE_IDS.has(node.data.node_type_id))
      ? () => { onChange(); rerender(); }
      : onChange;

    fieldEl = mkField(
      formatLabel(key),
      () => renderField(key, prop, node, canvasEl, fieldOnChange, syncRequired, fetchModels, ctx),
      hint,
      isRequired,
    );

    if (isRequired && blankRequiredFields(node.data).includes(key)) fieldEl.classList.add("field-required-empty");
    body.appendChild(fieldEl);
  }
}

/** The saved-credential pickers and direct-entry boxes. */
export function renderCredentialSection(
  ctx: ExtensionContext,
  props: Record<string, PropSchema>,
  ext: NodeConfigExtension | undefined,
  autoFillFromCredentialMetadata: (credentialId: string) => void,
  credentialProviderMap: Map<string, string | undefined> = new Map(),
): void {
  const { node, body, creds, onChange } = ctx;

  const credFields: CredentialFieldInfo[] = [];
  for (const [key, prop] of Object.entries(props)) {
    const info = credentialFieldInfo(key, prop);
    if (info) credFields.push(info);
  }

  const hasCredField =
    credFields.length > 0 ||
    Object.keys(node.data.credentials).length > 0 ||
    (ext?.forceCredSection ?? false);

  if (!hasCredField) return;

  // forceCredSection, or a stored credential whose key left the schema.
  if (credFields.length === 0) {
    credFields.push({ key: props["api_key"] !== undefined ? "api_key" : props["password"] !== undefined ? "password" : "api_key" });
  }

  body.appendChild(mkSection("Connection"));
  ext?.credentialsHeader?.(ctx);

  const hint = document.createElement("div");
  hint.className = "config-hint";
  hint.textContent = credFields.length > 1
    ? "Select a saved credential to attach to each field below."
    : "Select a saved credential to attach to this node.";
  body.appendChild(hint);

  for (const { key: credKey, credType, inline } of credFields) {
    let pool = credType ? creds.filter(c => c.cred_type === credType) : creds;

    // AI nodes list only credentials for the selected provider, plus those with none set.
    // Blank or "auto" means the provider is detected later, so nothing is filtered.
    const isAiProviderField = credKey === "api_key" && AI_NODE_IDS.has(node.data.node_type_id);
    const curProvider = isAiProviderField
      ? String(node.data.config["provider"] ?? "")
      : "";
    const filterByProvider = isAiProviderField && curProvider !== "" && curProvider !== "auto";
    if (filterByProvider) {
      pool = pool.filter(c => {
        const p = credentialProviderMap.get(c.id);
        return !p || p === curProvider;
      });
    }

    const label = credFields.length > 1 ? `Use Saved Credential — ${formatLabel(credKey)}` : "Use Saved Credential";

    const credLabel = (c: { id: string; name: string }) => {
      const p = credentialProviderMap.get(c.id);
      return isAiProviderField && p ? `${c.name} — ${formatProviderLabel(p)}` : c.name;
    };
    const attached = node.data.credentials[credKey] ?? "";
    // Labels are unique because the dropdown reports the picked label, not the id.
    const options = [{ value: "", label: NO_CREDENTIAL }];
    const addOption = (value: string, base: string) => {
      let text = base;
      for (let n = 2; options.some(o => o.label === text); n++) text = `${base} (${n})`;
      options.push({ value, label: text });
    };
    for (const c of pool) addOption(c.id, credLabel(c));

    // An attached credential the filters leave out stays listed: the node still carries it.
    let mismatch: HTMLElement | undefined;
    if (attached && !pool.some(c => c.id === attached)) {
      const c = creds.find(x => x.id === attached);
      addOption(attached, c ? credLabel(c) : "Missing credential");
      const why = !c
        ? "The attached credential is not in your saved credentials."
        : credType && c.cred_type !== credType
          ? `"${c.name}" is a "${c.cred_type}" credential, but this field takes "${credType}".`
          : `"${c.name}" is saved for ${formatProviderLabel(credentialProviderMap.get(c.id) ?? "")}, not ${formatProviderLabel(curProvider)}.`;
      mismatch = mkProblem();
      mismatch.textContent = `${why} It is still attached. Pick another or ${NO_CREDENTIAL}.`;
      mismatch.hidden = false;
    }

    body.appendChild(mkField(label, () => mkCustomSelect(
      options.map(o => o.label),
      options.find(o => o.value === attached)?.label ?? NO_CREDENTIAL,
      (selLabel) => {
        const picked = options.find(o => o.label === selLabel)?.value;
        if (picked) {
          node.data.credentials[credKey] = picked;
          void autoFillFromCredentialMetadata(picked);
        } else {
          delete node.data.credentials[credKey];
        }
        if (mismatch) mismatch.hidden = picked !== attached;
        onChange();
      },
    )));
    if (mismatch) body.appendChild(mismatch);

    if (!pool.length) {
      const warn = document.createElement("div");
      warn.className = "config-hint config-hint-warn";
      warn.textContent = !creds.length
        ? "No credentials saved. Click Credentials in the toolbar."
        : filterByProvider
          ? `No saved credentials for provider ${formatProviderLabel(curProvider)}. Add one in Credentials in the toolbar.`
          : `No saved credentials of type "${credType}". Add one in Credentials in the toolbar.`;
      body.appendChild(warn);
    }

    // The engine replaces config.api_key only when a credential is attached.
    if (credKey === "api_key" && AI_NODE_IDS.has(node.data.node_type_id)) {
      const details = document.createElement("details");
      details.className = "cred-advanced";
      const summary = document.createElement("summary");
      summary.className = "cred-advanced-summary";
      summary.textContent = "Or enter a key directly";
      details.appendChild(summary);
      details.appendChild(mkField("API Key (one-off)", () => {
        const inp = mk<HTMLInputElement>("input");
        inp.type = "password"; inp.autocomplete = "off";
        inp.value = String(node.data.config["api_key"] ?? "");
        inp.placeholder = "sk-…";
        inp.addEventListener("input", () => {
          node.data.config["api_key"] = inp.value;
          onChange();
        });
        return inp;
      }, "Saved in this workflow's file, unencrypted. Ignored if a saved credential is selected above."));
      body.appendChild(details);
    }

    if (inline && credKey !== "api_key") {
      const config = node.data.config as Record<string, unknown>;
      const details = document.createElement("details");
      details.className = "cred-advanced";
      details.open = String(config[credKey] ?? "") !== "";
      const summary = document.createElement("summary");
      summary.className = "cred-advanced-summary";
      summary.textContent = "Or enter a value directly";
      details.appendChild(summary);
      details.appendChild(mkField(`${formatLabel(credKey)} (direct)`, () => {
        const inp = mk<HTMLInputElement>("input");
        inp.type = "password"; inp.autocomplete = "off"; inp.spellcheck = false;
        inp.value = String(config[credKey] ?? "");
        inp.addEventListener("input", () => {
          config[credKey] = inp.value;
          onChange();
        });
        return inp;
      }, "Saved in this workflow's file, unencrypted. Ignored if a saved credential is selected above."));
      body.appendChild(details);
    }
  }
}
