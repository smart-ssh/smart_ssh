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

describe("NoteDiffPreview changed and moved lines (Spec 0019, Abschnitt 4)", () => {
  it("renders a slightly changed line once and marks only the changed characters with <ins>", () => {
    const { container } = renderPreview(
      "host: a\nport: 80\nuser: b",
      "host: a\nport: 8080\nuser: b",
    );

    expect(container.querySelectorAll("ins")).toHaveLength(1);
    expect(container.querySelector("ins")?.textContent).toBe("80");
    expect(container.querySelectorAll("del")).toHaveLength(0);
    // one row only: the old and the new line are one entry
    expect(container.querySelectorAll("div.flex")).toHaveLength(1);
    expect(container.querySelector("div.flex")?.textContent).toContain(
      "port: 8080",
    );
  });

  it("marks removed words with <del> and gives the row an accessible kind label", () => {
    const { container } = renderPreview("mode: cat", "mode: dog");

    expect(container.querySelector("del")?.textContent).toBe("cat");
    expect(container.querySelector("ins")?.textContent).toBe("dog");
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

    const text = container.textContent ?? "";
    expect(text).toContain("‹CR›");
    expect(text).toContain("‹U+200B›");
    expect(container.querySelector("ins")?.textContent).not.toBe("");
  });

  it("renders a real control character differently from its escape text typed literally", () => {
    const { container } = renderPreview("a\u200bb", "a\u200bb \u200b‹U+200B›");
    const added = container.querySelectorAll("div.flex")[1];
    const boxes = added.querySelectorAll("[data-invisible]");
    // Two real characters get a boxed element; the typed text stays plain.
    expect(boxes.length).toBe(2);
    for (const b of boxes) expect(b.getAttribute("data-invisible")).toBe("U+200B");
    expect(added.textContent).toContain("‹U+200B›‹U+200B›");
  });

  it("escapes default-ignorable characters and line separators too", () => {
    const { container } = renderPreview(
      "host: a\nport: 80",
      "host: a\u3164\nport: 80\u2028\u{E0001}",
    );

    const text = container.textContent ?? "";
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
    expect(del?.textContent).toBe("◌\u0301");
  });
});
