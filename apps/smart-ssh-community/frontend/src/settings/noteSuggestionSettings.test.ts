import { beforeEach, describe, expect, it, vi } from "vitest";

const get = vi.fn();
vi.mock("../i18n", () => ({
  settingsStore: vi.fn(() => Promise.resolve({ get })),
  setUiPreference: vi.fn(() => Promise.resolve()),
}));

import { setUiPreference } from "../i18n";
import {
  loadNoteSuggestionOnDisconnect,
  saveNoteSuggestionOnDisconnect,
} from "./noteSuggestionSettings";

beforeEach(() => get.mockReset());

describe("noteSuggestionSettings", () => {
  it("defaults to on for a missing or non-boolean value", async () => {
    get.mockResolvedValueOnce(undefined);
    expect(await loadNoteSuggestionOnDisconnect()).toBe(true);
    get.mockResolvedValueOnce("no");
    expect(await loadNoteSuggestionOnDisconnect()).toBe(true);
  });

  it("is off only for a stored false", async () => {
    get.mockResolvedValueOnce(false);
    expect(await loadNoteSuggestionOnDisconnect()).toBe(false);
    expect(get).toHaveBeenCalledWith("noteSuggestionOnDisconnect");
  });

  it("stores through the UI preference command", async () => {
    await saveNoteSuggestionOnDisconnect(false);
    expect(setUiPreference).toHaveBeenCalledWith("noteSuggestionOnDisconnect", false);
  });
});
