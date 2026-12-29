// Spec 0049, Fund 3/4: die Titelleiste rendert selbst keine eigenen
// Minimieren-/Maximieren-/Schließen-Buttons (Spec 0014, Abschnitt 2/4: das
// `tauri-plugin-decoration`-Plugin rendert und verdrahtet diese Controls
// selbst, sobald `create_overlay_titlebar` erfolgreich aktiviert — "wir
// bauen keine eigenen Nachbauten dieser Buttons"). Ein "Button-Präsenz"-Test
// im wörtlichen Sinn (wie die Spec ihn für Fund 3/4 vorschlägt) geht daher
// ins Leere; was diese Komponente tatsächlich selbst steuert und was hier
// getestet wird, ist die Drag-Region-Attributierung und das
// plattform-/aktivierungsabhängige Platz-Reservieren für die
// Plugin-Controls.
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { AppHeader } from "./AppHeader";
import { testI18n } from "../testI18n";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

/** Spec 0052: `get_app_info` rejected statt aufgelöst hier per Default —
 * die Titelzeile behandelt das rein kosmetisch (kein Versions-Zusatz),
 * s. eigene Testgruppe weiter unten für den Erfolgsfall. */
function mockCommands(platform: string, decorationMode: string) {
  invokeMock.mockImplementation((command: string) => {
    if (command === "get_platform") return Promise.resolve(platform);
    if (command === "create_overlay_titlebar") return Promise.resolve(decorationMode);
    if (command === "get_app_info") return Promise.reject(new Error("not mocked in this test"));
    return Promise.reject(new Error(`unexpected invoke: ${command}`));
  });
}

describe("AppHeader drag region", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("marks the header and its noninteractive wrapper divs as a drag region", async () => {
    mockCommands("macos", "custom");
    const { container } = render(<AppHeader>tabs</AppHeader>);

    // wait-ok: the drag-region attributes are static markup rendered with the first render; the wait only lets the platform effect settle
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("create_overlay_titlebar"));

    const header = container.querySelector("header");
    expect(header).toHaveAttribute("data-tauri-drag-region");
    const draggableDivs = container.querySelectorAll("div[data-tauri-drag-region]");
    expect(draggableDivs.length).toBeGreaterThan(0);
  });
});

describe("AppHeader platform/decoration-mode layout (Spec 0049, Fund 3/4)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("reserves left padding for the macOS traffic lights while custom decoration is active", async () => {
    mockCommands("macos", "custom");
    const { container } = render(<AppHeader />);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("create_overlay_titlebar"));

    const header = await waitFor(() => {
      const el = container.querySelector("header");
      expect(el).not.toBeNull();
      expect(el?.style.paddingLeft).not.toBe("16px");
      return el as HTMLElement;
    });
    expect(header.style.paddingLeft).toContain("78px");
    expect(header.style.paddingRight).toBe("16px");
  });

  it("reserves right padding for the Windows plugin controls while custom decoration is active", async () => {
    mockCommands("windows", "custom");
    const { container } = render(<AppHeader />);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("create_overlay_titlebar"));

    const header = await waitFor(() => {
      const el = container.querySelector("header");
      expect(el).not.toBeNull();
      expect(el?.style.paddingRight).not.toBe("16px");
      return el as HTMLElement;
    });
    expect(header.style.paddingLeft).toBe("16px");
    expect(header.style.paddingRight).toContain("140px");
  });

  /** Der eigentliche Fund-3/4-Regressionstest: schlägt die Aktivierung der
   * Overlay-Titelleiste fehl (Backend fällt auf die native Titelleiste
   * zurück, s. `commands::create_overlay_titlebar`s `"native"`-Rückgabe),
   * darf dieser Header keinen Platz mehr für Plugin-Controls reservieren,
   * die es dann gar nicht gibt — sonst bliebe eine sichtbare leere Lücke.
   * Vor dieser Änderung ignorierte `AppHeader` den Rückgabewert von
   * `create_overlay_titlebar` komplett und reservierte immer Platz. */
  it("reserves no extra padding once decoration falls back to the native titlebar", async () => {
    mockCommands("windows", "native");
    const { container } = render(<AppHeader />);

    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("create_overlay_titlebar"));

    const header = await waitFor(() => {
      const el = container.querySelector("header");
      expect(el).not.toBeNull();
      expect(el?.style.paddingRight).toBe("16px");
      return el as HTMLElement;
    });
    expect(header.style.paddingLeft).toBe("16px");
  });

  it("falls back to no extra padding if create_overlay_titlebar itself rejects", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("windows");
      if (command === "create_overlay_titlebar") return Promise.reject(new Error("boom"));
      if (command === "get_app_info") return Promise.reject(new Error("not mocked in this test"));
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });
    const { container } = render(<AppHeader />);

    const header = await waitFor(() => {
      const el = container.querySelector("header");
      expect(el).not.toBeNull();
      expect(el?.style.paddingRight).toBe("16px");
      return el as HTMLElement;
    });
    expect(header.style.paddingLeft).toBe("16px");
  });
});

