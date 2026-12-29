import { beforeEach, describe, expect, it, vi } from "vitest";

const get = vi.fn();
vi.mock("../i18n", () => ({
  settingsStore: vi.fn(() => Promise.resolve({ get })),
  setUiPreference: vi.fn(() => Promise.resolve()),
}));

import { setUiPreference } from "../i18n";
import { loadPendingRequestSetting, savePendingRequestSetting } from "./pendingRequestSettings";

beforeEach(() => get.mockReset());

describe("pendingRequestSettings", () => {
  it("defaults to on for a missing or non-boolean value", async () => {
    get.mockResolvedValueOnce(undefined);
    expect(await loadPendingRequestSetting("notifyPendingRequests")).toBe(true);
    get.mockResolvedValueOnce("no");
    expect(await loadPendingRequestSetting("attentionOnPendingRequests")).toBe(true);
  });

  it("is off only for a stored false", async () => {
    get.mockResolvedValueOnce(false);
    expect(await loadPendingRequestSetting("notifyPendingRequests")).toBe(false);
  });

  it("stores through the UI preference command", async () => {
    await savePendingRequestSetting("attentionOnPendingRequests", false);
    expect(setUiPreference).toHaveBeenCalledWith("attentionOnPendingRequests", false);
  });
});
