import { marked } from "marked";
import DOMPurify from "dompurify";
import type { Canvas } from "../canvas/Canvas";
import type { WorkflowManager } from "../workflow-manager";
import type { RunManager } from "../run-manager";
import { NODE_IDS } from "../node-ids";
import { startScheduledWorkflow, stopScheduledWorkflow, cancelScheduledRun, getScheduledJobs, getScheduledJob, parseSchedulerError, clearChatSession, getSetting, setSetting } from "../ipc/workflow";
import type { WorkflowResult, ScheduledJobRow } from "../ipc/workflow";
import { listChatSessionMeta, loadChatMessages, appendChatMessage, saveChatSessionMeta, saveChatSession, deleteChatSession } from "../ipc/chat";
import type { ChatSessionWire, ChatSessionMetaWire, ChatMessageWire } from "../ipc/chat";
import type { SchedulerStatusEvent } from "../ipc/events";
import { addSchedulerStatusListener } from "../scheduler-events";
import { escapeHtml, copyWithButtonFeedback } from "../utils";
import { type ChatSettings, DEFAULT_CHAT_SETTINGS } from "../canvas/CanvasSerializer";
import type { Connector } from "../canvas/Connector";
import { RunningSync, triggerFingerprint } from "../running-sync";
import { showConfirm } from "../confirm";
import { checkChatReadiness, type ChatGraphEdge, type ChatGraphNode, type ReadinessIssue } from "../chat/readiness";
import { chatMessageExpr } from "../chat/chat-defaults";

// Chat text is model/attacker-influenced. Only absolute http(s) links survive (a relative or
// non-web href would navigate the app webview away); form controls are dropped (phishing UI).
const CHAT_SANITIZE_CONFIG = {
  ALLOWED_URI_REGEXP: /^https?:/i,
  FORBID_TAGS: ["style", "form", "input", "button", "textarea", "select", "option"],
  FORBID_ATTR: ["style"],
};

type Toast = (msg: string, type?: "success" | "error" | "info") => void;

/** How long a reply may take before the typing bubble gains a "still working" note. Not a failure threshold. */
const SLOW_REPLY_NOTICE_MS = 30_000;
const STOP_ICON_HTML = `<svg width="12" height="12" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="2"/></svg>`;
const MAX_READINESS_ROWS = 3;

interface ChatImageFile { filename: string; data: string; mime_type: string; }

/** Outgoing user attachment — same wire shape as ChatImageFile but not image-only. */
interface ChatAttachment { filename: string; data: string; mime_type: string; }

// Accepted types match the AI Prompt node's static attachments UI (popover/extensions/ai-prompt.ts) exactly.
const CHAT_ATTACHMENT_ACCEPT = ".png,.jpg,.jpeg,.webp,.gif,.pdf,.txt,.md";

// file.type is unreliable for non-standard extensions (e.g. .md on Windows) — falls back to
// CHAT_ATTACHMENT_MIME_MAP by extension, same approach as the AI Prompt attachments UI.
const CHAT_ATTACHMENT_MIME_MAP: Record<string, string> = {
  ".png":  "image/png",
  ".jpg":  "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif":  "image/gif",
  ".pdf":  "application/pdf",
  ".txt":  "text/plain",
  ".md":   "text/markdown",
};

// Same icon set as the AI Prompt attachments UI's chips (popover/extensions/ai-prompt.ts) — no emoji, themeable via currentColor.
const CHAT_ATTACHMENT_FILE_ICON = `<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>`;
const CHAT_ATTACHMENT_X_ICON    = `<svg width="9" height="9" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>`;

/**
 * Hard wire-transmissibility ceiling, not a soft "file size" warning. Mirrors
 * aerini-engine/src/nodes/webhook.rs `MAX_BODY_BYTES` — the local webhook
 * server rejects any request body over this many bytes. handleSend() never
 * inspects the HTTP response (see the class doc above — resolution is
 * entirely event-driven), so a request rejected for size would wait for a
 * reply that never comes instead of failing immediately. Enforced here as a
 * hard client-side block rather than a dismissible warning, since an
 * oversized request never succeeds at all — unlike a saved workflow file,
 * which just grows.
 */
const CHAT_WEBHOOK_BODY_CAP_BYTES = 1_000_000;
/** Reserve for JSON structure, session_id, and per-file filename/mime_type strings. */
const CHAT_BODY_JSON_OVERHEAD_BYTES = 2_000;

interface ChatMessage {
  id: string;
  role: "user" | "ai" | "error";
  text?: string;
  images?: ChatImageFile[];
  attachments?: ChatAttachment[];
  timestamp: number;
}

interface ChatSession {
  id: string;
  name: string;
  messages: ChatMessage[];
  createdAt: number;
}

interface ChatStore { sessions: ChatSession[]; activeId: string; }

interface WebhookTarget { port: number; path: string; secret: string; validateTimestamp: boolean; }

const WEBHOOK_REJECTION_HINTS: Record<number, string> = {
  400: "the Webhook needs an x-webhook-timestamp header",
  401: "wrong secret or timestamp",
  404: "path not found",
  405: "the Webhook does not accept POST; set its method to POST or ANY",
  413: "message too large",
};

function describeWebhookRejection(status: number): string {
  const hint = WEBHOOK_REJECTION_HINTS[status];
  return `The workflow's Webhook rejected the message (HTTP ${status}${hint ? `: ${hint}` : ""}).`;
}

/**
 * What the backend is known to hold for one session. Messages are only ever
 * appended in the UI, so the backend copy is the messages in `syncedIds`.
 * `loaded` is false for a session fetched from the session list until its
 * messages are requested.
 */
interface SessionSync {
  loaded:     boolean;
  syncedIds:  Set<string>;
  metaSynced: boolean;
  loading:    Promise<void> | null;
}

/**
 * Chat Panel.
 *
 * The reply does not come from the Webhook's HTTP response, which only
 * acknowledges the request (a non-2xx status is shown as a failure). The
 * reply arrives as a `scheduler-status` event carrying
 * `last_result.node_outputs[<Output node id>]` once the run closes, and is
 * resolved in onSchedulerStatus().
 */
export class ChatPanel {
  private el:           HTMLElement;
  private messagesEl:   HTMLElement;
  private inputEl:      HTMLTextAreaElement;
  private sendBtn:      HTMLButtonElement;
  /** The single "not running / no messages yet" notice — see syncStatus(). */
  private statusEl:     HTMLElement;
  private statusTextEl: HTMLElement;
  private startBtn:     HTMLButtonElement;
  private sessionLabel: HTMLElement;
  private sessionMenu:  HTMLElement;
  private sessionBtn:   HTMLElement | null;
  private chatBtn:      HTMLButtonElement | null;
  private attachBtn:    HTMLButtonElement;
  private brandingEl:   HTMLElement | null;
  /** Container for pending-attachment chips, inserted above .chat-input-row. No matching static markup in index.html — created here, mirroring the existing pattern of programmatic DOM construction elsewhere in this file (session menu, lightbox). */
  private pendingAttachmentsEl: HTMLElement;
  /** Persistent wiring problems for this workflow, with one-click fixes — see syncReadiness(). Created here, between the status notice and the message list. */
  private readinessEl: HTMLElement;
  private sync: RunningSync;

  private canvas:    Canvas;
  private wfManager: WorkflowManager;
  private toast:     Toast;

  private store: ChatStore = { sessions: [], activeId: "" };
  /** Workflow `store` was loaded for. It can lag `wfManager.currentId` after a workflow switch, until the panel is reopened. */
  private storeWorkflowId = "";
  /** Updated by applyToggles(): on every panel open and on every live change in Workflow Settings. */
  private chatSettings: ChatSettings = { ...DEFAULT_CHAT_SETTINGS };
  /** Whether the loaded `store` is written to the backend. Follows the Session persistence setting of the workflow `store` belongs to, so it can lag the current workflow until the panel is reopened. */
  private storePersistent = true;

  // `awaitingReply` gates the input lock / "one send at a time" rule and turns
  // the send button into Stop. It clears only when the reply lands, the run
  // fails, or the user stops it — never on elapsed time, because the backend
  // drops a message sent while the previous run is still going. `replyPending`
  // tracks whether we still owe a render for an outstanding request.
  private awaitingReply  = false;
  private replyPending   = false;
  /** Set once a "running" status event shows the outstanding request started a run; only a run's own closing event may answer it. */
  private runStarted     = false;
  /** Bumped by every send and every cancel, so a send that was cancelled while it awaited can tell and stop. */
  private sendSeq        = 0;
  /** True while a session is being deleted or cleared, so no second session change or send interleaves with it. */
  private sessionOpBusy  = false;
  /** Set once the user presses Stop, so the run's closing status event is discarded instead of rendered as a reply. Reset on the next send. */
  private stopRequested  = false;
  /** Workflow the outstanding request was sent to; Stop targets it even if the user has since switched workflows. */
  private pendingRunWorkflowId = "";
  private sendIconHtml   = "";
  private fileInputEl:    HTMLInputElement;
  private pendingTimer:  ReturnType<typeof setTimeout> | null = null;
  private lastSentText   = "";
  /** Files attached to the next outgoing message, not yet sent. */
  private pendingAttachments:  ChatAttachment[] = [];
  /** Snapshot of what was actually sent, for the error-bubble Retry button. */
  private lastSentAttachments: ChatAttachment[] = [];
  private persistFailureToasted = false;
  /** Keyed by session id. A session with no entry exists only in memory: all its messages count as unsynced, its row as stored. */
  private syncState = new Map<string, SessionSync>();
  /** Every backend write for chat history runs on this chain, one at a time and in call order. */
  private persistChain: Promise<void> = Promise.resolve();
  /** Bumped whenever a pending session switch stops being the user's latest intent. */
  private switchSeq = 0;
  private pendingSwitchId: string | null = null;
  /** Port the workflow's Webhook trigger is actually bound to right now —
   *  distinct from the node's static config port, since startOnFreePort()
   *  may have fallen back to a different one. Null until start/sync learns
   *  it; cleared on workflow switch. */
  private activeWebhookPort: number | null = null;
  /** True only while the scheduler/Start-button path (onSchedulerStatus's
   *  "running"/"waiting", or a synced DB row's "active") reports this
   *  workflow live. Deliberately not sourced from isWorkflowRunning() /
   *  _runningWorkflows: that shared flag is also set true by RunManager's
   *  ad-hoc "Run" button (see mainRunActive below), which never emits
   *  scheduler-status events — a reply can only ever resolve through one of
   *  those events, so gating send/banner on the shared flag would let the
   *  UI promise a reply that never arrives. */
  private schedulerRunning = false;
  /** True while the main Run button's ad-hoc, one-shot execution is in
   *  flight for the current workflow (see onMainRunStateChange). Distinct
   *  from schedulerRunning above — the ad-hoc path never emits
   *  scheduler-status events, so without this, refreshRunningState() had no
   *  way to know a Run was active and would show a stale/misleading "Start
   *  this workflow" prompt. */
  private mainRunActive = false;

