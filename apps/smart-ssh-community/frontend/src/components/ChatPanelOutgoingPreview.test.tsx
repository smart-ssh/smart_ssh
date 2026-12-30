// Issue #1855: a confirmation card shows the text an outgoing transform will
// send, labelled, next to the original command, and only when it differs.
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import { explainConfirmation } from "../api/api";
import { clickDisabled } from "../test/clickDisabled";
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

function renderItem(i: ChatItem, onRespond = vi.fn()) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <ChatItemView
        item={i}
        onRespond={onRespond}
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

  it("shows no preview once the card is settled, answered or blocked", () => {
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

describe("refused edit on the card (issue #2262)", () => {
  it.each([
    ["EDIT_RULES_UNAVAILABLE", /Filterregeln konnten.*nicht gelesen/],
    ["EDIT_SERVER_DATA_UNAVAILABLE", /Serverdaten konnten nicht gelesen/],
  ])("%s shows its own text, not the confirmation text", (code, text) => {
    renderItem({
      ...item(null),
      decision: { Deny: { reason: "backend text", code } },
    });
    const shown = screen.getByText(text);
    expect(shown.textContent).toMatch(/erneut vorgeschlagen/);
    expect(screen.queryByText("backend text")).toBeNull();
  });
});

describe("outgoing preview of an automatic run and of an edit (issue #2123)", () => {
  const autoRun: ActionItem = { ...item("cat /etc/shadow"), decision: "AutoExec" };

  it("shows the preview on an automatically run card when it differs", () => {
    renderItem(autoRun);
    expect(screen.getByTestId("outgoing-preview").textContent).toContain("cat /etc/shadow");
    const { unmount } = renderItem({ ...autoRun, outgoingPreview: null });
    expect(screen.getAllByTestId("outgoing-preview")).toHaveLength(1);
    unmount();
  });

  it("replaces the old preview line by the preview of the edited text", async () => {
    vi.mocked(explainConfirmation).mockImplementation((_session, command) =>
      Promise.resolve({
        segments: [],
        suggestions: [],
        outgoingPreview: command === "cat PLACEHOLDER" ? "cat /etc/shadow" : `edited:${command}`,
        outgoingPreviewToken: "tok",
      }),
    );
    renderItem(item("cat /etc/shadow"));
    expect(screen.getByTestId("outgoing-preview")).toBeTruthy();
    expect(screen.queryByTestId("edited-outgoing-preview")).toBeNull();

    fireEvent.change(screen.getByRole("textbox", { name: /editierbar/ }), {
      target: { value: "cat NEW" },
    });
    // The proposal's line is gone at once, the edit's own appears once explained.
    expect(screen.queryByTestId("outgoing-preview")).toBeNull();
    const edited = await screen.findByTestId("edited-outgoing-preview");
    expect(edited.textContent).toContain("edited:cat NEW");
    expect(edited.textContent).not.toContain("/etc/shadow");

    // Back to the proposed text: the original line returns.
    fireEvent.change(screen.getByRole("textbox", { name: /editierbar/ }), {
      target: { value: "cat PLACEHOLDER" },
    });
    expect(await screen.findByTestId("outgoing-preview")).toBeTruthy();
    expect(screen.queryByTestId("edited-outgoing-preview")).toBeNull();
  });

  it("shows no preview for an edit the transform leaves unchanged", async () => {
    vi.mocked(explainConfirmation).mockResolvedValue({
      segments: [],
      suggestions: [],
      outgoingPreview: null,
      outgoingPreviewToken: null,
    });
    renderItem(item("cat /etc/shadow"));
    fireEvent.change(screen.getByRole("textbox", { name: /editierbar/ }), {
      target: { value: "ls" },
    });
    await waitFor(() => {
      expect(explainConfirmation).toHaveBeenCalledWith("session-1", "ls", "Global");
      expect(screen.queryByTestId("outgoing-preview")).toBeNull();
      expect(screen.queryByTestId("edited-outgoing-preview")).toBeNull();
    });
  });

  const executeButton = () => screen.getByRole("button", { name: testI18n.t("confirmDialog.execute") });
  const editField = () => screen.getByRole("textbox", { name: /editierbar/ });

  it("gates Execute until the edit is explained and sends the shown preview with it", async () => {
    let resolve: (v: Awaited<ReturnType<typeof explainConfirmation>>) => void = () => {};
    vi.mocked(explainConfirmation).mockImplementation(
      () => new Promise((r) => { resolve = r; }),
    );
    const onRespond = vi.fn();
    renderItem(item(null), onRespond);
    fireEvent.change(editField(), { target: { value: "cat NEW" } });
    // Pending: no preview for the edit yet, nothing to approve.
    expect(await screen.findByTestId("edited-outgoing-preview-pending")).toBeTruthy();
    expect(executeButton()).toBeDisabled();
    clickDisabled(executeButton());
    expect(onRespond).not.toHaveBeenCalled();

    resolve({ segments: [], suggestions: [], outgoingPreview: "cat /etc/shadow2", outgoingPreviewToken: "tok-2" });
    await waitFor(() => expect(executeButton()).toBeEnabled());
    expect(screen.queryByTestId("edited-outgoing-preview-pending")).toBeNull();
    fireEvent.click(executeButton());
    expect(onRespond).toHaveBeenCalledWith("action-1", {
      decision: "editThenApprove",
      command: "cat NEW",
      shownPreviewToken: "tok-2",
    });
  });

  it("keeps Execute disabled for an edit whose explanation failed", async () => {
    vi.mocked(explainConfirmation).mockRejectedValue(new Error("boom"));
    const onRespond = vi.fn();
    renderItem(item(null), onRespond);
    fireEvent.change(editField(), { target: { value: "cat NEW" } });
    await waitFor(() => expect(explainConfirmation).toHaveBeenCalledWith("session-1", "cat NEW", "Global"));
    await waitFor(() => expect(screen.queryByTestId("edited-outgoing-preview-pending")).toBeNull());
    expect(executeButton()).toBeDisabled();
    expect(onRespond).not.toHaveBeenCalled();
  });

  it("renders the edit's preview below the hidden-characters hint", async () => {
    vi.mocked(explainConfirmation).mockResolvedValue({
      segments: [],
      suggestions: [],
      outgoingPreview: "cat /etc/shadow2",
      outgoingPreviewToken: "tok-2",
    });
    renderItem({ ...item(null), action: { SuggestCommand: { command: "cat a\rb" } } });
    fireEvent.change(editField(), { target: { value: "cat a\\rb NEW" } });
    const preview = await screen.findByTestId("edited-outgoing-preview");
    const hint = screen.getAllByRole("status")[0];
    expect(hint.compareDocumentPosition(preview) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });
  it("shows an empty preview visibly instead of hiding it", async () => {
    renderItem(item(""));
    const preview = screen.getByTestId("outgoing-preview");
    expect(preview.textContent).toContain(testI18n.t("actionCard.outgoingPreviewEmpty"));
    // The same for the edit: an empty preview is a preview (and has a token).
    vi.mocked(explainConfirmation).mockResolvedValue({
      segments: [],
      suggestions: [],
      outgoingPreview: "",
      outgoingPreviewToken: "tok-empty",
    });
    const onRespond = vi.fn();
    renderItem(item(null), onRespond);
    fireEvent.change(screen.getAllByRole("textbox", { name: /editierbar/ })[0], {
      target: { value: "cat NEW" },
    });
    const edited = await screen.findByTestId("edited-outgoing-preview");
    expect(edited.textContent).toContain(testI18n.t("actionCard.outgoingPreviewEmpty"));
  });

  it("names the next step when the edit's preview lookup fails and clears it when a new one starts", async () => {
    vi.mocked(explainConfirmation).mockRejectedValue(new Error("boom"));
    renderItem(item(null));
    fireEvent.change(editField(), { target: { value: "cat NEW" } });
    const failed = await screen.findByTestId("edited-outgoing-preview-failed");
    expect(failed.textContent).toBe(testI18n.t("actionCard.outgoingPreviewFailed"));
    expect(executeButton()).toBeDisabled();

    // A new lookup starts: the failure line gives way to "checking" at once.
    let resolve: (v: Awaited<ReturnType<typeof explainConfirmation>>) => void = () => {};
    vi.mocked(explainConfirmation).mockImplementation(() => new Promise((r) => { resolve = r; }));
    fireEvent.change(editField(), { target: { value: "cat NEWER" } });
    expect(await screen.findByTestId("edited-outgoing-preview-pending")).toBeTruthy();
    expect(screen.queryByTestId("edited-outgoing-preview-failed")).toBeNull();
    resolve({ segments: [], suggestions: [], outgoingPreview: "x", outgoingPreviewToken: "t" });
    await waitFor(() => expect(executeButton()).toBeEnabled());
  });
});
