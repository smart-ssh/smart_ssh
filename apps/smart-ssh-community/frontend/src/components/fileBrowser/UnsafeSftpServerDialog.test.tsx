import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import { UnsafeSftpServerDialog } from "./UnsafeSftpServerDialog";

function setup() {
  const onCancel = vi.fn();
  const onConfirm = vi.fn();
  render(
    <I18nextProvider i18n={testI18n}>
      <UnsafeSftpServerDialog path="/usr/lib/openssh/sftp-server" sudoAuth="nopasswd" previousSudoAuth={null} onCancel={onCancel} onConfirm={onConfirm} />
    </I18nextProvider>,
  );
  return { onCancel, onConfirm };
}

describe("UnsafeSftpServerDialog (Spec 0067, A3)", () => {
  it("names the path and focuses Cancel; Cancel and Escape confirm nothing", async () => {
    const { onCancel, onConfirm } = setup();
    const dialog = await screen.findByRole("alertdialog");
    expect(within(dialog).getByTestId("unsafe-sftp-server-path")).toHaveTextContent("/usr/lib/openssh/sftp-server");
    const cancel = within(dialog).getByRole("button", { name: "Abbrechen" });
    await waitFor(() => expect(cancel).toHaveFocus());

    fireEvent.keyDown(cancel, { key: "Escape" });
    expect(onCancel).toHaveBeenCalledTimes(1);
    fireEvent.click(cancel);
    expect(onCancel).toHaveBeenCalledTimes(2);
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("confirms once with 'Start anyway'", async () => {
    const { onCancel, onConfirm } = setup();
    fireEvent.click(await screen.findByRole("button", { name: "Trotzdem starten" }));
    expect(onConfirm).toHaveBeenCalledTimes(1);
    expect(onCancel).not.toHaveBeenCalled();
  });
});
