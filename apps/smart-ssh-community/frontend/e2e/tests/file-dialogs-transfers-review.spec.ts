// Issue #1386: screenshots of the transfer and elevation dialogs of the file
// browser (upload conflict, folder confirm/summary, elevation failure, stop prompt).
import type { AppDriver } from "../support/app";
import { expect, test } from "../support/app";
import { expectNoSeriousA11yViolations } from "../support/axe";
import { populated } from "../support/data";
import { expectFullyInViewport, expectNoHorizontalPageScroll, expectUsable } from "../support/layout";
import { captureScreen } from "../support/screenshots";
import { openSession } from "../support/session";

const ops = [
  { id: "1", kind: "download", path: "/var/backups/db.tar.gz", bytesDone: 52_428_800, bytesTotal: 209_715_200, filesDone: null, filesTotal: null },
  { id: "2", kind: "delete", path: "/var/log/old", bytesDone: null, bytesTotal: null, filesDone: 12, filesTotal: 40 },
];

async function openFiles(app: AppDriver, commands: Record<string, { result: unknown } | { error: unknown } | { hold: true }>) {
  await app.launch({ ...populated(), commands: { sftp_list: { result: [] }, ...commands } });
  await openSession(app, "db-primary");
  await app.page.getByRole("button", { name: /^Files/ }).click();
}

test("upload conflict dialog is captured", async ({ app }) => {
  await openFiles(app, {
    pick_upload_files: { result: ["/home/me/app.bin"] },
    sftp_exists: { result: true },
    read_local_text_preview: { result: { text: null, size: 2_097_152 } },
    sftp_read_text: { error: { code: "binary", message: "binary file" } },
  });
  await app.page.getByRole("button", { name: "Upload", exact: true }).click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-upload-conflict");
});

// Issue #2275: the longest form of the confirmation, a link written in place.
test("upload conflict dialog for a link written in place is captured", async ({ app }) => {
  await openFiles(app, {
    pick_upload_files: { result: ["/home/me/app.bin"] },
    sftp_exists: { result: true },
    sftp_overwrite_preview: {
      result: { linkTarget: "/srv/releases/2026-01-15-build-4711/artifacts/app.bin", inPlace: true },
    },
    read_local_text_preview: { result: { text: null, size: 2_097_152 } },
    sftp_read_text: { error: { code: "binary", message: "binary file" } },
  });
  await app.page.getByRole("button", { name: "Upload", exact: true }).click();
  const dialog = app.page.getByRole("dialog");
  await expect(dialog).toContainText("/srv/releases/2026-01-15-build-4711/artifacts/app.bin");
  await expect(dialog).toContainText("can leave it incomplete");
  await expectNoHorizontalPageScroll(app.page);
  await expectNoSeriousA11yViolations(app.page, "file-dialog-upload-conflict-link");
  await captureScreen(app.page, "file-dialog-upload-conflict-link");
});

test("folder confirm dialog is captured", async ({ app }) => {
  await openFiles(app, {
    pick_upload_folder: { result: "/home/me/site" },
    sftp_upload_folder_preview: {
      result: { folderName: "site", fileCount: 14, folderCount: 3, skipped: [],
        overwrites: [
          { path: "/srv/site/index.html", linkTarget: "/srv/releases/current/index.html", inPlace: false },
          { path: "/srv/site/css/app.css", linkTarget: null, inPlace: true },
        ],
      },
    },
  });
  await app.page.getByRole("button", { name: "Upload folder", exact: true }).click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-folder-confirm");
});

