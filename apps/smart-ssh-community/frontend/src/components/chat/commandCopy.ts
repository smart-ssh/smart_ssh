import type { DisplayLineDto } from "../../api/types";

/** What a formatted command block needs to answer a copy: the original
 * command and the lines it is currently shown as. */
export interface FormattedCommand {
  command: string;
  lines: DisplayLineDto[];
}

/** Blocks that are currently shown as formatted lines, by their root element.
 * A block without a layout or in its original view is not registered: the
 * browser's own copy is already the original text, and a copy that touches
 * no registered block is not intercepted at all. */
const formattedBlocks = new Map<HTMLElement, FormattedCommand>();

/** Characters of the original command that a selection inside the rendered
 * lines covers: the slice from the first to the last selected character,
 * taken from `command`. `""` when the selection touches no line (e.g. only
 * the `$` prompt), `null` when a line cannot be located in the original. */
function selectedOriginal(
  { command, lines }: FormattedCommand,
  spans: HTMLElement[],
  range: Range,
): string | null {
  let from = Infinity;
  let to = -Infinity;
  let cursor = 0;
  for (const [i, line] of lines.entries()) {
    const span = spans[i];
    const at = command.indexOf(line.text, cursor);
    if (!span || at < 0) return null;
    cursor = at + line.text.length;
    if (!range.intersectsNode(span)) continue;
    const offsetIn = (container: Node, offset: number) => {
      const r = document.createRange();
      r.selectNodeContents(span);
      r.setEnd(container, offset);
      return r.toString().length;
    };
    const rendered = span.textContent?.length ?? 0;
    const startOff = span.contains(range.startContainer) ? offsetIn(range.startContainer, range.startOffset) : 0;
    const endOff = span.contains(range.endContainer) ? offsetIn(range.endContainer, range.endOffset) : rendered;
    const s = at + Math.min(startOff, line.text.length);
    let e = at + Math.min(endOff, line.text.length);
    if (endOff > line.text.length && line.operator) {
      // The selection reaches into the operator shown after the text.
      const rest = command.slice(cursor);
      const gap = rest.length - rest.trimStart().length;
      if (rest.startsWith(line.operator, gap)) e = cursor + gap + line.operator.length;
    }
    if (s >= e) continue;
    from = Math.min(from, s);
    to = Math.max(to, e);
  }
  return from < to ? command.slice(from, to) : "";
}

/** The clipboard text of `range` in document order: every formatted command
 * block contributes the selected part of its original command, everything
 * else as rendered (line breaks between blocks, hidden text left out).
 * `null` when a block's original cannot be determined. */
function clipboardText(range: Range): string | null {
  let out = "";
  let failed = false;
  const breakLine = () => {
    if (out !== "" && !out.endsWith("\n")) out += "\n";
  };
  const walk = (node: Node): void => {
    if (failed || !range.intersectsNode(node)) return;
    if (node instanceof Text) {
      const parent = node.parentElement;
      if (parent) {
        const ps = getComputedStyle(parent);
        // Not selectable (e.g. the `$ ` prompt) means not copied, as in the browser.
        if (ps.display === "none" || ps.userSelect === "none" || ps.getPropertyValue("-webkit-user-select") === "none") return;
      }
      const s = node === range.startContainer ? range.startOffset : 0;
      const e = node === range.endContainer ? range.endOffset : node.length;
      let text = node.data.slice(s, e);
      if (!parent || !getComputedStyle(parent).whiteSpace.startsWith("pre")) text = text.replace(/\s+/g, " ");
      if (out === "" || out.endsWith("\n")) text = text.trimStart();
      out += text;
      return;
    }
    if (!(node instanceof HTMLElement)) {
      node.childNodes.forEach(walk);
      return;
    }
    const state = formattedBlocks.get(node);
    if (state) {
      const code = node.querySelector("code");
      const inside = code && selectedOriginal(state, Array.from(code.querySelectorAll<HTMLElement>("[data-line]")), range);
      if (inside === null || inside === undefined) failed = true;
      else if (inside !== "") out += inside;
      return;
    }
    const style = getComputedStyle(node);
    if (node.hidden || style.display === "none" || style.visibility === "hidden") return;
    const inline = style.display.startsWith("inline") || style.display === "contents";
    if (!inline) breakLine();
    node.childNodes.forEach(walk);
    if (!inline) breakLine();
  };
  // A selection inside one block has that block's code as common ancestor;
  // start at the block itself so it is cut from the original.
  const root = Array.from(formattedBlocks.keys()).find((b) => b.contains(range.commonAncestorContainer));
  walk(root ?? range.commonAncestorContainer);
  return failed ? null : out.replace(/^\n+|\n+$/g, "");
}

function onCopy(e: ClipboardEvent) {
  const selection = window.getSelection();
  if (!e.clipboardData || !selection || selection.isCollapsed || selection.rangeCount === 0) return;
  const range = selection.getRangeAt(0);
  if (!Array.from(formattedBlocks.keys()).some((block) => range.intersectsNode(block))) return;
  const text = clipboardText(range);
  if (!text) return;
  e.clipboardData.setData("text/plain", text);
  e.preventDefault();
}

/** Registers a command block that is shown as formatted lines for copying;
 * returns the unregistration. The caller unregisters it when the block goes
 * back to its original text. One document listener serves all blocks, so a selection
 * across several of them is built in one pass instead of by each block. */
export function registerFormattedBlock(block: HTMLElement, state: FormattedCommand): () => void {
  if (formattedBlocks.size === 0) document.addEventListener("copy", onCopy);
  formattedBlocks.set(block, state);
  return () => {
    formattedBlocks.delete(block);
    if (formattedBlocks.size === 0) document.removeEventListener("copy", onCopy);
  };
}
