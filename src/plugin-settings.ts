import {
  getSetting, choosePluginDir, pickPluginFileDialog,
  listInstalledPlugins, installPluginFromPath, removePlugin, reloadPlugins,
  installPluginPackFromPath, removePluginPack,
} from "./ipc/workflow";
import type { PluginInfo, PluginLoadReport } from "./ipc/workflow";
import { escapeHtml } from "./utils";
import { showConfirm } from "./confirm";

type ToastFn = (msg: string, type: "success" | "error" | "info") => void;

let _pluginDir: string | null = null;
let _plugins: PluginInfo[] = [];
let _loaded = false;
let _loadError: string | null = null;
let _toast: ToastFn = () => {};
/** Pushes fresh node descriptors into every panel that caches them; runs after each successful registry reload. */
let _onNodesReloaded: (() => void | Promise<void>) | null = null;

/** "Unsigned" is expected and common, so it is neutral; every other non-verified status names a real problem. */
export function signatureStatusClass(status: string): "positive" | "neutral" | "warning" {
  if (status === "Verified — trusted publisher") return "positive";
  if (status.startsWith("Unsigned")) return "neutral";
  return "warning";
}

function showRestartBanner(): void {
  const banner = document.getElementById("plugin-restart-banner");
  if (banner) banner.hidden = false;
}

function renderDirPath(): void {
  const el = document.getElementById("plugin-dir-path");
  if (!el) return;
  el.textContent = _pluginDir || (_loadError ? "Unavailable" : "Not set");

  const installBtn = document.getElementById("btn-install-plugin") as HTMLButtonElement | null;
  if (installBtn) installBtn.disabled = !_pluginDir;

  const reloadBtn = document.getElementById("btn-reload-plugins") as HTMLButtonElement | null;
  if (reloadBtn) reloadBtn.disabled = !_pluginDir;
}

function renderPluginItem(p: PluginInfo): string {
  return `
    <div class="plugin-list-item" data-filename="${escapeHtml(p.filename)}">
      <div class="plugin-list-item-info">
        <div class="plugin-list-item-name" title="${escapeHtml(p.display_name)}">${escapeHtml(p.display_name)}</div>
        ${p.load_error
          ? `<div class="plugin-list-item-error">${escapeHtml(p.load_error)}</div>`
          : `<div class="plugin-list-item-meta">${escapeHtml(p.type_id)} · ${escapeHtml(p.filename)}</div>`}
        ${p.registry_warning ? `<div class="plugin-list-item-warning">${escapeHtml(p.registry_warning)}</div>` : ""}
        ${p.signature_status
          ? `<div class="plugin-list-item-signature plugin-list-item-signature--${signatureStatusClass(p.signature_status)}">${escapeHtml(p.signature_status)}</div>`
          : ""}
      </div>
      <button type="button" class="plugin-item-remove" data-filename="${escapeHtml(p.filename)}"
        data-tooltip="Remove plugin &quot;${escapeHtml(p.display_name)}&quot;"
        aria-label="Remove plugin ${escapeHtml(p.display_name)}">
        <svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>
      </button>
    </div>
  `;
}

/** Lists `_plugins`, grouping every member of a pack under one header at the pack's first position. */
function renderPluginList(): void {
  const el = document.getElementById("plugin-list");
  if (!el) return;

  if (_loadError) {
    el.innerHTML = `<div class="plugin-list-empty">${escapeHtml(_loadError)}</div>`;
    return;
  }
  if (!_pluginDir) {
    el.innerHTML = `<div class="plugin-list-empty">No plugin directory set.</div>`;
    return;
  }
  if (_plugins.length === 0) {
    el.innerHTML = `<div class="plugin-list-empty">No plugins installed.</div>`;
    return;
  }

  const renderedPacks = new Set<string>();
  el.innerHTML = _plugins.map(p => {
    if (!p.pack_id) return renderPluginItem(p);
    if (renderedPacks.has(p.pack_id)) return "";
    renderedPacks.add(p.pack_id);
    const members = _plugins.filter(m => m.pack_id === p.pack_id);
    const packName = escapeHtml(p.pack_display_name ?? p.pack_id);
    return `
      <div class="plugin-pack-group" data-pack-id="${escapeHtml(p.pack_id)}">
        <div class="plugin-pack-header">
          <span class="plugin-pack-name">${packName}</span>
          <button type="button" class="btn-sm btn-plugin-pack-remove" data-pack-id="${escapeHtml(p.pack_id)}" aria-label="Remove pack ${packName}">Remove pack</button>
        </div>
        <div class="plugin-pack-members">
          ${members.map(renderPluginItem).join("")}
        </div>
      </div>
    `;
  }).join("");

  el.querySelectorAll<HTMLButtonElement>(".plugin-item-remove").forEach(btn => {
    btn.addEventListener("click", () => {
      const p = _plugins.find(pl => pl.filename === btn.dataset.filename);
      onRemovePlugin(btn.dataset.filename!, p?.display_name ?? btn.dataset.filename!, _toast);
    });
  });
  el.querySelectorAll<HTMLButtonElement>(".btn-plugin-pack-remove").forEach(btn => {
    btn.addEventListener("click", () => {
      const packId = btn.dataset.packId!;
      const packName = _plugins.find(pl => pl.pack_id === packId)?.pack_display_name ?? packId;
      onRemovePluginPack(packId, packName, _toast);
    });
  });
}

