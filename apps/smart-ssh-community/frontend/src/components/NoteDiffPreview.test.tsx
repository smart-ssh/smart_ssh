// Spec 0046, Fund 3: über dem Größen-Cap wird kein O(n·m)-Zeilen-Diff mehr
// berechnet — Hinweis + Größenangabe statt Diff, analog zum Binärdatei-Fall.
// Unter dem Cap bleibt das Verhalten (normaler Zeilen-Diff) unverändert.
import { render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it } from "vitest";
import { MAX_DIFF_INPUT_BYTES } from "../lib/textDiff";
import { testI18n } from "../testI18n";
import { NoteDiffPreview } from "./NoteDiffPreview";

function renderPreview(previousContent: string | null, newContent: string) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <NoteDiffPreview
        previousContent={previousContent}
        newContent={newContent}
      />
    </I18nextProvider>,
  );
}

describe("NoteDiffPreview size cap (Spec 0046, Fund 3)", () => {
  it("renders a normal line diff for content under the cap", () => {
    renderPreview("a\nb\nc", "a\nb\nd");

    expect(screen.getByText("d")).toBeInTheDocument();
    expect(screen.queryByText(/zu groß|too large/i)).toBeNull();
  });

  it("shows the line number next to each added/removed line", () => {
    // "d" ersetzt "c" auf derselben Zeile 3 — im alten Text die Zeilennummer
    // der entfernten Zeile, im neuen Text die der hinzugefügten.
    renderPreview("a\nb\nc", "a\nb\nd");

    expect(screen.getByText("d").closest("div")?.textContent).toContain("+ ");
    expect(screen.getByText("d").closest("div")?.textContent).toContain("3");
    expect(screen.getByText("c").closest("div")?.textContent).toContain("3");
  });

  it("skips the line diff and shows a size hint when the new content exceeds the cap", () => {
    const oversized = "x".repeat(MAX_DIFF_INPUT_BYTES + 1);
    renderPreview("short before", oversized);

    expect(
      screen.getByText(/zu groß für Zeilen-Diff|too large for a line diff/i),
    ).toBeInTheDocument();
  });

  it("skips the line diff and shows a size hint when the previous content exceeds the cap", () => {
    const oversized = "x".repeat(MAX_DIFF_INPUT_BYTES + 1);
    renderPreview(oversized, "short after");

    expect(
      screen.getByText(/zu groß für Zeilen-Diff|too large for a line diff/i),
    ).toBeInTheDocument();
  });

  it("skips the line diff for many short lines that stay under the byte cap but exceed the line-product cap", () => {
    // spec-reviewer-Fund: der Byte-Cap allein hätte diesen Fall
    // durchgelassen (weit unter 256 KB) und die volle O(n·m)-DP-Tabelle
    // berechnet.
    const manyShortLines = Array.from({ length: 3000 }, (_, i) => `${i}`).join(
      "\n",
    );
    renderPreview(manyShortLines, manyShortLines);

    expect(
      screen.getByText(/zu groß für Zeilen-Diff|too large for a line diff/i),
    ).toBeInTheDocument();
  });

  it("still allows the write itself: the hint does not disable anything outside this preview", () => {
    // Die Komponente selbst enthält keinen Schreib-Button — dieser Test
    // dokumentiert die Invariante explizit: die Größen-Hinweis-Ansicht
    // rendert nur einen Absatz, keine deaktivierten Controls.
    const oversized = "x".repeat(MAX_DIFF_INPUT_BYTES + 1);
    const { container } = renderPreview("short", oversized);

    expect(container.querySelectorAll("button, input")).toHaveLength(0);
  });
});

/** Text of an element without the screen-reader-only parts. */
function shownText(el: Element | null | undefined): string {
  if (!el) return "";
  const c = el.cloneNode(true) as Element;
  c.querySelectorAll(".sr-only").forEach((n) => n.remove());
  return c.textContent ?? "";
}

