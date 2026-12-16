import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionCapabilitiesDto } from "../api/types";

const query = vi.hoisted(() => vi.fn());
const listen = vi.hoisted(() => vi.fn());
vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({ sessionCapabilities: query }),
);
vi.mock("../api/events", () => ({ onSessionCapabilitiesChanged: listen }));

import { useSessionCapabilities } from "./useSessionCapabilities";

const OLD: SessionCapabilitiesDto = { shell: "available", exec: true, sftp: false, sftpViaExec: false };
const NEW: SessionCapabilitiesDto = { shell: "available", exec: true, sftp: true, sftpViaExec: false };

describe("useSessionCapabilities", () => {
  beforeEach(() => {
    query.mockReset();
    listen.mockReset();
  });

  it("sends the query only after the listener exists and keeps an event seen before the answer", async () => {
    let handler: (p: { sessionId: string; capabilities: SessionCapabilitiesDto }) => void = () => {};
    let resolveListen: (fn: () => void) => void = () => {};
    listen.mockImplementation((h) => {
      handler = h;
      return new Promise((r) => (resolveListen = r));
    });
    query.mockResolvedValue(OLD);
    const { result } = renderHook(() => useSessionCapabilities("s1"));
    expect(query).not.toHaveBeenCalled();
    await act(async () => {
      resolveListen(() => {});
    });
    await act(async () => {
      handler({ sessionId: "s1", capabilities: NEW });
    });
    await waitFor(() => expect(query).toHaveBeenCalledTimes(1));
    expect(result.current).toEqual(NEW);
  });

  it("unlistens without error when unmounted before the listener is registered", async () => {
    const unlisten = vi.fn();
    let resolveListen: (fn: () => void) => void = () => {};
    listen.mockImplementation(() => new Promise((r) => (resolveListen = r)));
    const { unmount } = renderHook(() => useSessionCapabilities("s1"));
    unmount();
    await act(async () => {
      resolveListen(unlisten);
    });
    expect(unlisten).toHaveBeenCalledTimes(1);
    expect(query).not.toHaveBeenCalled();
  });
});
