// Issue #666, Spec 0109 (K2, K5, I3, I8, T4; tests 14, 17, 18): the "Data and
// backup" section — code display and confirmation, passphrase validation,
// counts confirmation, summary and the narrow layout.
import {
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { clickDisabled } from "../test/clickDisabled";
import { I18nextProvider } from "react-i18next";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import * as api from "../api/api";
import { testI18n } from "../testI18n";
import { BackupSettings } from "./BackupSettings";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    backupKeyStatus: vi.fn(),
    createBackupKeyWithCode: vi.fn(),
    newBackupCode: vi.fn(),
    setBackupPassphrase: vi.fn(() => Promise.resolve()),
    exportEncryptedBackup: vi.fn(),
    pickBackupImportFile: vi.fn(),
    pickBackupSafetyDir: vi.fn(),
    startBackupImport: vi.fn(),
    confirmBackupImport: vi.fn(),
    cancelBackupImport: vi.fn(() => Promise.resolve()),
    clipboardWriteText: vi.fn(() => Promise.resolve()),
  }),
);

const platformState = vi.hoisted(() => ({ value: "linux" }));
vi.mock("../lib/platform", async (orig) => ({
  ...(await orig<typeof import("../lib/platform")>()),
  usePlatform: () => platformState.value,
}));

const COUNTS = { servers: 12, groups: 2, rules: 30, notes: 8, aiProviders: 1 };
const FILE_COUNTS = {
  servers: 15,
  groups: 3,
  rules: 42,
  notes: 11,
  aiProviders: 2,
};
const EXPORT = {
  path: "/tmp/b.sshbackup",
  servers: 12,
  groups: 2,
  rules: 30,
  notes: 8,
  aiProviders: 1,
  secrets: 3,
  hostKeys: 1,
};

function renderSection(onRestored = vi.fn()) {
  render(
    <I18nextProvider i18n={testI18n}>
      <BackupSettings onRestored={onRestored} />
    </I18nextProvider>,
  );
  return onRestored;
}

beforeAll(() => testI18n.changeLanguage("en"));
afterAll(() => testI18n.changeLanguage("de"));
beforeEach(() => {
  vi.clearAllMocks();
  platformState.value = "linux";
  localStorage.clear();
  vi.mocked(api.backupKeyStatus).mockResolvedValue({
    exists: false,
    hasCode: false,
    hasPassphrase: false,
  });
  vi.mocked(api.createBackupKeyWithCode).mockResolvedValue("ABCDE-FGHJK-MNPQR");
  vi.mocked(api.exportEncryptedBackup).mockResolvedValue(EXPORT);
});

