// Issue #1974: the path of a file action sits in its own element — escapes,
// letter case and left-to-right isolation — not in the upper-cased label.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import type { AiAction } from "../../api/types";
import type { ChatItem } from "./chatItem";
import { ActionCard } from "./ActionCard";

const apiMocks = vi.hoisted(() => ({ getServer: vi.fn() }));
vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock(apiMocks));

afterEach(() => {
  vi.restoreAllMocks();
  apiMocks.getServer.mockReset();
});

const marks = () => [...screen.getByTestId("action-path").querySelectorAll("[data-control-char]")].map((m) => m.textContent);
const relativeFlag = () => screen.queryByTestId("action-path-relative");
const read = (path: string): AiAction => ({ ReadRemoteFile: { path } });

function renderCard(action: AiAction, onRespond = vi.fn()) {
  const item: Extract<ChatItem, { type: "action" }> = {
    type: "action",
    id: "item-1",
    actionId: "action-1",
    action,
    decision: { Confirm: { reason: "r", code: "c" } },
    responded: false,
    previousNoteContent: null,
    usesStoredSudoPassword: false,
    previousFile: null,
    targetName: null,
    riskAssessment: null,
    riskSecondOpinionPending: false,
    secondOpinionUnavailable: false,
    startedAt: null,
    origin: { kind: "internal" },
  };
  return render(
    <I18nextProvider i18n={testI18n}>
      <ActionCard item={item} onRespond={onRespond} serverId="srv-1" sessionId="session-1" />
    </I18nextProvider>,
  );
}

describe("ActionCard file path (issue #1974)", () => {
  it("shows a read path with its case and escapes in a bdi, outside the label", () => {
    renderCard({ ReadRemoteFile: { path: "/Tmp/A\rb" } });
    const path = screen.getByTestId("action-path");
    expect(path.tagName).toBe("BDI");
    expect(path.getAttribute("dir")).toBe("ltr");
    expect(path.textContent).toBe("/Tmp/A\\rb");
    expect(path.className).toContain("whitespace-pre-wrap");
    expect(path.className).not.toContain("text-label");
  });

  it("shows a write path the same way", () => {
    renderCard({ WriteRemoteFile: { path: "/a​B", content: "x" } });
    expect(screen.getByTestId("action-path").textContent).toBe("/a\\u200bB");
  });

  it("sends approval for the card's original action, not the escaped path", () => {
    const onRespond = vi.fn();
    renderCard({ WriteRemoteFile: { path: "/tmp/a\rb", content: "x" } }, onRespond);
    fireEvent.click(screen.getByRole("button", { name: /execute|ausführen/i }));
    expect(onRespond.mock.calls).toStrictEqual([["action-1", { decision: "approve" }]]);
  });

  it("has no path element for a command", () => {
    renderCard({ SuggestCommand: { command: "uptime" } });
    expect(screen.queryByTestId("action-path")).toBeNull();
  });

  it("highlights a carriage return, but not a literal backslash and r", () => {
    const { unmount } = renderCard(read("/a\rb"));
    expect(screen.getByTestId("action-path").textContent).toBe("/a\\rb");
    expect(marks()).toEqual(["\\r"]);
    unmount();
    renderCard(read("/a\\rb"));
    expect(screen.getByTestId("action-path").textContent).toBe("/a\\rb");
    expect(marks()).toEqual([]);
  });

  it.each([
    ["a trailing space", "/a ", "/a␣", ["␣"]],
    ["leading spaces", "  /a", "␣␣/a", ["␣", "␣"]],
    ["a space before a trailing tab", "/a \t", "/a␣\\t", ["␣", "\\t"]],
    ["a tab", "/a\tb", "/a\\tb", ["\\t"]],
    ["a newline", "/a\nb", "/a\\nb", ["\\n"]],
    ["an inner space", "/a b", "/a b", []],
  ])("marks %s", (_name, path, shown, expected) => {
    renderCard(read(path));
    expect(screen.getByTestId("action-path").textContent).toBe(shown);
    expect(marks()).toEqual(expected);
  });

  it("isolates every segment left-to-right", () => {
    renderCard(read("/אב/גד.txt"));
    const segments = [...screen.getByTestId("action-path").children];
    expect(segments.map((s) => [s.tagName, s.getAttribute("dir"), s.textContent])).toEqual(
      ["/", "אב", "/", "גד.txt"].map((text) => ["BDI", "ltr", text]),
    );
  });

  it("clips stacked combining marks inside the path element", () => {
    renderCard(read(`/a${"\u0301".repeat(40)}`));
    const classes = screen.getByTestId("action-path").className.split(" ");
    expect(classes).toContain("overflow-hidden");
    expect(classes).toContain("isolate");
  });

  it.each(["etc/hosts", "./a", "../a", "~/a", " /a", "C:\\a"])("flags the relative path %j", (path) => {
    renderCard(read(path));
    expect(relativeFlag()?.textContent).toBe("relativer Pfad");
  });

  it("flags a relative write path and no absolute one", () => {
    const { unmount } = renderCard({ WriteRemoteFile: { path: "a", content: "x" } });
    expect(relativeFlag()).not.toBeNull();
    unmount();
    renderCard({ WriteRemoteFile: { path: "/a", content: "x" } });
    expect(relativeFlag()).toBeNull();
  });

  it.each(["C:\\Users\\a", "c:/a", "\\\\host\\share"])("does not flag %j on the local server on Windows", async (path) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    apiMocks.getServer.mockResolvedValue({ isLocal: true });
    renderCard(read(path));
    await waitFor(() => expect(relativeFlag()).toBeNull());
    expect(apiMocks.getServer).toHaveBeenCalledWith("srv-1");
  });

  it.each([
    ["a remote server", () => Promise.resolve({ isLocal: false })],
    ["an unknown server", () => Promise.reject(new Error("no"))],
  ])("keeps a drive path flagged for %s on Windows", async (_name, answer) => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
    vi.spyOn(console, "warn").mockImplementation(() => {});
    apiMocks.getServer.mockImplementation(answer);
    renderCard(read("C:\\a"));
    await act(async () => {});
    expect(apiMocks.getServer).toHaveBeenCalled();
    expect(relativeFlag()).not.toBeNull();
  });
});
