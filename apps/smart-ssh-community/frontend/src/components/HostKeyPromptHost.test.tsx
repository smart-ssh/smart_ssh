// Issue #2557: each host key question stands on its own.
import { act, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { confirmHostKey } from "../api/api";
import { onHostKeyVerificationNeeded } from "../api/events";
import type { HostKeyVerificationNeededEvent } from "../api/types";
import { testI18n } from "../testI18n";
import { TRUST_ENABLE_DELAY_MS } from "./HostKeyDialog";
import { HostKeyPromptHost } from "./HostKeyPromptHost";
import { clickDisabled } from "../test/clickDisabled";

vi.mock("../api/api", async () => {
  return (await import("../test/apiMock")).createApiMock({ confirmHostKey: vi.fn() });
});
vi.mock("../api/events", () => ({
  onHostKeyVerificationNeeded: vi.fn(() => Promise.resolve(() => {})),
  onHostKeyVerificationEnded: vi.fn(() => Promise.resolve(() => {})),
}));

const question = (sessionId: string, promptId: number): HostKeyVerificationNeededEvent => ({
  sessionId,
  promptId,
  host: `${sessionId}.internal`,
  port: 22,
  kind: "unknown",
  fingerprint: "SHA256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  expectedFingerprint: null,
  keyType: null,
  knownKeys: [],
});

/** Renders the host and returns the way to deliver a backend question. */
async function renderHost() {
  let deliver: (event: HostKeyVerificationNeededEvent) => void = () => {};
  vi.mocked(onHostKeyVerificationNeeded).mockImplementation((handler) => {
    deliver = handler;
    return Promise.resolve(() => {});
  });
  render(
    <I18nextProvider i18n={testI18n}>
      <HostKeyPromptHost />
    </I18nextProvider>,
  );
  await act(async () => {});
  return (event: HostKeyVerificationNeededEvent) => act(() => deliver(event));
}

const trust = () => screen.getByRole("button", { name: "Vertrauen" });
const wait = (ms: number) => act(() => vi.advanceTimersByTime(ms));

describe("HostKeyPromptHost: one dialog per question", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(confirmHostKey).mockResolvedValue(undefined);
    vi.useFakeTimers();
  });
  afterEach(() => vi.useRealTimers());

  it("T14: does not answer a second question that arrives between two clicks", async () => {
    const ask = await renderHost();
    await ask(question("a", 1));
    await wait(TRUST_ENABLE_DELAY_MS);
    await act(async () => {
      fireEvent.click(trust());
    });
    await ask(question("b", 2));
    // The second click of a double click: the button is not enabled yet.
    clickDisabled(trust());

    expect(screen.getByTestId("host-key-address")).toHaveTextContent("b.internal:22");
    expect(confirmHostKey).toHaveBeenCalledTimes(1);
    expect(confirmHostKey).toHaveBeenCalledWith("a", 1, { decision: "trust" });
  });

  it("T14: disables trust again for a question that replaces the shown one", async () => {
    const ask = await renderHost();
    await ask(question("a", 1));
    await wait(TRUST_ENABLE_DELAY_MS);
    const first = screen.getByRole("dialog");
    expect(trust()).toBeEnabled();

    // Same host and key, a new prompt of the same session.
    await ask(question("a", 2));

    expect(screen.getByRole("dialog")).not.toBe(first);
    expect(trust()).toBeDisabled();
    await wait(TRUST_ENABLE_DELAY_MS - 1);
    expect(trust()).toBeDisabled();
    await wait(1);
    await act(async () => {
      fireEvent.click(trust());
    });
    expect(confirmHostKey).toHaveBeenCalledWith("a", 2, { decision: "trust" });
  });
});
