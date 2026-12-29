import { describe, expect, it, vi } from "vitest";
import {
  diffInline,
  PAIRING_MAX_CANDIDATES,
  pairSimilarLines,
  tokenize,
  type DiffSegment,
} from "./lineDiffPairing";
import { type DiffLine, diffLines, shortNoteDiff } from "./textDiff";

const joinKinds = (segs: DiffSegment[], kinds: DiffSegment["kind"][]) =>
  segs
    .filter((s) => kinds.includes(s.kind))
    .map((s) => s.text)
    .join("");

/** Rebuilds both texts from the unfiltered diff result. */
function rebuild(lines: DiffLine[]): { before: string; after: string } {
  const oldSide: Array<[number, string]> = [];
  const newSide: Array<[number, string]> = [];
  for (const l of lines) {
    if (l.type === "unchanged") {
      oldSide.push([l.oldLineNumber!, l.text]);
      newSide.push([l.lineNumber, l.text]);
    } else if (l.type === "removed") {
      oldSide.push([l.lineNumber, l.text]);
    } else if (l.type === "added") {
      newSide.push([l.lineNumber, l.text]);
    } else {
      oldSide.push([
        l.oldLineNumber!,
        joinKinds(l.segments!, ["same", "removed"]),
      ]);
      newSide.push([l.lineNumber, joinKinds(l.segments!, ["same", "added"])]);
      expect(joinKinds(l.segments!, ["same", "added"])).toBe(l.text);
      expect(joinKinds(l.segments!, ["same", "removed"])).toBe(l.oldText);
    }
  }
  const text = (side: Array<[number, string]>) =>
    side
      .sort((x, y) => x[0] - y[0])
      .map((x) => x[1])
      .join("\n");
  return { before: text(oldSide), after: text(newSide) };
}

describe("tokenize / diffInline", () => {
  it("splits into words, punctuation and whitespace and loses nothing", () => {
    const line = "  port: 80,\tx_y=ä";
    expect(tokenize(line).join("")).toBe(line);
    expect(tokenize("port: 80")).toEqual(["port", ":", " ", "80"]);
  });

  it("marks only the added characters for port: 80 → port: 8080", () => {
    const segs = diffInline("port: 80", "port: 8080");
    expect(joinKinds(segs, ["added"])).toBe("80");
    expect(joinKinds(segs, ["removed"])).toBe("");
    expect(joinKinds(segs, ["same"])).toBe("port: 80");
  });

  it("marks a replaced word as removed and added", () => {
    const segs = diffInline("mode: cat", "mode: dog");
    expect(joinKinds(segs, ["removed"])).toBe("cat");
    expect(joinKinds(segs, ["added"])).toBe("dog");
  });

  it("makes a whitespace-only change visible as a removed/added segment", () => {
    expect(joinKinds(diffInline("a b", "a  b"), ["added"])).toBe("  ");
    expect(joinKinds(diffInline("a", "a "), ["added"])).toBe(" ");
    expect(joinKinds(diffInline("  a", "a"), ["removed"])).toBe("  ");
  });
});

