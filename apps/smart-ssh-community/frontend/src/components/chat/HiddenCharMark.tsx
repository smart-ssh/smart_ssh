/** A highlighted mark standing for a character that would otherwise not be
 * seen (`\r`, `\t`, `␣`), so that it differs from the same text typed literally. */
export function HiddenCharMark({ text }: { text: string }) {
  return (
    <span data-control-char className="rounded-sm bg-warning-subtle px-0.5 text-warning-fg">
      {text}
    </span>
  );
}
