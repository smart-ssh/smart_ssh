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

  const pin = useCallback(() => {
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight; // instant, never smooth
  }, [scrollRef]);

  const onScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    // A programmatic pin ends at the bottom, so it can only confirm "follow".
    const near = el.scrollHeight - el.scrollTop - el.clientHeight <= STICK_THRESHOLD_PX;
    followRef.current = near;
    if (near) onReachBottom?.();
    setAtBottom(near);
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
