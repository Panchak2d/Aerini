/* @vitest-environment jsdom */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
  convertFileSrc: vi.fn((p: string) => p),
}));

const wf = vi.hoisted(() => ({
  getScheduledJob: vi.fn(),
  cancelScheduledRun: vi.fn(),
  clearChatSession: vi.fn(),
}));
vi.mock("../ipc/workflow", () => ({
  startScheduledWorkflow: vi.fn(),
  stopScheduledWorkflow: vi.fn(),
  getScheduledJobs: vi.fn().mockResolvedValue([]),
  getScheduledJob: wf.getScheduledJob,
  cancelScheduledRun: wf.cancelScheduledRun,
  parseSchedulerError: (raw: string) => {
    try { return JSON.parse(raw); } catch { return { error_kind: "other", message: raw }; }
  },
  clearChatSession: wf.clearChatSession,
  getSetting: vi.fn(),
  setSetting: vi.fn(),
}));

vi.mock("../ipc/chat", () => ({
  listChatSessionMeta: vi.fn().mockResolvedValue([]),
  loadChatMessages: vi.fn().mockResolvedValue([]),
  appendChatMessage: vi.fn(),
  saveChatSessionMeta: vi.fn(),
  saveChatSession: vi.fn(),
  deleteChatSession: vi.fn(),
}));

import { ChatPanel } from "../panels/ChatPanel";
import type { Canvas } from "../canvas/Canvas";
import type { WorkflowManager } from "../workflow-manager";
import type { RunManager } from "../run-manager";
import type { SchedulerStatusEvent } from "../ipc/events";

const CHAT_PANEL_HTML = `
  <div id="chat-panel">
    <div class="chat-panel-header">
      <div class="chat-session-wrap" id="chat-session-wrap">
        <button class="chat-session-btn" id="chat-session-btn"><span id="chat-session-label">Session</span></button>
        <div class="toolbar-dropdown-menu" id="chat-session-menu"></div>
      </div>
      <button class="drawer-btn" id="btn-chat-clear">Clear</button>
      <button class="drawer-btn" id="btn-chat-close">×</button>
    </div>
    <div class="chat-status hidden" id="chat-status" data-layout="banner">
      <p class="chat-status-text" id="chat-status-text">Start this workflow to begin chatting</p>
      <button class="btn-primary chat-status-btn" id="btn-chat-start">Start</button>
    </div>
    <div class="chat-messages" id="chat-messages"></div>
    <div class="chat-input-row">
      <button class="chat-attach-btn hidden" id="chat-attach-btn" disabled></button>
      <textarea id="chat-input" class="chat-input" rows="1" disabled></textarea>
      <button class="chat-send-btn" id="chat-send-btn" disabled></button>
    </div>
    <div class="chat-branding-footer" id="chat-branding-footer">Built with Aerini</div>
  </div>
`;


type PanelInternals = {
  onSchedulerStatus(evt: SchedulerStatusEvent): void;
  handleSend(overrideText?: string): Promise<void>;
  handleStop(): Promise<void>;
  deleteSession(id: string): Promise<void>;
  store: { sessions: unknown[]; activeId: string };
  awaitingReply: boolean;
};

function makePanel(webhookConfig: Record<string, unknown> = { port: 3456, path: "/webhook" }): PanelInternals {
  document.body.innerHTML = CHAT_PANEL_HTML;
  const canvas = {
    nodes: new Map([["n1", { data: { node_type_id: "webhook", config: webhookConfig } }]]),
  } as unknown as Canvas;
  const wfManager = { currentId: "wf1", chatSettings: {} } as unknown as WorkflowManager;
  const runManager = { addRunStateListener: vi.fn() } as unknown as RunManager;
  return new ChatPanel(canvas, wfManager, vi.fn(), runManager) as unknown as PanelInternals;
}

function statusEvent(status: string, lastResult: unknown = null): SchedulerStatusEvent {
  return {
    workflow_id: "wf1", workflow_name: "wf", status, run_count: 1,
    last_run_at: null, next_run_at: null, last_error: null,
    last_result: lastResult as SchedulerStatusEvent["last_result"],
  };
}

