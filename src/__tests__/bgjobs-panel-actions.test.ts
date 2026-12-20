/* @vitest-environment jsdom */
import { describe, it, expect, vi, beforeEach } from "vitest";

const mocks = vi.hoisted(() => ({
  getBgJobs: vi.fn(),
  removeBgJob: vi.fn(),
  start: vi.fn(),
  stop: vi.fn(),
}));

vi.mock("../run-manager", () => ({ getBgJobs: mocks.getBgJobs, removeBgJob: mocks.removeBgJob }));
vi.mock("../ipc/workflow", () => ({
  startScheduledWorkflow: mocks.start,
  stopScheduledWorkflow: mocks.stop,
  parseSchedulerError: (raw: string) => {
    try { return JSON.parse(raw); } catch { return { error_kind: "other", message: raw }; }
  },
}));
vi.mock("../sidebar-sections", () => ({ updateActivityBadge: vi.fn(), updateBgRunningState: vi.fn() }));

import { renderBgJobs } from "../panels/BgJobsPanel";
import type { WorkflowManager } from "../workflow-manager";
import type { RunManager } from "../run-manager";

function job(id: string, name: string, status: string) {
  return { id, name, status, startedAt: 1000, finishedAt: 2000, nextRunAt: null };
}

function setup(jobs: ReturnType<typeof job>[], currentId = "wf-current") {
  document.body.innerHTML = `
    <button id="btn-bg-filter" data-filter="all"></button>
    <input id="bg-search" />
    <div id="bg-jobs-list"></div>`;
  mocks.getBgJobs.mockReturnValue(jobs);
  const wfManager = {
    currentId,
    handleLoad: vi.fn().mockResolvedValue(undefined),
    refreshWorkflowList: vi.fn(),
  } as unknown as WorkflowManager & { currentId: string; handleLoad: ReturnType<typeof vi.fn> };
  const runManager = { openHistoryDrawer: vi.fn() } as unknown as RunManager & { openHistoryDrawer: ReturnType<typeof vi.fn> };
  const toast = vi.fn();
  renderBgJobs(wfManager, runManager, "all", "", toast);
  return { wfManager, runManager, toast };
}

const flush = () => new Promise((r) => setTimeout(r, 0));

beforeEach(() => {
  mocks.start.mockReset().mockResolvedValue(undefined);
  mocks.stop.mockReset().mockResolvedValue(undefined);
  mocks.removeBgJob.mockReset();
});

describe("Background Runs list", () => {
  it("keeps the sidebar's filter and search on a redraw that passes none", () => {
    document.body.innerHTML = `
      <button id="btn-bg-filter" data-filter="failed"></button>
      <input id="bg-search" value=" Alpha " />
      <div id="bg-jobs-list"></div>`;
    mocks.getBgJobs.mockReturnValue([job("a", "alpha one", "failed"), job("b", "alpha two", "done"), job("c", "beta", "failed")]);

    renderBgJobs({} as WorkflowManager, {} as RunManager, "all", "");

    const names = [...document.querySelectorAll(".bg-job-name")].map((n) => n.textContent);
    expect(names).toEqual(["alpha one"]);
  });

  it("opens the run history only when the clicked workflow is the one on the canvas", async () => {
    const { wfManager, runManager } = setup([job("wf-a", "A", "done")]);
    (document.querySelector(".bg-job-item") as HTMLElement).click();
    await flush();
    expect(wfManager.handleLoad).toHaveBeenCalledWith("wf-a");
    expect(runManager.openHistoryDrawer).not.toHaveBeenCalled();

    const same = setup([job("wf-a", "A", "done")], "wf-a");
    (document.querySelector(".bg-job-item") as HTMLElement).click();
    await flush();
    expect(same.runManager.openHistoryDrawer).toHaveBeenCalledTimes(1);
  });

  it("restarts on the next port when the configured one is busy and says so", async () => {
    mocks.start
      .mockRejectedValueOnce(JSON.stringify({ error_kind: "port_conflict", port: 3456, held_by_workflow_id: "x", held_by_workflow_name: "Other" }))
      .mockResolvedValueOnce(undefined);
    const { toast } = setup([job("wf-a", "A", "failed")]);

    (document.querySelector(".bg-job-action-restart") as HTMLElement).click();
    await flush();

    expect(mocks.start).toHaveBeenNthCalledWith(2, "wf-a", 3457);
    expect(toast).toHaveBeenCalledWith(expect.stringContaining("Port 3456 was busy"), "info");
  });

  it("reports a failed restart in words, not as raw JSON", async () => {
    mocks.start.mockRejectedValue(JSON.stringify({ error_kind: "not_schedulable" }));
    const { toast } = setup([job("wf-a", "A", "failed")]);

    (document.querySelector(".bg-job-action-restart") as HTMLElement).click();
    await flush();

    expect(toast).toHaveBeenCalledWith(expect.stringContaining("no Schedule, Webhook"), "error");
    expect(toast.mock.calls[0][0]).not.toContain("error_kind");
  });

  it("reports a failed stop and re-enables the button", async () => {
    mocks.stop.mockRejectedValue(JSON.stringify({ error_kind: "other", message: "backend busy" }));
    const { toast } = setup([job("wf-a", "A", "running")]);
    const btn = document.querySelector(".bg-job-action-stop") as HTMLButtonElement;

    btn.click();
    await flush();

    expect(toast).toHaveBeenCalledWith('Could not stop "A": backend busy', "error");
    expect(btn.disabled).toBe(false);
  });
});
