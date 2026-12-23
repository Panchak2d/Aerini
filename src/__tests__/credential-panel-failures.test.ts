// @vitest-environment jsdom

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import type { CredentialEntry } from "../ipc/credentials";

const credMock = vi.hoisted(() => ({
  listCredentials:       vi.fn(),
  listCredentialUsage:   vi.fn(),
  getCredentialMetadata: vi.fn(),
  saveCredential:        vi.fn(),
  deleteCredential:      vi.fn(),
  listCredentialModels:  vi.fn(),
  exportEncryptionKey:   vi.fn(),
}));
vi.mock("../ipc/credentials", () => credMock);

const confirmMock = vi.hoisted(() => ({ showConfirm: vi.fn() }));
vi.mock("../confirm", () => ({ showConfirm: confirmMock.showConfirm }));

const providersMock = vi.hoisted(() => ({
  listProviderModels: vi.fn(),
  probeOllama:        vi.fn(),
  pullOllamaModel:    vi.fn(),
  cancelOllamaPull:   vi.fn(),
}));
vi.mock("../ipc/providers", async () => {
  const actual = await vi.importActual<typeof import("../ipc/providers")>("../ipc/providers");
  return {
    ...actual,
    listProviderModels: providersMock.listProviderModels,
    probeOllama:        providersMock.probeOllama,
    pullOllamaModel:    providersMock.pullOllamaModel,
    cancelOllamaPull:   providersMock.cancelOllamaPull,
  };
});

import { CredentialPanel, isLoopbackBaseUrl } from "../panels/CredentialPanel";

function entry(id: string, name: string, cred_type = "api_key"): CredentialEntry {
  return { id, name, cred_type };
}

async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

beforeEach(() => {
  document.body.innerHTML = "";
  credMock.listCredentials.mockReset().mockResolvedValue([]);
  credMock.listCredentialUsage.mockReset().mockResolvedValue({});
  credMock.getCredentialMetadata.mockReset().mockResolvedValue(null);
  credMock.saveCredential.mockReset().mockResolvedValue(undefined);
  credMock.deleteCredential.mockReset().mockResolvedValue(undefined);
  credMock.listCredentialModels.mockReset().mockResolvedValue([]);
  credMock.exportEncryptionKey.mockReset().mockResolvedValue("KEY-BASE64");
  confirmMock.showConfirm.mockReset().mockResolvedValue(true);
  providersMock.listProviderModels.mockReset().mockResolvedValue([]);
  providersMock.probeOllama.mockReset().mockResolvedValue({ ollama: false, version: null, loopback: true, reason: "not_ollama" });
  providersMock.pullOllamaModel.mockReset();
  providersMock.cancelOllamaPull.mockReset().mockResolvedValue(undefined);
});

describe("CredentialPanel — failed reads", () => {
  it("shows a retryable error instead of the empty state when the credential list cannot be read", async () => {
    credMock.listCredentials.mockRejectedValueOnce(new Error("keychain locked"));
    const panel = new CredentialPanel();
    await panel.show();
    await flush();

    expect(document.body.textContent).not.toContain("No credentials yet");
    expect(document.querySelector(".cred-empty-state")?.textContent).toContain("keychain locked");

    credMock.listCredentials.mockResolvedValue([entry("k1", "Key One")]);
    document.getElementById("cred-retry")!.click();
    await flush();
    expect(document.querySelectorAll(".cred-item")).toHaveLength(1);
    expect(document.getElementById("cred-retry")).toBeNull();
  });

  it("does not claim a credential is unused when the usage read fails", async () => {
    credMock.listCredentials.mockResolvedValue([entry("k1", "Key One")]);
    credMock.listCredentialUsage.mockRejectedValue(new Error("db busy"));
    const panel = new CredentialPanel();
    await panel.show();
    await flush();

    const usage = document.querySelector(".cred-item-usage")!;
    expect(usage.textContent).toBe("Usage unknown");
    expect(usage.classList.contains("unused")).toBe(false);
  });

  it("refuses to open the editor when the saved metadata cannot be read, so Save cannot erase it", async () => {
    credMock.listCredentials.mockResolvedValue([entry("k1", "Key One")]);
    credMock.getCredentialMetadata.mockRejectedValue(new Error("db busy"));
    const panel = new CredentialPanel();
    await panel.show();
    await flush();

    document.querySelector<HTMLButtonElement>(".cred-item-edit")!.click();
    await flush();

    expect(confirmMock.showConfirm).toHaveBeenCalledWith(expect.stringContaining("db busy"));
    expect(document.getElementById("cred-id")!.hasAttribute("readonly")).toBe(false);
    expect(document.getElementById("cred-save")!.textContent).toBe("Save Credential");
  });
});

describe("CredentialPanel — Ollama probe while typing", () => {
  beforeEach(() => { vi.useFakeTimers(); });
  afterEach(() => { vi.useRealTimers(); });

  async function type(id: string, value: string, event: "input" | "change"): Promise<void> {
    const inp = document.getElementById(id) as HTMLInputElement;
    inp.value = value;
    inp.dispatchEvent(new Event(event, { bubbles: true }));
    await vi.advanceTimersByTimeAsync(300);
  }

  it("sends nothing to a remote server until the user leaves the field, then probes with the typed secret", async () => {
    const panel = new CredentialPanel();
    await panel.show();
    await vi.advanceTimersByTimeAsync(0);

    await type("cred-meta-provider", "local", "input");
    await type("cred-value", "typed-secret", "input");
    await type("cred-meta-base-url", "http://models.exam", "input");
    await type("cred-meta-base-url", "http://models.example.com:11434/v1", "input");
    expect(providersMock.probeOllama).not.toHaveBeenCalled();

    await type("cred-meta-base-url", "http://models.example.com:11434/v1", "change");
    expect(providersMock.probeOllama).toHaveBeenCalledTimes(1);
    expect(providersMock.probeOllama).toHaveBeenLastCalledWith({
      provider: "local", base_url: "http://models.example.com:11434/v1", api_key: "typed-secret",
    });
  });

  it("recognises this computer's addresses and nothing that merely starts with them", () => {
    expect(isLoopbackBaseUrl("http://localhost:11434/v1")).toBe(true);
    expect(isLoopbackBaseUrl("http://127.0.0.1:1234")).toBe(true);
    expect(isLoopbackBaseUrl("http://[::1]:1234")).toBe(true);
    expect(isLoopbackBaseUrl("http://localhost.example.com")).toBe(false);
    expect(isLoopbackBaseUrl("http://127.0.0.1.example.com")).toBe(false);
    expect(isLoopbackBaseUrl("localhost:11434")).toBe(false);
    expect(isLoopbackBaseUrl("")).toBe(false);
  });
});