describe("diffLines pairing", () => {
  it("shows a slightly changed line once, as a changed entry", () => {
    const lines = shortNoteDiff(
      "host: x\nport: 80\nuser: me",
      "host: x\nport: 8080\nuser: me",
    );
    expect(lines).toHaveLength(1);
    expect(lines[0].type).toBe("changed");
    expect(lines[0].lineNumber).toBe(2);
    expect(lines[0].moved).toBeUndefined();
    expect(joinKinds(lines[0].segments!, ["added"])).toBe("80");
  });

  it("pairs several changed lines of one block each with their own old version", () => {
    const before = "server: alpha\nport: 80\nuser: root";
    const after = "server: alpha2\nport: 8080\nuser: roots";
    const lines = diffLines(before, after);
    expect(lines.map((l) => l.type)).toEqual(["changed", "changed", "changed"]);
    expect(lines.map((l) => l.oldText)).toEqual(before.split("\n"));
    expect(lines.map((l) => l.moved)).toEqual([
      undefined,
      undefined,
      undefined,
    ]);
  });

  it("keeps two unrelated lines as one removed and one added line", () => {
    const lines = shortNoteDiff("alpha beta gamma", "one two three");
    expect(lines.map((l) => l.type).sort()).toEqual(["added", "removed"]);
  });

  it("shows a line that moved unchanged once, with both line numbers", () => {
    const lines = shortNoteDiff(
      "one\ntwo\nthree\nfour",
      "two\nthree\nfour\none",
    );
    expect(lines).toEqual([
      {
        type: "unchanged",
        text: "one",
        lineNumber: 4,
        oldLineNumber: 1,
        moved: true,
      },
    ]);
  });

  it("shows a line that moved and changed slightly with marker and highlight", () => {
    const lines = shortNoteDiff(
      "port: 80\nhost: a\nuser: b\nmode: c",
      "host: a\nuser: b\nmode: c\nport: 8080",
    );
    expect(lines).toHaveLength(1);
    expect(lines[0]).toMatchObject({
      type: "changed",
      moved: true,
      lineNumber: 4,
      oldLineNumber: 1,
    });
    expect(joinKinds(lines[0].segments!, ["added"])).toBe("80");
  });

  it("does not report blank or repeated identical lines as moved", () => {
    const before = "a\n\nb\n\nc\nsame\nsame";
    const after = "c\n\nsame\nb\n\nsame\na";
    const lines = diffLines(before, after);
    for (const l of lines) {
      if (l.moved) expect(["a", "b", "c"]).toContain(l.text);
      if (l.text === "" || l.text === "same") expect(l.moved).toBeUndefined();
    }
    expect(diffLines(before, after)).toEqual(lines);
  });

  it("shows a change only in leading, trailing or inner whitespace", () => {
    for (const [b, a] of [
      ["x = 1", "x =  1"],
      ["x = 1", "x = 1 "],
      ["x = 1", "  x = 1"],
    ]) {
      const lines = shortNoteDiff(`k\n${b}\nz`, `k\n${a}\nz`);
      expect(lines, `${b} → ${a}`).toHaveLength(1);
      expect(lines[0].type).toBe("changed");
      expect(lines[0].segments!.some((s) => s.kind !== "same")).toBe(true);
    }
  });

  it("rebuilds both texts completely (randomised property test)", () => {
    let seed = 12345;
    const rnd = (n: number) => {
      seed = (seed * 1103515245 + 12345) & 0x7fffffff;
      return seed % n;
    };
    const pool = [
      "",
      " ",
      "a",
      "port: 80",
      "port: 8080",
      "x = 1",
      "x =  1",
      "foo bar",
      "foo baz",
      "k: v",
      "  k: v",
    ];
    const randomText = () =>
      Array.from({ length: rnd(9) }, () => pool[rnd(pool.length)]).join("\n");
    for (let n = 0; n < 300; n++) {
      const before = randomText();
      const after = randomText();
      const lines = diffLines(before, after);
      const { before: b, after: a } = rebuild(lines);
      expect(b, `before #${n}`).toBe(before);
      expect(a, `after #${n}`).toBe(after);
      // each old and new line appears exactly once
      const nums = lines
        .filter((l) => l.type !== "removed")
        .map((l) => l.lineNumber);
      expect(new Set(nums).size).toBe(nums.length);
    }
  });
});

describe("pairing bound", () => {
  it("falls back to separate lines for two very long single lines", () => {
    const long = (w: string) =>
      Array.from({ length: 3000 }, (_, i) => `${w}${i}`).join(" ");
    const lines = diffLines(`${long("a")}`, `${long("a")}x`);
    expect(lines.map((l) => l.type).sort()).toEqual(["added", "removed"]);
    expect(rebuild(lines)).toEqual({
      before: long("a"),
      after: `${long("a")}x`,
    });
  });

  it("falls back to separate lines for a block with many changed lines", () => {
    const n = Math.ceil(Math.sqrt(PAIRING_MAX_CANDIDATES)) + 1;
    const before = Array.from({ length: n }, (_, i) => `key${i}: old`).join(
      "\n",
    );
    const after = Array.from({ length: n }, (_, i) => `key${i}: new`).join(
      "\n",
    );
    const lines = diffLines(before, after);
    expect(lines.every((l) => l.type === "added" || l.type === "removed")).toBe(
      true,
    );
    expect(lines).toHaveLength(2 * n);
  });

  it("pairs the same block below the bound", () => {
    const before = Array.from({ length: 50 }, (_, i) => `key${i}: old`).join(
      "\n",
    );
    const after = Array.from({ length: 50 }, (_, i) => `key${i}: new`).join(
      "\n",
    );
    expect(diffLines(before, after).every((l) => l.type === "changed")).toBe(
      true,
    );
  });

  it("pairSimilarLines returns nothing above the candidate bound", () => {
    const items = Array.from({ length: 600 }, () => ({
      text: "a b",
      block: 1,
    }));
    expect(pairSimilarLines(items, items)).toEqual([]);
  });
});

