// Issue #1974: the path of a file action sits in its own element — escapes,
// letter case and left-to-right isolation — not in the upper-cased label.
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import type { AiAction } from "../../api/types";
import type { ChatItem } from "./chatItem";
import { ActionCard } from "./ActionCard";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock({}));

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
    expect(onRespond).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(onRespond.mock.calls[0])).not.toContain("\\r");
  });

  it("has no path element for a command", () => {
    renderCard({ SuggestCommand: { command: "uptime" } });
    expect(screen.queryByTestId("action-path")).toBeNull();
  });
});
