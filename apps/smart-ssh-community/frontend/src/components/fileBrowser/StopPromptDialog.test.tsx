import { render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import { StopPromptDialog } from "./StopPromptDialog";

function setup(mayAskUnsafe?: boolean) {
  render(
    <I18nextProvider i18n={testI18n}>
      <StopPromptDialog operations={[]} mayAskUnsafe={mayAskUnsafe} onCancel={vi.fn()} onConfirm={vi.fn()} />
    </I18nextProvider>,
  );
}

describe("StopPromptDialog (Spec 0067, A3)", () => {
  it("warns that the unsafe sftp-server question may follow when switching on", async () => {
    setup(true);
    expect(await screen.findByText(/zweite Rückfrage/)).toBeInTheDocument();
  });

  it("has no such hint when only ending elevated rights", async () => {
    setup(false);
    await screen.findByText(/Diese Vorgänge laufen noch/);
    expect(screen.queryByText(/zweite Rückfrage/)).not.toBeInTheDocument();
  });
});