async function refreshPlugins(): Promise<void> {
  if (!_pluginDir) {
    _plugins = [];
    renderPluginList();
    return;
  }
  try {
    _plugins = await listInstalledPlugins(_pluginDir);
    _loadError = null;
  } catch (e) {
    _plugins = [];
    _loadError = `Could not read the plugin folder: ${e}`;
  }
  renderPluginList();
}

type ReloadResult =
  | { ok: true; report: PluginLoadReport }
  | { ok: false; failed: "reload" | "refresh"; error: unknown };

/** Rebuilds the backend registry, then refreshes whatever caches node descriptors. */
async function reloadRegistry(pluginDir: string): Promise<ReloadResult> {
  let report: PluginLoadReport;
  try {
    report = await reloadPlugins(pluginDir);
  } catch (error) {
    return { ok: false, failed: "reload", error };
  }
  try {
    await _onNodesReloaded?.();
  } catch (error) {
    return { ok: false, failed: "refresh", error };
  }
  return { ok: true, report };
}

/** Tells the person what a failed reload means: a failed registry rebuild needs a restart, a failed refresh does not. */
function reportReloadFailure(done: string, failure: Extract<ReloadResult, { ok: false }>, toast: ToastFn): void {
  if (failure.failed === "reload") {
    toast(`${done}, but reload failed (${failure.error}). Restart to apply.`, "info");
    showRestartBanner();
  } else {
    toast(`${done}, but the node list did not refresh (${failure.error}). Use Reload plugins to retry.`, "info");
  }
}

/** Reloads after an install or removal that already succeeded, then reports and re-lists. */
async function reloadAndReport(pluginDir: string, toast: ToastFn, done: string, success: string): Promise<void> {
  const result = await reloadRegistry(pluginDir);
  if (result.ok) toast(success, "success");
  else reportReloadFailure(done, result, toast);
  if (pluginDir === _pluginDir) await refreshPlugins();
}

async function onBrowse(): Promise<void> {
  const btn = document.getElementById("btn-plugin-dir-browse") as HTMLButtonElement | null;
  if (btn) btn.disabled = true;
  try {
    const path = await choosePluginDir().catch((err: unknown) => {
      _toast(`Could not set the plugin folder: ${err}`, "error");
      return null;
    });
    if (!path) return;
    _pluginDir = path;
    renderDirPath();
    const result = await reloadRegistry(path);
    if (result.ok) {
      const count = result.report.loaded.length;
      _toast(
        count > 0
          ? `Plugin folder set. ${count} plugin${count === 1 ? "" : "s"} loaded.`
          : "Plugin folder set. No plugins found in it yet.",
        "success",
      );
    } else {
      reportReloadFailure("Plugin folder set", result, _toast);
    }
    await refreshPlugins();
  } finally {
    if (btn) btn.disabled = false;
  }
}

/** Disables a button and relabels it while `task` runs. */
async function withBusyButton(id: string, busyLabel: string, task: () => Promise<void>): Promise<void> {
  const btn = document.getElementById(id) as HTMLButtonElement | null;
  const originalLabel = btn?.textContent ?? "";
  if (btn) { btn.disabled = true; btn.textContent = busyLabel; }
  try {
    await task();
  } finally {
    if (btn) { btn.disabled = !_pluginDir; btn.textContent = originalLabel; }
  }
}

async function onInstall(toast: ToastFn): Promise<void> {
  if (!_pluginDir) return;
  let srcPath: string | null;
  try {
    srcPath = await pickPluginFileDialog();
  } catch (err) {
    toast(`Could not open the file picker: ${err}`, "error");
    return;
  }
  if (!srcPath) return;
  const pluginDir = _pluginDir;
  await withBusyButton("btn-install-plugin", "Installing…", () =>
    installPluginOrPackWithUpdatePrompt(srcPath, pluginDir, toast));
}

/** Installs a picked or dropped `.wasm` plugin or `.aerinipkg` pack, chosen by extension. */
export async function installPluginOrPackWithUpdatePrompt(
  srcPath: string,
  pluginDir: string,
  toast: ToastFn,
): Promise<void> {
  if (srcPath.toLowerCase().endsWith(".aerinipkg")) {
    await installPackWithUpdatePrompt(srcPath, pluginDir, toast);
  } else {
    await installWithUpdatePrompt(srcPath, pluginDir, toast);
  }
}

interface InstallKind {
  noun: string;
  /** Prefix of the rejection that means the same plugin or pack is already installed. */
  duplicatePrefix: string;
  install: (srcPath: string, pluginDir: string, overwrite: boolean) => Promise<unknown>;
}

const PLUGIN_KIND: InstallKind = {
  noun: "Plugin",
  duplicatePrefix: "plugin_already_installed:",
  install: (src, dir, overwrite) => installPluginFromPath(src, dir, overwrite),
};

