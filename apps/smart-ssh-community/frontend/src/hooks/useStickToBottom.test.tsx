// Issue #2147: content growth without a `dep` change must not end following.
import { act, fireEvent, render } from "@testing-library/react";
import { useRef } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStickToBottom } from "./useStickToBottom";

const CLIENT = 100;
let resizeCallbacks: Array<() => void> = [];

beforeEach(() => {
  resizeCallbacks = [];
  vi.stubGlobal(
    "ResizeObserver",
    class {
      constructor(cb: () => void) {
        resizeCallbacks.push(cb);
      }
      observe() {}
      disconnect() {}
      unobserve() {}
    },
  );
});
afterEach(() => vi.unstubAllGlobals());

function Harness({ dep, api }: { dep: number; api: { current: ReturnType<typeof useStickToBottom> | null } }) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const r = useStickToBottom(scrollRef, contentRef, dep);
  api.current = r;
  return (
    <div data-testid="s" ref={scrollRef} onScroll={r.onScroll}>
      <div ref={contentRef} />
    </div>
  );
}

function setup() {
  const api: { current: ReturnType<typeof useStickToBottom> | null } = { current: null };
  const m = { scrollHeight: 1000, scrollTop: 0 };
  const view = render(<Harness dep={0} api={api} />);
  const el = view.getByTestId("s");
  Object.defineProperty(el, "scrollHeight", { get: () => m.scrollHeight });
  Object.defineProperty(el, "clientHeight", { get: () => CLIENT });
  Object.defineProperty(el, "scrollTop", {
    get: () => m.scrollTop,
    set: (v: number) => {
      m.scrollTop = Math.min(v, m.scrollHeight - CLIENT);
    },
  });
  const grow = (by: number) => {
    m.scrollHeight += by;
    act(() => resizeCallbacks.forEach((cb) => cb()));
  };
  const scrollTo = (top: number) => {
    m.scrollTop = top;
    fireEvent.scroll(el);
  };
  const bump = (dep: number) => view.rerender(<Harness dep={dep} api={api} />);
  return { m, el, grow, scrollTo, bump, api };
}

const distance = (m: { scrollHeight: number; scrollTop: number }) =>
  m.scrollHeight - m.scrollTop - CLIENT;

describe("useStickToBottom (issue #2147)", () => {
  it("keeps following when content grows between a pin and its late scroll event", () => {
    const { m, el, grow, bump } = setup();
    bump(1); // pin to 900
    expect(m.scrollTop).toBe(900);
    m.scrollHeight += 400; // grows before the scroll event is delivered
    fireEvent.scroll(el); // late event: position unchanged, now 400 px from the bottom
    grow(0); // resize callback runs after it
    expect(distance(m)).toBe(0);
    expect(m.scrollTop).toBe(1300);
  });

  it("stops following when the user scrolls up, and leaves the position alone", () => {
    const { m, grow, scrollTo, bump, api } = setup();
    bump(1);
    scrollTo(300);
    expect(api.current!.atBottom).toBe(false);
    grow(200);
    bump(2);
    expect(m.scrollTop).toBe(300);
  });

  it("resumes following on returning to the bottom or via scrollToBottom", () => {
    const { m, grow, scrollTo, bump, api } = setup();
    bump(1);
    scrollTo(300);
    scrollTo(m.scrollHeight - CLIENT - 5);
    expect(api.current!.atBottom).toBe(true);
    grow(100);
    expect(distance(m)).toBe(0);
    scrollTo(200);
    act(() => api.current!.scrollToBottom());
    grow(100);
    expect(distance(m)).toBe(0);
  });

  it("a downward scroll that stops short does not resume following", () => {
    const { m, grow, scrollTo, bump } = setup();
    bump(1);
    scrollTo(100);
    scrollTo(400);
    grow(100);
    expect(m.scrollTop).toBe(400);
  });
});
