import {
  listCredentials,
  listCredentialUsage,
  getCredentialMetadata,
  saveCredential,
  deleteCredential,
  exportEncryptionKey,
  listCredentialModels,
} from "../ipc/credentials";
import { listProviderModels, describeModelFetchError, type OllamaTarget } from "../ipc/providers";
import { mountOllamaModelControl, type OllamaControl } from "../ollama-model-control";
import { mkCustomSelect } from "../node-configs/popover-utils";
import { showConfirm } from "../confirm";
import { escapeHtml as escHtml, copyWithButtonFeedback } from "../utils";

interface Credential { id: string; name: string; cred_type: string; }

interface CredType { value: string; label: string; hint: string; placeholder: string; }

const CRED_TYPES: CredType[] = [
  { value: "api_key", label: "API Key",        hint: "A plain API key passed as a header or query param", placeholder: "sk-… or your API key"       },
  { value: "bearer",  label: "Bearer Token",   hint: "Will be sent as Authorization: Bearer <value>",     placeholder: "eyJ… or your token"          },
  { value: "basic",   label: "Basic Auth",     hint: "Enter as username:password",                        placeholder: "username:password"           },
  { value: "oauth",   label: "OAuth Token",    hint: "An OAuth access or refresh token",                  placeholder: "ya29.… or your OAuth token"  },
  { value: "other",   label: "Other / Custom", hint: "Any custom secret value",                           placeholder: "Your secret value"           },
];

const SECRET_DISPLAY_MS = 60_000;
const UNCHANGED_PLACEHOLDER = "••• (unchanged)";

// Prefill snapshot for re-opening a saved credential. The secret itself is
// never loaded: a blank Secret Value on save keeps the stored one.
interface EditingCredential {
  id: string;
  name: string;
  cred_type: string;
  provider: string;
  model: string;
  base_url: string;
}

export class CredentialPanel {
  private el: HTMLElement;
  private creds: Credential[] = [];
  private usage: Record<string, string[]> = {};
  /** False when the last usage read failed, so "Not used by any workflow" is not claimed. */
  private usageKnown = true;
  /** Set while the last credential list read failed; the list is then not drawn as empty. */
  private listError: string | null = null;
  private editing: EditingCredential | null = null;
  // Guards the async gap in startEdit/delete (before any confirm dialog is
  // up) — without it, clicking Edit on a second item while the first is
  // still loading can let whichever IPC call resolves last silently
  // clobber the edit session the user is actually looking at.
  private busy = false;
  private keyBannerTimer: ReturnType<typeof setTimeout> | null = null;
  private clipboardTimer: ReturnType<typeof setTimeout> | null = null;
  private ollamaCtl: OllamaControl | null = null;

  constructor() {
    this.el = document.getElementById("cred-panel")!;
    if (!this.el) {
      this.el = document.createElement("div");
      this.el.id = "cred-panel";
      this.el.className = "cred-panel hidden";
      document.body.appendChild(this.el);
    }
  }

  async show(): Promise<void> {
    this.editing = null;
    this.el.classList.remove("hidden");
    await this.refresh();
  }

  hide(): void {
    this.clearKeyBanner();
    this.disposeOllama();
    this.el.classList.add("hidden");
  }

  private disposeOllama(): void {
    this.ollamaCtl?.dispose();
    this.ollamaCtl = null;
  }

  private async refresh(): Promise<void> {
    const [creds, usage] = await Promise.allSettled([listCredentials(), listCredentialUsage()]);
    if (creds.status === "fulfilled") {
      this.creds = creds.value;
      this.listError = null;
    } else {
      this.listError = String(creds.reason);
    }
    this.usageKnown = usage.status === "fulfilled";
    this.usage = usage.status === "fulfilled" ? usage.value : {};
    this.render();
  }

