import { describe, expect, it } from "vitest";
import { render } from "@testing-library/react";
import { CommandText } from "./CommandText";

const shown = (text: string) => {
  const { container } = render(<code className="whitespace-pre-wrap"><CommandText text={text} /></code>);
  return container.querySelector("code")!;
};

describe("CommandText", () => {
  it("shows a carriage return as a visible marker, not a line break", () => {
    const code = shown("find /srv -name a\recho -o -print");
    expect(code.textContent).toBe("find /srv -name a\\recho -o -print");
    expect(code.textContent).not.toContain("\r");
    expect(code.querySelectorAll("[data-control-char]")).toHaveLength(1);
  });

  it("keeps newlines and tabs and marks the carriage return of \\r\\n", () => {
    expect(shown("a\r\nb\tc").textContent).toBe("a\\r\nb\tc");
  });

  it("marks other control characters and characters that hide or reorder text", () => {
    expect(shown("a\u000bb\u001bc\u0085d").textContent).toBe("a\\vb\\x1bc\\u0085d");
    expect(shown("a\u2028b\u202ec\u200bd\u00a0e").textContent).toBe("a\\u2028b\\u202ec\\u200bd\\u00a0e");
    expect(shown("a\u{e0041}b").textContent).toBe("a\\u{e0041}b");
  });

  it("leaves ordinary text, including a typed backslash-r, as plain text", () => {
    const code = shown("printf 'a\\rb'");
    expect(code.textContent).toBe("printf 'a\\rb'");
    expect(code.querySelectorAll("[data-control-char]")).toHaveLength(0);
  });
});