describe("pairing bounds and similarity on the word level (review of #2122)", () => {
  it("keeps two different key-like lines separate instead of interleaving them", () => {
    const a =
      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    const b =
      "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIPqzXk7RwTnV3bYh0LcEu9Fd2sQa4JmGoK8iNtB6yHrW";
    const lines = diffLines(a, b);
    expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
  });

  it("shows many unrelated checksum-style lines separately", () => {
    const hex = (n: number) => {
      let seed = n + 1;
      return Array.from({ length: 64 }, () => {
        seed = (seed * 1664525 + 1013904223) >>> 0;
        return ((seed >>> 24) & 15).toString(16);
      }).join("");
    };
    const before = Array.from(
      { length: 200 },
      (_, n) => `sha256 ${hex(n)}  file${n}`,
    ).join("\n");
    const after = Array.from(
      { length: 200 },
      (_, n) => `sha256 ${hex(n + 1000)}  file${n}`,
    ).join("\n");
    const lines = diffLines(before, after);
    expect(lines.length).toBeGreaterThanOrEqual(200);
    expect(lines.some((l) => l.type === "changed")).toBe(false);
  });

  it("stops refining to characters once the refinement budget is used up", () => {
    const word = `${"k".repeat(29)}m`;
    const other = `${"k".repeat(29)}n`;
    const old = `${word} x ${word}`;
    const neu = `${other} x ${other}`;
    const refinedWords = (budget: number) =>
      joinKinds(diffInline(old, neu, { left: budget }), ["same"]).split("k")
        .length - 1;
    // Enough budget for one word: only it is compared on characters.
    expect(refinedWords(30 * 30)).toBe(29);
    expect(refinedWords(2 * 30 * 30)).toBe(58);
    expect(refinedWords(0)).toBe(0);
  });

  it("charges only token lengths while rating candidates, never whole lines", () => {
    const longWord = "q".repeat(1000);
    const longLine = Array.from(
      { length: 150 },
      (_, i) => `${longWord}${i}`,
    ).join(" ");
    const short = Array.from({ length: 1000 }, (_, i) => `key${i}: v`).join(
      "\n",
    );
    const sizes: number[] = [];
    const replace = String.prototype.replace;
    const spy = vi
      .spyOn(String.prototype, "replace")
      .mockImplementation(function (
        this: string,
        ...args: Parameters<typeof replace>
      ) {
        sizes.push(this.length);
        return replace.apply(this, args);
      } as typeof replace);
    try {
      const lines = diffLines(
        `${longLine}\n${short}`,
        `${longLine}!\n${short}`,
      );
      expect(
        lines.some((l) => l.type === "changed" || l.type === "removed"),
      ).toBe(true);
    } finally {
      spy.mockRestore();
    }
    expect(Math.max(0, ...sizes)).toBeLessThan(10_000);
  });
});