/** Spec 0052, Abschnitt 3.3: die Titelzeile enthält die Version. */
describe("AppHeader version display (Spec 0052)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  it("shows version, commit hash, and the Early-Access suffix once get_app_info resolves", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("macos");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") {
        return Promise.resolve({
          version: "0.4.1",
          commitHash: "a5b3e01",
          versionDisplay: "0.4.1 (a5b3e01)",
          edition: "Community",
        });
      }
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });

    render(<AppHeader />);

    expect(
      await screen.findByText(/0\.4\.1 \(a5b3e01\) · Community — Early Access/),
    ).toBeInTheDocument();
  });

  it("marks a dev build in the title bar", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("macos");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") {
        return Promise.resolve({
          version: "0.5.0",
          commitHash: "d887019",
          versionDisplay: "0.5.0 (d887019)",
          edition: "Community",
          buildType: "Dev",
        });
      }
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });

    render(<AppHeader />);

    expect(
      await screen.findByText(/0\.5\.0 \(d887019\) · Community · Dev — Early Access/),
    ).toBeInTheDocument();
  });

  it("shows no version suffix while get_app_info has not resolved yet (or fails) — cosmetic only", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("macos");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") return Promise.reject(new Error("boom"));
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });

    render(<AppHeader />);

    // `getAppInfo()` läuft über `api.ts`s zentralen `invoke`-Wrapper, der
    // ein `args`-Argument (hier `undefined`) immer explizit mit
    // durchreicht — `toHaveBeenCalledWith("get_app_info")` allein würde
    // daher nie matchen, s. `openLogDirectory`/andere argumentlose
    // Commands für dasselbe Muster.
    await waitFor(() =>
      expect(invokeMock.mock.calls.some(([command]) => command === "get_app_info")).toBe(true),
    );
    expect(screen.queryByText(/Early Access/)).not.toBeInTheDocument();
    expect(screen.getByRole("img", { name: "Smart SSH" })).toBeInTheDocument();
  });

  it("the version text stays inside the drag region", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("macos");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") {
        return Promise.resolve({
          version: "0.4.1",
          commitHash: "a5b3e01",
          versionDisplay: "0.4.1 (a5b3e01)",
          edition: "Community",
        });
      }
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });

    render(<AppHeader />);

    const versionText = await screen.findByText(/Early Access/);
    expect(versionText).toHaveAttribute("data-tauri-drag-region");
  });

  /** Spec-Reviewer-Fund (Spec 0052, Review dieses Schritts): der
   * Drag-Region-Test oben allein hätte eine Regression nicht erkannt, bei
   * der der Versions-Span in den *rechten* Bereich verschoben wird — der
   * reserviert auf Windows/Linux `paddingRight` für die nativen
   * Fenster-Controls (Spec 0049, Fund 3/4), unter denen der Text sonst
   * verschwinden würde. Prüft explizit, dass der Versions-Span ein
   * Nachfahre des *linken* (Icon+Titel-)Bereichs ist, nicht des rechten.
   */
  it("keeps the version text in the left icon/title area, not the right window-controls area", async () => {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("windows");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") {
        return Promise.resolve({
          version: "0.4.1",
          commitHash: "a5b3e01",
          versionDisplay: "0.4.1 (a5b3e01)",
          edition: "Community",
        });
      }
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });

    const { container } = render(<AppHeader />);

    const versionText = await screen.findByText(/Early Access/);
    const header = container.querySelector("header");
    expect(header).not.toBeNull();
    const [leftDiv, , rightDiv] = header!.querySelectorAll(":scope > div");
    expect(leftDiv).toContainElement(versionText);
    expect(rightDiv).not.toContainElement(versionText);
  });
});