  private async backupEncryptionKey(): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    const btn = this.el.querySelector<HTMLButtonElement>("#cred-key-backup")!;
    btn.disabled = true;
    const originalLabel = btn.textContent;
    btn.textContent = "Loading…";
    try {
      const key = await exportEncryptionKey();
      this.renderKeyBanner(key);
    } catch (e) {
      if (String(e) !== "CANCELLED") {
        await showConfirm(`Could not read the encryption key: ${e}`);
      }
    } finally {
      btn.disabled = false;
      btn.textContent = originalLabel;
      this.busy = false;
    }
  }

  private clearKeyBanner(): void {
    if (this.keyBannerTimer) clearTimeout(this.keyBannerTimer);
    this.keyBannerTimer = null;
    const slot = this.el.querySelector("#cred-key-banner-slot");
    if (slot) slot.innerHTML = "";
  }

  private scheduleClipboardClear(key: string): void {
    if (this.clipboardTimer) clearTimeout(this.clipboardTimer);
    this.clipboardTimer = setTimeout(() => {
      this.clipboardTimer = null;
      void clearClipboardIfHolding(key);
    }, SECRET_DISPLAY_MS);
  }

  private renderKeyBanner(key: string): void {
    const slot = this.el.querySelector("#cred-key-banner-slot");
    if (!slot) return;
    slot.innerHTML = `
      <div class="esp-run-secret-banner">
        <div class="esp-run-secret-title">⚠ Your encryption key — save it now</div>
        <div class="esp-run-secret-desc">
          If the OS keychain entry holding this is ever lost, this is the <strong>only</strong> way
          to recover every credential saved above. To restore: stop the app, place this exact value
          in the key file the app expects (see <code>docs/credentials.md</code>), then restart —
          it's picked up automatically. This panel hides the key after 60 seconds.
        </div>
        <div class="esp-run-secret-row">
          <code class="esp-run-secret-value"></code>
          <button class="esp-run-secret-copy" type="button">Copy</button>
        </div>
      </div>`;
    slot.querySelector(".esp-run-secret-value")!.textContent = key;

    const copyBtn = slot.querySelector<HTMLButtonElement>(".esp-run-secret-copy")!;
    copyBtn.addEventListener("click", () => {
      void copyWithButtonFeedback(copyBtn, key);
      this.scheduleClipboardClear(key);
    });

    if (this.keyBannerTimer) clearTimeout(this.keyBannerTimer);
    this.keyBannerTimer = setTimeout(() => this.clearKeyBanner(), SECRET_DISPLAY_MS);
  }

  private render(): void {
    this.disposeOllama();
    const isEmpty = this.creds.length === 0;
    this.el.innerHTML = `
      <div class="cred-panel-backdrop"></div>
      <div class="cred-panel-box">
        <div class="cred-panel-header">
          <div>
            <div class="cred-panel-title">Credentials</div>
            <div class="cred-panel-subtitle">API keys and service credentials — stored encrypted on your device. Never sent anywhere.</div>
          </div>
          <button class="cred-panel-close" id="cred-close" aria-label="Close">
            <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
              <line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/>
            </svg>
          </button>
        </div>

        <div class="cred-panel-body" id="cred-panel-body">
          <div class="cred-key-backup-row">
            <button class="cred-key-backup-btn" id="cred-key-backup" type="button">Backup Encryption Key</button>
            <span class="cred-key-backup-hint">Recover access if the OS keychain entry is ever lost — read this before you need it.</span>
          </div>
          <div id="cred-key-banner-slot"></div>
          ${this.listError !== null ? `
          <div class="cred-empty-state" role="alert">
            <div class="cred-empty-state-title">Could not load credentials</div>
            <div class="cred-empty-state-desc"></div>
            <button type="button" class="code-load-btn" id="cred-retry">Try again</button>
          </div>` : isEmpty ? `
          <div class="cred-empty-state">
            <svg width="32" height="32" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" opacity="0.4"><path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>
            <div class="cred-empty-state-title">No credentials yet</div>
            <div class="cred-empty-state-desc">Add your first API key or service credential below. Credentials are used by nodes like HTTP Request, AI Prompt, and Send Email.</div>
          </div>` : `
          <div class="cred-list" id="cred-list">
            ${this.renderList()}
          </div>`}

          <div class="cred-add-section${this.editing ? " is-editing" : ""}">
            <div class="cred-add-header">
              <div class="cred-add-title">${this.formTitle()}</div>
            </div>
            <div class="cred-form" id="cred-form">
              ${this.renderForm()}
            </div>
          </div>
        </div>

        <div class="cred-panel-footer">
          <div class="cred-save-error hidden" id="cred-save-error"></div>
          <div class="cred-footer-actions">
            ${this.editing ? `<button type="button" class="cred-cancel-btn" id="cred-cancel">Cancel</button>` : ""}
            <button class="btn-primary cred-save-btn" id="cred-save">${this.editing ? "Save Changes" : "Save Credential"}</button>
          </div>
        </div>
      </div>`;

    this.el.querySelector("#cred-close")!.addEventListener("click", () => this.hide());
    this.el.querySelector(".cred-panel-backdrop")!.addEventListener("click", () => this.hide());
    this.el.querySelector("#cred-key-backup")!.addEventListener("click", () => this.backupEncryptionKey());
    const retryBtn = this.el.querySelector<HTMLButtonElement>("#cred-retry");
    if (retryBtn) {
      this.el.querySelector(".cred-empty-state-desc")!.textContent = this.listError;
      retryBtn.addEventListener("click", () => void this.refresh());
    }
    this.bindForm();
    this.bindList();
  }

  private formTitle(): string {
    if (this.editing) return `Editing — ${escHtml(this.editing.name)}`;
    return this.creds.length === 0 ? "Add your first credential" : "Add a credential";
  }

  private renderList(): string {
    if (!this.creds.length) {
      return `<div class="cred-empty">
        No credentials saved yet. Add your first API key below.
      </div>`;
    }
    return this.creds.map(c => {
      const names = this.usage[c.id] ?? [];
      const usageLabel = !this.usageKnown
        ? "Usage unknown"
        : names.length
          ? `Used by ${names.length} workflow${names.length === 1 ? "" : "s"}`
          : "Not used by any workflow";
      const usageTitle = names.length ? names.join(", ") : usageLabel;
      return `
      <div class="cred-item${this.editing?.id === c.id ? " editing" : ""}" data-id="${escHtml(c.id)}">
        <div class="cred-item-icon"><svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="7.5" cy="15.5" r="3.5"/><path d="M21 2l-9.6 9.6"/><path d="M15.5 7.5l3 3L22 7l-3-3"/></svg></div>
        <div class="cred-item-info">
          <div class="cred-item-name" title="${escHtml(c.name)}">${escHtml(c.name)}</div>
          <div class="cred-item-id" title="${escHtml(c.id)}">${escHtml(c.id)}</div>
          <div class="cred-item-usage${names.length || !this.usageKnown ? "" : " unused"}" title="${escHtml(usageTitle)}" data-tooltip="${escHtml(usageTitle)}">${escHtml(usageLabel)}</div>
        </div>
        <span class="cred-item-type">${escHtml(credTypeLabel(c.cred_type))}</span>
        <div class="cred-item-actions">
          <button class="cred-item-edit" data-id="${escHtml(c.id)}" title="View / edit this credential">Edit</button>
          <button class="cred-item-del" data-id="${escHtml(c.id)}" title="Delete this credential">Delete</button>
        </div>
      </div>`;
    }).join("");
  }

  private renderForm(): string {
    const e = this.editing;
    const activeType = CRED_TYPES.find(t => t.value === e?.cred_type) ?? CRED_TYPES[0];
    return `
      <div class="field-group">
        <label class="field-label">Type</label>
        <div id="cred-type-wrap"></div>
        <div class="field-hint" id="cred-type-hint">${escHtml(activeType.hint)}</div>
      </div>
      <div class="field-group">
        <label class="field-label">Name</label>
        <input id="cred-name" type="text" placeholder="e.g. OpenAI Production Key" autocomplete="off" value="${escHtml(e?.name ?? "")}" />
        <div class="field-hint">A label to identify this credential in the UI</div>
      </div>
      <div class="field-group">
        <label class="field-label">ID / Key</label>
        <input id="cred-id" type="text" placeholder="e.g. openai_prod (no spaces)" autocomplete="off" value="${escHtml(e?.id ?? "")}" ${e ? "readonly" : ""} />
        <div class="field-hint">${e ? "ID can't be changed after creation — delete and re-add to use a different one" : "Short identifier used in nodes — auto-filled from name"}</div>
      </div>
      <div class="field-group">
        <label class="field-label">Secret Value</label>
        <div class="cred-secret-wrap">
          <input id="cred-value" type="password" placeholder="${escHtml(e ? UNCHANGED_PLACEHOLDER : activeType.placeholder)}" autocomplete="new-password" value="" />
          <button type="button" class="cred-show-btn" id="cred-show" title="Show / hide" data-tooltip="Show / hide" aria-label="Show or hide secret value">
            <svg id="cred-eye-icon" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
              <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/>
            </svg>
          </button>
        </div>
        <div class="field-hint">${e ? "Leave blank to keep the saved secret. Saved secrets are never shown." : "Stored encrypted on your device. Never sent to Aerini servers."}</div>
      </div>
      <details class="cred-advanced"${e && (e.provider || e.model || e.base_url) ? " open" : ""}>
        <summary class="cred-advanced-summary">Advanced (optional) — provider, model, base URL</summary>
        <div class="field-group">
          <label class="field-label">Provider</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-provider" type="text" placeholder="e.g. openai, anthropic, gemini" autocomplete="off" value="${escHtml(e?.provider ?? "")}" />
            <div id="cred-provider-picker-slot"></div>
          </div>
          <div class="field-hint">Pick a known provider, or type any other value (a proxy or self-hosted alias) — the field always stays editable.</div>
        </div>
        <div class="field-group">
          <label class="field-label">Model</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-model" type="text" placeholder="e.g. gpt-5.6, claude-sonnet-5-5" autocomplete="off" value="${escHtml(e?.model ?? "")}" />
            <button type="button" class="code-load-btn" id="cred-fetch-models">Fetch Models</button>
            <div id="cred-ollama-slot"></div>
            <div id="cred-model-list-slot"></div>
          </div>
        </div>
        <div class="field-group">
          <label class="field-label">Base URL</label>
          <div class="field-multiline-wrap">
            <input id="cred-meta-base-url" type="text" placeholder="Leave blank for provider default" autocomplete="off" value="${escHtml(e?.base_url ?? "")}" />
            <div id="cred-base-url-help-slot"></div>
          </div>
        </div>
        <div class="field-hint">Not secret — used to auto-fill matching fields on AI nodes when this credential is selected.</div>
      </details>`;
  }

  private bindForm(): void {
    const saveBtn  = this.el.querySelector("#cred-save")     as HTMLButtonElement;
    const cancelBtn = this.el.querySelector("#cred-cancel")  as HTMLButtonElement | null;
    const errDiv   = this.el.querySelector("#cred-save-error") as HTMLElement;
    const nameInp  = this.el.querySelector("#cred-name")     as HTMLInputElement;
    const idInp    = this.el.querySelector("#cred-id")       as HTMLInputElement;
    const valInp   = this.el.querySelector("#cred-value")    as HTMLInputElement;
    const hintEl   = this.el.querySelector("#cred-type-hint") as HTMLElement;
    const typeWrap = this.el.querySelector("#cred-type-wrap") as HTMLElement;
    const showBtn  = this.el.querySelector("#cred-show")     as HTMLButtonElement;
    const eyeIcon  = this.el.querySelector("#cred-eye-icon") as SVGElement;
    const providerInp = this.el.querySelector("#cred-meta-provider") as HTMLInputElement;
    const modelInp    = this.el.querySelector("#cred-meta-model")    as HTMLInputElement;
    const baseUrlInp  = this.el.querySelector("#cred-meta-base-url") as HTMLInputElement;
    const fetchModelsBtn = this.el.querySelector("#cred-fetch-models")   as HTMLButtonElement;
    const modelListSlot  = this.el.querySelector("#cred-model-list-slot") as HTMLElement;
    const ollamaSlot     = this.el.querySelector("#cred-ollama-slot") as HTMLElement;
    let ollamaTargetKey = "";
    const syncOllama = (): void => {
      const key = JSON.stringify(ollamaTarget());
      if (key === ollamaTargetKey) return;
      ollamaTargetKey = key;
      this.ollamaCtl?.refresh();
    };
    const providerPickerSlot = this.el.querySelector("#cred-provider-picker-slot") as HTMLElement;

    // Build custom select — avoids WebKitGTK Linux native <select> rendering bug
    let selectedCredType = this.editing?.cred_type ?? CRED_TYPES[0].value;
    typeWrap.appendChild(buildCredTypeSelect(CRED_TYPES, (t) => {
      hintEl.textContent = t.hint;
      valInp.placeholder = this.editing ? UNCHANGED_PLACEHOLDER : t.placeholder;
      selectedCredType   = t.value;
    }, selectedCredType));

    // Provider stays free text (proxy or self-hosted aliases); the picker only fills the built-in ids.
    const KNOWN_PROVIDERS = ["openai", "anthropic", "gemini", "local"];
    function refreshProviderPicker(): void {
      providerPickerSlot.innerHTML = "";
      providerPickerSlot.appendChild(mkCustomSelect(KNOWN_PROVIDERS, providerInp.value.trim(), (v) => {
        providerInp.value = v;
        refreshProviderPicker();
        refreshBaseUrlHelp();
        syncOllama();
      }));
    }
    refreshProviderPicker();

    // "local" has no default URL, so blank Base URL fails; offer the Ollama default instead.
    const OLLAMA_DEFAULT_BASE_URL = "http://localhost:11434/v1";
    const GENERIC_BASE_URL_PLACEHOLDER = "Leave blank for provider default";
    const baseUrlHelpSlot = this.el.querySelector("#cred-base-url-help-slot") as HTMLElement;
    function refreshBaseUrlHelp(): void {
      const isLocal = providerInp.value.trim() === "local";
      baseUrlInp.placeholder = isLocal ? `e.g. ${OLLAMA_DEFAULT_BASE_URL} (Ollama)` : GENERIC_BASE_URL_PLACEHOLDER;
      baseUrlHelpSlot.innerHTML = "";
      if (!isLocal) return;
      const fillBtn = document.createElement("button");
      fillBtn.type = "button";
      fillBtn.className = "code-load-btn";
      fillBtn.textContent = "Use Ollama defaults";
      fillBtn.addEventListener("click", () => { baseUrlInp.value = OLLAMA_DEFAULT_BASE_URL; syncOllama(); });
      baseUrlHelpSlot.appendChild(fillBtn);
    }
    refreshBaseUrlHelp();
    // The probe carries the typed or saved secret to the Base URL, so while the
    // URL could still be half-typed it only runs for this computer; any other
    // server is probed once the user leaves the field.
    const syncWhileTyping = (): void => {
      if (!baseUrlInp.value.trim() || isLoopbackBaseUrl(baseUrlInp.value)) syncOllama();
    };
    providerInp.addEventListener("input", () => { refreshProviderPicker(); refreshBaseUrlHelp(); syncWhileTyping(); });
    baseUrlInp.addEventListener("input", syncWhileTyping);
    valInp.addEventListener("input", syncWhileTyping);
    for (const inp of [providerInp, baseUrlInp, valInp]) inp.addEventListener("change", syncOllama);

    // Auto-slug ID from name — skipped entirely while editing, since the ID
    // field is read-only and re-deriving it would fight the locked value.
    let idEdited = !!this.editing;
    idInp.addEventListener("input", () => { idEdited = true; });
    nameInp.addEventListener("input", () => {
      if (!idEdited) {
        idInp.value = nameInp.value.trim()
          .toLowerCase()
          .replace(/[^a-z0-9]+/g, "_")
          .replace(/^_+|_+$/g, "")
          .slice(0, 40);
      }
    });

    // Show/hide secret
    showBtn.addEventListener("click", () => {
      const shown = valInp.type === "text";
      valInp.type = shown ? "password" : "text";
      eyeIcon.innerHTML = shown
        ? `<path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z"/><circle cx="12" cy="12" r="3"/>`
        : `<path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94"/>` +
          `<path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19"/>` +
          `<line x1="1" y1="1" x2="23" y2="23"/>`;
    });

    // A blank Secret Value while editing makes the backend use the saved secret.
    const FETCH_MODELS_LABEL = "Fetch Models";
    let fetchSeq = 0;
    const runFetch = async (afterChange = false): Promise<void> => {
      const seq = ++fetchSeq;
      fetchModelsBtn.disabled = true;
      fetchModelsBtn.textContent = "Fetching…";
      try {
        const provider = providerInp.value.trim() || "auto";
        const baseUrl  = baseUrlInp.value.trim();
        const editingId = this.editing?.id;
        const models   = editingId && !valInp.value
          ? await listCredentialModels(editingId, provider, baseUrl)
          : await listProviderModels(provider, baseUrl, valInp.value);
        if (seq !== fetchSeq) return;
        if (!models.length && afterChange) {
          modelListSlot.innerHTML = "";
          const none = document.createElement("div");
          none.className = "config-hint";
          none.textContent = "No models are installed on this server.";
          modelListSlot.appendChild(none);
          fetchModelsBtn.textContent = FETCH_MODELS_LABEL;
          return;
        }
        if (!models.length) throw new Error("no models returned");

        modelListSlot.innerHTML = "";
        const hint = document.createElement("div");
        hint.className = "config-hint";
        hint.textContent = `${models.length} model${models.length === 1 ? "" : "s"} found — select one, or keep typing above.`;
        modelListSlot.appendChild(hint);

        // Live read, not a value captured when this handler was bound —
        // the user may have kept typing into Model since the panel opened.
        modelListSlot.appendChild(mkCustomSelect(models, modelInp.value, (v) => {
          modelInp.value = v;
        }));

        fetchModelsBtn.textContent = FETCH_MODELS_LABEL;
      } catch (err) {
        if (seq !== fetchSeq) return;
        fetchModelsBtn.textContent = "Couldn't fetch — try again";
        modelListSlot.innerHTML = "";
        const errHint = document.createElement("div");
        errHint.className = "config-hint config-hint-warn";
        errHint.textContent = describeModelFetchError(err);
        modelListSlot.appendChild(errHint);
        setTimeout(() => { fetchModelsBtn.textContent = FETCH_MODELS_LABEL; }, 2500);
      } finally {
        if (seq === fetchSeq) fetchModelsBtn.disabled = false;
      }
    };
    fetchModelsBtn.addEventListener("click", () => { void runFetch(); });

    const ollamaTarget = (): OllamaTarget | null => {
      const provider = providerInp.value.trim() || "auto";
      const base_url = baseUrlInp.value.trim();
      if ((provider !== "local" && provider !== "auto") || !base_url) return null;
      if (valInp.value) return { provider, base_url, api_key: valInp.value };
      const credential_id = this.editing?.id;
      return credential_id ? { provider, base_url, credential_id } : { provider, base_url };
    };
    ollamaTargetKey = JSON.stringify(ollamaTarget());
    this.ollamaCtl = mountOllamaModelControl({
      getTarget: ollamaTarget,
      getModel: () => modelInp.value,
      onModelsChanged: () => { void runFetch(true); },
    });
    ollamaSlot.appendChild(this.ollamaCtl.el);

    cancelBtn?.addEventListener("click", () => this.cancelEdit());

    saveBtn.addEventListener("click", async () => {
      const name  = nameInp.value.trim();
      const id    = idInp.value.trim().replace(/\s+/g, "_");
      const value = valInp.value;

      errDiv.classList.add("hidden");
      if (!name)  { this.showFormError("Name is required"); return; }
      if (!id)    { this.showFormError("ID is required"); return; }
      const editing = this.editing !== null;
      if (!value && !editing && providerInp.value.trim() !== "local") { this.showFormError("Secret value is required"); return; }
      if (!/^[a-zA-Z0-9_-]+$/.test(id)) {
        this.showFormError("ID can only contain letters, numbers, underscores, and hyphens");
        return;
      }

      saveBtn.disabled = true;
      saveBtn.textContent = "Saving…";
      try {
        const provider = providerInp.value.trim();
        const model    = modelInp.value.trim();
        const baseUrl  = baseUrlInp.value.trim();
        await saveCredential({
          id, name, value, cred_type: selectedCredType,
          provider: provider || undefined,
          model:    model    || undefined,
          base_url: baseUrl  || undefined,
        }, editing);
        this.editing = null;
        await this.refresh();
      } catch (e) {
        this.showFormError(`Save failed: ${e}`);
        saveBtn.disabled = false;
        saveBtn.textContent = this.editing ? "Save Changes" : "Save Credential";
      }
    });
  }

  private showFormError(msg: string): void {
    const errDiv = this.el.querySelector("#cred-save-error") as HTMLElement;
    errDiv.textContent = msg;
    errDiv.classList.remove("hidden");
  }

  private bindList(): void {
    this.el.querySelectorAll<HTMLButtonElement>(".cred-item-edit").forEach(btn => {
      btn.addEventListener("click", () => this.startEdit(btn.dataset.id!, btn));
    });
    this.el.querySelectorAll<HTMLButtonElement>(".cred-item-del").forEach(btn => {
      btn.addEventListener("click", async () => {
        if (this.busy) return;
        this.busy = true;
        try {
          const id = btn.dataset.id!;
          const cred = this.creds.find(c => c.id === id);
          const ok = await showConfirm(`Delete credential "${cred?.name ?? id}"? Nodes using it will stop working.`, true, "Delete");
          if (!ok) return;
          btn.disabled = true; btn.textContent = "Deleting…";
          try {
            await deleteCredential(id);
            if (this.editing?.id === id) this.editing = null;
            await this.refresh();
          } catch (e) {
            btn.disabled = false; btn.textContent = "Delete";
            await showConfirm(`Delete failed: ${e}`);
          }
        } finally {
          this.busy = false;
        }
      });
    });
  }

  // Loads a saved credential's non-secret fields into the form for editing.
  // The secret stays in the backend: leaving Secret Value blank keeps it. The
  // ID input stays locked: an edited ID would create a second, orphaned
  // credential instead of updating this one.
  private async startEdit(id: string, btn: HTMLButtonElement): Promise<void> {
    if (this.busy) return;
    const cred = this.creds.find(c => c.id === id);
    if (!cred) return;

    this.busy = true;
    btn.disabled = true;
    const originalLabel = btn.textContent;
    btn.textContent = "Loading…";
    try {
      let meta: Awaited<ReturnType<typeof getCredentialMetadata>>;
      try {
        meta = await getCredentialMetadata(id);
      } catch (e) {
        // Saving without them would erase the stored provider, model and Base URL.
        await showConfirm(`Could not read this credential's saved provider, model and Base URL, so it can't be edited right now: ${e}`);
        return;
      }
      this.editing = {
        id: cred.id, name: cred.name, cred_type: cred.cred_type,
        provider: meta?.provider ?? "", model: meta?.model ?? "", base_url: meta?.base_url ?? "",
      };
      this.render();
    } finally {
      btn.disabled = false;
      btn.textContent = originalLabel;
      this.busy = false;
    }
  }

  private cancelEdit(): void {
    this.editing = null;
    this.render();
  }
}

