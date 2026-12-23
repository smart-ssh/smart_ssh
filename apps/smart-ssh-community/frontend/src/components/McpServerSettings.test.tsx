import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { confirm } from "@tauri-apps/plugin-dialog";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { getMcpServerSettings, listServers, regenerateMcpServerToken } from "../api/api";
import { afterConfirmDialog, answerConfirmDialog } from "../test/desktopConfirm";
import { testI18n } from "../testI18n";
import { McpServerSettings } from "./McpServerSettings";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    getMcpServerSettings: vi.fn(),
    listServers: vi.fn(),
    regenerateMcpServerToken: vi.fn(),
    setMcpServerAllowedServers: vi.fn(),
    setMcpServerConfirmTimeoutSecs: vi.fn(),
    setMcpServerEnabled: vi.fn(),
  }),
);

vi.mock("@tauri-apps/plugin-dialog", () => ({ confirm: vi.fn() }));

const settings = {
  enabled: true,
  endpoint: "http://127.0.0.1:4711",
  token: "tok-secret-123",
  allowedServerIds: [],
  confirmTimeoutSecs: 300,
  startError: null,
  markerNotStored: false,
  running: true,
};

function renderIt() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <McpServerSettings />
    </I18nextProvider>,
  );
}

describe("McpServerSettings copy action (issue #184)", () => {
  beforeEach(() => {
    vi.mocked(getMcpServerSettings).mockResolvedValue(settings);
    vi.mocked(listServers).mockResolvedValue([]);
  });

  it("copies exactly the displayed snippet and confirms", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    const { container } = renderIt();
    const button = await screen.findByRole("button", { name: "Konfiguration kopieren" });
    fireEvent.click(button);
    // wait-ok: the snippet <pre> is rendered together with the copy button found above
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const shown = container.querySelector("pre")?.textContent;
    expect(shown).not.toContain("tok-secret-123");
    expect(writeText.mock.calls[0][0]).toContain("Bearer tok-secret-123");
    expect(await screen.findByText("Konfiguration kopiert.")).toBeInTheDocument();
  });

  it("shows an error when the clipboard is unavailable", async () => {
    const writeText = vi.fn().mockRejectedValue(new Error("denied"));
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderIt();
    fireEvent.click(await screen.findByRole("button", { name: "Konfiguration kopieren" }));
    expect(await screen.findByText("Die Konfiguration konnte nicht kopiert werden.")).toBeInTheDocument();
  });

  it("has an English accessible name and no inner scroll region", async () => {
    await testI18n.changeLanguage("en");
    try {
      const { container } = renderIt();
      expect(await screen.findByRole("button", { name: "Copy configuration" })).toBeInTheDocument();
      expect(container.querySelector("pre")?.className).not.toMatch(/overflow|max-h/);
    } finally {
      await testI18n.changeLanguage("de");
    }
  });
});

describe("McpServerSettings token masking (issue #427)", () => {
  beforeEach(() => {
    vi.mocked(getMcpServerSettings).mockResolvedValue(settings);
    vi.mocked(listServers).mockResolvedValue([]);
  });

  it("masks the token in the field and the config by default", async () => {
    const { container } = renderIt();
    await screen.findByRole("button", { name: "Token anzeigen" });
    expect(container.textContent).not.toContain("tok-secret-123");
  });

  it("reveals and hides the token in both places", async () => {
    const { container } = renderIt();
    fireEvent.click(await screen.findByRole("button", { name: "Token anzeigen" }));
    expect(container.querySelectorAll("code")[1].textContent).toBe("tok-secret-123");
    expect(container.querySelector("pre")?.textContent).toContain("Bearer tok-secret-123");
    fireEvent.click(screen.getByRole("button", { name: "Token verbergen" }));
    expect(container.textContent).not.toContain("tok-secret-123");
  });

  it("copies the real token in the revealed state too", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
    renderIt();
    fireEvent.click(await screen.findByRole("button", { name: "Token anzeigen" }));
    fireEvent.click(screen.getByRole("button", { name: "Konfiguration kopieren" }));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    expect(writeText.mock.calls[0][0]).toContain("Bearer tok-secret-123");
  });
});

describe("McpServerSettings token regeneration asks first (Spec 0028, section 9)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getMcpServerSettings).mockResolvedValue(settings);
    vi.mocked(listServers).mockResolvedValue([]);
    vi.mocked(regenerateMcpServerToken).mockResolvedValue({ ...settings, token: "tok-new-456" });
  });

  it("keeps the token when the user cancels", async () => {
    answerConfirmDialog(false);
    renderIt();
    fireEvent.click(await screen.findByRole("button", { name: "Token neu generieren" }));
    await afterConfirmDialog();
    expect(confirm).toHaveBeenCalledWith(
      "Neues Token generieren? Das alte Token wird sofort ungültig — bereits konfigurierte externe Clients müssen den neuen Wert eintragen.",
      { title: "Token neu generieren", kind: "warning", okLabel: "OK", cancelLabel: "Abbrechen" },
    );
    expect(regenerateMcpServerToken).not.toHaveBeenCalled();
  });

  it("shows the dialog buttons in the UI language", async () => {
    answerConfirmDialog(false);
    await testI18n.changeLanguage("fr");
    try {
      renderIt();
      fireEvent.click(await screen.findByRole("button", { name: "Régénérer le jeton" }));
      await afterConfirmDialog();
      expect(confirm).toHaveBeenCalledWith(expect.any(String), {
        title: "Régénérer le jeton",
        kind: "warning",
        okLabel: "OK",
        cancelLabel: "Annuler",
      });
    } finally {
      await testI18n.changeLanguage("de");
    }
  });

  it("regenerates the token once when the user confirms", async () => {
    answerConfirmDialog(true);
    renderIt();
    fireEvent.click(await screen.findByRole("button", { name: "Token neu generieren" }));
    await afterConfirmDialog();
    expect(regenerateMcpServerToken).toHaveBeenCalledTimes(1);
  });
});

