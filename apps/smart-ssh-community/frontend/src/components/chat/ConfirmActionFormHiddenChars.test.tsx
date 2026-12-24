// The edit field of the confirmation shows hidden characters as escapes,
// like the card: a textarea would draw a carriage return as a line break.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { clickDisabled } from "../../test/clickDisabled";
import { testI18n } from "../../testI18n";
import { ConfirmActionForm } from "./ActionCard";

vi.mock("../../api/api", async () => (await import("../../test/apiMock")).createApiMock({}));

const COMMAND = "find /srv -name a\recho -o -print";

function renderForm(onRespond = vi.fn()) {
  render(
    <I18nextProvider i18n={testI18n}>
      <ConfirmActionForm actionId="a1" sessionId="s1" serverId="srv-1" initialCommand={COMMAND} onRespond={onRespond} />
    </I18nextProvider>,
  );
  return onRespond;
}

describe("ConfirmActionForm with hidden characters", () => {
  beforeEach(async () => {
    await testI18n.changeLanguage("en");
  });

  it("shows a carriage return as \\r and approves the original command unchanged", () => {
    const onRespond = renderForm();
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    expect((field as HTMLTextAreaElement).value).toBe("find /srv -name a\\recho -o -print");
    expect(field).toHaveAccessibleDescription(
      "Contains hidden characters shown as escapes. After an edit, remove them to run the command.",
    );
    fireEvent.click(screen.getByRole("button", { name: "Execute" }));
    expect(onRespond).toHaveBeenCalledWith("a1", { decision: "approve" });
  });

  it("cannot run an edited command that still holds the escape, but Deny works", async () => {
    const onRespond = renderForm();
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    fireEvent.change(field, { target: { value: "find /srv -name a\\recho -print" } });
    // Once the preview of the edit is settled, only the block keeps Execute off.
    await waitFor(() => expect(screen.queryByTestId("edited-outgoing-preview-pending")).toBeNull());
    const execute = screen.getByRole("button", { name: "Execute" });
    expect(execute).toBeDisabled();
    expect(screen.getAllByRole("status")[0]).toHaveTextContent("Contains hidden characters");
    expect(execute).toHaveAccessibleDescription(
      "The edited command contains hidden characters or their escapes: \\r. Remove them to run it.",
    );
    clickDisabled(execute);
    expect(onRespond).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    expect(onRespond).toHaveBeenCalledWith("a1", { decision: "deny" });
  });

  it("sends an edited command once the escape is removed", async () => {
    const onRespond = renderForm();
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    fireEvent.change(field, { target: { value: "find /srv -name a" } });
    await waitFor(() => expect(screen.getByRole("button", { name: "Execute" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Execute" }));
    expect(onRespond).toHaveBeenCalledWith("a1", {
      decision: "editThenApprove",
      command: "find /srv -name a",
      shownPreviewToken: null,
    });
  });

  it("drops the hint once the escapes are gone from the field", () => {
    renderForm();
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    expect(screen.getByText(/hidden characters/)).toBeVisible();
    fireEvent.change(field, { target: { value: "find /srv -name a" } });
    expect(screen.queryByText(/hidden characters/)).toBeNull();
  });

  it("shows pasted hidden characters as escapes, disables Execute and re-enables it after removal", async () => {
    const onRespond = renderForm();
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    fireEvent.change(field, { target: { value: "ls a\u200bb" } });
    expect(screen.getByTestId("edited-command-escaped")).toHaveTextContent("ls a\\u200bb");
    await waitFor(() => expect(screen.queryByTestId("edited-outgoing-preview-pending")).toBeNull());
    const execute = screen.getByRole("button", { name: "Execute" });
    expect(execute).toBeDisabled();
    // The reason sits beside Execute, is linked to it and names the escape.
    expect(execute).toHaveAccessibleDescription(
      "The edited command contains hidden characters or their escapes: \\u200b. Remove them to run it.",
    );
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    expect(onRespond).toHaveBeenCalledWith("a1", { decision: "deny" });
    fireEvent.change(field, { target: { value: "ls ab" } });
    expect(screen.queryByTestId("edited-command-escaped")).toBeNull();
    expect(screen.getAllByRole("status")[0]).toBeEmptyDOMElement();
    expect(screen.getByRole("button", { name: "Execute" })).not.toHaveAccessibleDescription();
    await waitFor(() => expect(screen.getByRole("button", { name: "Execute" })).toBeEnabled());
  });

  it("treats an escape the user typed in a command without hidden characters as plain text", async () => {
    const onRespond = vi.fn();
    render(
      <I18nextProvider i18n={testI18n}>
        <ConfirmActionForm actionId="a1" sessionId="s1" serverId="srv-1" initialCommand="ls" onRespond={onRespond} />
      </I18nextProvider>,
    );
    const field = screen.getByRole("textbox", { name: "Command — editable" });
    fireEvent.change(field, { target: { value: "echo \\r" } });
    await waitFor(() => expect(screen.getByRole("button", { name: "Execute" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Execute" }));
    expect(onRespond).toHaveBeenCalledWith("a1", {
      decision: "editThenApprove",
      command: "echo \\r",
      shownPreviewToken: null,
    });
  });
});