  constructor(canvas: Canvas, wfManager: WorkflowManager, toast: Toast, runManager: RunManager, sync?: RunningSync) {
    this.sync      = sync ?? new RunningSync(async () => null);
    this.canvas    = canvas;
    this.wfManager = wfManager;
    this.toast     = toast;

    this.el           = document.getElementById("chat-panel")!;
    this.messagesEl   = document.getElementById("chat-messages")!;
    this.inputEl      = document.getElementById("chat-input") as HTMLTextAreaElement;
    this.sendBtn      = document.getElementById("chat-send-btn") as HTMLButtonElement;
    this.sendIconHtml = this.sendBtn.innerHTML;
    this.statusEl     = document.getElementById("chat-status")!;
    this.statusTextEl = document.getElementById("chat-status-text")!;
    this.startBtn     = document.getElementById("btn-chat-start") as HTMLButtonElement;
    this.sessionLabel = document.getElementById("chat-session-label")!;
    this.sessionMenu  = document.getElementById("chat-session-menu")!;
    this.sessionBtn   = document.getElementById("chat-session-btn");
    this.chatBtn      = document.getElementById("btn-chat") as HTMLButtonElement | null;
    this.attachBtn    = document.getElementById("chat-attach-btn") as HTMLButtonElement;
    this.brandingEl   = document.getElementById("chat-branding-footer");

    // No static markup for this in index.html — built and inserted here,
    // same approach as the existing session-menu/lightbox elements in this file.
    this.pendingAttachmentsEl = document.createElement("div");
    this.pendingAttachmentsEl.className = "chat-pending-attachments";
    this.pendingAttachmentsEl.style.display = "none";

    // Persistent and attached to the DOM: a detached input can be garbage-collected before its change event fires.
    this.fileInputEl        = document.createElement("input");
    this.fileInputEl.type   = "file";
    this.fileInputEl.accept = CHAT_ATTACHMENT_ACCEPT;
    this.fileInputEl.hidden = true;
    this.fileInputEl.addEventListener("change", () => this.handleFilePicked());
    this.el.appendChild(this.fileInputEl);
    const inputRow = this.el.querySelector(".chat-input-row");
    if (inputRow && inputRow.parentElement) {
      inputRow.parentElement.insertBefore(this.pendingAttachmentsEl, inputRow);
    }

    this.readinessEl = document.createElement("div");
    this.readinessEl.className = "chat-readiness hidden";
    this.readinessEl.setAttribute("role", "status");
    this.messagesEl.parentElement?.insertBefore(this.readinessEl, this.messagesEl);

    this.bindStaticEvents();

    // listenSchedulerStatus (ipc/events.ts) only ever delivers to its first
    // caller (scheduler-events.ts, registered at app init) — this fan-out
    // subscription is the supported way for anything else to observe events.
    addSchedulerStatusListener((evt) => this.onSchedulerStatus(evt));
    this.sync.onChange(() => { if (this.el.classList.contains("chat-open")) this.syncReadiness(); });

    // RunManager only ever runs one workflow at a time and keeps its
    // currentWorkflowId synced on every navigation (see app.ts's onNavigate),
    // so any event here always pertains to whatever is currently loaded —
    // same assumption toolbar.ts's own listener already relies on.
    runManager.addRunStateListener((running) => this.onMainRunStateChange(running));
  }

  // ── Public API ───────────────────────────────────────────────────────────

  toggle(): void {
    if (this.el.classList.contains("chat-open")) this.hide();
    else this.show();
  }

  isOpen(): boolean {
    return this.el.classList.contains("chat-open");
  }

  /** Same effect as clicking the in-panel Start button — for external
   *  callers (e.g. the toolbar's Run-button redirect) that want to trigger
   *  it without going through the DOM. */
  startForChat(): void {
    void this.handleStart();
  }

  async show(): Promise<void> {
    if (!this.hasWebhookAndOutput()) {
      this.toast("This workflow needs a Webhook trigger and an Output node to use Chat.", "info");
      return;
    }
    this.applyToggles(this.wfManager.chatSettings);
    await this.loadStoreForCurrentWorkflow();
    await this.syncActiveWebhookPort();
    this.renderSessionLabel();
    this.renderMessages();
    this.el.classList.add("chat-open");
    document.body.classList.add("chat-panel-open");
    this.refreshRunningState();
    // While the workflow isn't live the composer can't send, so land on the
    // Start button instead: one Enter then gets a first-time user chatting.
    if (this.startBtn.classList.contains("hidden")) this.inputEl.focus();
    else this.startBtn.focus();
  }

  hide(): void {
    this.el.classList.remove("chat-open");
    document.body.classList.remove("chat-panel-open");
    this.closeSessionMenu();
  }

  /** Call after any canvas change or workflow switch — Webhook/Output presence can change. */
  refreshButtonVisibility(): void {
    const show = this.hasWebhookAndOutput();
    this.chatBtn?.classList.toggle("hidden", !show);
    if (!show && this.el.classList.contains("chat-open")) this.hide();
    else if (show && this.el.classList.contains("chat-open")) this.syncReadiness();
  }

  /** Call on workflow navigation — the open session and pending request belong to the old workflow. */
  onWorkflowSwitched(): void {
    this.cancelPending();
    this.cancelPendingSwitch();
    this.activeWebhookPort = null;
    this.schedulerRunning = false;
    this.mainRunActive = false;
    if (this.el.classList.contains("chat-open")) this.hide();
    this.refreshButtonVisibility();
  }

  /**
   * Applies workflow-scoped Chat settings. Called on every panel open (see
   * show()) and whenever a setting changes in Workflow Settings.
   *
   * `session_persistence` takes effect immediately for the loaded
   * conversation only when it belongs to the current workflow; otherwise the
   * next loadStoreForCurrentWorkflow() applies it.
   */
  applyToggles(settings: ChatSettings): void {
    this.chatSettings = settings;
    if (this.storeWorkflowId === this.wfManager.currentId) {
      this.setStorePersistent(settings.session_persistence !== false);
    }

    if (settings.allow_attachments) {
      this.attachBtn.removeAttribute("aria-disabled");
      this.attachBtn.setAttribute("data-tooltip", "Attach file");
    } else {
      this.attachBtn.setAttribute("aria-disabled", "true");
      this.attachBtn.setAttribute("data-tooltip", "Attachments are off — enable in Workflow Settings → Chat");
    }
    // Settings can be toggled off while attachments are already queued (e.g. user
    // opens Workflow Settings without closing Chat). Drop them rather than leaving
    // an invisible queue that still gets sent on the next message.
    if (!settings.allow_attachments && this.pendingAttachments.length > 0) {
      this.pendingAttachments = [];
      this.renderPendingAttachments();
    }

    this.brandingEl?.classList.toggle("hidden", !settings.show_branding);

    this.inputEl.maxLength = settings.max_message_length;
    if (this.inputEl.value.length > settings.max_message_length) {
      this.inputEl.value = this.inputEl.value.slice(0, settings.max_message_length);
      this.autosizeInput();
    }

    this.syncReadiness();
  }

  // ── Attachments  ────────────────────────────────────────────────

  /**
   * Remaining bytes available for attachment payload on the *next* send, after
   * reserving room for the current message-length limit and JSON overhead.
   * See CHAT_WEBHOOK_BODY_CAP_BYTES for why this is a hard cap, not a warning.
   * `* 3` is a worst-case bytes-per-char estimate (covers non-ASCII text);
   * actual usage is normally far lower for ASCII-heavy messages.
   */
  private attachmentBudgetBytes(): number {
    const textReserve = this.chatSettings.max_message_length * 3;
    return Math.max(0, CHAT_WEBHOOK_BODY_CAP_BYTES - textReserve - CHAT_BODY_JSON_OVERHEAD_BYTES);
  }

  private pendingAttachmentBytes(): number {
    // Base64 chars map 1:1 to wire bytes (the base64 alphabet needs no JSON escaping).
    return this.pendingAttachments.reduce((sum, a) => sum + a.data.length, 0);
  }