test("refused elevated folder upload is captured", async ({ app }) => {
  await openFiles(app, {
    pick_upload_folder: { result: "/home/me/site" },
    sftp_upload_folder_preview: {
      error: { code: "SFTP_UPLOAD_FOLDER_NOT_PRIVATE", message: "raw backend text" },
    },
    sftp_elevation_enable: {
      result: {
        active: true, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: [],
        serverLogging: false, sudoAuth: "nopasswd", failure: null,
      },
    },
    sftp_elevation_status: { result: "root" },
  });
  await app.page.getByRole("button", { name: /Elevated rights/ }).click();
  await expect(app.page.getByRole("button", { name: "End elevated rights" })).toBeVisible();
  await app.page.getByRole("button", { name: "Upload folder", exact: true }).click();
  const toast = app.page.getByText(/only uploaded where no other user can write/);
  await expectFullyInViewport(toast);
  // The refusal advises uploading without elevated rights: no "(as root)".
  await expect(toast).not.toContainText("(as root)");
  await captureScreen(app.page, "file-toast-folder-upload-refused");
});

test("folder summary dialog is captured", async ({ app }) => {
  await openFiles(app, {
    pick_upload_folder: { result: "/home/me/site" },
    sftp_upload_folder_preview: { result: { folderName: "site", fileCount: 14, folderCount: 3, overwrites: [], skipped: [] } },
    sftp_upload_folder: {
      result: {
        folderName: "site", filesUploaded: 12, foldersCreated: 3, notAttempted: 0,
        skipped: [{ path: "site/current", reason: "symlink" }],
        failed: [{ path: "site/secret.key", error: "Permission denied" }],
      },
    },
  });
  await app.page.getByRole("button", { name: "Upload folder", exact: true }).click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-folder-summary");
});

test("elevation failure dialog is captured", async ({ app }) => {
  await openFiles(app, {
    sftp_elevation_enable: {
      result: {
        active: false, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: [],
        serverLogging: false, sudoAuth: null, failure: { kind: "notAllowed", sudoersLine: "deploy ALL=(ALL) NOPASSWD: ALL", detail: null },
      },
    },
  });
  await app.page.getByRole("button", { name: /Elevated rights/ }).click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-elevation-failure");
});

test("stop prompt dialog is captured", async ({ app }) => {
  await openFiles(app, {
    sftp_elevation_enable: {
      result: {
        active: true, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: ops,
        serverLogging: false, sudoAuth: null, failure: null,
      },
    },
  });
  await app.page.getByRole("button", { name: /Elevated rights/ }).click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-stop-prompt");
});

test("local edit upload dialog is captured", async ({ app }) => {
  const file = {
    name: "app.bin", path: "/home/deploy/app.bin", isDir: false, size: 1_048_576, permissions: "rw-r--r--",
    modified: "2026-01-15T10:30:00Z", permissionsOctal: 0o644, uid: 1000, gid: 1000,
    owner: "deploy", group: "deploy", isSymlink: false, linkTarget: null, linkKind: null,
  };
  await openFiles(app, {
    sftp_list: { result: [file] },
    sftp_open_for_editing: { result: { localPath: "/tmp/edit/app.bin", remoteModified: "2026-01-15T10:30:00Z" } },
    local_file_mtime: { result: "2026-01-15T11:00:00Z" },
    read_local_text_preview: { result: { text: null, size: 1_179_648 } },
    sftp_read_text: { error: { code: "binary", message: "binary file" } },
    sftp_stat: { result: file },
    open_edit_copy: { result: null },
  });
  await app.page.getByRole("button", { name: /^Actions: app.bin$/ }).click();
  await app.page.getByRole("menuitem", { name: "Open locally…", exact: true }).click();
  await app.setCommand("local_file_mtime", { result: "2026-01-15T12:00:00Z" });
  await expect(app.page.getByText(/was changed locally/)).toBeVisible({ timeout: 10_000 });
  await app.page.getByRole("button", { name: "Upload", exact: true }).last().click();
  await expect(app.page.getByRole("dialog")).toBeVisible();
  await captureScreen(app.page, "file-dialog-local-edit-upload");
});

// Issue #2059: the unsafe sftp-server dialog, and where the focus goes when each
// elevation dialog closes.
const LONG_SFTP_SERVER_PATH = `/usr/lib/openssh/${"very-long-directory-name/".repeat(8)}sftp-server`;

