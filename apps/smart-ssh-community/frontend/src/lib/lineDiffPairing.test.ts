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

  it("pairs nothing quickly for many checksum-style lines (one budget for all in-line work)", () => {
    const hex = (n: number) =>
      Array.from({ length: 64 }, (_, k) =>
        ((n * 31 + k * 7) % 16).toString(16),
      ).join("");
    const before = Array.from(
      { length: 200 },
      (_, n) => `sha256 ${hex(n)}  file${n}`,
    ).join("\n");
    const after = Array.from(
      { length: 200 },
      (_, n) => `sha256 ${hex(n + 1000)}  file${n}`,
    ).join("\n");
    const t0 = performance.now();
    const lines = diffLines(before, after);
    expect(performance.now() - t0).toBeLessThan(1500);
    expect(lines.length).toBeGreaterThanOrEqual(200);
  });

  it("stops refining to characters once the refinement budget is used up", () => {
    const word = `${"a".repeat(29)}b`;
    const other = `${"a".repeat(29)}c`;
    const old = `${word} x ${word}`;
    const neu = `${other} x ${other}`;
    const refinedWords = (budget: number) =>
      joinKinds(diffInline(old, neu, { left: budget }), ["same"]).split("a")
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

  it("does not interleave two unrelated words in lines with a long common part", () => {
    const segs = diffInline(
      "name: kubernetes-cluster",
      "name: abcdefghijklmnopqrstuvwxy",
    );
    expect(joinKinds(segs, ["same"])).toBe("name: ");
  });
});

describe("narrowed refinement (ADR 0177, #2122)", () => {
  it("still marks only the added characters of a short word", () => {
    expect(diffInline("port: 80", "port: 8080")).toEqual([
      { kind: "same", text: "port: 80" },
      { kind: "added", text: "80" },
    ]);
  });

  it("shows a word longer than 32 characters as a whole removed and added word", () => {
    const a = `${"a".repeat(32)}b`;
    const b = `${"a".repeat(32)}c`;
    expect(diffInline(a, b)).toEqual([
      { kind: "removed", text: a },
      { kind: "added", text: b },
    ]);
    const short = `${"a".repeat(30)}b`;
    expect(
      diffInline(short, `${"a".repeat(30)}c`).some((s) => s.kind === "same"),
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