  private handleAttachClick(): void {
    if (!this.chatSettings.allow_attachments) return; // gated off — aria-disabled, not native disabled
    if (this.attachBtn.disabled) return;               // transient: still reading a previous file
    this.fileInputEl.click();
  }

  private handleFilePicked(): void {
    const file = this.fileInputEl.files?.[0];
    // Cleared so picking the same file again still fires change.
    const resetInput = () => { this.fileInputEl.value = ""; };
    if (!file) { resetInput(); return; }

    const dot = file.name.lastIndexOf(".");
    const ext = dot < 0 ? "" : file.name.slice(dot).toLowerCase();
    const fallbackMime = CHAT_ATTACHMENT_MIME_MAP[ext];
    if (!fallbackMime) {
      resetInput();
      this.toast(`"${file.name}" is not a supported attachment type.`, "error");
      return;
    }

    // Estimate post-base64 size from raw bytes (base64 ≈ raw × 4/3) before reading
    // the file at all — avoids a wasted read for a file that can't be sent anyway.
    const estBytes = Math.ceil(file.size / 3) * 4;
    const budget    = this.attachmentBudgetBytes();
    const remaining = budget - this.pendingAttachmentBytes();
    if (estBytes > remaining) {
      resetInput();
      this.toast(
        `"${file.name}" is too large to attach (about ${Math.max(0, Math.floor(remaining / 1024))} KB left).`,
        "error",
      );
      return;
    }

    this.attachBtn.disabled = true;
    const reader = new FileReader();

    reader.onerror = () => {
      this.attachBtn.disabled = false;
      resetInput();
      this.toast(`Could not read "${file.name}".`, "error");
    };

    reader.onload = () => {
      this.attachBtn.disabled = false;
      resetInput();

      // FileReader.result is typed string | ArrayBuffer | null; readAsDataURL always yields a string.
      const raw = reader.result;
      if (typeof raw !== "string") {
        this.toast(`Could not read "${file.name}".`, "error");
        return;
      }

      // Slice after the first comma — correct way to strip "data:<mime>;base64,".
      const b64      = raw.slice(raw.indexOf(",") + 1);
      const mimeType = file.type || fallbackMime;

      this.pendingAttachments.push({ filename: file.name, data: b64, mime_type: mimeType });
      this.renderPendingAttachments();
    };

    reader.readAsDataURL(file);
  }

  private renderPendingAttachments(): void {
    this.pendingAttachmentsEl.innerHTML = "";
    this.syncSendButton();

    if (this.pendingAttachments.length === 0) {
      this.pendingAttachmentsEl.style.display = "none";
      return;
    }
    this.pendingAttachmentsEl.style.display = "";

    for (let i = 0; i < this.pendingAttachments.length; i++) {
      const att = this.pendingAttachments[i];

      const chip = document.createElement("div");
      chip.className = "chat-attachment-chip";

      const lbl = document.createElement("span");
      lbl.className = "chat-attachment-chip-label";
      lbl.innerHTML = CHAT_ATTACHMENT_FILE_ICON + " " + escapeHtml(att.filename);
      lbl.title = att.filename;
      chip.appendChild(lbl);

      const removeBtn = document.createElement("button");
      removeBtn.type      = "button";
      removeBtn.className = "chat-attachment-chip-remove";
      removeBtn.setAttribute("aria-label", "Remove " + att.filename);
      removeBtn.innerHTML  = CHAT_ATTACHMENT_X_ICON;
      const idx = i;
      removeBtn.addEventListener("click", () => {
        this.pendingAttachments.splice(idx, 1);
        this.renderPendingAttachments();
      });
      chip.appendChild(removeBtn);
      this.pendingAttachmentsEl.appendChild(chip);
    }

    const remainingKb = Math.max(0, Math.floor((this.attachmentBudgetBytes() - this.pendingAttachmentBytes()) / 1024));
    const hint = document.createElement("span");
    hint.className = "chat-attachment-hint" + (remainingKb < 100 ? " chat-attachment-hint--warn" : "");
    hint.textContent = `${remainingKb} KB left`;
    this.pendingAttachmentsEl.appendChild(hint);
  }

  // ── Canvas inspection ────────────────────────────────────────────────────
  // Assumes one Webhook node and one Output node per workflow — the chat
  // pattern this panel implements. With multiple of either, the first one
  // found in canvas iteration order is used; not currently configurable.

  private hasWebhookAndOutput(): boolean {
    let hasWebhook = false, hasOutput = false;
    for (const n of this.canvas.nodes.values()) {
      if (n.data.node_type_id === NODE_IDS.WEBHOOK) hasWebhook = true;
      if (n.data.node_type_id === NODE_IDS.OUTPUT)   hasOutput  = true;
      if (hasWebhook && hasOutput) return true;
    }
    return false;
  }

  private findWebhookConfig(): WebhookTarget | null {
    for (const n of this.canvas.nodes.values()) {
      if (n.data.node_type_id === NODE_IDS.WEBHOOK) {
        const cfg  = n.data.config;
        const port = Number(cfg["port"]) || 3456;
        const rawPath = typeof cfg["path"] === "string" ? cfg["path"].trim() : "";
        const path = !rawPath ? "/webhook" : rawPath.startsWith("/") ? rawPath : `/${rawPath}`;
        const secret = typeof cfg["secret"] === "string" ? cfg["secret"] : "";
        return { port, path, secret, validateTimestamp: cfg["validate_timestamp"] === true };
      }
    }
    return null;
  }

  private graphSnapshot(): { nodes: ChatGraphNode[]; edges: ChatGraphEdge[] } {
    const nodes: ChatGraphNode[] = [];
    for (const [id, n] of this.canvas.nodes) {
      nodes.push({ id, name: n.data.name ?? "", type: n.data.node_type_id, config: (n.data.config ?? {}) as Record<string, unknown> });
    }
    const edges = Array.from((this.canvas.connectors ?? new Map<string, Connector>()).values(), c => c.data);
    return { nodes, edges };
  }

  /**
   * Re-derives the wiring banner from the canvas. `filesInUse` forces the
   * attachment check even when the setting is off — a file was just sent.
   */
  private syncReadiness(filesInUse = false): void {
    const { nodes, edges } = this.graphSnapshot();
    const issues = checkChatReadiness(nodes, edges, { checkFiles: filesInUse || this.chatSettings.allow_attachments });
    this.renderReadiness(issues);
  }

  private canvasFingerprint(): string | null {
    const { nodes, edges } = this.graphSnapshot();
    return triggerFingerprint(nodes.map(n => ({ id: n.id, node_type_id: n.type, config: n.config })), edges);
  }

  private renderReadiness(issues: ReadinessIssue[]): void {
    const rows = issues.slice(0, MAX_READINESS_ROWS).map(i => this.readinessRow(i));
    if (issues.length > MAX_READINESS_ROWS) {
      rows.push(this.buildReadinessRow(`${issues.length - MAX_READINESS_ROWS} more problems on the canvas.`, []));
    }
    if (this.wfManager.autoSaveFailed) {
      rows.push(this.buildReadinessRow("Your latest changes aren't saved, so the running workflow can't see them. Press Ctrl+S to retry.", []));
    }
    if (this.schedulerRunning && this.sync.triggerChanged(this.wfManager.currentId, this.canvasFingerprint())) {
      rows.push(this.buildReadinessRow("The trigger changed since this workflow started. Restart it to apply the change.", [
        { label: "Restart", run: () => { void this.handleRestart(); } },
      ]));
    }
    this.readinessEl.replaceChildren(...rows);
    this.readinessEl.classList.toggle("hidden", rows.length === 0);
  }

  private readinessRow(issue: ReadinessIssue): HTMLElement {
    switch (issue.kind) {
      case "not_connected": {
        const { from, to } = issue;
        const text = `"${to.name}" uses the output of "${from.name}", but "${from.name}" doesn't run before it, so its values will be empty.`;
        const actions = issue.fixable
          ? [{ label: "Connect them", run: () => this.applyReadinessFix(() => this.canvas.connectPorts(from.id, "output", to.id, "input")) }]
          : [];
        return this.buildReadinessRow(text, actions);
      }
      case "prompt_unset": {
        const { webhook, node, field } = issue;
        return this.buildReadinessRow(
          `"${node.name}" has no ${field}, so it never sees what you type here.`,
          [{
            label: "Use chat message",
            run:   () => this.applyReadinessFix(
              () => this.setNodeConfig(node.id, field, chatMessageExpr(this.canvas.nodes.get(webhook.id)?.data.name ?? webhook.name)),
              "Fixed. Ctrl+Z on the canvas undoes it.",
              `Couldn't set this automatically. Double-click "${node.name}" and fill in its ${field}.`,
            ),
          }],
        );
      }
      case "reply_raw": {
        const { output, source, field } = issue;
        return this.buildReadinessRow(
          `Replies will show as raw JSON, because "${output.name}" displays everything "${source.name}" returns.`,
          [{
            label: "Show reply text only",
            run:   () => this.applyReadinessFix(
              () => this.setNodeConfig(output.id, "field", field),
              "Fixed. Ctrl+Z on the canvas undoes it.",
              `Couldn't set this automatically. Double-click "${output.name}" and set Field to ${field}.`,
            ),
          }],
        );
      }
      case "files_unread": {
        if (issue.candidates.length === 0) {
          return this.buildReadinessRow("Files you attach won't reach the AI: no AI node runs after the Webhook, so nothing can read them.", []);
        }
        const { webhook } = issue;
        return this.buildReadinessRow(
          "Files you attach won't reach the AI yet: nothing in this workflow reads them.",
          issue.candidates.slice(0, MAX_READINESS_ROWS).map(c => ({
            label: `Connect to "${c.name}"`,
            run:   () => this.applyReadinessFix(() => this.canvas.connectPorts(webhook.id, "output", c.id, "attachments")),
          })),
        );
      }
    }
  }

