/* @vitest-environment jsdom */
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

vi.mock("../ipc/workflow", () => ({
  listWorkflows: vi.fn(),
  startScheduledWorkflow: vi.fn(),
  stopScheduledWorkflow: vi.fn(),
  parseSchedulerError: (raw: string) => ({ error_kind: "other", message: raw }),
}));
vi.mock("../run-manager", () => ({ getBgJobs: vi.fn(() => []) }));
vi.mock("../workflow-manager", () => ({ isWorkflowRunning: vi.fn(() => false) }));
vi.mock("../ipc/memory", () => ({ getMemoryBreakdown: vi.fn(), getProcessMemory: vi.fn() }));
vi.mock("../ipc/performance", () => ({ getRecentPerformance: vi.fn() }));
vi.mock("../utils", () => ({ isTauri: () => true, escapeHtml: (s: string) => s }));
vi.mock("../confirm", () => ({ showConfirm: vi.fn() }));

import { mountMonitorPanel, unmountMonitorPanel } from "../panels/MonitorPanel";
import { getMemoryBreakdown, getProcessMemory } from "../ipc/memory";
import { listWorkflows } from "../ipc/workflow";
import { getRecentPerformance } from "../ipc/performance";
import { getBgJobs } from "../run-manager";

describe("MonitorPanel polling", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    document.body.innerHTML = `<div id="monitor-area"></div><div id="zone-monitor"></div>`;
    vi.mocked(listWorkflows).mockResolvedValue([]);
    vi.mocked(getProcessMemory).mockResolvedValue({ current_bytes: 1, peak_bytes: 1 } as never);
  });
  afterEach(() => {
    unmountMonitorPanel();
    vi.useRealTimers();
    vi.clearAllMocks();
  });

  it("a slow tick is not overlapped by the next interval", async () => {
    let release: (v: never[]) => void = () => {};
    vi.mocked(getMemoryBreakdown).mockImplementation(() => new Promise(r => { release = r as never; }));
    mountMonitorPanel();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(vi.mocked(getMemoryBreakdown)).toHaveBeenCalledTimes(1);
    release([]);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(vi.mocked(getMemoryBreakdown).mock.calls.length).toBeGreaterThan(1);
  });

  it("a tick still pending after unmount and remount cannot block the new mount", async () => {
    let release: (v: never[]) => void = () => {};
    vi.mocked(getMemoryBreakdown).mockImplementationOnce(() => new Promise(r => { release = r as never; }));
    vi.mocked(getMemoryBreakdown).mockResolvedValue([]);
    mountMonitorPanel();
    unmountMonitorPanel();
    mountMonitorPanel();
    await vi.advanceTimersByTimeAsync(100);
    expect(vi.mocked(getMemoryBreakdown).mock.calls.length).toBeGreaterThanOrEqual(2);
    release([]);
  });
});

describe("MonitorPanel rows", () => {
  const rowNames = () => Array.from(document.querySelectorAll("#monitor-list .bg-job-name"), el => el.textContent);
  const notice = () => document.getElementById("monitor-list-error")!;

  beforeEach(() => {
    vi.useFakeTimers();
    document.body.innerHTML = `<div id="monitor-area"></div><div id="zone-monitor"></div>`;
    vi.mocked(getProcessMemory).mockResolvedValue({ current_bytes: 1, peak_bytes: 1 } as never);
    vi.mocked(getMemoryBreakdown).mockResolvedValue([]);
    vi.mocked(getRecentPerformance).mockResolvedValue(null);
    vi.mocked(listWorkflows).mockResolvedValue([]);
  });
  afterEach(() => {
    unmountMonitorPanel();
    vi.useRealTimers();
    vi.resetAllMocks();
  });

  it("keeps the last workflow list and says so when a refresh fails", async () => {
    vi.mocked(listWorkflows).mockResolvedValueOnce([{ id: "a", name: "A" }] as never).mockRejectedValue(new Error("db"));
    mountMonitorPanel();
    await vi.advanceTimersByTimeAsync(100);
    expect(notice().classList.contains("hidden")).toBe(true);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(rowNames()).toEqual(["A"]);
    expect(notice().classList.contains("hidden")).toBe(false);
  });

  it("does not claim there are no workflows when the first read fails", async () => {
    vi.mocked(listWorkflows).mockRejectedValue(new Error("db"));
    mountMonitorPanel();
    await vi.advanceTimersByTimeAsync(100);
    expect(notice().classList.contains("hidden")).toBe(false);
    expect(document.getElementById("monitor-list")!.textContent).not.toContain("No workflows yet");
  });

  it("reads a row's last memory figure once per finished run, not on every tick", async () => {
    const job = { id: "a", name: "A", status: "done", startedAt: 0, finishedAt: 1, runCount: 1 };
    vi.mocked(getBgJobs).mockReturnValue([job] as never);
    mountMonitorPanel();
    await vi.advanceTimersByTimeAsync(5_000);
    expect(getRecentPerformance).toHaveBeenCalledTimes(1);
    vi.mocked(getRecentPerformance).mockResolvedValue({ final_bytes: 2048 } as never);
    vi.mocked(getBgJobs).mockReturnValue([{ ...job, finishedAt: 2, runCount: 2 }] as never);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(getRecentPerformance).toHaveBeenCalledTimes(2);
    expect(document.querySelector(".monitor-row:not(.monitor-row--canvas) .monitor-row-mem")!.textContent).toBe("2.0 KB");
  });
});
