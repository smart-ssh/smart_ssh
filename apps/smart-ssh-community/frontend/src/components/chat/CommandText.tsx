import { HIDDEN_CHARS, hiddenCharEscape } from "../../lib/hiddenChars";
import { HiddenCharMark } from "./HiddenCharMark";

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
    parts.push(<HiddenCharMark key={at} text={hiddenCharEscape(match[0])} />);
    last = at + match[0].length;
  }
  if (last < text.length) parts.push(text.slice(last));
  return <>{parts}</>;
}