describe("short edits and unusual characters (review of #2122)", () => {
  it("pairs a one-word edit of a short line", () => {
    for (const [a, b] of [
      ["hostname: webserver01", "hostname: webserver02"],
      ["name: alpha", "name: alpha2"],
    ]) {
      const lines = diffLines(a, b);
      expect(lines.map((l) => l.type)).toEqual(["changed"]);
    }
    expect(
      joinKinds(diffInline("name: alpha", "name: alpha2"), ["added"]),
    ).toBe("2");
  });

  it("keeps an accent with its base letter", () => {
    expect(tokenize("cafe\u0301 x")).toEqual(["cafe\u0301", " ", "x"]);
    const segs = diffInline("cafe\u0301", "cafe");
    expect(joinKinds(segs, ["removed"])).toBe("e\u0301");
    expect(joinKinds(segs, ["added"])).toBe("e");
  });

  it("shows one replaced word whole when it fails the gaps/similarity gate", () => {
    // `abcdefgh` → `hgfedcba` share a single character: refining would mark
    // seven scattered characters on each side.
    expect(diffInline("x abcdefgh y", "x hgfedcba y")).toEqual([
      { kind: "same", text: "x " },
      { kind: "removed", text: "abcdefgh" },
      { kind: "added", text: "hgfedcba" },
      { kind: "same", text: " y" },
    ]);
  });
});

describe("narrowed refinement (ADR 0181, #2122)", () => {
  it("still marks only the added characters of a short word", () => {
    expect(diffInline("port: 80", "port: 8080")).toEqual([
      { kind: "same", text: "port: 80" },
      { kind: "added", text: "80" },
    ]);
  });

  it("shows a word longer than 32 characters as a whole removed and added word", () => {
    const a = `${"k".repeat(32)}m`;
    const b = `${"k".repeat(32)}n`;
    expect(diffInline(a, b)).toEqual([
      { kind: "removed", text: a },
      { kind: "added", text: b },
    ]);
    const short = `${"k".repeat(30)}m`;
    expect(
      diffInline(short, `${"k".repeat(30)}n`).some((s) => s.kind === "same"),
    ).toBe(true);
  });

  it("never refines key-like words (letters and digits, 12+ characters)", () => {
    const a = "AbCd1234EfGh5678";
    const b = "AbCd1234EfGh5679";
    expect(diffInline(a, b)).toEqual([
      { kind: "removed", text: a },
      { kind: "added", text: b },
    ]);
  });

  it("keeps a combining mark after punctuation or whitespace with that character", () => {
    expect(tokenize("a .\u0301b \u0301")).toEqual([
      "a",
      " ",
      ".\u0301",
      "b",
      " \u0301",
    ]);
    const segs = diffInline("a.b", "a.\u0301b");
    expect(
      segs
        .filter((s) => s.kind !== "same")
        .every((s) => !/^\p{M}/u.test(s.text)),
    ).toBe(true);
  });
});

