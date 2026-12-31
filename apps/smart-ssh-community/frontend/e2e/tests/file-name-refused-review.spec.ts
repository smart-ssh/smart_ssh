// Issue #2256: screenshots of the toast for a refused local file name, with
// the text for Windows and for the other systems.
import type { RemoteEntryDto } from "../../src/api/types";
import { expect, test } from "../support/app";
import { populated } from "../support/data";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

const file: RemoteEntryDto = {
  name: "nul.txt", path: "/home/deploy/nul.txt", isDir: false, size: 12, permissions: "rw-r--r--",
  modified: "2026-01-15T10:30:00Z", permissionsOctal: 0o644, uid: 1000, gid: 1000,
  owner: "deploy", group: "deploy", isSymlink: false, linkTarget: null, linkKind: null,
};

for (const system of ["windows", "linux"] as const) {
  test(`refused file name on ${system} is captured`, async ({ app }) => {
    const platform = system === "windows" ? "Win32" : "Linux x86_64";
    await app.page.addInitScript((value) => {
      Object.defineProperty(navigator, "platform", { get: () => value });
    }, platform);
    await app.launch({
      ...populated(),
      commands: {
        sftp_list: { result: [file] },
        sftp_download_default: {
          // The frontend takes only the name from the message; this is the
          // wording from before the translation, so the base run shows it.
          error: { code: "SFTP_UNSAFE_FILE_NAME", message: "Unsicherer Dateiname vom Server abgelehnt: 'nul.txt'" },
        },
      },
    });
    await openSession(app, "db-primary");
    await app.page.getByRole("button", { name: /^Files/ }).click();
    await app.page.getByRole("button", { name: /^Actions: nul\.txt$/ }).click();
    await app.page.getByRole("menuitem", { name: "Download", exact: true }).click();
    await expect(app.page.getByText(/Download.*nul\.txt.*failed/i)).toBeVisible();
    await captureScreen(app.page, `file-name-refused-${system}`);
  });
}
