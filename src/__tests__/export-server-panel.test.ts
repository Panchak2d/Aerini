// @vitest-environment jsdom

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";

const core = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => core);

import { showExportServerPanel } from "../export-server-panel";

const toast = vi.fn();
const flush = () => new Promise<void>((r) => setTimeout(r, 0));

const validated = {
  trigger_desc: "Manual",
  credentials: [{ credential_id: "cred-1", env_var_name: "AERINI_CRED_1", node_name: "Mail" }],
  variables: [],
};

function exportResult(secret: string) {
  return { zip_path: "/tmp/p.zip", workflow_name: "My Flow", credentials: [], trigger_desc: "Manual", run_secret_plaintext: secret };
}

interface Handlers { listCredentials: () => Promise<unknown>; generate?: (cmd: string) => Promise<unknown>; save?: () => Promise<unknown> }

function wire(h: Handlers): void {
  core.invoke.mockImplementation((cmd: string) => {
    if (cmd === "validate_workflow_for_export") return Promise.resolve(validated);
    if (cmd === "list_credentials") return h.listCredentials();
    if (cmd === "save_export_zip") return h.save ? h.save() : Promise.resolve("/home/u/aerini-server-My_Flow.zip");
    return h.generate ? h.generate(cmd) : Promise.resolve(exportResult("secret-" + cmd));
  });
}

const overlay = () => document.getElementById("export-server-panel-overlay");
const press = (k: string) => document.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true }));
const q = <T extends HTMLElement>(sel: string) => document.querySelector<T>(sel)!;

async function open(): Promise<void> {
  showExportServerPanel("wf-1", toast);
  await flush();
}

beforeEach(() => { toast.mockReset(); core.invoke.mockReset(); document.body.innerHTML = ""; });
afterEach(() => { document.body.innerHTML = ""; });

describe("export panel while a package is building", () => {
  it("stays_open_on_escape_backdrop_and_close_button_until_the_build_ends", async () => {
    let finish!: (v: unknown) => void;
    wire({ listCredentials: async () => [], generate: () => new Promise((r) => { finish = r; }) });
    await open();
    q("#esp-generate-linux-btn").click();
    expect(q("#esp-generating-linux").hidden).toBe(false);
    expect(q<HTMLButtonElement>(".panel-close-btn").disabled).toBe(true);
    expect(q<HTMLButtonElement>("#esp-generate-docker-btn").disabled).toBe(true);

    press("Escape");
    overlay()!.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    q(".panel-close-btn").click();
    expect(overlay()).not.toBeNull();

    showExportServerPanel("wf-1", toast);
    expect(document.querySelectorAll("#export-server-panel-overlay").length).toBe(1);
    expect(q("#esp-generating-linux")).not.toBeNull();

    finish(exportResult("s1"));
    await flush();
    await flush();
    expect(q<HTMLButtonElement>(".panel-close-btn").disabled).toBe(false);
    press("Escape");
    expect(overlay()).toBeNull();
  });

  it("unlocks_the_panel_when_the_build_fails", async () => {
    wire({ listCredentials: async () => [], generate: () => Promise.reject("disk full") });
    await open();
    q("#esp-generate-docker-btn").click();
    await flush();
    expect(toast).toHaveBeenCalledWith("Export failed: disk full", "error");
    expect(q<HTMLButtonElement>("#esp-generate-docker-btn").disabled).toBe(false);
    press("Escape");
    expect(overlay()).toBeNull();
  });
});

describe("export panel run secrets", () => {
  it("keeps_the_secret_of_every_export_with_the_name_of_its_file", async () => {
    let saved = 0;
    wire({
      listCredentials: async () => [],
      generate: async (cmd) => exportResult(cmd === "generate_server_package" ? "LINUX-SECRET" : "DOCKER-SECRET"),
      save: async () => (++saved === 1 ? "/home/u/aerini-server-My_Flow.zip" : "C:\\out\\aerini-docker-My_Flow.zip"),
    });
    await open();
    q("#esp-generate-linux-btn").click();
    await flush(); await flush();
    q("#esp-generate-docker-btn").click();
    await flush(); await flush();

    const banners = [...document.querySelectorAll(".esp-run-secret-banner")];
    expect(banners.length).toBe(2);
    expect(banners[0].textContent).toContain("LINUX-SECRET");
    expect(banners[0].textContent).toContain("aerini-server-My_Flow.zip");
    expect(banners[1].textContent).toContain("DOCKER-SECRET");
    expect(banners[1].textContent).toContain("aerini-docker-My_Flow.zip");
  });

  it("shows_no_secret_when_the_save_dialog_is_cancelled", async () => {
    wire({ listCredentials: async () => [], save: () => Promise.reject("cancelled") });
    await open();
    q("#esp-generate-linux-btn").click();
    await flush(); await flush();
    expect(document.querySelector(".esp-run-secret-banner")).toBeNull();
    expect(q<HTMLButtonElement>("#esp-generate-linux-btn").disabled).toBe(false);
  });
});

describe("export panel credential status", () => {
  it("marks_a_stored_credential_filled_and_a_missing_one_empty", async () => {
    wire({ listCredentials: async () => [{ id: "cred-1", name: "Mail" }] });
    await open();
    expect(q("#esp-pane-linux .esp-cred-ok")).not.toBeNull();
    expect(q("#esp-pane-linux").textContent).not.toContain("Fill the credentials");

    document.body.innerHTML = "";
    wire({ listCredentials: async () => [] });
    await open();
    expect(q("#esp-pane-linux .esp-cred-warn")).not.toBeNull();
    expect(q("#esp-pane-linux").textContent).toContain("Fill the credentials");
  });

  it("says_the_status_is_unknown_when_the_credential_list_cannot_be_read", async () => {
    wire({ listCredentials: () => Promise.reject("keychain locked") });
    await open();
    const pane = q("#esp-pane-linux");
    expect(pane.querySelector(".esp-cred-warn")).toBeNull();
    expect(pane.querySelector(".esp-cred-row--empty")).toBeNull();
    expect(pane.textContent).not.toContain("Fill the credentials");
    expect(pane.textContent).toContain("status is unknown");
  });
});
