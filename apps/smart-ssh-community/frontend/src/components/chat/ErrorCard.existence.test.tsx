import { describe, expect, it } from "vitest";
import { testI18n } from "../../testI18n";
import { errorCardText } from "./ErrorCard";

describe("errorCardText for an unchecked write target (#2031)", () => {
  it("names the path in the translated text", () => {
    const text = errorCardText(testI18n.getFixedT("en"), {
      type: "error",
      id: "e1",
      message: "backend text",
      code: "SSH_SFTP_EXISTENCE_UNKNOWN",
      details: { path: "/etc/nginx/nginx.conf" },
    });
    expect(text).toContain("'/etc/nginx/nginx.conf' was not written");
  });
});
