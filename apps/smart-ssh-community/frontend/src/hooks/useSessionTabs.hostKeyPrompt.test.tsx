// Issue #2557: the end of one connection attempt leaves the host key question
// of another one open.
import { act, render, renderHook, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { connect } from "../api/api";
import { onHostKeyVerificationNeeded } from "../api/events";
import { HostKeyPromptHost } from "../components/HostKeyPromptHost";
import { testI18n } from "../testI18n";
import { useSessionTabs } from "./useSessionTabs";

vi.mock("../api/api", async () => {
  return (await import("../test/apiMock")).createApiMock({
    connect: vi.fn(),
    confirmHostKey: vi.fn(),
    listSessions: vi.fn(() => Promise.resolve([])),
  });
});

vi.mock("../api/events", async () => {
  const actual = await vi.importActual<Record<string, unknown>>("../api/events");
  return Object.fromEntries(
    Object.keys(actual).map((name) => [name, vi.fn(() => Promise.resolve(() => {}))]),
  );
});

describe("two parallel connection attempts", () => {
  it.each([
    { outcome: "fails", settle: "reject" as const },
    { outcome: "connects", settle: "resolve" as const },
  ])("T16: keeps the other attempt's question when one $outcome", async ({ settle }) => {
    const attempts: { resolve: (id: string) => void; reject: (e: unknown) => void }[] = [];
    vi.mocked(connect).mockImplementation(
      () => new Promise<string>((resolve, reject) => attempts.push({ resolve, reject })),
    );
    let ask: Parameters<typeof onHostKeyVerificationNeeded>[0] = () => {};
    vi.mocked(onHostKeyVerificationNeeded).mockImplementation((handler) => {
      ask = handler;
      return Promise.resolve(() => {});
    });
    render(
      <I18nextProvider i18n={testI18n}>
        <HostKeyPromptHost />
      </I18nextProvider>,
    );
    const { result } = renderHook(() => useSessionTabs());
    act(() => result.current.startConnect({ id: "srv-a", name: "alpha" }));
    act(() => result.current.startConnect({ id: "srv-b", name: "beta" }));
    expect(attempts).toHaveLength(2);

    // The question belongs to the second attempt.
    act(() =>
      ask({
        sessionId: "session-of-beta",
        promptId: 1,
        host: "beta.internal",
        port: 22,
        kind: "unknown",
        fingerprint: "SHA256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        expectedFingerprint: null,
        keyType: null,
        knownKeys: [],
      }),
    );
    await act(async () => {
      if (settle === "resolve") attempts[0].resolve("session-of-alpha");
      else attempts[0].reject({ code: null, message: "no route" });
    });

    expect(screen.getByRole("dialog")).toHaveTextContent("beta.internal:22");
  });
});