const PACK_KIND: InstallKind = {
  noun: "Plugin pack",
  duplicatePrefix: "pack_already_installed:",
  install: (src, dir, overwrite) => installPluginPackFromPath(src, dir, overwrite),
};

/**
 * Installs, then reloads the registry so the plugin is live without a restart. A rejection with the
 * kind's duplicate prefix offers an update and retries with `overwrite` when accepted.
 */
async function installOrUpdate(
  kind: InstallKind,
  srcPath: string,
  pluginDir: string,
  toast: ToastFn,
  overwrite: boolean,
): Promise<void> {
  try {
    await kind.install(srcPath, pluginDir, overwrite);
  } catch (e) {
    const message = String(e);
    if (!overwrite && message.startsWith(kind.duplicatePrefix)) {
      const detail = message.slice(kind.duplicatePrefix.length).trim();
      const ok = await showConfirm(`${detail}. Update it?`, false, "Update");
      if (ok) await installOrUpdate(kind, srcPath, pluginDir, toast, true);
      return;
    }
    toast(`${kind.noun} install failed: ${message}`, "error");
    return;
  }
  await reloadAndReport(
    pluginDir,
    toast,
    `${kind.noun} ${overwrite ? "updated" : "installed"}`,
    `${kind.noun} ${overwrite ? "updated and reloaded" : "installed and activated"}.`,
  );
}

export function installWithUpdatePrompt(srcPath: string, pluginDir: string, toast: ToastFn, overwrite = false): Promise<void> {
  return installOrUpdate(PLUGIN_KIND, srcPath, pluginDir, toast, overwrite);
}

export function installPackWithUpdatePrompt(srcPath: string, pluginDir: string, toast: ToastFn, overwrite = false): Promise<void> {
  return installOrUpdate(PACK_KIND, srcPath, pluginDir, toast, overwrite);
}

async function onRemovePlugin(filename: string, displayName: string, toast: ToastFn): Promise<void> {
  if (!_pluginDir) return;
  const pluginDir = _pluginDir;
  const packId = _plugins.find(p => p.filename === filename)?.pack_id ?? null;
  const message = packId
    ? `Remove "${displayName}"? It's part of a plugin pack — removing it individually leaves that pack's other members installed but the pack record inconsistent. Use "Remove pack" instead to remove the whole thing cleanly. Continue anyway?`
    : `Remove plugin "${displayName}"? You'll need to reinstall the .wasm file to use it again.`;
  if (!await showConfirm(message, true, "Remove")) return;
  try {
    await removePlugin(filename, pluginDir);
  } catch (e) {
    toast(`Failed to remove plugin: ${e}`, "error");
    return;
  }
  await reloadAndReport(pluginDir, toast, "Plugin removed", "Plugin removed.");
}

async function onRemovePluginPack(packId: string, displayName: string, toast: ToastFn): Promise<void> {
  if (!_pluginDir) return;
  const pluginDir = _pluginDir;
  const ok = await showConfirm(
    `Remove plugin pack "${displayName}"? All of its plugins will be removed. You'll need to reinstall the .aerinipkg file to use them again.`,
    true,
    "Remove",
  );
  if (!ok) return;
  try {
    await removePluginPack(packId, pluginDir);
  } catch (e) {
    toast(`Failed to remove plugin pack: ${e}`, "error");
    return;
  }
  await reloadAndReport(pluginDir, toast, "Plugin pack removed", "Plugin pack removed.");
}

async function onManualReload(toast: ToastFn): Promise<void> {
  if (!_pluginDir) return;
  const pluginDir = _pluginDir;
  await withBusyButton("btn-reload-plugins", "Reloading…", async () => {
    const result = await reloadRegistry(pluginDir);
    if (result.ok) toast("Plugins reloaded.", "success");
    else if (result.failed === "reload") toast(`Plugin reload failed: ${result.error}`, "error");
    else reportReloadFailure("Plugins reloaded", result, toast);
    await refreshPlugins();
  });
}

/**
 * Wires up the Plugins zone. The plugin folder and installed list load the first time the Plugins
 * tab opens and are reused afterwards, unless that load failed, in which case reopening retries.
 * `onNodesReloaded` refreshes whatever else caches node descriptors after each registry reload.
 */
export function bindPluginSettings(toast: ToastFn, onNodesReloaded?: () => void | Promise<void>): void {
  _toast = toast;
  _onNodesReloaded = onNodesReloaded ?? null;

  document.getElementById("btn-plugin-dir-browse")?.addEventListener("click", () => { onBrowse(); });
  document.getElementById("btn-install-plugin")?.addEventListener("click", () => { onInstall(toast); });
  document.getElementById("btn-reload-plugins")?.addEventListener("click", () => { onManualReload(toast); });

  document.getElementById("tab-plugins")?.addEventListener("click", async () => {
    if (_loaded) return;
    _loaded = true;
    _loadError = null;
    try {
      _pluginDir = await getSetting("plugin_dir");
    } catch (e) {
      _pluginDir = null;
      _loadError = `Could not read the plugin folder setting: ${e}`;
    }
    renderDirPath();
    await refreshPlugins();
    if (_loadError) _loaded = false;
  });
}
