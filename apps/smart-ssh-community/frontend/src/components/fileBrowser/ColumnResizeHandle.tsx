import { useDragResize } from "../../hooks/useDragResize";

/** Spec 0053, Teil 1: drag handle on the right edge of a column header. The
 * hit area (`w-2`, centred on the column border via `-right-1`) is wider than
 * the visible divider (`w-px`) so it is easy to hit. `touch-none` avoids a
 * scroll-gesture conflict while dragging. It is mouse-only (the spec does not
 * require keyboard use), so it is `aria-hidden` instead of an unoperable
 * named separator for screen readers; `data-testid` is a test anchor only.
 * `onDrag` gets the delta since the last move, `onDragEnd` runs after a drag
 * that actually moved (see `useDragResize`). */
export function ColumnResizeHandle({
  testId,
  onDrag,
  onDragEnd,
}: {
  testId: string;
  onDrag: (deltaX: number) => void;
  onDragEnd: () => void;
}) {
  const handlers = useDragResize(onDrag, onDragEnd);
  return (
    <span
      aria-hidden="true"
      data-testid={testId}
      className="group absolute -right-1 top-0 bottom-0 z-10 flex w-2 cursor-col-resize touch-none select-none justify-center"
      {...handlers}
    >
      <span className="h-full w-px bg-border group-hover:bg-accent-strong" />
    </span>
  );
}