const unsafeConfirmation = {
  active: false, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: [],
  serverLogging: false, sudoAuth: null, failure: null,
  unsafeSftpServerConfirmation: LONG_SFTP_SERVER_PATH, unsafeSftpServerAuth: "nopasswd", unsafeSftpServerKind: "unsafeEntry",
};
const failureResult = {
  active: false, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: [],
  serverLogging: false, sudoAuth: null, failure: { kind: "notAllowed", sudoersLine: "deploy ALL=(ALL) NOPASSWD: ALL", detail: null },
};
const stopResult = {
  active: true, targetUser: "root", sftpServerPath: null, warning: null, runningOperations: ops,
  serverLogging: false, sudoAuth: null, failure: null,
};
const startedResult = {
  active: true, targetUser: "root", sftpServerPath: LONG_SFTP_SERVER_PATH, warning: null, runningOperations: [],
  serverLogging: false, sudoAuth: "nopasswd", failure: null,
};

test("unsafe sftp-server dialog: layout, axe and a long path at both sizes", async ({ app }) => {
  test.setTimeout(90_000);
  await openFiles(app, { sftp_elevation_enable: { result: unsafeConfirmation } });
  await app.page.getByRole("button", { name: /Elevated rights/ }).click();
  const dialog = app.page.getByRole("alertdialog", { name: "Start the elevated mode anyway?" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByTestId("unsafe-sftp-server-path")).toHaveText(LONG_SFTP_SERVER_PATH);
  for (const size of [{ width: 1280, height: 800 }, { width: 800, height: 560 }]) {
    await app.page.setViewportSize(size);
    await expectFullyInViewport(dialog);
    await expectUsable(dialog.getByRole("button", { name: "Cancel", exact: true }));
    await expectUsable(dialog.getByRole("button", { name: "Start anyway", exact: true }));
    await expectFullyInViewport(dialog.getByTestId("unsafe-sftp-server-path"));
    await expectNoHorizontalPageScroll(app.page, dialog);
    await expectNoSeriousA11yViolations(app.page, "file-dialog-unsafe-sftp-server");
  }
  await captureScreen(app.page, "file-dialog-unsafe-sftp-server");
});

const toggle = (app: AppDriver) => app.page.getByRole("button", { name: /Elevated rights/ });

test.describe("focus returns to the elevation toggle", () => {
  const closers: Record<string, { open: { result: unknown }; dialog: string; ways: { name: string; close: (app: AppDriver) => Promise<void> }[] }> = {
    unsafe: {
      open: { result: unsafeConfirmation },
      dialog: "Start the elevated mode anyway?",
      ways: [
        { name: "Cancel", close: (app) => app.page.getByRole("button", { name: "Cancel", exact: true }).click() },
        { name: "Escape", close: (app) => app.page.keyboard.press("Escape") },
        {
          name: "Start anyway",
          close: async (app) => {
            await app.setCommand("sftp_elevation_enable", { result: startedResult });
            await app.page.getByRole("button", { name: "Start anyway", exact: true }).click();
          },
        },
      ],
    },
    failure: {
      open: { result: failureResult },
      dialog: "Elevated rights not possible",
      ways: [
        { name: "Close", close: (app) => app.page.getByRole("button", { name: "Close", exact: true }).click() },
        { name: "Escape", close: (app) => app.page.keyboard.press("Escape") },
      ],
    },
    stop: {
      open: { result: stopResult },
      dialog: "End elevated rights?",
      ways: [
        { name: "Cancel", close: (app) => app.page.getByRole("button", { name: "Cancel", exact: true }).click() },
        { name: "Escape", close: (app) => app.page.keyboard.press("Escape") },
      ],
    },
  };
  for (const [kind, c] of Object.entries(closers)) {
    for (const way of c.ways) {
      test(`${kind} dialog, closed by ${way.name}`, async ({ app }) => {
        await openFiles(app, { sftp_elevation_enable: c.open });
        await toggle(app).click();
        await expect(app.page.getByRole(kind === "unsafe" ? "alertdialog" : "dialog", { name: c.dialog })).toBeVisible();
        await way.close(app);
        await expect(app.page.getByRole("alertdialog").or(app.page.getByRole("dialog"))).toHaveCount(0);
        // After "Start anyway" the mode is on and the toggle is replaced by the banner's switch-off button.
        const target = way.name === "Start anyway"
          ? app.page.getByRole("button", { name: "End elevated rights", exact: true })
          : toggle(app);
        await expect(target).toBeFocused();
      });
    }
  }
});

test("holding Enter on \"Start anyway\" keeps the elevated mode on", async ({ app }) => {
  await openFiles(app, { sftp_elevation_enable: { result: unsafeConfirmation } });
  await toggle(app).click();
  await expect(app.page.getByRole("alertdialog", { name: "Start the elevated mode anyway?" })).toBeVisible();
  await app.setCommand("sftp_elevation_enable", { result: startedResult });
  const start = app.page.getByRole("button", { name: "Start anyway", exact: true });
  await start.focus();
  // Two key-downs without a key-up: the second one is an auto-repeat that lands on the banner button.
  await app.page.keyboard.down("Enter");
  const endButton = app.page.getByRole("button", { name: "End elevated rights", exact: true });
  await expect(endButton).toBeFocused();
  await app.page.keyboard.down("Enter");
  await app.page.keyboard.down("Enter");
  await app.page.keyboard.up("Enter");
  await expect(app.page.getByRole("dialog")).toHaveCount(0);
  await expect(app.page.getByRole("alertdialog")).toHaveCount(0);
  await expect(endButton).toBeVisible();
  await expect(endButton).toBeFocused();
});

test.describe("focus after the stop dialog opened from the banner", () => {
  const endButton = (app: AppDriver) => app.page.getByRole("button", { name: "End elevated rights", exact: true });
  for (const way of ["Cancel", "Escape"]) {
    test(`closed by ${way}, the focus stays on the banner button`, async ({ app }) => {
      await openFiles(app, {
        sftp_elevation_enable: { result: { ...startedResult, sftpServerPath: null } },
        sftp_elevation_disable: { result: { disabled: false, runningOperations: ops } },
      });
      await toggle(app).click();
      await endButton(app).click();
      const dialog = app.page.getByRole("dialog", { name: "End elevated rights?" });
      await expect(dialog).toBeVisible();
      if (way === "Cancel") await dialog.getByRole("button", { name: "Cancel", exact: true }).click();
      else await app.page.keyboard.press("Escape");
      await expect(app.page.getByRole("dialog")).toHaveCount(0);
      await expect(endButton(app)).toBeFocused();
    });
  }
});

test.describe("focus while the elevation check is still running", () => {
  test("the toggle keeps the focus, so the failure dialog returns it there", async ({ app }) => {
    await openFiles(app, { sftp_elevation_enable: { hold: true } });
    await toggle(app).click();
    // While the check runs the button's name is "Enabling…".
    const busy = app.page.getByRole("group", { name: "Elevated rights" }).getByRole("button").first();
    await expect(busy).toHaveAttribute("aria-disabled", "true");
    await expect(busy).toBeFocused();
    // A second click during the check must not start a second one.
    await busy.click({ force: true });
    expect(await app.calls("sftp_elevation_enable")).toHaveLength(1);
    await app.release("sftp_elevation_enable", { result: failureResult });
    await expect(app.page.getByRole("dialog", { name: "Elevated rights not possible" })).toBeVisible();
    await app.page.getByRole("button", { name: "Close", exact: true }).click();
    await expect(app.page.getByRole("dialog")).toHaveCount(0);
    await expect(toggle(app)).toBeFocused();
  });

  test("a focus the user moved elsewhere stays when the mode starts", async ({ app }) => {
    await openFiles(app, { sftp_elevation_enable: { hold: true } });
    await toggle(app).click();
    const other = app.page.getByRole("button", { name: "Refresh" }).first();
    await other.focus();
    await app.release("sftp_elevation_enable", { result: { ...startedResult, sftpServerPath: null } });
    await expect(app.page.getByRole("button", { name: "End elevated rights", exact: true })).toBeVisible();
    await expect(other).toBeFocused();
  });
});
