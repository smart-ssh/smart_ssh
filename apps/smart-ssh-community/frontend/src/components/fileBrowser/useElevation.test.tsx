import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { sftpElevationDisable, sftpElevationEnable } from "../../api/api";
import { onElevationAutoDisabled, onElevationRevokedByProfile } from "../../api/events";
import { showToast } from "../../buses/toastBus";
import type { ElevationAutoDisabledEvent as ElevationAutoDisabledPayload } from "../../api/types";
import { I18nextProvider } from "react-i18next";
import { testI18n } from "../../testI18n";
import { useElevation } from "./useElevation";

vi.mock("../../api/api", async () =>
  (await import("../../test/apiMock")).createApiMock({
    sftpElevationDisable: vi.fn(),
    sftpElevationEnable: vi.fn(),
  }),
);

vi.mock("../../api/events", () => ({
  onElevationAutoDisabled: vi.fn(),
  onElevationRevokedByProfile: vi.fn(),
}));
vi.mock("../../buses/toastBus", () => ({ showToast: vi.fn() }));

let revoked: (event: { sessionId: string }) => void = () => {};
let autoDisabled: (event: ElevationAutoDisabledPayload) => void = () => {};

const reload = vi.fn();
const onElevationChange = vi.fn();

const active = (targetUser = "root") => ({
  active: true,
  targetUser,
  sftpServerPath: null,
  elevationAllowed: true,
  fileTransferOnly: false,
  failure: null,
  warning: null,
  runningOperations: [],
  serverLogging: false,
  sudoAuth: null,
  unsafeSftpServerConfirmation: null, unsafeSftpServerAuth: null, unsafeSftpServerKind: null,
});

