import { beforeEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { confirm } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";
import { testI18n } from "../../testI18n";
import { afterConfirmDialog, answerConfirmDialog } from "../../test/desktopConfirm";
import { AssistantMessageView } from "./AssistantMessageView";
import { DocumentCard } from "./DocumentCard";

vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: vi.fn() }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock({}));

const URL_WITH_DATA = "https://example.com/collect?q=secret&x=1";
const MARKDOWN = `See [the docs](${URL_WITH_DATA}), <https://example.org/plain>, [mail](mailto:a@example.com) and [file](file:///etc/passwd).`;

function renderAnswer() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <AssistantMessageView
        text={MARKDOWN}
        onExport={vi.fn()}
        sessionId="s1"
        truncated={false}
        onContinue={vi.fn()}
      />
    </I18nextProvider>,
  );
}

function renderDocument() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <DocumentCard title="Report" contentMarkdown={MARKDOWN} onExport={vi.fn()} />
    </I18nextProvider>,
  );
}

describe("links in AI answers and documents (Spec 0012, §3)", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    await testI18n.changeLanguage("en");
  });

  for (const [name, renderIt] of [
    ["assistant answer", renderAnswer],
    ["document card", renderDocument],
  ] as const) {
    it(`${name}: no link element can navigate the window`, () => {
      const { container } = renderIt();
      expect(container.querySelector("a")).toBeNull();
      expect(container.querySelector("[href]")).toBeNull();
      // Other schemes stay as plain text.
      expect(screen.queryByRole("button", { name: "mail" })).toBeNull();
      expect(screen.queryByRole("button", { name: "file" })).toBeNull();
      expect(container).toHaveTextContent("mail and file.");
    });

    it(`${name}: a click shows the full URL and opens it in the browser only on confirm`, async () => {
      const before = window.location.href;
      answerConfirmDialog(true);
      renderIt();
      fireEvent.click(screen.getByRole("button", { name: "the docs" }));
      await afterConfirmDialog();
      expect(confirm).toHaveBeenCalledWith(`This link opens in your web browser:\n\n${URL_WITH_DATA}`, {
        title: "Open link in browser?",
        kind: "warning",
        okLabel: "Open",
        cancelLabel: "Cancel",
      });
      expect(openUrl).toHaveBeenCalledExactlyOnceWith(URL_WITH_DATA);
      expect(window.location.href).toBe(before);
    });

    it(`${name}: cancelling opens nothing`, async () => {
      answerConfirmDialog(false);
      renderIt();
      fireEvent.click(screen.getByRole("button", { name: "https://example.org/plain" }));
      await afterConfirmDialog();
      expect(openUrl).not.toHaveBeenCalled();
    });
  }
});
