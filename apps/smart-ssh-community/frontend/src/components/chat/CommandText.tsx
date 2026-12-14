import { HIDDEN_CHARS, hiddenCharEscape } from "../../lib/hiddenChars";

/**
 * A command as text, with every hidden character (`lib/hiddenChars`) shown
 * as a highlighted escape such as `\r`. The shell reads a carriage return as
 * part of a word; drawn as a line break it would show a different command
 * than the one that runs.
 */
export function CommandText({ text }: { text: string }) {
  const parts: React.ReactNode[] = [];
  let last = 0;
  for (const match of text.matchAll(HIDDEN_CHARS)) {
    const at = match.index;
    if (at > last) parts.push(text.slice(last, at));
    parts.push(
      <span key={at} data-control-char className="rounded-sm bg-warning-subtle px-0.5 text-warning-fg">
        {hiddenCharEscape(match[0])}
      </span>,
    );
    last = at + match[0].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return <>{parts}</>;
}