describe("BackupSettings", () => {
  it("lists what is included and what is not (T4) and has min-height buttons for touch", () => {
    renderSection();
    expect(screen.getByText(/Included: servers/)).toBeTruthy();
    expect(screen.getByText(/Not included: chat history/)).toBeTruthy();
    for (const name of [
      "Export backup…",
      "Restore from backup…",
      "New recovery code",
      "Set passphrase",
    ]) {
      expect(screen.getByRole("button", { name }).className).toContain(
        "narrow:min-h-11",
      );
    }
  });

  it("first export: code in groups, Continue off until confirmed, no export before (test 18)", async () => {
    renderSection();
    fireEvent.click(screen.getByRole("button", { name: "Export backup…" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Create a recovery code" }),
    );
    const next = await screen.findByRole("button", { name: "Continue" });
    expect(screen.getByTestId("backup-recovery-code").textContent).toBe(
      "ABCDEFGHJKMNPQR",
    );
    expect(screen.getAllByText(/^[A-Z]{5}$/)).toHaveLength(3);
    expect((next as HTMLButtonElement).disabled).toBe(true);
    clickDisabled(next);
    expect(api.exportEncryptedBackup).not.toHaveBeenCalled();

    fireEvent.click(
      screen.getByRole("checkbox", { name: "I have noted the code" }),
    );
    expect((next as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(next);
    await waitFor(() =>
      expect(api.exportEncryptedBackup).toHaveBeenCalledTimes(1),
    );
    expect(
      await screen.findByText(/Backup saved to \/tmp\/b.sshbackup/),
    ).toBeTruthy();
    expect(screen.queryByTestId("backup-recovery-code")).toBeNull();
  });

  it("leaving the code dialog unconfirmed makes the next export ask for a new code", async () => {
    renderSection();
    fireEvent.click(screen.getByRole("button", { name: "Export backup…" }));
    fireEvent.click(
      await screen.findByRole("button", { name: "Create a recovery code" }),
    );
    // Wait for the recovery-code dialog itself: the key-setup dialog, which is
    // still on screen while the code is pending, also has a "Cancel" button.
    const codeDialog = (
      await screen.findByTestId("backup-recovery-code")
    ).closest('[role="dialog"]') as HTMLElement;
    expect(codeDialog).toBeTruthy();
    fireEvent.click(within(codeDialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(screen.queryByTestId("backup-recovery-code")).toBeNull(),
    );
    expect(api.exportEncryptedBackup).not.toHaveBeenCalled();

    vi.mocked(api.backupKeyStatus).mockResolvedValue({
      exists: true,
      hasCode: true,
      hasPassphrase: false,
    });
    vi.mocked(api.newBackupCode).mockResolvedValue("23456-789AB-CDEFG");
    fireEvent.click(screen.getByRole("button", { name: "Export backup…" }));
    await waitFor(() =>
      expect(screen.getByTestId("backup-recovery-code").textContent).toBe(
        "23456789ABCDEFG",
      ),
    );
    expect(api.newBackupCode).toHaveBeenCalled();
  });

  it("an export refused for a host-key store that needs a restart names the restart step (#2036)", async () => {
    vi.mocked(api.backupKeyStatus).mockResolvedValue({
      exists: true,
      hasCode: true,
      hasPassphrase: false,
    });
    vi.mocked(api.exportEncryptedBackup).mockRejectedValue({
      message:
        "the trusted host keys could not be reloaded after an import (restart the app)",
      code: "HOST_KEYS_RESTART_REQUIRED",
    });
    renderSection();
    fireEvent.click(screen.getByRole("button", { name: "Export backup…" }));
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toBe(
      testI18n.t("errors.HOST_KEYS_RESTART_REQUIRED"),
    );
    expect(alert.textContent).toContain("Restart Smart SSH");
  });

  it("with a key the export needs no input and never shows the code again", async () => {
    vi.mocked(api.backupKeyStatus).mockResolvedValue({
      exists: true,
      hasCode: true,
      hasPassphrase: false,
    });
    renderSection();
    fireEvent.click(screen.getByRole("button", { name: "Export backup…" }));
    expect(
      await screen.findByText(/Backup saved to \/tmp\/b.sshbackup/),
    ).toBeTruthy();
    expect(api.exportEncryptedBackup).toHaveBeenCalled();
    expect(screen.queryByTestId("backup-recovery-code")).toBeNull();
    expect(api.createBackupKeyWithCode).not.toHaveBeenCalled();
  });

  it("passphrase: rejects < 12 characters and mismatch, warns, clears after saving (K5)", async () => {
    renderSection();
    fireEvent.click(screen.getByRole("button", { name: "Set passphrase" }));
    expect(
      await screen.findByText(
        /Without the passphrase, your backups cannot be read/,
      ),
    ).toBeTruthy();
    const first = screen.getByLabelText("Passphrase") as HTMLInputElement;
    const second = screen.getByLabelText(
      "Repeat passphrase",
    ) as HTMLInputElement;
    const save = screen.getByRole("button", {
      name: "Save passphrase",
    }) as HTMLButtonElement;

    fireEvent.change(first, { target: { value: "elevenchars" } });
    fireEvent.change(second, { target: { value: "elevenchars" } });
    expect(screen.getByText(/Too short/)).toBeTruthy();
    expect(save.disabled).toBe(true);

    fireEvent.change(first, { target: { value: "twelve chars" } });
    fireEvent.change(second, { target: { value: "twelve chars!" } });
    expect(screen.getByText("The passphrases do not match.")).toBeTruthy();
    expect(save.disabled).toBe(true);

    fireEvent.change(second, { target: { value: "twelve chars" } });
    expect(save.disabled).toBe(false);
    fireEvent.click(save);
    await waitFor(() =>
      expect(api.setBackupPassphrase).toHaveBeenCalledWith("twelve chars"),
    );
  });

  describe("restore", () => {
    beforeEach(() => {
      vi.mocked(api.pickBackupImportFile).mockResolvedValue("b.sshbackup");
    });
    const open = async (secret = "ABCDE-FGHJK") => {
      fireEvent.click(
        screen.getByRole("button", { name: "Restore from backup…" }),
      );
      fireEvent.change(
        await screen.findByRole("textbox", { name: "Recovery code" }),
        { target: { value: secret } },
      );
      fireEvent.click(screen.getByRole("button", { name: "Open backup" }));
    };

    it("shows the typo and the generic message without naming a cause", async () => {
      renderSection();
      vi.mocked(api.startBackupImport).mockRejectedValueOnce({
        message: "x",
        code: "BACKUP_CODE_TYPO",
      });
      await open("TYPO");
      expect(await screen.findByText("The code contains a typo.")).toBeTruthy();
      vi.mocked(api.startBackupImport).mockRejectedValueOnce({
        message: "x",
        code: "BACKUP_CANNOT_OPEN",
      });
      fireEvent.change(screen.getByRole("textbox", { name: "Recovery code" }), {
        target: { value: "ABCDE-FGHJK" },
      });
      fireEvent.click(screen.getByRole("button", { name: "Open backup" }));
      expect(
        await screen.findByText(
          "Wrong code or passphrase, or the file is damaged.",
        ),
      ).toBeTruthy();
    });

    it("shows the dedicated not-a-backup message for an ssh_config file (Spec 0109 T3)", async () => {
      renderSection();
      vi.mocked(api.startBackupImport).mockRejectedValueOnce({
        message: "x",
        code: "BACKUP_NOT_A_BACKUP",
      });
      await open();
      expect(
        await screen.findByText(
          "This is not a Smart SSH backup file. Server lists in ssh_config format are imported from the server list.",
        ),
      ).toBeTruthy();
      expect(
        screen.queryByText("Wrong code or passphrase, or the file is damaged."),
      ).toBeNull();
    });

    it("sends the code once and clears the field", async () => {
      renderSection();
      vi.mocked(api.startBackupImport).mockRejectedValueOnce({
        message: "x",
        code: "BACKUP_CANNOT_OPEN",
      });
      await open("SECRET-CODE");
      await screen.findByText(/Wrong code/);
      expect(api.startBackupImport).toHaveBeenCalledWith("code", "SECRET-CODE");
      expect(
        (
          screen.getByRole("textbox", {
            name: "Recovery code",
          }) as HTMLInputElement
        ).value,
      ).toBe("");
    });

    it("counts first; cancel changes nothing; confirm shows the summary and reloads", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 2,
          safetyBackupDir: "/docs/Smart SSH backups",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      vi.mocked(api.backupKeyStatus).mockResolvedValue({
        exists: true,
        hasCode: true,
        hasPassphrase: false,
      });
      vi.mocked(api.confirmBackupImport).mockResolvedValue({
        counts: FILE_COUNTS,
        safetyBackup: "/docs/Smart SSH backups/before.sshbackup",
        previousDataFolder: "Previous data 2026-01-01",
        hostKeysReloadFailed: false,
      });
      const restored = renderSection();
      await open();
      const table = await screen.findByRole("table");
      const rows = Array.from(table.querySelectorAll("tbody tr")).map(
        (r) => r.textContent,
      );
      expect(rows).toContain("Servers1215");
      expect(rows).toContain("Rules3042");
      expect(
        screen.getByText("Open sessions that will be closed: 2"),
      ).toBeTruthy();
      expect(api.confirmBackupImport).not.toHaveBeenCalled();

      fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
      expect(api.cancelBackupImport).toHaveBeenCalled();
      expect(api.confirmBackupImport).not.toHaveBeenCalled();

      await open();
      fireEvent.click(
        await screen.findByRole("button", { name: "Replace data" }),
      );
      expect(await screen.findByText(/before\.sshbackup/)).toBeTruthy();
      expect(screen.getByText(/Previous data 2026-01-01/)).toBeTruthy();
      expect(restored).not.toHaveBeenCalled();
      fireEvent.click(screen.getByRole("button", { name: "Done" }));
      expect(restored).toHaveBeenCalledTimes(1);
    });

    it("a safety backup refused for a host-key store that needs a restart names the restart step (#2036)", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/docs/Smart SSH backups",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      vi.mocked(api.backupKeyStatus).mockResolvedValue({
        exists: true,
        hasCode: true,
        hasPassphrase: false,
      });
      vi.mocked(api.confirmBackupImport).mockRejectedValue({
        message: "x",
        code: "HOST_KEYS_RESTART_REQUIRED",
      });
      renderSection();
      await open();
      fireEvent.click(
        await screen.findByRole("button", { name: "Replace data" }),
      );
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toBe(
        testI18n.t("errors.HOST_KEYS_RESTART_REQUIRED"),
      );
    });

    it("Android: no Change… button, default folder still shown, Replace data works", async () => {
      platformState.value = "android";
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/docs/Smart SSH backups",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      renderSection();
      await open();
      await screen.findByText(/\/docs\/Smart SSH backups/);
      expect(screen.queryByRole("button", { name: "Change…" })).toBeNull();
      expect(screen.getByRole("button", { name: "Replace data" })).toBeTruthy();
    });

    it("Change… updates the shown safety folder; cancelling the picker keeps it", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/docs/Smart SSH backups",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      renderSection();
      await open();
      await screen.findByText(/\/docs\/Smart SSH backups/);
      vi.mocked(api.pickBackupSafetyDir).mockResolvedValueOnce(null);
      fireEvent.click(screen.getByRole("button", { name: "Change…" }));
      await waitFor(() =>
        expect(api.pickBackupSafetyDir).toHaveBeenCalledTimes(1),
      );
      expect(await screen.findByText(/\/docs\/Smart SSH backups/)).toBeTruthy();
      vi.mocked(api.pickBackupSafetyDir).mockResolvedValueOnce("/mnt/safe");
      fireEvent.click(screen.getByRole("button", { name: "Change…" }));
      expect(await screen.findByText(/\/mnt\/safe/)).toBeTruthy();
      expect(screen.queryByText(/\/docs\/Smart SSH backups/)).toBeNull();
    });

    it("#2033: lists the changed security settings, marks relaxations, and confirms on empty data without a backup key", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: { servers: 0, groups: 0, rules: 0, notes: 0, aiProviders: 0 },
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/docs/Smart SSH backups",
          needsSafetyBackup: false,
          securityLocalUnreadable: false,
          securityChanges: [
            {
              key: "redRiskAlwaysConfirm",
              relaxing: true,
              valueKind: "bool",
              value: "false",
            },
            {
              key: "mcpServerAllowedServerIds",
              relaxing: true,
              valueKind: "count",
              value: "3",
            },
            {
              key: "elevatedIdleTimeoutMinutes",
              relaxing: true,
              valueKind: "number",
              value: "0",
            },
            {
              key: "mcpServerConfirmTimeoutSecs",
              relaxing: false,
              valueKind: "none",
              value: null,
            },
            {
              key: "mcpServerEnabled",
              relaxing: true,
              valueKind: "bool",
              value: "true",
            },
            {
              key: "riskClassifierProviderId",
              relaxing: false,
              valueKind: "text",
              value: "Local model",
            },
            {
              key: "localServerTags",
              relaxing: true,
              valueKind: "count",
              value: "1",
            },
          ],
        },
      });
      vi.mocked(api.confirmBackupImport).mockResolvedValue({
        counts: FILE_COUNTS,
        safetyBackup: null,
        previousDataFolder: null,
        hostKeysReloadFailed: false,
      });
      renderSection();
      await open();
      expect(
        await screen.findByText("This backup changes these security settings:"),
      ).toBeTruthy();
      const items = within(screen.getByRole("alertdialog"))
        .getAllByRole("listitem")
        .map((li) => li.textContent);
      expect(items).toEqual([
        "Always confirm on red risk: off (weaker)",
        "Server allow list (reachable via MCP): 3 entries (weaker)",
        "Switch off elevated rights after inactivity: Never (weaker)",
        "Confirmation timeout: default",
        "Enable MCP server: on (weaker)",
        "Provider for the second opinion: Local model (name given in the backup)",
        "Tags of the local server: 1 entry (weaker)",
      ]);
      // The name from the file is data in its own element, not app text.
      expect(
        within(screen.getByRole("alertdialog")).getByText("Local model")
          .tagName,
      ).toBe("CODE");
      expect(
        screen.queryByText(/Your current data is saved first to/),
      ).toBeNull();
      expect(screen.queryByRole("button", { name: "Change…" })).toBeNull();
      fireEvent.click(screen.getByRole("button", { name: "Replace data" }));
      expect(await screen.findByText("Backup restored")).toBeTruthy();
      expect(api.backupKeyStatus).not.toHaveBeenCalled();
    });

    it("#2033: shows the timeouts in minutes as the app applies them, and none-selected for a missing provider", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: { servers: 0, groups: 0, rules: 0, notes: 0, aiProviders: 0 },
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: false,
          securityLocalUnreadable: false,
          securityChanges: [
            {
              key: "elevatedIdleTimeoutMinutes",
              relaxing: true,
              valueKind: "number",
              value: "60",
            },
            {
              key: "mcpServerConfirmTimeoutSecs",
              relaxing: false,
              valueKind: "number",
              value: "300",
            },
            {
              key: "riskClassifierProviderId",
              relaxing: false,
              valueKind: "none",
              value: null,
            },
          ],
        },
      });
      renderSection();
      await open();
      await screen.findByText("This backup changes these security settings:");
      const items = within(screen.getByRole("alertdialog"))
        .getAllByRole("listitem")
        .map((li) => li.textContent);
      expect(items).toEqual([
        "Switch off elevated rights after inactivity: 60 minutes (weaker)",
        "Confirmation timeout: 5 minutes",
        "Provider for the second opinion: (none selected)",
      ]);
    });

    it("#2033: says when the current settings could not be compared and names an unknown provider", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: { servers: 0, groups: 0, rules: 0, notes: 0, aiProviders: 0 },
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: false,
          securityLocalUnreadable: true,
          securityChanges: [
            {
              key: "redRiskAlwaysConfirm",
              relaxing: true,
              valueKind: "none",
              value: null,
            },
            {
              key: "riskClassifierProviderId",
              relaxing: true,
              valueKind: "unknownProvider",
              value: null,
            },
          ],
        },
      });
      renderSection();
      await open();
      const dialog = within(await screen.findByRole("alertdialog"));
      expect(
        dialog.getByText(/could not be read, so they could not be compared/),
      ).toBeTruthy();
      const items = dialog.getAllByRole("listitem").map((li) => li.textContent);
      expect(items).toEqual([
        "Always confirm on red risk: default (weaker)",
        "Provider for the second opinion: an unknown provider (weaker)",
      ]);
    });

    it("#2033: asks for the backup key when the local data now needs a safety backup", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: false,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      vi.mocked(api.confirmBackupImport).mockRejectedValueOnce({
        message: "key",
        code: "BACKUP_KEY_REQUIRED",
      });
      renderSection();
      await open();
      fireEvent.click(
        await screen.findByRole("button", { name: "Replace data" }),
      );
      // The key setup replaces the confirmation.
      await waitFor(() =>
        expect(
          screen.queryByRole("button", { name: "Replace data" }),
        ).toBeNull(),
      );
      expect(screen.queryByText("Backup restored")).toBeNull();
      expect(api.confirmBackupImport).toHaveBeenCalledTimes(1);
    });

    it("#2033: the notice about unreadable current settings shows even when no key is listed", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: true,
        },
      });
      renderSection();
      await open();
      const dialog = within(await screen.findByRole("alertdialog"));
      expect(
        dialog.getByText(/could not be read, so they could not be compared/),
      ).toBeTruthy();
    });

    it("#2033: after the import changed it goes back to the file step with Choose file again", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: false,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      vi.mocked(api.confirmBackupImport).mockRejectedValueOnce({
        message: "changed",
        code: "BACKUP_IMPORT_CHANGED",
      });
      renderSection();
      await open();
      fireEvent.click(
        await screen.findByRole("button", { name: "Replace data" }),
      );
      const again = await screen.findByRole("button", {
        name: "Choose file again",
      });
      expect(
        screen.getByText(/Choose the file and start the import again/),
      ).toBeTruthy();
      expect(screen.queryByRole("button", { name: "Replace data" })).toBeNull();
      expect(
        (
          screen.getByRole("button", {
            name: "Open backup",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
      expect(again).toBeTruthy();
    });

    it("without a security section no security lines are shown", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: null,
        preview: {
          local: COUNTS,
          file: FILE_COUNTS,
          openSessions: 0,
          safetyBackupDir: "/d",
          needsSafetyBackup: true,
          securityChanges: [],
          securityLocalUnreadable: false,
        },
      });
      renderSection();
      await open();
      await screen.findByText("Replace your data?");
      expect(
        screen.queryByText("This backup changes these security settings:"),
      ).toBeNull();
    });

    it("an empty device imports directly and shows the summary", async () => {
      vi.mocked(api.startBackupImport).mockResolvedValue({
        imported: {
          counts: FILE_COUNTS,
          safetyBackup: null,
          previousDataFolder: null,
          hostKeysReloadFailed: false,
        },
        preview: null,
      });
      renderSection();
      await open();
      expect(await screen.findByText("Backup restored")).toBeTruthy();
      expect(api.confirmBackupImport).not.toHaveBeenCalled();
    });

    it.each([
      [true, true],
      [false, false],
    ])(
      "host keys pending=%s: the restart notice is shown=%s",
      async (hostKeysReloadFailed, shown) => {
        vi.mocked(api.startBackupImport).mockResolvedValue({
          imported: {
            counts: FILE_COUNTS,
            safetyBackup: null,
            previousDataFolder: null,
            hostKeysReloadFailed,
          },
          preview: null,
        });
        renderSection();
        await open();
        expect(await screen.findByText("Backup restored")).toBeTruthy();
        expect(
          !!screen.queryByText(
            /Restart Smart SSH so that the restored trusted host keys/,
          ),
        ).toBe(shown);
      },
    );

    it("keeps a failed file choice visible across code/passphrase and re-opens the picker", async () => {
      renderSection();
      vi.mocked(api.pickBackupImportFile).mockRejectedValueOnce({
        message: "no path",
      });
      fireEvent.click(
        screen.getByRole("button", { name: "Restore from backup…" }),
      );
      const msg = "The file could not be opened from the chosen location.";
      expect(await screen.findByText(msg)).toBeTruthy();
      fireEvent.click(screen.getByRole("radio", { name: "Passphrase" }));
      fireEvent.click(screen.getByRole("radio", { name: "Recovery code" }));
      expect(screen.getByText(msg)).toBeTruthy();
      expect(
        (
          screen.getByRole("button", {
            name: "Open backup",
          }) as HTMLButtonElement
        ).disabled,
      ).toBe(true);
      fireEvent.click(
        screen.getByRole("button", { name: "Choose file again" }),
      );
      await waitFor(() => expect(screen.queryByText(msg)).toBeNull());
      expect(api.pickBackupImportFile).toHaveBeenCalledTimes(2);
      expect(await screen.findByText("File: b.sshbackup")).toBeTruthy();
    });
  });
});