/** True for a URL whose host is this computer (localhost, 127.x.x.x, ::1). */
export function isLoopbackBaseUrl(raw: string): boolean {
  try {
    const host = new URL(raw.trim()).hostname;
    return host === "localhost" || host === "[::1]" || /^127(\.\d{1,3}){3}$/.test(host);
  } catch {
    return false;
  }
}

// Clears the clipboard only if it still holds `secret`; when the clipboard
// cannot be read, clears it anyway rather than leave the secret there.
async function clearClipboardIfHolding(secret: string): Promise<void> {
  try {
    let holdsSecret = true;
    try {
      holdsSecret = (await navigator.clipboard.readText()) === secret;
    } catch {
      holdsSecret = true;
    }
    if (holdsSecret) await navigator.clipboard.writeText("");
  } catch {
    return;
  }
}

function credTypeLabel(value: string): string {
  const labels: Record<string, string> = {
    api_key: "API Key",
    bearer:  "Bearer",
    basic:   "Basic Auth",
    oauth:   "OAuth",
    other:   "Custom",
  };
  return labels[value] ?? value;
}

// Cleanup for the currently-attached outside-click listener, if any.
// render() is called fresh on every panel open, save, and delete, and
// each call re-invokes this function — calling the stored cleanup before
// registering a new listener keeps at most one attached at a time, no
// matter how many times the panel re-renders.
let activeCredTypeSelectCleanup: (() => void) | null = null;

