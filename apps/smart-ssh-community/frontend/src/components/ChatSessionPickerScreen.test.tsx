import { fireEvent, render, screen } from "@testing-library/react";
import { confirm } from "@tauri-apps/plugin-dialog";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { deleteChatSession } from "../api/api";
import { afterConfirmDialog, answerConfirmDialog } from "../test/desktopConfirm";
import { testI18n } from "../testI18n";
import { ChatSessionPickerScreen } from "./ChatSessionPickerScreen";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    deleteChatSession: vi.fn(),
    renameChatSession: vi.fn(),
  }),
);

vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: vi.fn() }));

const session = {
  sessionId: "chat-1",
  title: "Disk cleanup",
  startedAt: "2026-01-01T10:00:00Z",
  endedAt: null,
  messageCount: 3,
};

function renderIt(onSessionsChanged = vi.fn()) {
  render(
    <I18nextProvider i18n={testI18n}>
      <ChatSessionPickerScreen
        serverName="prod-db"
        sessions={[session]}
        onNewConversation={vi.fn()}
        onResume={vi.fn()}
        onSessionsChanged={onSessionsChanged}
        onCancel={vi.fn()}
      />
    </I18nextProvider>,
  );
  return onSessionsChanged;
}

describe("ChatSessionPickerScreen delete asks first (Spec 0034, section 6)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(deleteChatSession).mockResolvedValue(undefined);
  });

  it("keeps the conversation when the user cancels", async () => {
    answerConfirmDialog(false);
    const onSessionsChanged = renderIt();
    fireEvent.click(screen.getByRole("button", { name: "Löschen" }));
    await afterConfirmDialog();
    expect(confirm).toHaveBeenCalledWith(
      "Diese Unterhaltung endgültig löschen? Das kann nicht rückgängig gemacht werden.",
      { title: "Löschen", kind: "warning", okLabel: "OK", cancelLabel: "Abbrechen" },
    );
    expect(deleteChatSession).not.toHaveBeenCalled();
    expect(onSessionsChanged).not.toHaveBeenCalled();
  });

  it("deletes the conversation once when the user confirms", async () => {
    answerConfirmDialog(true);
    const onSessionsChanged = renderIt();
    fireEvent.click(screen.getByRole("button", { name: "Löschen" }));
    await afterConfirmDialog();
    expect(deleteChatSession).toHaveBeenCalledTimes(1);
    expect(deleteChatSession).toHaveBeenCalledWith("chat-1");
    expect(onSessionsChanged).toHaveBeenCalledTimes(1);
  });
});
