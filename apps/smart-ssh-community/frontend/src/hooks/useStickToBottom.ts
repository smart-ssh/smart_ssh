// Issue #540: follow new content in a scroll container only while the user
// is at the bottom; once they scroll away, leave the position alone.
import { type RefObject, useCallback, useLayoutEffect, useRef, useState } from "react";

/** Distance from the bottom (px) that still counts as "at the bottom". */
export const STICK_THRESHOLD_PX = 16;

/** Returns `atBottom`, the `onScroll` handler for the container and `scrollToBottom`. Re-pins when `dep` changes or `contentRef` resizes. */
export function useStickToBottom(
  scrollRef: RefObject<HTMLElement | null>,
  contentRef: RefObject<HTMLElement | null>,
  dep: unknown,
  /** Called synchronously when a scroll reaches the bottom, before `atBottom` flips. */
  onReachBottom?: () => void,
) {
  const followRef = useRef(true);
  const [atBottom, setAtBottom] = useState(true);
  // `scrollTop` at the last pin or scroll event: a scroll event whose position is
  // above it means the user moved up; content growth alone never does.
  const lastTopRef = useRef(0);

  const pin = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight; // instant, never smooth
    lastTopRef.current = el.scrollTop;
  }, [scrollRef]);

  const onScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const top = el.scrollTop;
    const movedUp = top < lastTopRef.current;
    lastTopRef.current = top;
    const near = el.scrollHeight - top - el.clientHeight <= STICK_THRESHOLD_PX;
    // The scroll event of a pin can arrive after the content has grown again, so
    // "not near the bottom" alone is no sign of the user: only reaching the bottom
    // resumes following, and only moving up stops it. Anything else (content
    // growth, a downward scroll that stops short) leaves the mode as it is; the
    // resize callback pins again while following.
    if (near) followRef.current = true;
    else if (movedUp) followRef.current = false;
    if (near) onReachBottom?.();
    setAtBottom(near || followRef.current);
  }, [scrollRef, onReachBottom]);

  /** Scrolls to the bottom and resumes following. */
  const scrollToBottom = useCallback(() => {
    followRef.current = true;
    setAtBottom(true);
    pin();
  }, [pin]);

  // Before paint: no flash of the old position.
  useLayoutEffect(() => {
    if (followRef.current) pin();
  }, [dep, pin]);

  // Height changes that do not go through `dep` (live output, images, …).
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => {
      if (followRef.current) pin();
    });
    observer.observe(content);
    return () => observer.disconnect();
  }, [contentRef, pin]);

  return { atBottom, onScroll, scrollToBottom };
}