describe("McpServerSettings start failure (Spec 0028, §8a)", () => {
  beforeEach(() => {
    vi.mocked(listServers).mockResolvedValue([]);
  });

  it("warns that the port is taken and the clients need the renewed token", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue({
      ...settings,
      running: false,
      startError: { portInUse: true, tokenRenewed: true, markerFailed: false },
    });
    renderIt();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/von einem anderen Programm belegt/);
    expect(alert).toHaveTextContent(/abzufangen/);
    // The order: close the program, switch off and on, only then the token.
    expect(alert).toHaveTextContent(/Beende es und schalte den Server dann aus und wieder ein/);
    expect(alert).toHaveTextContent(/Trage das Token erst in deinen MCP-Clients ein, wenn der Server läuft/);
  });

  it("keeps the switch on but shows no token and no configuration until the server runs", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue({
      ...settings,
      enabled: true,
      running: false,
      startError: { portInUse: true, tokenRenewed: true, markerFailed: false },
    });
    renderIt();
    await screen.findByRole("alert");
    expect(screen.getByRole("checkbox", { name: "MCP-Server aktivieren" })).toBeChecked();
    expect(screen.getByText("Token und Client-Konfiguration erscheinen, sobald der Server läuft.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Konfiguration kopieren" })).toBeNull();
    expect(screen.queryByRole("button", { name: /Token anzeigen/ })).toBeNull();
    expect(document.body.textContent).not.toContain("tok-secret-123");
  });

  it("says the server stays off when the token could not be renewed", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue({
      ...settings,
      running: false,
      startError: { portInUse: false, tokenRenewed: false, markerFailed: false },
    });
    renderIt();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Der MCP-Server konnte nicht starten.");
    expect(alert).toHaveTextContent(/deshalb bleibt der Server aus/);
  });

  it("names the settings file and database problem when the marker could not be updated before the start", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue({
      ...settings,
      running: false,
      startError: { portInUse: false, tokenRenewed: false, markerFailed: true },
    });
    renderIt();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Sicherheitsmarkierung \(in der Einstellungsdatei und der verschlüsselten Datenbank\) nicht aktualisieren/);
    expect(alert).toHaveTextContent(/Port deshalb nicht geöffnet/);
    expect(alert).not.toHaveTextContent(/Token konnte nicht erneuert werden/);
  });

  it("tells that the next start renews the token when the marker could not be stored", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue({ ...settings, markerNotStored: true });
    renderIt();
    const note = (await screen.findAllByRole("status")).find((el) => /Einstellungsdatei/.test(el.textContent ?? ""));
    expect(note).toBeDefined();
    expect(note).toHaveTextContent(/Sicherheitsmarkierung \(in der Einstellungsdatei und der verschlüsselten Datenbank\) nicht speichern/);
    expect(note).toHaveTextContent(/beim nächsten Start einmal erneuert/);
    expect(screen.getByRole("button", { name: "Konfiguration kopieren" })).toBeInTheDocument();
  });

  it("shows no warning while the server runs", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue(settings);
    renderIt();
    await screen.findByRole("button", { name: "Konfiguration kopieren" });
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

describe("McpServerSettings Localhost hint (issue #1723)", () => {
  it("shows the hint under the Localhost entry and under no other entry", async () => {
    vi.mocked(getMcpServerSettings).mockResolvedValue(settings);
    const entry = (id: string, name: string, isLocal: boolean) =>
      ({ id, name, isLocal }) as unknown as Awaited<ReturnType<typeof listServers>>[number];
    vi.mocked(listServers).mockResolvedValue([
      entry("00000000-0000-0000-0000-000000000000", "Localhost", true),
      entry("11111111-1111-1111-1111-111111111111", "web-01", false),
    ]);
    renderIt();
    const local = (await screen.findByRole("checkbox", { name: /Localhost/ })).closest("li");
    const remote = screen.getByRole("checkbox", { name: /web-01/ }).closest("li");
    const hint = testI18n.t("mcpServer.localhostHint");
    expect(local).toHaveTextContent(hint);
    expect(remote).not.toHaveTextContent(hint);
    expect(screen.getAllByText(hint)).toHaveLength(1);
    expect(screen.getByRole("checkbox", { name: /Localhost/ })).toHaveAccessibleDescription(hint);
    expect(screen.getByRole("checkbox", { name: /web-01/ })).not.toHaveAccessibleDescription(hint);
  });
});