  private buildReadinessRow(text: string, actions: { label: string; run: () => void }[]): HTMLElement {
    const row = document.createElement("div");
    row.className = "chat-readiness-row";
    const p = document.createElement("p");
    p.className = "chat-readiness-text";
    p.textContent = text;
    row.appendChild(p);
    for (const a of actions) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "btn-primary chat-readiness-btn";
      btn.textContent = a.label;
      btn.addEventListener("click", a.run);
      row.appendChild(btn);
    }
    return row;
  }

  private setNodeConfig(nodeId: string, key: string, value: string): boolean {
    const node = this.canvas.nodes.get(nodeId);
    if (!node) return false;
    this.canvas.editNode(node, () => { (node.data.config as Record<string, unknown>)[key] = value; });
    return true;
  }

  private applyReadinessFix(
    fix: () => boolean,
    done   = "Connected. Ctrl+Z on the canvas undoes it.",
    failed = "Couldn't connect these automatically. Drag a wire between them on the canvas.",
  ): void {
    if (!fix()) {
      this.toast(failed, "error");
      return;
    }
    this.toast(done, "success");
    this.syncReadiness();
    // The scheduler re-reads the saved workflow on every run, so saving is all a fix needs.
    if (this.schedulerRunning) void this.wfManager.flushAutoSave().then(() => this.syncReadiness());
  }

  private async handleRestart(): Promise<void> {
    const id = this.wfManager.currentId;
    if (this.sync.isRunInFlight(id)
        && !await showConfirm("A run is in progress and restarting will stop it. Restart anyway?", false, "Restart", "neutral")) return;
    try {
      // Save first: the scheduler reads the trigger from the stored row, and a failed save must not leave the job stopped.
      const snapshot = await this.wfManager.prepareForBgRun();
      if (!snapshot) return;
      try {
        await stopScheduledWorkflow(id);
      } catch {
        // Not running on the backend — nothing to stop.
      }
      const usedFallback = await this.startOnFreePort(snapshot.id);
      if (!usedFallback) this.toast("Workflow restarted", "success");
    } catch (rawError) {
      const err = parseSchedulerError(String(rawError));
      this.toast(`Restart failed: ${(err as { message?: string }).message ?? rawError}`, "error");
    }
    this.refreshRunningState();
  }

  private findOutputNodeId(): string | null {
    for (const n of this.canvas.nodes.values()) {
      if (n.data.node_type_id === NODE_IDS.OUTPUT) return n.data.id;
    }
    return null;
  }

  // ── Running state ────────────────────────────────────────────────────────

  /**
   * Reacts to the main Run button's ad-hoc, one-shot execution (RunManager) —
   * distinct from the scheduler/Start-button path this panel otherwise
   * tracks via onSchedulerStatus. A Run-button execution never emits
   * scheduler-status events, and per this class's doc comment above, a
   * reply can only ever resolve through that event — so this does not
   * enable the input (that would promise a reply that can never arrive).
   * It only keeps the banner from going stale/misleading while a Run is
   * in flight or has just ended.
   */
  private onMainRunStateChange(running: boolean): void {
    this.mainRunActive = running;
    if (this.el.classList.contains("chat-open")) this.refreshRunningState();
  }

  /** Status copy for the "workflow isn't live" case. */
  private notRunningStatusText(): string {
    return this.mainRunActive
      ? "Running as a one-time test (Run button) \u2014 replies aren't available this way. Stop it, then press Start to chat interactively."
      : "Start this workflow to begin chatting";
  }

  /**
   * Drives the one status notice (#chat-status). Not live -> shown, with Start.
   * Live but no messages yet -> shown centered, without Start. Live with
   * messages -> hidden. With no messages the notice fills the panel and the
   * (empty) message list is hidden so the two don't split the space.
   */
  private syncStatus(): void {
    const running     = this.schedulerRunning;
    const hasMessages = this.activeSession().messages.length > 0;

    let text: string | null = null;
    if (!running)          text = this.notRunningStatusText();
    else if (!hasMessages) text = "Send a message to start chatting with this workflow.";

    const centered = text !== null && !hasMessages;
    const listWasHidden = this.messagesEl.classList.contains("hidden");

    this.statusEl.classList.toggle("hidden", text === null);
    this.statusEl.dataset.layout = hasMessages ? "banner" : "centered";
    if (text !== null) this.statusTextEl.textContent = text;
    this.startBtn.classList.toggle("hidden", running);
    this.messagesEl.classList.toggle("hidden", centered);
    if (listWasHidden && !centered) this.messagesEl.scrollTop = this.messagesEl.scrollHeight;
  }

  /** Send while idle, Stop while a reply is outstanding. */
  private syncSendButton(): void {
    const stopMode = this.awaitingReply;
    const label    = stopMode ? "Stop" : "Send";
    this.sendBtn.classList.toggle("chat-send-btn--stop", stopMode);
    this.sendBtn.title = label;
    this.sendBtn.setAttribute("aria-label", label);
    this.sendBtn.setAttribute("data-tooltip", label);
    const mode = stopMode ? "stop" : "send";
    if (this.sendBtn.dataset.mode !== mode) {
      this.sendBtn.dataset.mode = mode;
      this.sendBtn.innerHTML = stopMode ? STOP_ICON_HTML : this.sendIconHtml;
    }
    this.sendBtn.disabled = stopMode ? this.stopRequested : !this.canSend();
  }

  private canSend(): boolean {
    return !this.inputEl.disabled
      && (this.inputEl.value.trim().length > 0 || this.pendingAttachments.length > 0);
  }

  private refreshRunningState(): void {
    this.syncStatus();
    this.syncInputLock();
    this.syncReadiness();
  }

  private syncInputLock(): void {
    this.inputEl.disabled = !this.schedulerRunning || this.awaitingReply || this.pendingSwitchId !== null;
    this.syncSendButton();
  }

  private onSchedulerStatus(evt: SchedulerStatusEvent): void {
    if (evt.workflow_id !== this.wfManager.currentId) return;
    this.schedulerRunning = evt.status === "running" || evt.status === "waiting";
    if (this.el.classList.contains("chat-open")) this.refreshRunningState();
    // A stopped job guarantees no reply is coming: the workflow process is
    // gone, so clear the pending state immediately.
    if (this.replyPending && evt.status === "stopped") {
      this.cancelPending();
    }
    if (this.replyPending && evt.status === "running") this.runStarted = true;
    if (this.replyPending && this.stopRequested && (evt.status === "waiting" || evt.status === "error")) {
      this.cancelPending();
      this.refreshRunningState();
    }
    if (this.replyPending && this.runStarted && (evt.status === "waiting" || evt.status === "error")) {
      this.resolvePending(evt);
    }
  }

  private async handleStart(): Promise<void> {
    this.startBtn.disabled = true;
    const startLabel = this.startBtn.textContent;
    this.startBtn.textContent = "Starting…";
    try {
      const snapshot = await this.wfManager.prepareForBgRun();
      if (!snapshot) return;
      const jobs = await getScheduledJobs();
      const existing = jobs.find(j => j.workflow_id === snapshot.id);
      if (existing?.status === "active") {
        this.activeWebhookPort = this.extractWebhookPort(existing);
        this.refreshRunningState();
        return;
      }
      const usedFallback = await this.startOnFreePort(snapshot.id);
      if (!usedFallback) this.toast("Workflow started — you can chat now", "success");
    } catch (rawError) {
      const err = parseSchedulerError(String(rawError));
      switch (err.error_kind) {
        case "already_running":
          this.refreshRunningState();
          break;
        case "not_schedulable":
          this.toast("This workflow needs a Webhook trigger to use Chat.", "error");
          break;
        case "workflow_not_found":
          this.toast("Workflow not found in the database. Save it first.", "error");
          break;
        default:
          this.toast(`Could not start workflow: ${(err as { message?: string }).message ?? rawError}`, "error");
      }
    } finally {
      this.startBtn.disabled = false;
      this.startBtn.textContent = startLabel;
    }
  }

  /**
   * Starts the workflow's webhook job on its configured port; on a port
   * conflict, falls back to the next few ports instead of failing outright.
   * Safe specifically for Chat — the panel always looks up whatever port
   * actually got bound (see activeWebhookPort/extractWebhookPort) rather
   * than assuming the static config, unlike an external integration
   * (Stripe, GitHub, ...) that's hard-coded to call one fixed URL and would
   * break if this silently moved its port instead.
   */
  private async startOnFreePort(id: string): Promise<boolean> {
    const basePort = this.findWebhookConfig()?.port ?? 3456;
    const MAX_ATTEMPTS = 10;
    for (let i = 0; i < MAX_ATTEMPTS; i++) {
      const candidate = basePort + i;
      try {
        await startScheduledWorkflow(id, i === 0 ? undefined : candidate);
        this.activeWebhookPort = candidate;
        if (i > 0) this.toast(`Port ${basePort} was busy — started on ${candidate} instead.`, "info");
        return i > 0;
      } catch (rawError) {
        if (parseSchedulerError(String(rawError)).error_kind !== "port_conflict") throw rawError;
      }
    }
    throw new Error(`Ports ${basePort}–${basePort + MAX_ATTEMPTS - 1} are all in use — free one up or change the Webhook node's port.`);
  }

  /** start_job() persists the *effective* port (after any fallback) into
   *  trigger_kind — the only place guaranteed to reflect what's actually
   *  bound right now, since the node's own config never changes. */
  private extractWebhookPort(row: ScheduledJobRow): number | null {
    try {
      const trigger = JSON.parse(row.trigger_kind) as { port?: unknown };
      return typeof trigger.port === "number" ? trigger.port : null;
    } catch {
      return null;
    }
  }

  /** Refreshes schedulerRunning from the DB on every call — a background
   *  job's status can change while this panel is closed, so a value cached
   *  from a prior open would go stale. Also learns the real bound port for
   *  a job that was already running before this panel session ever called
   *  startOnFreePort() itself — e.g. started earlier via the Always-On
   *  toggle. Only fills the cache when it's still empty; a live restart's
   *  new port is instead picked up by refreshActiveWebhookPort() at send
   *  time, below. Checks the DB row's own status rather than
   *  isWorkflowRunning() — that flag doesn't distinguish this background-job
   *  path from an ad-hoc Run-button execution (see schedulerRunning above),
   *  and only flips once the post-bind scheduler-status event arrives, so
   *  relying on it here could also skip this lookup entirely if Chat opens
   *  before that event lands. */
  private async syncActiveWebhookPort(): Promise<void> {
    try {
      const jobs = await getScheduledJobs();
      const row = jobs.find(j => j.workflow_id === this.wfManager.currentId);
      this.schedulerRunning = row?.status === "active";
      if (this.activeWebhookPort === null && row?.status === "active") {
        this.activeWebhookPort = this.extractWebhookPort(row);
      }
    } catch (e) {
      console.error("Aerini: failed to sync active webhook port", e);
    }
  }

  /** Unlike syncActiveWebhookPort() above, overwrites the cache unconditionally
   *  rather than only filling it when empty — so a workflow restarted on a
   *  different port (BgJobsPanel, Always-On, or a port-conflict fallback)
   *  while Chat stayed open still resolves to wherever it's actually bound
   *  now. Uses getScheduledJob() (one row) rather than getScheduledJobs()
   *  (the full list) since this runs on every send. Leaves schedulerRunning
   *  untouched: a row that isn't "active" just leaves the last-known port
   *  in place and lets the fetch below fail into the existing "can't reach
   *  the webhook" recovery path instead. */
  private async refreshActiveWebhookPort(): Promise<void> {
    try {
      const row = await getScheduledJob(this.wfManager.currentId);
      if (row?.status === "active") {
        const port = this.extractWebhookPort(row);
        if (port !== null) this.activeWebhookPort = port;
      }
    } catch (e) {
      console.error("Aerini: failed to refresh active webhook port before send", e);
    }
  }

  /**
   * Recovery action for the "Could not reach the workflow's webhook" error —
   * the DB/UI believe the job is active but the actual listener isn't
   * answering. Forces a real stop+start (not just a resend) so a dead
   * listener gets a fresh bind before retrying the message.
   */
  private async handleRestartAndRetry(): Promise<void> {
    const id = this.wfManager.currentId;
    try {
      await stopScheduledWorkflow(id);
    } catch {
      // Already stopped/unbound on the backend — fine, proceed to start.
    }
    try {
      await this.startOnFreePort(id);
    } catch (rawError) {
      const err = parseSchedulerError(String(rawError));
      this.toast(`Restart failed: ${(err as { message?: string }).message ?? rawError}`, "error");
      return;
    }
    this.refreshRunningState();
    this.handleSend(this.lastSentText, this.lastSentAttachments);
  }

  // ── Sending ──────────────────────────────────────────────────────────────

  private async handleSend(overrideText?: string, overrideAttachments?: ChatAttachment[]): Promise<void> {
    const isRetry     = overrideText !== undefined;
    const text        = (overrideText ?? this.inputEl.value).trim();
    const attachments = overrideAttachments ?? this.pendingAttachments;
    if (!text && attachments.length === 0) return;
    if (text.length > this.chatSettings.max_message_length) {
      this.toast(`Message exceeds the ${this.chatSettings.max_message_length}-character limit.`, "error");
      return;
    }
    if (this.awaitingReply || this.sessionOpBusy) return;
    if (!this.schedulerRunning) { this.refreshRunningState(); return; }

    const webhook = this.findWebhookConfig();
    if (!webhook) { this.toast("No Webhook node found on this workflow.", "error"); return; }

    // `attachments` was captured above, before any clear below — reassigning
    // this.pendingAttachments to a new array (not mutating it) keeps it valid.
    this.lastSentText        = text;
    this.lastSentAttachments = attachments;
    if (!isRetry) {
      this.inputEl.value = "";
      this.autosizeInput();
      this.appendMessage({
        id: crypto.randomUUID(), role: "user", text,
        attachments: attachments.length > 0 ? attachments : undefined,
        timestamp: Date.now(),
      });
      this.persist();
      this.pendingAttachments = [];
      this.renderPendingAttachments();
    }

    this.awaitingReply      = true;
    this.replyPending       = true;
    this.runStarted         = false;
    this.stopRequested      = false;
    const sendId            = ++this.sendSeq;
    this.pendingRunWorkflowId = this.wfManager.currentId;
    this.inputEl.disabled   = true;
    this.syncSendButton();
    this.appendTypingBubble();

    const session = this.activeSession();
    // `attachments` key only added when non-empty — keeps the wire shape
    // unchanged for every workflow that doesn't use this feature.
    const payload: Record<string, unknown> = { message: text, session_id: session.id };
    if (attachments.length > 0) payload.attachments = attachments;

    await this.refreshActiveWebhookPort();
    if (sendId !== this.sendSeq) return;

    const headers: Record<string, string> = { "content-type": "application/json" };
    if (webhook.secret) headers["x-webhook-secret"] = webhook.secret;
    if (webhook.validateTimestamp) headers["x-webhook-timestamp"] = String(Math.floor(Date.now() / 1000));

    let response: Response;
    try {
      const port = this.activeWebhookPort ?? webhook.port;
      response = await fetch(`http://127.0.0.1:${port}${webhook.path}`, {
        method:  "POST",
        headers,
        body:    JSON.stringify(payload),
      });
    } catch {
      if (sendId !== this.sendSeq) return;
      this.failPending("Could not reach the workflow's webhook. Is it still running?", true);
      return;
    }
    if (sendId !== this.sendSeq) return;
    if (!response.ok) {
      this.failPending(describeWebhookRejection(response.status));
      return;
    }

    if (attachments.length > 0) this.syncReadiness(true);

    this.pendingTimer = setTimeout(() => this.showSlowReplyNotice(), SLOW_REPLY_NOTICE_MS);
  }

  /** Neutral progress note on the typing bubble — a slow model is not a failure. */
  private showSlowReplyNotice(): void {
    this.pendingTimer = null;
    const bubble = this.messagesEl.querySelector("#chat-typing-row .chat-bubble");
    if (!bubble || bubble.querySelector(".chat-working-note")) return;
    const note = document.createElement("div");
    note.className   = "chat-working-note";
    note.textContent = "The model is working on your task…";
    bubble.appendChild(note);
    this.scrollIfAtBottom();
  }

  private async handleStop(): Promise<void> {
    if (!this.awaitingReply || this.stopRequested) return;
    this.stopRequested = true;
    this.syncSendButton();
    try {
      await cancelScheduledRun(this.pendingRunWorkflowId);
    } catch (e) {
      this.stopRequested = false;
      this.syncSendButton();
      this.toast(`Could not stop the reply: ${e}`, "error");
      return;
    }
    if (this.replyPending) {
      this.cancelPending();
      this.refreshRunningState();
    }
  }

  private resolvePending(evt: SchedulerStatusEvent): void {
    this.clearPendingTimer();
    this.awaitingReply = false;
    this.replyPending  = false;
    this.refreshRunningState();

    if (evt.status === "error") {
      this.replaceTypingBubbleWithError(evt.last_error ?? "Workflow run failed.", true);
      return;
    }
    const result = evt.last_result as WorkflowResult | null;
    if (!result) { this.removeTypingBubble(); return; }
    if (!result.success) {
      const errLog = result.logs.find(l => l.level === "error");
      this.replaceTypingBubbleWithError(result.error ?? errLog?.message ?? "Workflow run failed.", true);
      return;
    }

    const outputId = this.findOutputNodeId();
    const raw = outputId ? result.node_outputs[outputId] : undefined;
    this.renderAiReply(raw);
  }

  private failPending(message: string, restartRetry = false): void {
    this.clearPendingTimer();
    this.awaitingReply = false;
    this.replyPending  = false; // the request failed, so no event will ever resolve it
    this.refreshRunningState();
    this.replaceTypingBubbleWithError(message, true, restartRetry);
  }

  private cancelPending(): void {
    this.sendSeq++;
    this.clearPendingTimer();
    this.awaitingReply = false;
    this.replyPending  = false;
    this.removeTypingBubble();
  }

  private clearPendingTimer(): void {
    if (this.pendingTimer) { clearTimeout(this.pendingTimer); this.pendingTimer = null; }
  }

  // ── Reply rendering ──────────────────────────────────────────────────────

  private renderAiReply(raw: unknown): void {
    this.removeTypingBubble();

    if (raw === undefined || raw === null) {
      this.appendMessage({
        id: crypto.randomUUID(), role: "ai",
        text: "_Workflow completed but the Output node produced nothing._",
        timestamp: Date.now(),
      });
      this.persist();
      return;
    }

    const obj          = raw as Record<string, unknown>;
    const isMediaBatch = obj["output_type"] === "media_batch";
    const value        = obj["value"];

    if (isMediaBatch && this.isFilesContainer(value)) {
      if (!this.chatSettings.allow_image_responses) {
        this.appendMessage({
          id: crypto.randomUUID(), role: "ai",
          text: "_Image responses are disabled in Workflow Settings._",
          timestamp: Date.now(),
        });
        this.persist();
        return;
      }
      const images = value.files.filter((f): f is ChatImageFile => this.isImageFile(f));
      if (images.length > 0) {
        this.appendMessage({ id: crypto.randomUUID(), role: "ai", images, timestamp: Date.now() });
        this.persist();
        return;
      }
    }

    let text: string;
    if (typeof value === "string")        text = value;
    else if (value === undefined || value === null) text = JSON.stringify(obj, null, 2);
    else                                   text = JSON.stringify(value, null, 2);

    this.appendMessage({ id: crypto.randomUUID(), role: "ai", text, timestamp: Date.now() });
    this.persist();
  }

  private isFilesContainer(value: unknown): value is { files: unknown[] } {
    return !!value && typeof value === "object" && Array.isArray((value as Record<string, unknown>)["files"]);
  }

  private isImageFile(f: unknown): f is ChatImageFile {
    if (!f || typeof f !== "object") return false;
    const o = f as Record<string, unknown>;
    return typeof o["filename"] === "string" && typeof o["data"] === "string"
        && typeof o["mime_type"] === "string" && (o["mime_type"] as string).startsWith("image/");
  }

  // ── Message list rendering ───────────────────────────────────────────────

  private appendMessage(msg: ChatMessage): void {
    this.activeSession().messages.push(msg);
    this.syncStatus();
    this.renderOneMessage(msg);
    this.scrollIfAtBottom();
  }

  private renderMessages(): void {
    this.messagesEl.innerHTML = "";
    const session = this.activeSession();
    for (const m of session.messages) this.renderOneMessage(m);
    this.syncStatus();
    this.messagesEl.scrollTop = this.messagesEl.scrollHeight;
  }

  private renderOneMessage(msg: ChatMessage): void {
    const row = document.createElement("div");
    row.className = `chat-bubble-row chat-bubble-row--${msg.role === "user" ? "user" : "ai"}`;
    row.appendChild(
      msg.images && msg.images.length > 0
        ? this.buildImageBubble(msg.images)
        : this.buildTextBubble(msg.text ?? "", msg.role, msg.attachments)
    );
    this.messagesEl.appendChild(row);
  }

  private buildTextBubble(text: string, role: ChatMessage["role"], attachments?: ChatAttachment[]): HTMLElement {
    const bubble = document.createElement("div");
    bubble.className = role === "user"
      ? "chat-bubble chat-bubble--user"
      : role === "error" ? "chat-bubble chat-bubble--ai chat-bubble--error" : "chat-bubble chat-bubble--ai";

    if (text) {
      const content = document.createElement("div");
      content.innerHTML = this.renderMarkdown(text);
      bubble.appendChild(content);
    }

    for (const att of attachments ?? []) bubble.appendChild(this.buildSentAttachmentChip(att));

    if (!text) return bubble;

    const copyBtn = document.createElement("button");
    copyBtn.className = "chat-bubble-copy";
    copyBtn.textContent = "Copy";
    copyBtn.addEventListener("click", () => {
      void copyWithButtonFeedback(copyBtn, text);
    });
    bubble.appendChild(copyBtn);
    return bubble;
  }

  /** Sent chip: images open in the lightbox, everything else downloads. */
  private buildSentAttachmentChip(att: ChatAttachment): HTMLElement {
    const isImage = att.mime_type.startsWith("image/");
    const chip = document.createElement("button");
    chip.type      = "button";
    chip.className = "chat-attachment-chip";
    const action   = isImage ? "Open" : "Download";
    chip.setAttribute("aria-label", `${action} ${att.filename}`);
    chip.title = `${action} ${att.filename}`;

    const lbl = document.createElement("span");
    lbl.className = "chat-attachment-chip-label";
    lbl.innerHTML = CHAT_ATTACHMENT_FILE_ICON;
    // Filename is user-supplied — inserted as a text node, never as markup.
    lbl.appendChild(document.createTextNode(" " + att.filename));
    chip.appendChild(lbl);

    chip.addEventListener("click", () => {
      if (isImage) this.openLightbox(`data:${att.mime_type};base64,${att.data}`);
      else this.downloadFile(att, "Could not download attachment.");
    });
    return chip;
  }

  private renderMarkdown(text: string): string {
    try {
      return DOMPurify.sanitize(marked.parse(text) as string, CHAT_SANITIZE_CONFIG);
    } catch {
      return DOMPurify.sanitize(`<p>${escapeHtml(text)}</p>`, CHAT_SANITIZE_CONFIG);
    }
  }

  private buildImageBubble(images: ChatImageFile[]): HTMLElement {
    const bubble = document.createElement("div");
    bubble.className = "chat-bubble chat-bubble--ai";
    const grid = document.createElement("div");
    grid.className = images.length > 1 ? "chat-image-grid chat-image-grid--multi" : "chat-image-grid";

    for (const img of images) {
      const src = `data:${img.mime_type};base64,${img.data}`;
      const wrap = document.createElement("div");
      wrap.className = "chat-image-wrap";

      const el = document.createElement("img");
      el.src = src;
      el.alt = img.filename;
      wrap.appendChild(el);
      wrap.addEventListener("click", () => this.openLightbox(src));

      const overlay = document.createElement("div");
      overlay.className = "chat-image-overlay";

      const copyBtn = document.createElement("button");
      copyBtn.title = "Copy image";
      copyBtn.setAttribute("data-tooltip", "Copy image");
      copyBtn.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>`;
      copyBtn.addEventListener("click", (e) => { e.stopPropagation(); this.copyImage(img, copyBtn); });

      const dlBtn = document.createElement("button");
      dlBtn.title = "Download";
      dlBtn.setAttribute("data-tooltip", "Download");
      dlBtn.innerHTML = `<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>`;
      dlBtn.addEventListener("click", (e) => { e.stopPropagation(); this.downloadImage(img); });

      overlay.appendChild(copyBtn);
      overlay.appendChild(dlBtn);
      wrap.appendChild(overlay);
      grid.appendChild(wrap);
    }
    bubble.appendChild(grid);
    return bubble;
  }

  private base64ToBlob(img: ChatAttachment): Blob {
    const bytes = atob(img.data);
    const arr = new Uint8Array(bytes.length);
    for (let i = 0; i < bytes.length; i++) arr[i] = bytes.charCodeAt(i);
    return new Blob([arr], { type: img.mime_type });
  }

  private downloadImage(img: ChatImageFile): void {
    this.downloadFile(img, "Could not download image.", "image");
  }

  private downloadFile(file: ChatAttachment, failMessage: string, fallbackName = "attachment"): void {
    try {
      const url = URL.createObjectURL(this.base64ToBlob(file));
      const a = document.createElement("a");
      a.href = url; a.download = file.filename || fallbackName;
      document.body.appendChild(a); a.click(); a.remove();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
    } catch {
      this.toast(failMessage, "error");
    }
  }

  private async copyImage(img: ChatImageFile, copyBtn: HTMLButtonElement): Promise<void> {
    try {
      if (typeof ClipboardItem === "undefined") throw new Error("ClipboardItem unsupported");
      await navigator.clipboard.write([new ClipboardItem({ [img.mime_type]: this.base64ToBlob(img) })]);
      this.toast("Image copied to clipboard", "success");
    } catch {
      // ClipboardItem unsupported in this webview — fall back to download-only.
      copyBtn.style.display = "none";
      this.downloadImage(img);
    }
  }

  private openLightbox(src: string): void {
    const overlay = document.createElement("div");
    overlay.className = "chat-lightbox";
    const img = document.createElement("img");
    img.src = src;
    overlay.appendChild(img);

    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") close(); };
    const close = () => { overlay.remove(); document.removeEventListener("keydown", onKey); };
    overlay.addEventListener("click", (e) => { if (e.target === overlay) close(); });
    document.addEventListener("keydown", onKey);
    document.body.appendChild(overlay);
  }

  private appendTypingBubble(): void {
    const row = document.createElement("div");
    row.className = "chat-bubble-row chat-bubble-row--ai";
    row.id = "chat-typing-row";
    const bubble = document.createElement("div");
    bubble.className = "chat-bubble chat-bubble--ai";
    bubble.innerHTML = `<div class="chat-typing"><span></span><span></span><span></span></div>`;
    row.appendChild(bubble);
    this.messagesEl.appendChild(row);
    this.scrollIfAtBottom();
  }

  private removeTypingBubble(): void {
    document.getElementById("chat-typing-row")?.remove();
  }

  private replaceTypingBubbleWithError(message: string, withRetry = false, restartRetry = false): void {
    this.removeTypingBubble();
    const row = document.createElement("div");
    row.className = "chat-bubble-row chat-bubble-row--ai";
    const bubble = document.createElement("div");
    bubble.className = "chat-bubble chat-bubble--ai chat-bubble--error";
    bubble.textContent = message;
    if (withRetry) {
      bubble.appendChild(document.createElement("br"));
      const retry = document.createElement("button");
      retry.className = "chat-retry-btn";
      if (restartRetry) {
        retry.textContent = "Restart & Retry";
        retry.addEventListener("click", () => { row.remove(); this.handleRestartAndRetry(); });
      } else {
        retry.textContent = "Retry";
        retry.addEventListener("click", () => { row.remove(); this.handleSend(this.lastSentText, this.lastSentAttachments); });
      }
      bubble.appendChild(retry);
    }
    row.appendChild(bubble);
    this.messagesEl.appendChild(row);
    this.scrollIfAtBottom();
  }

  // ── Sessions ──────────────────────────────────────────────────────────────

  private activeSession(): ChatSession {
    let s = this.store.sessions.find(s => s.id === this.store.activeId);
    if (!s) {
      s = this.newSessionObject();
      this.store.sessions.unshift(s);
      this.store.activeId = s.id;
    }
    return s;
  }

  private newSessionObject(): ChatSession {
    const s: ChatSession = { id: crypto.randomUUID(), name: `Session ${new Date().toLocaleString()}`, messages: [], createdAt: Date.now() };
    this.syncState.set(s.id, { loaded: true, syncedIds: new Set(), metaSynced: false, loading: null });
    return s;
  }

  private syncOf(id: string): SessionSync {
    let sync = this.syncState.get(id);
    if (!sync) {
      sync = { loaded: true, syncedIds: new Set(), metaSynced: true, loading: null };
      this.syncState.set(id, sync);
    }
    return sync;
  }

  /** Legacy localStorage key — read (and cleared) only by the one-time migration below. */
  private storageKey(workflowId: string): string {
    return `aerini_chat_${workflowId}`;
  }

  /** Per-workflow "which session is active" pointer, stored via the existing generic settings table. */
  private activeSessionSettingKey(workflowId: string): string {
    return `chat_active_session:${workflowId}`;
  }

  private messageFromWire(m: ChatMessageWire): ChatMessage {
    return {
      id: m.id,
      role: m.role as ChatMessage["role"],
      text: m.text ?? undefined,
      images: m.images ?? undefined,
      attachments: m.attachments ?? undefined,
      timestamp: m.timestamp,
    };
  }

  private messageToWire(m: ChatMessage): ChatMessageWire {
    return { id: m.id, role: m.role, text: m.text, images: m.images, attachments: m.attachments, timestamp: m.timestamp };
  }

  private sessionMetaWire(s: ChatSession, workflowId: string): ChatSessionMetaWire {
    return { id: s.id, workflow_id: workflowId, name: s.name, created_at: s.createdAt };
  }

  private sessionToWire(s: ChatSession, workflowId: string): ChatSessionWire {
    return { ...this.sessionMetaWire(s, workflowId), messages: s.messages.map((m) => this.messageToWire(m)) };
  }

  /**
   * One-time migration for a workflow that has legacy localStorage chat data
   * but no rows in the backend yet. Reads the old blob, saves each session
   * whole with saveChatSession, then removes the old key. Returns the migrated store, or null if there was nothing to migrate.
   */
  private async migrateLegacyLocalStorage(workflowId: string): Promise<ChatStore | null> {
    let raw: string | null = null;
    try { raw = localStorage.getItem(this.storageKey(workflowId)); } catch { return null; }
    if (!raw) return null;

    let parsed: ChatStore | null = null;
    try {
      const p = JSON.parse(raw) as ChatStore;
      if (p && Array.isArray(p.sessions) && p.sessions.length > 0) parsed = p;
    } catch { /* corrupt legacy blob — nothing worth migrating */ }
    if (!parsed) return null;

    for (const session of parsed.sessions) {
      await saveChatSession(this.sessionToWire(session, workflowId));
      this.syncState.set(session.id, {
        loaded: true, syncedIds: new Set(session.messages.map((m) => m.id)), metaSynced: true, loading: null,
      });
    }
    if (parsed.activeId) {
      await setSetting(this.activeSessionSettingKey(workflowId), parsed.activeId);
    }
    try { localStorage.removeItem(this.storageKey(workflowId)); } catch { /* best-effort cleanup only */ }
    return parsed;
  }

  /**
   * `workflowId` is captured once at the top and threaded through every
   * awaited call below instead of re-reading `wfManager.currentId` after
   * each `await` — if the user switches workflows while this is in flight,
   * every `this.store = ...` assignment below is guarded so a late-resolving
   * load for the OLD workflow can't clobber a newer load that already won.
   *
   * Only the active session's messages are fetched here; the others load
   * when switched to.
   */
  private async loadStoreForCurrentWorkflow(): Promise<void> {
    const workflowId = this.wfManager.currentId;
    const persistent = this.chatSettings.session_persistence !== false;
    const lagging = this.storeWorkflowId !== workflowId;
    if (lagging) this.discardEphemeralSessions();
    await this.persist();
    if (!persistent) {
      if (lagging && this.wfManager.currentId === workflowId) {
        this.cancelPendingSwitch();
        this.store = { sessions: [], activeId: "" };
        this.storeWorkflowId = workflowId;
        this.storePersistent = false;
      }
      return;
    }
    try {
      const metas = await listChatSessionMeta(workflowId);
      if (metas.length > 0) {
        const activeId = (await getSetting(this.activeSessionSettingKey(workflowId))) ?? metas[0].id;
        const sessions: ChatSession[] = metas.map((m) => ({ id: m.id, name: m.name, createdAt: m.created_at, messages: [] }));
        const active = sessions.find((s) => s.id === activeId);
        if (active) active.messages = (await loadChatMessages(active.id)).map((m) => this.messageFromWire(m));
        if (this.wfManager.currentId === workflowId) {
          this.cancelPendingSwitch();
          this.store = { sessions, activeId };
          this.storeWorkflowId = workflowId;
          this.storePersistent = true;
          for (const s of sessions) {
            this.syncState.set(s.id, {
              loaded: s === active, syncedIds: new Set(s.messages.map((m) => m.id)), metaSynced: true, loading: null,
            });
          }
        }
        return;
      }
      const migrated = await this.migrateLegacyLocalStorage(workflowId);
      if (migrated) {
        if (this.wfManager.currentId === workflowId) {
          this.cancelPendingSwitch();
          this.store = migrated;
          this.storeWorkflowId = workflowId;
          this.storePersistent = true;
        }
        return;
      }
    } catch (e) {
      console.error("Aerini: failed to load chat sessions from backend", e);
      this.toast("Couldn't load chat history — check the app's connection to its backend.", "error");
    }
    if (this.wfManager.currentId === workflowId) {
      this.cancelPendingSwitch();
      this.store = { sessions: [], activeId: "" };
      this.storeWorkflowId = workflowId;
      this.storePersistent = true;
    }
  }

  /** Switches the loaded store between written-to-backend and memory-only. Turning off hides sessions that exist only in storage; their rows stay on disk. */
  private setStorePersistent(next: boolean): void {
    if (this.storePersistent === next) return;
    this.storePersistent = next;
    if (next) {
      void this.persist();
      return;
    }
    const switching = this.pendingSwitchId !== null;
    this.cancelPendingSwitch();
    this.store.sessions = this.store.sessions.filter((s) => this.syncOf(s.id).loaded);
    if (switching) {
      this.renderSessionLabel();
      this.renderMessages();
    }
  }

  /** Whether the backend may hold rows for this session. A session with no sync entry counts as stored. */
  private hasStoredRows(id: string): boolean {
    const sync = this.syncState.get(id);
    return !sync || sync.metaSynced || sync.syncedIds.size > 0;
  }

  /** Memory-only sessions of the outgoing store have no stored rows to keep, so their AI Memory is cleared on a best-effort basis. */
  private discardEphemeralSessions(): void {
    if (this.storePersistent) return;
    for (const s of this.store.sessions) {
      if (s.messages.length > 0 && !this.hasStoredRows(s.id)) {
        void clearChatSession(s.id).catch(() => {});
      }
    }
  }

  private deleteStoredSession(id: string): Promise<void> {
    if (!this.storePersistent && !this.hasStoredRows(id)) return Promise.resolve();
    return this.enqueue(() => deleteChatSession(id));
  }

  /** Runs `task` after every earlier chat-history write has finished. A failing task does not block later ones. */
  private enqueue<T>(task: () => Promise<T>): Promise<T> {
    const run = this.persistChain.then(task);
    this.persistChain = run.then(() => undefined, () => undefined);
    return run;
  }

  /**
   * Writes whatever the backend doesn't have yet: each loaded session's
   * unsynced messages, one appendChatMessage call apiece, plus the active-
   * session pointer. Never rejects. A failed write leaves its message
   * unsynced, so the next call retries exactly those messages; the backend
   * treats a repeated message id as the same row, so a retry after an
   * ambiguous failure can't duplicate it.
   */
  private persist(): Promise<void> {
    if (!this.storePersistent) return Promise.resolve();
    const store = this.store;
    const workflowId = this.storeWorkflowId || this.wfManager.currentId;
    return this.enqueue(() => this.flush(store, workflowId));
  }

  private async flush(store: ChatStore, workflowId: string): Promise<void> {
    try {
      for (const s of store.sessions) {
        const sync = this.syncOf(s.id);
        if (!sync.loaded) continue;
        const meta = this.sessionMetaWire(s, workflowId);
        const fresh = s.messages.filter((m) => !sync.syncedIds.has(m.id));
        if (fresh.length === 0 && !sync.metaSynced) {
          await saveChatSessionMeta(meta);
          sync.metaSynced = true;
        }
        for (const m of fresh) {
          await appendChatMessage(meta, this.messageToWire(m));
          sync.syncedIds.add(m.id);
          sync.metaSynced = true;
        }
      }
      if (store.activeId) await setSetting(this.activeSessionSettingKey(workflowId), store.activeId);
      this.persistFailureToasted = false;
    } catch {
      if (!this.persistFailureToasted) {
        this.persistFailureToasted = true;
        this.toast("Chat history isn't saving — check the app's connection to its backend.", "error");
      }
    }
  }

  private loadSessionMessages(s: ChatSession): Promise<void> {
    if (!this.storePersistent) return Promise.resolve();
    const sync = this.syncOf(s.id);
    if (sync.loaded) return Promise.resolve();
    if (!sync.loading) {
      sync.loading = loadChatMessages(s.id)
        .then((wire) => {
          s.messages = wire.map((m) => this.messageFromWire(m));
          sync.syncedIds = new Set(s.messages.map((m) => m.id));
          sync.loaded = true;
        })
        .finally(() => { sync.loading = null; });
    }
    return sync.loading;
  }

  private renderSessionLabel(): void {
    const name = this.activeSession().name;
    this.sessionLabel.textContent = name;
    this.sessionLabel.title = name;
  }

  private renderSessionMenu(): void {
    this.sessionMenu.innerHTML = "";
    for (const s of this.store.sessions) {
      const row = document.createElement("div");
      row.className = "toolbar-dropdown-item chat-session-item";

      const select = document.createElement("button");
      select.type = "button";
      select.className = "chat-session-item-select";
      select.textContent = s.name;
      select.title = s.name;
      select.addEventListener("click", () => this.switchSession(s.id));

      const del = document.createElement("button");
      del.type = "button";
      del.className = "chat-session-item-del";
      del.setAttribute("aria-label", `Delete session ${s.name}`);
      del.innerHTML = `<svg width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>`;
      del.addEventListener("click", (e) => { e.stopPropagation(); this.deleteSession(s.id); });

      row.appendChild(select);
      row.appendChild(del);
      this.sessionMenu.appendChild(row);
    }
    const newBtn = document.createElement("button");
    newBtn.className = "toolbar-dropdown-item chat-session-new";
    newBtn.textContent = "+ New Session";
    newBtn.addEventListener("click", () => this.createNewSession());
    this.sessionMenu.appendChild(newBtn);
  }

  /**
   * Switching to a session whose messages aren't loaded shows a loading
   * state and keeps the current session active until the load succeeds. Only
   * the latest click may complete: an older load that resolves later is
   * dropped, and a failed load leaves the previous session in place.
   */
  private async switchSession(id: string): Promise<void> {
    if (this.awaitingReply) { this.toast("Wait for the current reply before switching sessions.", "info"); return; }
    await this.activateSession(id);
  }

  private async activateSession(id: string): Promise<void> {
    const target = this.store.sessions.find((s) => s.id === id);
    if (!target) return;
    const seq = ++this.switchSeq;
    this.closeSessionMenu();

    if (!this.syncOf(id).loaded) {
      this.pendingSwitchId = id;
      this.showSessionLoading();
      try {
        await this.loadSessionMessages(target);
      } catch (e) {
        if (seq !== this.switchSeq) return;
        console.error("Aerini: failed to load chat session", e);
        this.endSessionLoading();
        this.renderSessionLabel();
        this.renderMessages();
        this.toast("Couldn't load that session — check the app's connection to its backend.", "error");
        return;
      }
      if (seq !== this.switchSeq) return;
      this.endSessionLoading();
    } else {
      this.endSessionLoading();
    }

    this.store.activeId = id;
    this.persist();
    this.renderSessionLabel();
    this.renderMessages();
  }

  private showSessionLoading(): void {
    const note = document.createElement("div");
    note.className = "chat-loading";
    note.setAttribute("role", "status");
    note.textContent = "Loading conversation…";
    this.messagesEl.replaceChildren(note);
    this.messagesEl.setAttribute("aria-busy", "true");
    this.messagesEl.classList.remove("hidden");
    this.statusEl.classList.add("hidden");
    this.syncInputLock();
  }

  /** Clears the loading state; the caller renders whatever comes next. */
  private endSessionLoading(): void {
    this.pendingSwitchId = null;
    this.messagesEl.removeAttribute("aria-busy");
    this.syncInputLock();
  }

  /** Drops any switch still loading, so its result is ignored when it arrives. */
  private cancelPendingSwitch(): void {
    this.switchSeq++;
    this.endSessionLoading();
  }

  private createNewSession(): void {
    if (this.awaitingReply) { this.toast("Wait for the current reply before starting a new session.", "info"); return; }
    this.cancelPendingSwitch();
    const s = this.newSessionObject();
    this.store.sessions.unshift(s);
    this.store.activeId = s.id;
    this.persist();
    this.renderSessionLabel();
    this.renderMessages();
    this.closeSessionMenu();
  }

  private async deleteSession(id: string): Promise<void> {
    if (this.awaitingReply) { this.toast("Wait for the current reply before deleting a session.", "info"); return; }
    if (this.sessionOpBusy) return;
    if (this.store.sessions.length <= 1) { this.toast("Can't delete the only session.", "info"); return; }
    this.sessionOpBusy = true;
    try {
      try {
        await clearChatSession(id);
      } catch (e) {
        console.error("Aerini: clearChatSession failed", e);
        this.toast("Could not clear AI memory on the backend — session was deleted locally.", "error");
      }
      if (this.pendingSwitchId === id) this.cancelPendingSwitch();
      const wasActive = this.store.activeId === id;
      this.store.sessions = this.store.sessions.filter(s => s.id !== id);
      const deletion = this.deleteStoredSession(id);
      this.syncState.delete(id);
      if (wasActive) this.store.activeId = "";

      if (wasActive) {
        await this.activateSession(this.store.sessions[0].id);
      } else if (this.pendingSwitchId === null) {
        this.renderSessionLabel();
        this.renderMessages();
      }
      try {
        await deletion;
      } catch (e) {
        console.error("Aerini: deleteChatSession failed", e);
        this.toast("Could not remove the session from storage — it may reappear after restart.", "error");
      }
      this.persist();
      this.renderSessionMenu();
    } finally {
      this.sessionOpBusy = false;
    }
  }

  private toggleSessionMenu(): void {
    this.renderSessionMenu();
    const open = this.sessionMenu.classList.toggle("open");
    this.sessionBtn?.setAttribute("aria-expanded", String(open));
  }

  private closeSessionMenu(): void {
    this.sessionMenu.classList.remove("open");
    this.sessionBtn?.setAttribute("aria-expanded", "false");
  }

  /**
   * Clears AI Memory for the active session server-side, then starts a fresh
   * local session in its place. (deleteSession(), above, does the equivalent
   * clearChatSession call for the session-menu delete path.)
   */
  private async handleClear(): Promise<void> {
    if (this.sessionOpBusy) return;
    this.sessionOpBusy = true;
    const clearBtn = document.getElementById("btn-chat-clear") as HTMLButtonElement | null;
    const clearLabel = clearBtn?.textContent;
    if (clearBtn) { clearBtn.disabled = true; clearBtn.textContent = "Clearing…"; }
    try {
      if (this.awaitingReply) this.cancelPending();
      this.cancelPendingSwitch();
      const current = this.activeSession();
      try {
        await clearChatSession(current.id);
      } catch (e) {
        console.error("Aerini: clearChatSession failed", e);
        this.toast("Could not clear AI memory on the backend — chat history was cleared locally.", "error");
      }
      const idx = this.store.sessions.findIndex(s => s.id === current.id);
      const fresh = this.newSessionObject();
      fresh.name = current.name;
      this.store.sessions[idx] = fresh;
      this.store.activeId = fresh.id;
      const deletion = this.deleteStoredSession(current.id);
      this.syncState.delete(current.id);
      try {
        await deletion;
      } catch (e) {
        console.error("Aerini: deleteChatSession failed", e);
      }
      this.persist();
      this.renderSessionLabel();
      this.renderMessages();
    } finally {
      if (clearBtn) { clearBtn.disabled = false; clearBtn.textContent = clearLabel ?? "Clear"; }
      this.sessionOpBusy = false;
    }
  }

  // ── Static DOM bindings ──────────────────────────────────────────────────

  private bindStaticEvents(): void {
    document.getElementById("btn-chat-close")?.addEventListener("click", () => this.hide());
    this.startBtn.addEventListener("click", () => this.handleStart());
    document.getElementById("btn-chat-clear")?.addEventListener("click", () => this.handleClear());
    this.sendBtn.addEventListener("click", () => { void (this.awaitingReply ? this.handleStop() : this.handleSend()); });
    this.attachBtn.addEventListener("click", () => this.handleAttachClick());

    this.sessionBtn?.addEventListener("click", (e) => {
      e.stopPropagation();
      this.toggleSessionMenu();
    });
    document.addEventListener("click", () => this.closeSessionMenu());

    this.inputEl.addEventListener("input", () => {
      this.autosizeInput();
      this.syncSendButton();
    });
    this.inputEl.addEventListener("keydown", (e) => {
      if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); if (!this.awaitingReply) this.handleSend(); }
    });
  }

  private autosizeInput(): void {
    this.inputEl.style.height = "auto";
    // scrollHeight excludes the border; the textarea is border-box, so add it back.
    const borders = this.inputEl.offsetHeight - this.inputEl.clientHeight;
    this.inputEl.style.height = `${Math.min(this.inputEl.scrollHeight + borders, 120)}px`;
  }

  private scrollIfAtBottom(): void {
    const threshold = 60;
    const atBottom = this.messagesEl.scrollHeight - this.messagesEl.scrollTop - this.messagesEl.clientHeight < threshold;
    if (atBottom) {
      requestAnimationFrame(() => { this.messagesEl.scrollTop = this.messagesEl.scrollHeight; });
    }
  }
}
