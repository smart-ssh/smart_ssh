import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../../testI18n";
import type { ChatItem } from "./chatItem";
import { ProviderConfirmationCard } from "./ProviderConfirmationCard";

type CardItem = Extract<ChatItem, { type: "providerConfirmation" }>;

function item(status: CardItem["status"]): CardItem {
  return {
    type: "providerConfirmation",
    id: "c1",
    key: "r1",
    title: "Continue?",
    detail: null,
    options: [{ id: "no", label: "No", kind: "reject" }],
    status,
    chosenOptionId: status === "answered" ? "no" : null,
  } as CardItem;
}

function card(i: CardItem, focusComposer: () => boolean) {
  return (
    <I18nextProvider i18n={testI18n}>
      <ProviderConfirmationCard item={i} onAnswer={vi.fn()} focusComposer={focusComposer} />
    </I18nextProvider>
  );
}

describe("ProviderConfirmationCard focus after settling", () => {
  it("falls back to the card when the composer does not take focus", () => {
    const focusComposer = vi.fn(() => false);
    const { rerender } = render(card(item("open"), focusComposer));
    expect(screen.getByRole("button", { name: "No" })).toHaveFocus();
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("provider-confirmation")).toHaveFocus();
  });

  it("leaves focus alone when the composer takes it", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    rerender(card(item("cancelled"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("provider-confirmation")).not.toHaveFocus();
  });

  it.each([
    ["touch", false],
    ["mouse", true],
    ["pen", true],
  ])("after a %s answer the composer takes focus: %s", (pointerType, composer) => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    const button = screen.getByRole("button", { name: "No" });
    fireEvent.pointerDown(button, { pointerType });
    fireEvent.click(button);
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(composer ? 1 : 0);
    if (!composer) expect(screen.getByTestId("provider-confirmation")).toHaveFocus();
  });

  it("a key press after a touch answer goes back to the composer", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    const button = screen.getByRole("button", { name: "No" });
    fireEvent.pointerDown(button, { pointerType: "touch" });
    fireEvent.keyDown(button, { key: "Enter" });
    fireEvent.click(button);
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
  });

  it("a provider cancel after a touch press still goes to the composer", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    fireEvent.pointerDown(screen.getByRole("button", { name: "No" }), { pointerType: "touch" });
    rerender(card(item("cancelled"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
  });

  it("a touch press before a failed answer does not steer a later settle", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    const button = screen.getByRole("button", { name: "No" });
    fireEvent.pointerDown(button, { pointerType: "touch" });
    fireEvent.click(button);
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).not.toHaveBeenCalled();
    // The answer failed: the card reopens, then is settled without any press.
    rerender(card(item("open"), focusComposer));
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
  });

  it("touch pointerDown, no click, settle answered → composer", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    fireEvent.pointerDown(screen.getByRole("button", { name: "No" }), { pointerType: "touch" });
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
  });

  it("a cancelled touch press is forgotten before a later click", () => {
    const focusComposer = vi.fn(() => true);
    const { rerender } = render(card(item("open"), focusComposer));
    const button = screen.getByRole("button", { name: "No" });
    fireEvent.pointerDown(button, { pointerType: "touch" });
    fireEvent.pointerCancel(button, { pointerType: "touch" });
    fireEvent.click(button);
    rerender(card(item("answered"), focusComposer));
    expect(focusComposer).toHaveBeenCalledTimes(1);
  });
});
