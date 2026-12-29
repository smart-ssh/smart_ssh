import { I18nextProvider } from "react-i18next";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { PendingRequestSettings } from "./PendingRequestSettings";
import * as store from "../settings/pendingRequestSettings";
import * as platform from "../lib/platform";

vi.mock("../settings/pendingRequestSettings", () => ({
  loadPendingRequestSetting: vi.fn(),
  savePendingRequestSetting: vi.fn(),
}));

vi.mock("../lib/platform", async (orig) => ({
  ...(await orig<typeof import("../lib/platform")>()),
  usePlatform: vi.fn(() => "linux"),
}));

function renderSettings() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <PendingRequestSettings />
    </I18nextProvider>,
  );
}

beforeEach(() => {
  vi.mocked(store.loadPendingRequestSetting).mockReset().mockResolvedValue(true);
  vi.mocked(store.savePendingRequestSetting).mockReset().mockResolvedValue();
  vi.mocked(platform.usePlatform).mockReturnValue("linux");
});

describe("PendingRequestSettings", () => {
  it("shows both toggles on, loaded from the store", async () => {
    vi.mocked(store.loadPendingRequestSetting).mockImplementation((key) =>
      Promise.resolve(key === "notifyPendingRequests"),
    );
    renderSettings();
    const boxes = await screen.findAllByRole("checkbox");
    expect(boxes).toHaveLength(2);
    await waitFor(() => expect(boxes[1]).not.toBeChecked());
    expect(boxes[0]).toBeChecked();
  });

  it("saves only the toggled key", async () => {
    renderSettings();
    const boxes = await screen.findAllByRole("checkbox");
    fireEvent.click(boxes[1]);
    await waitFor(() => expect(store.savePendingRequestSetting).toHaveBeenCalledTimes(1));
    expect(store.savePendingRequestSetting).toHaveBeenCalledWith("attentionOnPendingRequests", false);
  });

  it("reverts the toggle and shows the error when saving fails", async () => {
    vi.mocked(store.savePendingRequestSetting).mockRejectedValue(new Error("nope"));
    renderSettings();
    const boxes = await screen.findAllByRole("checkbox");
    fireEvent.click(boxes[0]);
    expect(await screen.findByRole("alert")).toHaveTextContent("nope");
    expect(boxes[0]).toBeChecked();
  });

  it("hides the attention toggle on Android", async () => {
    vi.mocked(platform.usePlatform).mockReturnValue("android");
    renderSettings();
    expect(await screen.findAllByRole("checkbox")).toHaveLength(1);
    expect(store.savePendingRequestSetting).not.toHaveBeenCalled();
  });
});