describe("useElevation", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(sftpElevationDisable).mockResolvedValue({
      disabled: true,
      runningOperations: [],
    });
    vi.mocked(onElevationAutoDisabled).mockImplementation((handler) => {
      autoDisabled = handler;
      return Promise.resolve(() => {});
    });
    vi.mocked(onElevationRevokedByProfile).mockImplementation((handler) => {
      revoked = handler as typeof revoked;
      return Promise.resolve(() => {});
    });
  });

  const setup = () =>
    renderHook(() => useElevation("s1", { onElevationChange, reload }), {
      wrapper: ({ children }) => (
        <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>
      ),
    });

  it("starts in normal mode and closes a leftover channel on mount", async () => {
    const { result } = setup();
    expect(result.current.elevated).toBe(false);
    expect(result.current.channelUser).toBeNull();
    await waitFor(() =>
      expect(sftpElevationDisable).toHaveBeenCalledWith("s1"),
    );
  });

  it("enable success switches the mode, reports it and reloads", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active("admin"));
    const { result } = setup();
    await act(() => result.current.handleToggleElevation("admin"));
    expect(result.current.elevated).toBe(true);
    expect(result.current.channelUser).toBe("admin");
    expect(onElevationChange).toHaveBeenCalledWith("admin");
    expect(reload).toHaveBeenCalledWith("admin");
    expect(result.current.enablingElevation).toBe(false);
  });

  it("enable failure shows the failure state and stays normal", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue({
      active: false,
      targetUser: "root",
      sftpServerPath: null,
      elevationAllowed: true,
      fileTransferOnly: false,
      failure: { kind: "sudoNotAllowed", sudoersLine: "x", detail: null },
    } as never);
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.elevationFailure?.failure?.kind).toBe(
      "sudoNotAllowed",
    );
    expect(result.current.elevated).toBe(false);
    expect(onElevationChange).not.toHaveBeenCalled();
  });

  it("a pending unsafe prompt cannot start anything after a mode change", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: "unsafeEntry" });
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    const staleConfirm = result.current.confirmUnsafePrompt;
    expect(result.current.unsafePrompt).not.toBeNull();

    act(() => result.current.updateElevation(null, true));
    expect(result.current.unsafePrompt).toBeNull();
    await act(() => staleConfirm());
    expect(sftpElevationEnable).toHaveBeenCalledTimes(1);
  });

  it("a confirmation result without a kind opens no prompt and starts nothing", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: null });
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.unsafePrompt).toBeNull();
    expect(result.current.elevated).toBe(false);
    expect(sftpElevationEnable).toHaveBeenCalledTimes(1);
  });

  it("an unsafe sftp-server asks first; the consent is not remembered for the next start", async () => {
    vi.mocked(sftpElevationEnable)
      .mockResolvedValueOnce({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: "unsafeEntry" })
      .mockResolvedValueOnce(active())
      .mockResolvedValueOnce({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: "unsafeEntry" });
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.unsafePrompt).toEqual({ targetUser: "root", path: "/p/sftp-server", sudoAuth: "nopasswd", previousSudoAuth: null, kind: "unsafeEntry", sessionId: "s1", generation: expect.any(Number) });
    expect(result.current.elevated).toBe(false);
    expect(result.current.elevationFailure).toBeNull();

    await act(() => result.current.confirmUnsafePrompt());
    expect(sftpElevationEnable).toHaveBeenLastCalledWith("s1", "root", false, {
      path: "/p/sftp-server",
      sudoAuth: "nopasswd",
      kind: "unsafeEntry",
    });
    expect(result.current.unsafePrompt).toBeNull();
    expect(result.current.elevated).toBe(true);

    await act(() => result.current.handleToggleElevation()); // off
    expect(result.current.elevated).toBe(false);
    await act(() => result.current.handleToggleElevation()); // on again
    expect(sftpElevationEnable).toHaveBeenLastCalledWith("s1", "root", false, null);
    expect(result.current.unsafePrompt).not.toBeNull();
    expect(result.current.elevated).toBe(false);
  });

  it("a second unsafe prompt in the session carries the mode of the previous one", async () => {
    const unsafe = (auth: string) => ({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: auth, unsafeSftpServerKind: "unsafeEntry" });
    vi.mocked(sftpElevationEnable)
      .mockResolvedValueOnce(unsafe("nopasswd"))
      .mockResolvedValueOnce(unsafe("password"));
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.unsafePrompt?.previousSudoAuth).toBeNull();
    await act(() => result.current.confirmUnsafePrompt());
    expect(result.current.unsafePrompt).toMatchObject({ sudoAuth: "password", previousSudoAuth: "nopasswd" });
  });

  it("the unsafe question comes before the stop prompt, and its consent goes along when the stop is confirmed", async () => {
    const running = [{ id: "t1" }] as never;
    vi.mocked(sftpElevationEnable)
      .mockResolvedValueOnce({ ...active(), active: false, unsafeSftpServerConfirmation: "/p/sftp-server", unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: "unsafeEntry" })
      .mockResolvedValueOnce({ ...active(), runningOperations: running })
      .mockResolvedValueOnce(active("www-data"));
    const { result } = setup();
    await act(() => result.current.handleToggleElevation("www-data"));
    expect(result.current.unsafePrompt).not.toBeNull();
    expect(result.current.stopPrompt).toBeNull();

    await act(() => result.current.confirmUnsafePrompt());
    expect(result.current.stopPrompt?.action).toEqual({
      kind: "switch",
      targetUser: "www-data",
      unsafeConsent: { path: "/p/sftp-server", sudoAuth: "nopasswd", kind: "unsafeEntry" },
    });
    await act(() => result.current.confirmStopPrompt());
    expect(sftpElevationEnable).toHaveBeenLastCalledWith("s1", "www-data", true, { path: "/p/sftp-server", sudoAuth: "nopasswd", kind: "unsafeEntry" });
    expect(result.current.elevated).toBe(true);
  });

  it("a stop prompt does not survive a change of connection", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValueOnce({ ...active(), runningOperations: [{ id: "t1" }] as never });
    const { result, rerender } = renderHook(({ id }) => useElevation(id, { onElevationChange, reload }), {
      initialProps: { id: "s1" },
      wrapper: ({ children }) => <I18nextProvider i18n={testI18n}>{children}</I18nextProvider>,
    });
    await act(() => result.current.handleToggleElevation("www-data"));
    expect(result.current.stopPrompt).not.toBeNull();
    rerender({ id: "s2" });
    await waitFor(() => expect(result.current.stopPrompt).toBeNull());
    vi.mocked(sftpElevationEnable).mockClear();
    await act(() => result.current.confirmStopPrompt());
    expect(sftpElevationEnable).not.toHaveBeenCalled();
  });

  it("an open stop prompt is dropped when the mode ends meanwhile", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active());
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    vi.mocked(sftpElevationDisable).mockResolvedValue({ disabled: false, runningOperations: [{ id: "t1" }] as never });
    await act(() => result.current.handleToggleElevation());
    expect(result.current.stopPrompt?.action).toEqual({ kind: "disable" });
    act(() => revoked({ sessionId: "s1" }));
    expect(result.current.elevated).toBe(false);
    expect(result.current.stopPrompt).toBeNull();
    vi.mocked(sftpElevationDisable).mockClear();
    await act(() => result.current.confirmStopPrompt());
    expect(sftpElevationDisable).not.toHaveBeenCalledWith("s1", true);
  });

  it("a stop prompt that arrives after the mode changed is not shown", async () => {
    let resolveEnable!: (v: ReturnType<typeof active>) => void;
    vi.mocked(sftpElevationEnable).mockReturnValueOnce(new Promise((r) => { resolveEnable = r; }));
    const { result } = setup();
    let pending!: Promise<void>;
    act(() => { pending = result.current.handleToggleElevation("www-data"); });
    act(() => revoked({ sessionId: "s1" })); // no-op while not elevated
    await act(async () => {
      // a mode change (generation bump) while the enable call is in flight
      vi.mocked(sftpElevationEnable).mockResolvedValueOnce(active());
      await result.current.handleToggleElevation("root");
    });
    await act(async () => {
      resolveEnable({ ...active(), runningOperations: [{ id: "t1" }] as never });
      await pending;
    });
    expect(result.current.stopPrompt).toBeNull();
  });

  it("an enable call that throws becomes a checkFailed failure", async () => {
    vi.mocked(sftpElevationEnable).mockRejectedValue("net down");
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.elevationFailure?.failure?.kind).toBe("checkFailed");
    expect(result.current.enablingElevation).toBe(false);
  });

  it("disable with running operations asks first and changes nothing", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active());
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    vi.mocked(sftpElevationDisable).mockResolvedValue({
      disabled: false,
      runningOperations: [{ id: "t1" }] as never,
    });
    await act(() => result.current.handleToggleElevation());
    expect(result.current.stopPrompt?.action).toEqual({ kind: "disable" });
    expect(result.current.elevated).toBe(true);
    expect(onElevationChange).not.toHaveBeenCalledWith(null);

    vi.mocked(sftpElevationDisable).mockResolvedValue({
      disabled: true,
      runningOperations: [],
    });
    await act(() => result.current.confirmStopPrompt());
    expect(sftpElevationDisable).toHaveBeenLastCalledWith("s1", true);
    expect(result.current.stopPrompt).toBeNull();
    expect(result.current.elevated).toBe(false);
    expect(reload).toHaveBeenLastCalledWith(null);
  });

  it("an enable that returns after the mode was switched off is discarded", async () => {
    let resolveEnable!: (v: ReturnType<typeof active>) => void;
    vi.mocked(sftpElevationEnable).mockReturnValue(
      new Promise((r) => {
        resolveEnable = r;
      }) as never,
    );
    const { result } = setup();
    let pending!: Promise<void>;
    act(() => {
      pending = result.current.handleToggleElevation();
    });
    act(() => result.current.updateElevation(null));
    await act(async () => {
      resolveEnable(active());
      await pending;
    });
    expect(result.current.elevated).toBe(false);
    expect(reload).not.toHaveBeenCalled();
  });

  // Issue #1193: the backend switched the channel off after inactivity.
  it("leaves elevated mode and shows the persistent toast with the minutes", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active());
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.elevated).toBe(true);
    vi.mocked(sftpElevationDisable).mockClear();
    reload.mockClear();

    act(() => autoDisabled({ sessionId: "s1", minutes: 15 }));

    await waitFor(() => expect(result.current.elevated).toBe(false));
    expect(onElevationChange).toHaveBeenLastCalledWith(null);
    expect(reload).toHaveBeenCalledWith(null);
    // The channel is already gone: no extra disable call.
    expect(sftpElevationDisable).not.toHaveBeenCalled();
    expect(showToast).toHaveBeenCalledWith({
      kind: "info",
      message: expect.stringContaining("15"),
    });
  });

  // Issue #1194: the profile switch was turned off while elevated.
  it("leaves elevated mode when the profile revokes the permission", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active());
    const { result } = setup();
    await act(() => result.current.handleToggleElevation());
    expect(result.current.elevated).toBe(true);
    act(() => revoked({ sessionId: "other" }));
    expect(result.current.elevated).toBe(true);
    act(() => revoked({ sessionId: "s1" }));
    await waitFor(() => expect(result.current.elevated).toBe(false));
    expect(onElevationChange).toHaveBeenLastCalledWith(null);
    expect(showToast).toHaveBeenCalled();
  });

  it("ignores the event of another session or when not elevated", async () => {
    vi.mocked(sftpElevationEnable).mockResolvedValue(active());
    const { result } = setup();
    act(() => autoDisabled({ sessionId: "s1", minutes: 15 }));
    expect(showToast).not.toHaveBeenCalled();
    await act(() => result.current.handleToggleElevation());
    act(() => autoDisabled({ sessionId: "other", minutes: 15 }));
    expect(result.current.elevated).toBe(true);
    expect(showToast).not.toHaveBeenCalled();
  });
});
