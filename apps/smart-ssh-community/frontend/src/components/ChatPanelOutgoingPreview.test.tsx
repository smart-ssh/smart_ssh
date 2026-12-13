// Issue #1855: a confirmation card shows the text an outgoing transform will
// send, labelled, next to the original command, and only when it differs.
import { render, screen, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { ChatItemView, type ChatItem } from "./ChatPanel";

vi.mock("../api/api", async () => (await import("../test/apiMock")).createApiMock({}));

type ActionItem = Extract<ChatItem, { type: "action" }>;

function item(outgoingPreview: string | null | undefined): ActionItem {
  return {
    type: "action",
    id: "item-1",
    actionId: "action-1",
    action: { SuggestCommand: { command: "cat PLACEHOLDER" } },
    decision: { Confirm: { reason: "Liest /etc/shadow", code: "FILTER_SECRET_PATH_READ_REQUIRES_CONFIRM" } },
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
    outgoingPreview,
  };
}

function renderItem(i: ChatItem) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <ChatItemView
        item={i}
        onRespond={vi.fn()}
        onExport={vi.fn()}
        onContinueTruncated={vi.fn()}
        serverId="srv-1"
        sessionId="session-1"
      />
    </I18nextProvider>,
  );
}

describe("outgoing preview on the confirmation card (issue #1855)", () => {
  it("shows the labelled preview next to the original command", () => {
    renderItem(item("cat /etc/shadow"));
    const preview = screen.getByTestId("outgoing-preview");
    expect(within(preview).getByText(/Wird ausgeführt als/)).toBeTruthy();
    expect(preview.textContent).toContain("cat /etc/shadow");
    expect(screen.getAllByText(/cat PLACEHOLDER/).length).toBeGreaterThan(0);
  });

  it("shows the preview only while the card waits for the answer", () => {
    const waiting = item("cat /etc/shadow");
    const others: ActionItem[] = [
      { ...waiting, responded: true, userDecision: "deny" },
      { ...waiting, responded: true, userDecision: "approve" },
      { ...waiting, settled: "timeout" },
      {
        ...waiting,
        decision: { Deny: { reason: "blocked", code: "FILTER_DENIED" } },
      },
    ];
    for (const other of others) {
      const { unmount } = renderItem(other);
      expect(screen.queryByTestId("outgoing-preview")).toBeNull();
      unmount();
    }
  });

  it("shows nothing without a preview", () => {
    for (const none of [null, undefined]) {
      const { unmount } = renderItem(item(none));
      expect(screen.queryByTestId("outgoing-preview")).toBeNull();
      unmount();
    }
  });
});