describe("NoteDiffPreview changed and moved lines (Spec 0019, Abschnitt 4)", () => {
  it("renders a slightly changed line once and marks only the changed characters with <ins>", () => {
    const { container } = renderPreview(
      "host: a\nport: 80\nuser: b",
      "host: a\nport: 8080\nuser: b",
    );

    expect(container.querySelectorAll("ins")).toHaveLength(1);
    expect(shownText(container.querySelector("ins"))).toBe("80");
    expect(container.querySelectorAll("del")).toHaveLength(0);
    // one row only: the old and the new line are one entry
    expect(container.querySelectorAll("div.flex")).toHaveLength(1);
    expect(shownText(container.querySelector("div.flex"))).toContain(
      "port: 8080",
    );
  });

  it("marks removed words with <del> and gives the row an accessible kind label", () => {
    const { container } = renderPreview("mode: cat", "mode: dog");

    expect(shownText(container.querySelector("del"))).toBe("cat");
    expect(shownText(container.querySelector("ins"))).toBe("dog");
    expect(container.querySelector(".sr-only")?.textContent).toMatch(
      /Geänderte Zeile/,
    );
  });

  it("shows a moved line once with a marker and both line numbers", () => {
    const { container } = renderPreview(
      "one\ntwo\nthree\nfour",
      "two\nthree\nfour\none",
    );

    const rows = container.querySelectorAll("div.flex");
    expect(rows).toHaveLength(1);
    expect(rows[0].textContent).toContain("1→4");
    expect(
      screen.getByTitle("Von Zeile 1 nach Zeile 4 verschoben"),
    ).toHaveTextContent("verschoben 1→4");
    expect(rows[0].querySelector(".sr-only")?.textContent).toContain(
      "Von Zeile 1 nach Zeile 4",
    );
  });

  it("shows a change in invisible characters as a visible escape", () => {
    const { container } = renderPreview(
      "host: a\nport: 80",
      "host: a\r\nport: 80\u200b",
    );

    const text = shownText(container);
    expect(text).toContain("‹CR›");
    expect(text).toContain("‹U+200B›");
    expect(shownText(container.querySelector("ins"))).not.toBe("");
  });

  it("renders a real control character differently from its escape text typed literally", () => {
    const { container } = renderPreview("a\u200bb", "a\u200bb \u200b‹U+200B›");
    const added = container.querySelectorAll("div.flex")[1];
    const boxes = added.querySelectorAll("[data-invisible]");
    // Two real characters get a boxed element; the typed text stays plain.
    expect(boxes.length).toBe(2);
    for (const b of boxes)
      expect(b.getAttribute("data-invisible")).toBe("U+200B");
    expect(shownText(added)).toContain("‹U+200B›‹U+200B›");
  });

  it("gives a real control character a spoken name that its typed escape text does not have", () => {
    const { container } = renderPreview("a\u200bb", "a\u200bb \u200b‹U+200B›");
    const added = container.querySelectorAll("div.flex")[1];
    const box = added.querySelector("[data-invisible]")!;
    // the visible escape is hidden from assistive technology, the spoken name is not
    expect(box.querySelector("[aria-hidden='true']")?.textContent).toBe(
      "‹U+200B›",
    );
    expect(box.querySelector(".sr-only")?.textContent).toBe(
      "Unsichtbares Zeichen U+200B",
    );
    // typed text sits outside every box and is read as it is
    const clone = added.cloneNode(true) as Element;
    clone.querySelectorAll("[data-invisible]").forEach((n) => n.remove());
    const typed = clone.textContent ?? "";
    expect(typed).toContain("‹U+200B›");
  });

  it("names the removed and added parts for screen readers", () => {
    const { container } = renderPreview("mode: cat", "mode: dog");
    expect(container.querySelector("del .sr-only")?.textContent).toMatch(
      /^Entfernt/,
    );
    expect(container.querySelector("ins .sr-only")?.textContent).toMatch(
      /^Hinzugefügt/,
    );
  });

  it("collapses a run of one invisible character into one box with a count", () => {
    const run = "\u200b".repeat(5000);
    const { container } = renderPreview("a", `a${run}`);
    const boxes = container.querySelectorAll("[data-invisible]");
    expect(boxes).toHaveLength(1);
    expect(shownText(boxes[0])).toBe("‹U+200B›×5000");
    expect(boxes[0].querySelector(".sr-only")?.textContent).toContain("5000");
  });

  it("caps the number of boxes for alternating invisible characters", () => {
    const run = "\u200b\u200c".repeat(5000);
    const { container } = renderPreview("a", `a${run}b`);
    const boxes = container.querySelectorAll("[data-invisible]");
    expect(boxes.length).toBeLessThanOrEqual(51);
    expect(container.querySelector("[data-invisible='more']")).not.toBeNull();
    expect(container.textContent).toContain("b");
  });

  it("spends one box budget on the whole preview, not one per line", () => {
    const old = Array.from({ length: 200 }, (_, i) => `k${i}: a`).join("\n");
    const next = Array.from(
      { length: 200 },
      (_, i) => `k${i}: a${"\u200b\u200c".repeat(20)}`,
    ).join("\n");
    const { container } = renderPreview(old, next);
    const boxes = container.querySelectorAll("[data-invisible]");
    expect(boxes.length).toBeLessThanOrEqual(51 + 200);
    expect(
      container.querySelectorAll(
        "[data-invisible]:not([data-invisible='more'])",
      ).length,
    ).toBe(50);
  });

  it("puts the real invisible-character count before the content, so a typed box name sounds different", () => {
    // Removed part holds one real U+200B; the added part types the box name.
    const { container } = renderPreview(
      "mode: cat\u200b ok",
      "mode: dog Unsichtbares Zeichen U+200B ok",
    );
    const rows = container.querySelectorAll("div.flex");
    const del = rows[0].querySelector(".sr-only")!.textContent!;
    const ins = rows[1].querySelector(".sr-only")!.textContent!;
    expect(del).toMatch(/\(.*: 1\)/);
    expect(ins).toMatch(/\(.*: 0\)/);
    // The full accessible text differs, not only the count.
    const delFull = rows[0].textContent!.replace(/‹[^›]*›/g, "");
    const insFull = rows[1].textContent!;
    expect(delFull).toContain(": 1)");
    expect(insFull).toContain(": 0)");
    expect(insFull).toContain("Unsichtbares Zeichen U+200B");
  });

  it("always says the count for removed and added rows, including 0", () => {
    const parts = renderPreview("keep\nhost: a", "keep\nhost: b").container;
    const partLabels = Array.from(
      parts.querySelectorAll("del .sr-only, ins .sr-only"),
    ).map((e) => e.textContent!);
    expect(partLabels.length).toBe(2);
    for (const l of partLabels) expect(l).toMatch(/: 0\)/);
    const rows = renderPreview("keep\ngone", "keep").container;
    expect(rows.querySelector("div.flex")!.textContent).toMatch(/: 0\)/);
  });

  it("counts real invisible characters in an added part of a changed line", () => {
    const { container } = renderPreview("host: a", "host: a\u200b\u200c");
    expect(container.querySelector("ins .sr-only")!.textContent).toMatch(
      /\(.*2\)/,
    );
  });

  it("counts real invisible characters in whole added and removed lines", () => {
    const { container } = renderPreview("keep\ngone\u200b\u200c", "keep");
    const label = container
      .querySelectorAll("div.flex")[0]
      .querySelector(".sr-only")!.textContent!;
    expect(label).toMatch(/\(.*2\)/);
  });

  it("escapes default-ignorable characters and line separators too", () => {
    const { container } = renderPreview(
      "host: a\nport: 80",
      "host: a\u3164\nport: 80\u2028\u{E0001}",
    );

    const text = shownText(container);
    expect(text).toContain("‹U+3164›");
    expect(text).toContain("‹U+2028›");
    expect(text).toContain("‹U+E0001›");
  });

  it("marks added parts by an underline, not only by colour", () => {
    const { container } = renderPreview(
      "host: a\nport: 80",
      "host: a\nport: 8080",
    );

    expect(container.querySelector("ins")?.className).toContain("underline");
    expect(container.querySelector("ins")?.className).not.toContain(
      "no-underline",
    );
  });

  it("wraps long lines instead of scrolling horizontally", () => {
    const { container } = renderPreview("", "x".repeat(500));

    const text = container.querySelector("div.flex > span.whitespace-pre-wrap");
    expect(text?.className).toContain("break-words");
    expect(text?.className).toContain("min-w-0");
  });

  it("never shows a lone combining mark as an empty highlight", () => {
    const { container } = renderPreview("\u0301x", "x");

    const del = container.querySelector("del");
    expect(shownText(del)).toBe("◌\u0301");
  });
});
