// Issue #1719: the risk switches are read through backend commands, never from
// `settings.json`. The fail-safe for a missing or non-boolean value
// (Spec 0092, T16) is Rust-tested (`red_risk_always_confirm_from_stored`).
import { describe, expect, it, vi } from "vitest";

const storeGet = vi.fn();
const storeSet = vi.fn();
const storeSave = vi.fn();

const invokeMock = vi.fn();
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    setRiskSecondOpinionSettings: (enabled: boolean, providerId: string | null) =>
      invokeMock("set_risk_second_opinion_settings", { enabled, providerId }),
    setRedRiskAlwaysConfirm: (value: boolean) =>
      invokeMock("set_red_risk_always_confirm", { value }),
    getRedRiskAlwaysConfirm: () => invokeMock("get_red_risk_always_confirm"),
    getRiskSecondOpinionSettings: () => invokeMock("get_risk_second_opinion_settings"),
  }),
);

vi.mock("../i18n", () => ({
  settingsStore: () => Promise.resolve({ get: storeGet, set: storeSet, save: storeSave }),
}));

// Import erst NACH dem Mock, damit `settingsStore` bereits ersetzt ist.
const {
  loadRedRiskAlwaysConfirm,
  loadRiskClassifierSettings,
  saveRedRiskAlwaysConfirm,
  saveRiskClassifierSettings,
} = await import("./riskSettings");

describe("loading goes through backend commands (issue #1719)", () => {
  it("loadRedRiskAlwaysConfirm returns what the backend reports and never reads the store", async () => {
    invokeMock.mockClear();
    invokeMock.mockResolvedValueOnce(false);
    expect(await loadRedRiskAlwaysConfirm()).toBe(false);
    expect(invokeMock).toHaveBeenCalledWith("get_red_risk_always_confirm");
    expect(storeGet).not.toHaveBeenCalled();
  });

  it("loadRedRiskAlwaysConfirm rejects when the backend cannot read the setting", async () => {
    invokeMock.mockRejectedValueOnce({ message: "x", code: "SECURITY_SETTINGS_FAILED" });
    await expect(loadRedRiskAlwaysConfirm()).rejects.toMatchObject({
      code: "SECURITY_SETTINGS_FAILED",
    });
  });

  it("loadRiskClassifierSettings returns the backend values and never reads the store", async () => {
    invokeMock.mockClear();
    invokeMock.mockResolvedValueOnce({ enabled: true, providerId: "p-1" });
    expect(await loadRiskClassifierSettings()).toEqual({ enabled: true, providerId: "p-1" });
    expect(invokeMock).toHaveBeenCalledWith("get_risk_second_opinion_settings");
    expect(storeGet).not.toHaveBeenCalled();
  });
});

describe("saving goes through backend commands (issue #856)", () => {
  it("saveRedRiskAlwaysConfirm invokes the command and never writes the store", async () => {
    invokeMock.mockClear();
    await saveRedRiskAlwaysConfirm(false);
    expect(invokeMock).toHaveBeenCalledWith("set_red_risk_always_confirm", { value: false });
    expect(storeSet).not.toHaveBeenCalled();
    expect(storeSave).not.toHaveBeenCalled();
  });

  it("saveRiskClassifierSettings invokes the command and never writes the store", async () => {
    invokeMock.mockClear();
    await saveRiskClassifierSettings({ enabled: true, providerId: "p-1" });
    expect(invokeMock).toHaveBeenCalledWith("set_risk_second_opinion_settings", {
      enabled: true,
      providerId: "p-1",
    });
    expect(storeSet).not.toHaveBeenCalled();
    expect(storeSave).not.toHaveBeenCalled();
  });

  it("propagates a backend rejection to the caller", async () => {
    invokeMock.mockRejectedValueOnce({ message: "x", code: "RISK_SETTINGS_PROVIDER_UNKNOWN" });
    await expect(
      saveRiskClassifierSettings({ enabled: true, providerId: "gone" }),
    ).rejects.toMatchObject({ code: "RISK_SETTINGS_PROVIDER_UNKNOWN" });
  });
});