describe("key-like runs and bounded per-candidate work (review of #2122)", () => {
  // Deterministic pseudo-random values (no Math.random: reproducible failures).
  const rng = (seed: number) => () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 2 ** 32;
  };
  const hexOf = (next: () => number, n: number) =>
    Array.from({ length: n }, () => Math.floor(next() * 16).toString(16)).join(
      "",
    );
  const shapes: Record<string, (next: () => number) => string> = {
    "colon-separated fingerprint": (r) =>
      Array.from({ length: 16 }, () => hexOf(r, 2)).join(":"),
    "MAC address": (r) =>
      Array.from({ length: 6 }, () => hexOf(r, 2)).join(":"),
    UUID: (r) => [8, 4, 4, 4, 12].map((n) => hexOf(r, n)).join("-"),
    "short hash": (r) => `a${hexOf(r, 7)}`,
    "letter-only hex": (r) =>
      Array.from({ length: 8 }, () => "abcdef"[Math.floor(r() * 6)]).join(""),
    "key line with an options prefix": (r) =>
      `from="10.0.0.1",no-pty ssh-ed25519 AAAAC3NzaC1lZDI1NTE5${Array.from(
        { length: 44 },
        () =>
          "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"[
            Math.floor(r() * 62)
          ],
      ).join("")}`,
  };

  for (const [name, make] of Object.entries(shapes)) {
    it(`keeps two unrelated values apart: ${name}`, () => {
      const next = rng(name.length * 7919);
      for (let n = 0; n < 25; n++) {
        const lines = diffLines(`id: ${make(next)}`, `id: ${make(next)}`);
        expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
      }
    });
  }

  it("shows a changed piece of a key-like run whole, not character by character", () => {
    for (const [a, b, whole] of [
      ["mac 00:1a:2b:3c:4d:5e", "mac 00:1a:2b:3c:4d:5f", "5e"],
      [
        "id 123e4567-e89b-12d3-a456-426614174000",
        "id 123e4567-e89b-12d3-a456-426614174001",
        "426614174000",
      ],
      ["commit 1a2b3c4", "commit 1a2b3c5", "1a2b3c4"],
      ["tag deadbeef", "tag deadbeaf", "deadbeef"],
    ]) {
      expect(joinKinds(diffInline(a, b), ["removed"])).toBe(whole);
    }
  });

  it("still refines a short word next to harmless numbers and dates", () => {
    expect(
      joinKinds(diffInline("date 2024-01-15", "date 2024-01-16"), ["added"]),
    ).toBe("6");
    expect(
      joinKinds(diffInline("ip 192.168.1.10", "ip 192.168.1.100"), ["added"]),
    ).toBe("0");
  });

  it("does not count separators matched inside a key-like run towards similarity", () => {
    // Only the 40 shared `/` could make the lines similar.
    const lines = diffLines(
      `f9e8d7c6b5${"/".repeat(40)}`,
      `a1b2c3d4e5${"/".repeat(40)}`,
    );
    expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
  });

  const totalChars = (items: Array<{ text: string }>) =>
    items.reduce((n, i) => n + i.text.length, 0);

  it("examines a long single word once per line, not once per candidate", () => {
    const removed = [{ text: "q".repeat(100_000), block: 0 }];
    const added = Array.from({ length: 1000 }, (_, i) => ({
      text: `w${i}`,
      block: 0,
    }));
    const meter = { scanned: 0 };
    expect(pairSimilarLines(removed, added, meter)).toEqual([]);
    expect(meter.scanned).toBeLessThan(
      4 * (totalChars(removed) + totalChars(added)),
    );
  });

  it("rates a long key-like word against many short lines in constant work per pair", () => {
    const short = Array.from({ length: 1000 }, (_, i) => ({
      text: `${i}/x`,
      block: 0,
    }));
    // Time, not the hand-kept meter (it cannot see an unmetered scan): the
    // per-pair work must not grow with the word, so an 8x longer word may cost
    // far less than 8x (the slack absorbs scheduler noise).
    const best = (n: number, flip: boolean) => {
      const long = [{ text: `a1${"b2c3".repeat(n)}`, block: 0 }];
      let ms = Infinity;
      for (let rep = 0; rep < 3; rep++) {
        const t0 = performance.now();
        if (flip) pairSimilarLines(short, long);
        else pairSimilarLines(long, short);
        ms = Math.min(ms, performance.now() - t0);
      }
      return ms;
    };
    for (const flip of [false, true]) {
      expect(best(100_000, flip)).toBeLessThan(3 * best(12_500, flip) + 60);
    }
  });

  it("never refines a hex run written as escape sequences", () => {
    const next = rng(77);
    for (let n = 0; n < 25; n++) {
      const make = () =>
        Array.from({ length: 6 }, () => `\\x${hexOf(next, 2)}`).join("");
      expect(
        diffLines(`s: "${make()}"`, `s: "${make()}"`).map((l) => l.type),
      ).toEqual(["removed", "added"]);
    }
    const make = () =>
      Array.from({ length: 4 }, () => `\\u${hexOf(next, 4)}`).join("");
    expect(
      diffLines(`s: "${make()}"`, `s: "${make()}"`).map((l) => l.type),
    ).toEqual(["removed", "added"]);
  });

  it("never refines hex digits written as 7-char escape tokens, numeric references or single-digit escapes", () => {
    const next = rng(2122);
    const shapes: Array<[string, () => string]> = [
      // One token of 7 characters of which 6 are hex digits.
      ["6-digit \\x", () => `\\x${hexOf(next, 6)}`],
      ["6-digit reference", () => `&#x${hexOf(next, 6)};`],
      // 7 hex digits behind the prefix: the whole token is mostly hex too.
      ["long \\x", () => `\\x${hexOf(next, 7)}`],
      ["long \\u", () => `\\u${hexOf(next, 7)}`],
      ["numeric reference", () => `&#x${hexOf(next, 8)};`],
      [
        "numeric references run",
        () => Array.from({ length: 2 }, () => `&#x${hexOf(next, 4)};`).join(""),
      ],
      [
        "two \\u escapes",
        () => Array.from({ length: 2 }, () => `\\u${hexOf(next, 4)}`).join(""),
      ],
    ];
    for (const [name, make] of shapes) {
      for (let n = 0; n < 25; n++) {
        const lines = diffLines(`s: "${make()}"`, `s: "${make()}"`);
        expect(
          lines.map((l) => l.type),
          name,
        ).toEqual(["removed", "added"]);
      }
    }
  });

  it("never refines a run of single-digit escapes (digits add up to 7)", () => {
    const next = rng(31);
    // Disjoint digit sets, so no escape token is equal on both sides.
    const make = (base: number) =>
      Array.from(
        { length: 7 },
        () => `\\x${(base + Math.floor(next() * 8)).toString(16)}`,
      ).join("");
    for (let n = 0; n < 25; n++) {
      const lines = diffLines(`s: "${make(0)}"`, `s: "${make(8)}"`);
      expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
    }
  });

  it("shows a run with a single escape as whole words (ADR 0181)", () => {
    const kinds = (a: string, b: string) =>
      joinKinds(diffInline(a, b), ["added"]);
    expect(kinds('s: "\\u00e9"', 's: "\\u00e8"')).toBe("u00e8");
    expect(kinds("s: a\\n1", "s: a\\n2")).toBe("n2");
    expect(kinds("s: \\x{41}b", "s: \\x{42}b")).toBe("42");
  });

  it("never refines a run with escape syntax, whatever the notation", () => {
    const next = rng(2122);
    const digits = (n: number) =>
      Array.from({ length: n }, () => Math.floor(next() * 10)).join("");
    const notations: Array<[string, () => string]> = [
      ["\\x", () => `\\x${hexOf(next, 2)}`],
      ["\\u", () => `\\u${hexOf(next, 4)}`],
      ["\\u{}", () => `\\u{${hexOf(next, 4)}}`],
      ["\\x{}", () => `\\x{${hexOf(next, 2)}}`],
      ["escape then letter", () => `\\x${hexOf(next, 2)}z`],
      ["octal", () => `\\${digits(3)}`],
      ["decimal reference", () => `&#${digits(4)};`],
      ["hex reference", () => `&#x${hexOf(next, 4)};`],
      ["percent", () => `%${hexOf(next, 2)}`],
      ["percent u", () => `%u${hexOf(next, 4)}`],
    ];
    // Refined means a word is cut: a changed piece directly next to a same
    // piece with word characters on both sides of the cut.
    const wordChar = /[\p{L}\p{N}_]/u;
    const cutsAWord = (segs: DiffSegment[]) =>
      segs.some((seg, i) => {
        const prev = segs[i - 1];
        return (
          prev !== undefined &&
          (prev.kind === "same") !== (seg.kind === "same") &&
          wordChar.test(prev.text.slice(-1)) &&
          wordChar.test(seg.text.charAt(0))
        );
      });
    for (const [name, make] of notations) {
      for (let n = 0; n < 25; n++) {
        const segs = diffInline(`s: "${make()}"`, `s: "${make()}"`);
        expect(
          segs.some((seg) => seg.kind !== "same"),
          name,
        ).toBe(true);
        expect(cutsAWord(segs), name + JSON.stringify(segs)).toBe(false);
      }
    }
  });

  it("still refines a plain percent sign and a short number", () => {
    expect(joinKinds(diffInline("up 50% x", "up 60% x"), ["added"])).toBe("6");
    expect(joinKinds(diffInline("port: 80", "port: 8080"), ["added"])).toBe(
      "80",
    );
    expect(
      joinKinds(diffInline("host webserver01", "host webserver02"), ["added"]),
    ).toBe("2");
  });

  it("does not let removed or added separators of a key-like run raise the similarity", () => {
    // Same words, but every separator differs: the separators count in the
    // total, so the lines are no longer one changed line.
    const lines = diffLines(
      `aa:bb:cc${"!".repeat(10)}`,
      `aa.bb.cc${"?".repeat(10)}`,
    );
    expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
  });

  it("treats a 0x-prefixed hex value like the bare hex value", () => {
    expect(
      joinKinds(diffInline("v 0xdeadbeef", "v 0xdeadbeaf"), ["removed"]),
    ).toBe("0xdeadbeef");
    const next = rng(4242);
    for (let n = 0; n < 25; n++) {
      const lines = diffLines(
        `id: 0x${hexOf(next, 8)}`,
        `id: 0x${hexOf(next, 8)}`,
      );
      expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
    }
  });

  it("never refines a word of 7+ characters that is mostly hex digits (ADR 0181)", () => {
    const next = rng(2122);
    // Random pairs of hex values with up to a third non-hex characters, in any
    // position and any length from 7 to 16: always whole removed/added lines.
    for (let n = 0; n < 200; n++) {
      const make = () => {
        const len = 7 + Math.floor(next() * 10);
        const chars = hexOf(next, len).split("");
        for (let k = Math.floor((next() * len) / 3); k > 0; k--) {
          chars[Math.floor(next() * len)] = "xyzgGkq"[Math.floor(next() * 7)];
        }
        return chars.join("");
      };
      const lines = diffLines(`id: ${make()}`, `id: ${make()}`);
      expect(lines.map((l) => l.type)).toEqual(["removed", "added"]);
    }
    // One character of a shared value changes: still whole words.
    for (let n = 0; n < 100; n++) {
      const v = hexOf(next, 8 + Math.floor(next() * 12));
      const at = Math.floor(next() * v.length);
      const w = v.slice(0, at) + (v[at] === "0" ? "1" : "0") + v.slice(at + 1);
      expect(diffLines(`id: ${v}`, `id: ${w}`).map((l) => l.type)).toEqual([
        "removed",
        "added",
      ]);
    }
    expect(
      joinKinds(diffInline("tag deadbeef", "tag deadbexf"), ["removed"]),
    ).toBe("deadbeef");
    expect(
      joinKinds(diffInline("tag deadbexf", "tag deadbexg"), ["removed"]),
    ).toBe("deadbexf");
  });

  it("pins the edges of the mostly-hex rule: 7 characters, two thirds hex", () => {
    // Exactly two non-hex characters: whole word.
    expect(joinKinds(diffInline("t deadbexg", "t deadbexh"), ["removed"])).toBe(
      "deadbexg",
    );
    // Exactly 7 characters: whole word.
    expect(joinKinds(diffInline("t abcdef0", "t abcdef1"), ["removed"])).toBe(
      "abcdef0",
    );
    // Below two thirds hex (5 of 8): still refined to the changed character.
    expect(joinKinds(diffInline("t deadbxyg", "t deadbxyh"), ["removed"])).toBe(
      "g",
    );
    // Exactly two thirds (6 of 9): whole word.
    expect(
      joinKinds(diffInline("t deadbxyg9", "t deadbxyh9"), ["removed"]),
    ).toBe("deadbxyg9");
    // 6 characters: still refined.
    expect(joinKinds(diffInline("t abcde0", "t abcde1"), ["removed"])).toBe(
      "0",
    );
  });

  it("still marks characters in short or mostly non-hex words; a long number counts like a hash", () => {
    expect(joinKinds(diffInline("port: 80", "port: 8080"), ["added"])).toBe(
      "80",
    );
    expect(
      joinKinds(diffInline("host webserver01", "host webserver02"), [
        "removed",
      ]),
    ).toBe("1");
    // A long number counts like a hash: whole word.
    expect(joinKinds(diffInline("n 12345678", "n 12345679"), ["removed"])).toBe(
      "12345678",
    );
    expect(joinKinds(diffInline("x decade", "x decide"), ["removed"])).toBe(
      "a",
    );
  });

  it("checks a whitespace-heavy line for blankness once, not once per candidate", () => {
    const removed = Array.from({ length: 3 }, (_, i) => ({
      text: `${" ".repeat(50_000)}x${i}`,
      block: 0,
    }));
    const added = Array.from({ length: 1000 }, (_, i) => ({
      text: `w${i}`,
      block: 0,
    }));
    const meter = { scanned: 0 };
    pairSimilarLines(removed, added, meter);
    expect(meter.scanned).toBeLessThan(
      4 * (totalChars(removed) + totalChars(added)),
    );
  });
});