function okRun() {
  return { success: true, logs: [], node_outputs: {}, execution_id: "e", workflow_id: "wf1" };
}

const fetchMock = () => fetch as unknown as ReturnType<typeof vi.fn>;

describe("ChatPanel send path", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: true, status: 200 }));
    wf.getScheduledJob.mockReset().mockResolvedValue(null);
    wf.cancelScheduledRun.mockReset().mockResolvedValue(undefined);
    wf.clearChatSession.mockReset().mockResolvedValue(undefined);
  });
  afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });

  it("posts to a path typed without a leading slash and with spaces, with the secret and timestamp headers", async () => {
    const p = makePanel({ port: 3456, path: " chat ", secret: "s3cret", validate_timestamp: true });
    p.onSchedulerStatus(statusEvent("waiting"));
    await p.handleSend("hello");

    const [url, init] = fetchMock().mock.calls[0];
    expect(url).toBe("http://127.0.0.1:3456/chat");
    expect(init.headers["x-webhook-secret"]).toBe("s3cret");
    expect(init.headers["x-webhook-timestamp"]).toMatch(/^\d{10}$/);
  });

  it("sends no secret or timestamp header when the Webhook has neither", async () => {
    const p = makePanel();
    p.onSchedulerStatus(statusEvent("waiting"));
    await p.handleSend("hello");

    expect(Object.keys(fetchMock().mock.calls[0][1].headers)).toEqual(["content-type"]);
  });

  it("ends the pending reply with the status when the Webhook answers 401, with no restart offer", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({ ok: false, status: 401 }));
    const p = makePanel();
    p.onSchedulerStatus(statusEvent("waiting"));
    await p.handleSend("hello");

    expect(document.getElementById("chat-typing-row")).toBeNull();
    expect(document.querySelector(".chat-bubble--error")?.textContent).toContain("HTTP 401");
    expect(document.querySelector(".chat-bubble--error")?.textContent).toContain("wrong secret");
    expect(document.querySelector(".chat-retry-btn")?.textContent).not.toContain("Restart");
    expect(p.awaitingReply).toBe(false);
  });

  it("does not post when Stop is pressed while the active port is still being read", async () => {
    let release!: (v: null) => void;
    wf.getScheduledJob.mockReturnValue(new Promise<null>((r) => { release = r; }));
    const p = makePanel();
    p.onSchedulerStatus(statusEvent("waiting"));

    const sending = p.handleSend("hello");
    await p.handleStop();
    release(null);
    await sending;

    expect(fetch).not.toHaveBeenCalled();
    expect(document.getElementById("chat-typing-row")).toBeNull();
  });

  it("ignores a waiting event until the run has started, then answers from the run's closing event", async () => {
    const p = makePanel();
    p.onSchedulerStatus(statusEvent("waiting"));
    await p.handleSend("hello");

    p.onSchedulerStatus(statusEvent("waiting"));
    expect(p.awaitingReply).toBe(true);
    expect(document.getElementById("chat-typing-row")).not.toBeNull();

    p.onSchedulerStatus(statusEvent("running"));
    p.onSchedulerStatus(statusEvent("waiting", okRun()));
    expect(p.awaitingReply).toBe(false);
  });
});

describe("ChatPanel session deletion", () => {
  beforeEach(() => {
    wf.clearChatSession.mockReset().mockResolvedValue(undefined);
  });

  const session = (id: string) => ({ id, name: id, messages: [], createdAt: Date.now() });

  it("keeps the sessions and the pending reply when a delete is requested while a reply is awaited", async () => {
    const p = makePanel();
    p.store = { sessions: [session("s1"), session("s2")], activeId: "s1" };
    p.awaitingReply = true;

    await p.deleteSession("s1");

    expect(wf.clearChatSession).not.toHaveBeenCalled();
    expect(p.store.sessions).toHaveLength(2);
  });

  it("deletes one session when two deletes start together, leaving one session", async () => {
    const p = makePanel();
    p.store = { sessions: [session("s1"), session("s2")], activeId: "s1" };

    await Promise.all([p.deleteSession("s1"), p.deleteSession("s2")]);

    expect(p.store.sessions).toHaveLength(1);
    expect(wf.clearChatSession).toHaveBeenCalledTimes(1);
  });
});
