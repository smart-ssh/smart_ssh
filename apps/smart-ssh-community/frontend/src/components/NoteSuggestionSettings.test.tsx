import { describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { testI18n } from "../testI18n";
import { NoteSuggestionSettings } from "./NoteSuggestionSettings";

const load = vi.fn();
const save = vi.fn();
vi.mock("../settings/noteSuggestionSettings", () => ({
  loadNoteSuggestionOnDisconnect: () => load(),
  saveNoteSuggestionOnDisconnect: (v: boolean) => save(v),
}));

describe("NoteSuggestionSettings", () => {
  it("shows the stored value and saves a change", async () => {
    load.mockResolvedValue(false);
    save.mockResolvedValue(undefined);
    render(
      <I18nextProvider i18n={testI18n}>
        <NoteSuggestionSettings />
      </I18nextProvider>,
    );
    const box = await screen.findByRole("checkbox");
    await vi.waitFor(() => expect(box).not.toBeChecked());
    fireEvent.click(box);
    await vi.waitFor(() => expect(save).toHaveBeenCalledWith(true));
    expect(box).toBeChecked();
  });

  it("reverts and shows an error when saving fails", async () => {
    load.mockResolvedValue(true);
    save.mockRejectedValue(new Error("nope"));
    render(
      <I18nextProvider i18n={testI18n}>
        <NoteSuggestionSettings />
      </I18nextProvider>,
    );
    const box = await screen.findByRole("checkbox");
    fireEvent.click(box);
    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(box).toBeChecked();
  });
});
