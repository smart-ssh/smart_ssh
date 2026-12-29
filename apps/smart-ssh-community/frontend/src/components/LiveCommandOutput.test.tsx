// Spec 0106 §2.3: the live output block follows new output while the user is
// at its end, stops when they scroll up and resumes when they scroll back.
// jsdom has no layout, so the geometry is faked on the scroll container.
import { fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it } from "vitest";
import { testI18n } from "../testI18n";
import type { LiveOutput } from "../lib/liveOutput";
import { LiveCommandOutput } from "./LiveCommandOutput";

const CLIENT_HEIGHT = 100;

function ui(output: LiveOutput) {
  return (
    <I18nextProvider i18n={testI18n}>
      <LiveCommandOutput output={output} />
    </I18nextProvider>
  );
}

function fakeGeometry(el: HTMLElement, scrollHeight: { value: number }) {
  let top = 0;
  Object.defineProperty(el, "clientHeight", { configurable: true, get: () => CLIENT_HEIGHT });
  Object.defineProperty(el, "scrollHeight", { configurable: true, get: () => scrollHeight.value });
  Object.defineProperty(el, "scrollTop", {
    configurable: true,
    get: () => top,
    set: (v: number) => {
      top = v;
    },
  });
}

describe("LiveCommandOutput scrolling (Spec 0106)", () => {
  it("follows new output, stops after scrolling up and resumes at the end", () => {
    const { rerender } = render(ui({ stdout: "a\n", stderr: "", truncated: false }));
    const el = screen.getByTestId("live-command-output");
    const height = { value: 300 };
    fakeGeometry(el, height);

    // At the end: new output pins to the bottom.
    height.value = 400;
    rerender(ui({ stdout: "a\nb\n", stderr: "", truncated: false }));
    expect(el.scrollTop).toBe(400);

    // The user scrolls up beyond the threshold: no more pinning.
    el.scrollTop = 100;
    fireEvent.scroll(el);
    height.value = 500;
    rerender(ui({ stdout: "a\nb\nc\n", stderr: "", truncated: false }));
    expect(el.scrollTop).toBe(100);

    // Back at the end: following resumes.
    el.scrollTop = height.value - CLIENT_HEIGHT;
    fireEvent.scroll(el);
    height.value = 600;
    rerender(ui({ stdout: "a\nb\nc\nd\n", stderr: "", truncated: false }));
    expect(el.scrollTop).toBe(600);
  });
});