export function buildCredTypeSelect(types: CredType[], onChange: (t: CredType) => void, initialValue?: string): HTMLElement {
  activeCredTypeSelectCleanup?.();
  activeCredTypeSelectCleanup = null;

  let current = types.find(t => t.value === initialValue) ?? types[0];

  const wrap    = document.createElement("div");
  wrap.className = "csel-wrap";

  const trigger = document.createElement("button");
  trigger.type  = "button";
  trigger.className = "csel-trigger";

  const label = document.createElement("span");
  label.className = "csel-label";
  label.textContent = current.label;
  label.title = current.label;

  const arrow = document.createElement("span");
  arrow.className = "csel-arrow";
  arrow.innerHTML = `<svg width="10" height="10" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><polyline points="6 9 12 15 18 9"/></svg>`;

  trigger.appendChild(label);
  trigger.appendChild(arrow);
  wrap.appendChild(trigger);

  const dropdown = document.createElement("div");
  dropdown.className = "csel-dropdown hidden";

  types.forEach(t => {
    const item = document.createElement("button");
    item.type  = "button";
    item.className = "csel-option" + (t.value === current.value ? " selected" : "");
    item.textContent = t.label;
    item.addEventListener("mousedown", (e) => {
      e.preventDefault();
      current = t;
      label.textContent = t.label;
      label.title = t.label;
      dropdown.querySelectorAll(".csel-option").forEach(el => el.classList.remove("selected"));
      item.classList.add("selected");
      dropdown.classList.add("hidden");
      trigger.setAttribute("aria-expanded", "false");
      onChange(t);
    });
    dropdown.appendChild(item);
  });

  wrap.appendChild(dropdown);

  trigger.addEventListener("click", () => {
    const open = !dropdown.classList.contains("hidden");
    dropdown.classList.toggle("hidden", open);
    trigger.setAttribute("aria-expanded", String(!open));
  });

  // Close on outside click
  const onOutsideClick = (e: MouseEvent) => {
    if (!wrap.contains(e.target as Node)) {
      dropdown.classList.add("hidden");
      trigger.setAttribute("aria-expanded", "false");
    }
  };
  document.addEventListener("mousedown", onOutsideClick);
  activeCredTypeSelectCleanup = () => document.removeEventListener("mousedown", onOutsideClick);

  return wrap;
}
