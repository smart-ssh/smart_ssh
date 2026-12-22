import { I18nextProvider } from "react-i18next";
import { render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { SessionsAndDataSettings } from "./SessionsAndDataSettings";
import * as api from "../api/api";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    getChatSessionRetentionDays: vi.fn(),
    setChatSessionRetentionDays: vi.fn(),
    getElevatedIdleTimeout: vi.fn(() => Promise.resolve(0)),
    setElevatedIdleTimeout: vi.fn(),
  }),
);

vi.mock("../settings/pendingRequestSettings", () => ({
  loadPendingRequestSetting: vi.fn(() => Promise.resolve(true)),
  savePendingRequestSetting: vi.fn(() => Promise.resolve()),
}));

vi.mock("../settings/noteSuggestionSettings", () => ({
  loadNoteSuggestionOnDisconnect: vi.fn(() => Promise.resolve(true)),
  saveNoteSuggestionOnDisconnect: vi.fn(() => Promise.resolve()),
}));

vi.mock("../settings/autoReconnectSettings", async (orig) => ({
  ...(await orig<typeof import("../settings/autoReconnectSettings")>()),
  loadAutoReconnectSeconds: vi.fn(() => Promise.resolve(30 as const)),
  saveAutoReconnectSeconds: vi.fn(() => Promise.resolve()),
}));

function renderCategory() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <SessionsAndDataSettings />
    </I18nextProvider>,
  );
}

describe("SessionsAndDataSettings", () => {
  it("renders nothing until the retention value has loaded, then all five sections", async () => {
    let resolve: (value: number | null) => void = () => {};
    vi.mocked(api.getChatSessionRetentionDays).mockReturnValue(
      new Promise((r) => {
        resolve = r;
      }),
    );
    const { container } = renderCategory();
    expect(container).toBeEmptyDOMElement();
    expect(screen.queryByRole("group")).not.toBeInTheDocument();

    resolve(null);
    expect(await screen.findAllByRole("group")).toHaveLength(5);
  });

  it("stays empty when the retention value fails to load", async () => {
    vi.mocked(api.getChatSessionRetentionDays).mockRejectedValue(new Error("boom"));
    const { container } = renderCategory();
    await waitFor(() => expect(api.getChatSessionRetentionDays).toHaveBeenCalled());
    expect(container).toBeEmptyDOMElement();
  });

  it("passes a stored retention value to the retention section", async () => {
    vi.mocked(api.getChatSessionRetentionDays).mockResolvedValue(14);
    renderCategory();
    const field = await screen.findByRole("spinbutton", { name: /./ });
    expect(field).toHaveValue(14);
    expect(screen.getAllByRole("checkbox")[0]).toBeChecked();
  });
});
