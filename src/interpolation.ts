import type { Canvas } from "./canvas/Canvas";
import { escapeHtml as escHtml } from "./utils";
import { getUpstreamNodes, getRunOutput, listPaths } from "./data-sources";

// Fires when the user types {{ in any input/textarea inside the popover.
// Shows a dropdown of output paths from the nodes upstream of the node being edited.

let _interpCanvas: Canvas | null = null;
let _listening = false;

export function initInterpolationAutocomplete(canvas: Canvas): void {
  _interpCanvas = canvas;
  if (_listening) return;
  _listening = true;

  document.addEventListener("input", (e) => {
    const el = e.target as HTMLElement;
    if (!(el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)) return;
    if (!el.closest(".node-popover")) return;
    handleInterpolationInput(el);
  });

  window.addEventListener("keydown", (e) => {
    if (e.key !== "Escape") return;
    const dropdown = document.getElementById("interp-dropdown");
    if (!dropdown || dropdown.classList.contains("hidden")) return;
    dropdown.classList.add("hidden");
    if ((e.target as Element | null)?.closest?.(".node-popover")) e.stopPropagation();
  }, true);

  document.addEventListener("keydown", (e) => {
    const dropdown = document.getElementById("interp-dropdown");
    if (!dropdown || dropdown.classList.contains("hidden")) return;
    if (e.isComposing) return;
    const items  = dropdown.querySelectorAll<HTMLElement>(".interp-item");
    const active = dropdown.querySelector<HTMLElement>(".interp-item.active");
    const idx    = active ? [...items].indexOf(active) : -1;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const next = items[Math.min(Math.max(idx + (e.key === "ArrowDown" ? 1 : -1), 0), items.length - 1)];
      if (next && next !== active) {
        active?.classList.remove("active");
        next.classList.add("active");
        next.scrollIntoView?.({ block: "nearest" });
      }
    } else if ((e.key === "Enter" || e.key === "Tab") && !e.shiftKey) {
      e.preventDefault();
      (active ?? items[0])?.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true }));
    }
  });

  document.addEventListener("mousedown", (e) => {
    const dd = document.getElementById("interp-dropdown");
    if (dd && !dd.contains(e.target as Node)) dd.classList.add("hidden");
  }, true);
}

function handleInterpolationInput(el: HTMLInputElement | HTMLTextAreaElement): void {
  const val      = el.value;
  const cursor   = el.selectionStart ?? val.length;
  const before   = val.slice(0, cursor);
  const triggerIdx = before.lastIndexOf("{{");
  if (triggerIdx === -1) {
    document.getElementById("interp-dropdown")?.classList.add("hidden");
    return;
  }

  const query   = before.slice(triggerIdx + 2).toLowerCase();
  const nodeId  = el.closest<HTMLElement>(".node-popover")?.dataset.nodeId;
  const paths   = nodeId ? buildInterpolationPaths(nodeId) : [];
  const matches = paths.filter(p => p.toLowerCase().includes(query));

  showInterpolationDropdown(el, matches, (chosen) => {
    const after    = val.slice(cursor);
    const close    = after.indexOf("}}");
    const reopen   = after.indexOf("{{");
    const tail     = close !== -1 && (reopen === -1 || close < reopen) ? after.slice(close + 2) : after;
    const newVal   = val.slice(0, triggerIdx) + "{{" + chosen + "}}" + tail;
    el.value = newVal;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    const newCursor = triggerIdx + 2 + chosen.length + 2;
    el.setSelectionRange(newCursor, newCursor);
    document.getElementById("interp-dropdown")?.classList.add("hidden");
  });
}

function buildInterpolationPaths(nodeId: string): string[] {
  if (!_interpCanvas) return [];
  const paths: string[] = [];
  for (const up of getUpstreamNodes(_interpCanvas, nodeId)) {
    paths.push(`${up.name}.output`);
    for (const p of listPaths(up.schema, getRunOutput(up.id))) {
      paths.push(`${up.name}.output.${p.path}`);
    }
  }
  return paths;
}

function showInterpolationDropdown(
  anchor: HTMLElement,
  paths: string[],
  onSelect: (path: string) => void
): void {
  let dd = document.getElementById("interp-dropdown");
  if (!dd) {
    dd = document.createElement("div");
    dd.id = "interp-dropdown";
    document.body.appendChild(dd);
  }

  if (!paths.length) { dd.classList.add("hidden"); return; }

  const rect = anchor.getBoundingClientRect();
  dd.style.left = `${rect.left}px`;
  dd.style.top = `${rect.bottom + 2}px`;
  dd.className = "interp-dropdown";
  dd.innerHTML = "";

  for (const p of paths.slice(0, 12)) {
    const item   = document.createElement("div");
    item.className = "interp-item";
    item.innerHTML = `<span class="interp-path" title="${escHtml(p)}">${escHtml(p)}</span>`;
    item.addEventListener("mousedown", (e) => { e.preventDefault(); if (e.button === 0) onSelect(p); });
    dd.appendChild(item);
  }
  dd.classList.remove("hidden");
}
