import { commandDisplayLayout } from "../api/api";
import type { DisplayLineDto } from "../api/types";

// One lookup per command text. A failed lookup is dropped from the cache so a
// card mounted later can retry; the card shows the original line meanwhile.
const layoutCache = new Map<string, Promise<DisplayLineDto[] | null>>();

export function loadCommandLayout(command: string): Promise<DisplayLineDto[] | null> {
  let pending = layoutCache.get(command);
  if (!pending) {
    pending = Promise.resolve()
      .then(() => commandDisplayLayout(command))
      .then((lines) => (Array.isArray(lines) && lines.length > 1 ? lines : null))
      .catch(() => {
        layoutCache.delete(command);
        return null;
      });
    layoutCache.set(command, pending);
  }
  return pending;
}

/** Test hook: forget the cached layouts. */
export function clearCommandLayoutCache(): void {
  layoutCache.clear();
}