/** Issue #1313: the data-directory marker appears only with an override. */
describe("AppHeader data directory marker (issue #1313)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
  });

  function mockInfo(extra: Record<string, unknown>) {
    invokeMock.mockImplementation((command: string) => {
      if (command === "get_platform") return Promise.resolve("macos");
      if (command === "create_overlay_titlebar") return Promise.resolve("custom");
      if (command === "get_app_info") {
        return Promise.resolve({
          version: "0.4.1",
          commitHash: "a5b3e01",
          versionDisplay: "0.4.1 (a5b3e01)",
          edition: "Community",
          buildType: "Release",
          dataDir: null,
          dataDirDisplay: null,
          settingsStorePath: null,
          ...extra,
        });
      }
      return Promise.reject(new Error(`unexpected invoke: ${command}`));
    });
  }

  it("shows the shortened path with the full path as tooltip when an override is active", async () => {
    mockInfo({ dataDir: "/home/u/SmartSSH-Test", dataDirDisplay: "~/SmartSSH-Test" });
    render(<AppHeader />);
    const marker = await screen.findByTestId("titlebar-data-dir-marker");
    expect(marker).toHaveAttribute("title", "/home/u/SmartSSH-Test");
  });

  it("shows no marker without an override", async () => {
    mockInfo({});
    render(<AppHeader />);
    await screen.findByTestId("titlebar-version-full");
    expect(screen.queryByTestId("titlebar-data-dir-marker")).toBeNull();
  });
});

/** Issue #1365: main navigation and the Settings icon button live in the bar. */
describe("AppHeader navigation and settings (issue #1365)", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    mockCommands("linux", "custom");
  });

  it("renders Connect / Manage / Filter Rules as tabs, marks the active one and reports clicks", async () => {
    const onSelect = vi.fn();
    render(<AppHeader mainNav={{ active: "manage", onSelect }} />);
    expect(screen.getByRole("navigation", { name: testI18n.t("nav.label") })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: testI18n.t("nav.manage") })).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("button", { name: testI18n.t("nav.connect") })).not.toHaveAttribute("aria-current");
    fireEvent.click(screen.getByRole("button", { name: testI18n.t("nav.rules") }));
    expect(onSelect).toHaveBeenCalledWith("rules");
    await waitFor(() => expect(invokeMock).toHaveBeenCalledWith("create_overlay_titlebar"));
  });

  it("marks no tab active while a session is shown", () => {
    render(<AppHeader mainNav={{ active: null, onSelect: vi.fn() }} />);
    for (const name of [testI18n.t("nav.connect"), testI18n.t("nav.manage"), testI18n.t("nav.rules")]) {
      expect(screen.getByRole("button", { name })).not.toHaveAttribute("aria-current");
    }
  });

  it("opens settings from an icon-only button named Settings, which is not a drag region", () => {
    const onOpenSettings = vi.fn();
    render(<AppHeader onOpenSettings={onOpenSettings} />);
    const button = screen.getByRole("button", { name: testI18n.t("settings.title") });
    expect(button).not.toHaveAttribute("data-tauri-drag-region");
    fireEvent.click(button);
    expect(onOpenSettings).toHaveBeenCalledTimes(1);
  });

  it("marks the settings icon as the current page only while the settings are shown", () => {
    const { rerender } = render(<AppHeader onOpenSettings={vi.fn()} settingsActive={false} />);
    const name = testI18n.t("settings.title");
    expect(screen.getByRole("button", { name })).not.toHaveAttribute("aria-current");
    rerender(<AppHeader onOpenSettings={vi.fn()} settingsActive />);
    expect(screen.getByRole("button", { name })).toHaveAttribute("aria-current", "page");
    expect(screen.getByRole("button", { name }).className).toMatch(/border-t-accent/);
  });

  it("shows no drag layer for the settings view (no modal is open)", () => {
    render(<AppHeader onOpenSettings={vi.fn()} settingsActive />);
    expect(screen.queryByTestId("titlebar-drag-layer")).toBeNull();
  });
});
