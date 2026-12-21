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

const OLD: SessionCapabilitiesDto = { shell: "available", exec: true, sftp: false, sftpViaExec: false, fileTransferOnly: false };
const NEW: SessionCapabilitiesDto = { shell: "available", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false };

describe("useSessionCapabilities", () => {
  beforeEach(() => {
    query.mockReset();
    listen.mockReset();
  });

  it("sends the query only after the listener exists and lets an event seen before the answer win", async () => {
    let handler: (p: { sessionId: string; capabilities: SessionCapabilitiesDto }) => void = () => {};
    let resolveListen: (fn: () => void) => void = () => {};
    let resolveQuery: (v: SessionCapabilitiesDto) => void = () => {};
    listen.mockImplementation((h) => {
      handler = h;
      return new Promise((r) => (resolveListen = r));
    });
    query.mockImplementation(() => new Promise((r) => (resolveQuery = r)));
    const { result } = renderHook(() => useSessionCapabilities("s1"));
    expect(query).not.toHaveBeenCalled();
    await act(async () => {
      resolveListen(() => {});
    });
    await waitFor(() => expect(query).toHaveBeenCalledTimes(1));
    await act(async () => {
      handler({ sessionId: "s1", capabilities: NEW });
    });
    await act(async () => {
      resolveQuery(OLD);
    });
    expect(result.current).toEqual(NEW);
  });

  it("falls back to assumed capabilities when the listener cannot be registered", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    listen.mockRejectedValue(new Error("no listener"));
    const { result } = renderHook(() => useSessionCapabilities("s1"));
    await waitFor(() =>
      expect(result.current).toEqual({ shell: "unknown", exec: true, sftp: true, sftpViaExec: false, fileTransferOnly: false }),
    );
    expect(query).not.toHaveBeenCalled();
  });

  it("unlistens without error when unmounted before the listener is registered", async () => {
    const unlisten = vi.fn();
    let resolveListen: (fn: () => void) => void = () => {};
    listen.mockImplementation(() => new Promise((r) => (resolveListen = r)));
    query.mockResolvedValue(OLD);
    const { unmount } = renderHook(() => useSessionCapabilities("s1"));
    unmount();
    await act(async () => {
      resolveListen(unlisten);
    });
    expect(unlisten).toHaveBeenCalledTimes(1);
    expect(query).not.toHaveBeenCalled();
  });
});
