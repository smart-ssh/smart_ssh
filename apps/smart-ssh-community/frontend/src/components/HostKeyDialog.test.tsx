// Spec 0100: Der Host-Key-Dialog muss allein mit der Tastatur
// sicher bedienbar sein — Anfangsfokus auf der ablehnenden Schaltfläche,
// Fokus-Fang, Escape lehnt ab, keine Entscheidung ohne Absicht — und von
// Screenreadern als modal angesagt werden.
import { StrictMode } from "react";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import { testI18n } from "../testI18n";
import type { HostKeyInfo, HostKeyUserDecision } from "../api/types";
import { clickDisabled } from "../test/clickDisabled";
import { HostKeyDialog, TRUST_ENABLE_DELAY_MS } from "./HostKeyDialog";
import { DialogFrame } from "./ui";

const unknownEvent: HostKeyInfo = {
  host: "example.com",
  port: 22,
  kind: "unknown",
  fingerprint: "SHA256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
  expectedFingerprint: null,
};

const mismatchEvent: HostKeyInfo = {
  host: "example.com",
  port: 22,
  kind: "mismatch",
  fingerprint: "SHA256:newnewnewnewnewnewnewnewnewnewnewnewnewn",
  expectedFingerprint: "SHA256:oldoldoldoldoldoldoldoldoldoldoldoldold",
};

/** Renders and lets the delay before the trust button is enabled pass. */
function renderEnabledDialog(
  event: HostKeyInfo,
  onDecision?: (decision: HostKeyUserDecision) => void,
) {
  vi.useFakeTimers();
  const result = renderDialog(event, onDecision);
  act(() => vi.advanceTimersByTime(TRUST_ENABLE_DELAY_MS));
  vi.useRealTimers();
  return result;
}

function renderDialog(event: HostKeyInfo, onDecision: (decision: HostKeyUserDecision) => void = vi.fn()) {
  return render(
    <I18nextProvider i18n={testI18n}>
      <HostKeyDialog event={event} onDecision={onDecision} />
    </I18nextProvider>,
  );
}

const branches = [
  { name: "unbekannt", event: unknownEvent, role: "dialog", rejectLabel: "Ablehnen", trustLabel: "Vertrauen" },
  {
    name: "geändert",
    event: mismatchEvent,
    role: "alertdialog",
    rejectLabel: "Verbindung abbrechen",
    trustLabel: "Trotzdem vertrauen",
  },
] as const;

describe.each(branches)("HostKeyDialog ($name)", ({ event, role, rejectLabel, trustLabel }) => {
  it("T1: sagt Rolle, aria-modal, Name und Beschreibung an (A1)", () => {
    renderDialog(event);
    const dialog = screen.getByRole(role);
    expect(dialog).toHaveAttribute("aria-modal", "true");
    const heading = screen.getByRole("heading", { level: 2 });
    expect(dialog).toHaveAccessibleName(heading.textContent ?? "");
    const describedById = dialog.getAttribute("aria-describedby");
    expect(describedById).toBeTruthy();
    const description = document.getElementById(describedById as string);
    expect(description?.textContent?.length ?? 0).toBeGreaterThan(0);
  });

  it("renders label/value rows and the danger header band only for the mismatch", () => {
    renderDialog(event);
    expect(screen.getByTestId("host-key-address")).toHaveClass("font-mono");
    if (role === "alertdialog") {
      expect(screen.getByTestId("host-key-header")).toHaveClass("bg-danger-subtle");
      expect(screen.getByText("Bekannt")).toBeInTheDocument();
    } else {
      expect(screen.queryByTestId("host-key-header")).toBeNull();
      expect(screen.queryByTestId("dialog-ticks")).toBeNull();
    }
  });

  it("labels the fingerprint row 'Offered Now' for a mismatch and 'Offered' for an unknown host", () => {
    renderDialog(event);
    const labels = screen.getAllByRole("term").map((n) => n.textContent);
    if (role === "alertdialog") {
      expect(labels).toContain("Jetzt angeboten");
    } else {
      expect(labels).toContain("Angeboten");
      expect(labels).not.toContain("Jetzt angeboten");
    }
  });

  it("draws the danger corner ticks, hidden in the narrow layout, with an offset shadow", () => {
    if (role !== "alertdialog") return;
    renderDialog(event);
    const wrapper = screen.getByTestId("dialog-ticks");
    expect(wrapper).toHaveClass("narrow:hidden");
    const ticks = wrapper.querySelectorAll("[data-corner-tick]");
    expect(ticks).toHaveLength(2);
    ticks.forEach((tick) => expect(tick).toHaveClass("border-danger"));
    const dialog = screen.getByRole(role);
    expect(dialog).toHaveClass("relative", "shadow-offset-lg", "narrow:shadow-none");
    expect(dialog.className).not.toContain("shadow-xl");
  });

  it("T2: fokussiert die ablehnende Schaltfläche nach dem Rendern (A2)", () => {
    renderDialog(event);
    expect(document.activeElement).toBe(screen.getByRole("button", { name: rejectLabel }));
  });

  it("T3: ein frisches Enter ohne repeat bleibt unangetastet, Fokus bleibt auf reject (A2, A5)", () => {
    const onDecision = vi.fn();
    renderDialog(event, onDecision);
    const reject = screen.getByRole("button", { name: rejectLabel });
    const notPrevented = fireEvent.keyDown(reject, { key: "Enter", code: "Enter", repeat: false });
    expect(notPrevented).toBe(true);
    expect(document.activeElement).toBe(reject);
    expect(onDecision).not.toHaveBeenCalled();
  });

  it("T4: Tab von der letzten und Shift+Tab von der ersten Schaltfläche bleiben im Dialog (A3)", () => {
    renderEnabledDialog(event);
    const reject = screen.getByRole("button", { name: rejectLabel });
    const trust = screen.getByRole("button", { name: trustLabel });

    trust.focus();
    fireEvent.keyDown(trust, { key: "Tab" });
    expect(document.activeElement).toBe(reject);

    reject.focus();
    fireEvent.keyDown(reject, { key: "Tab", shiftKey: true });
    expect(document.activeElement).toBe(trust);
  });

  it("T5: Escape lehnt genau einmal ab und erreicht keinen dahinterliegenden Handler (A4)", () => {
    const onDecision = vi.fn();
    const windowHandler = vi.fn();
    window.addEventListener("keydown", windowHandler);
    try {
      renderDialog(event, onDecision);
      const reject = screen.getByRole("button", { name: rejectLabel });
      fireEvent.keyDown(reject, { key: "Escape" });
      expect(onDecision).toHaveBeenCalledTimes(1);
      expect(onDecision).toHaveBeenCalledWith({ decision: "reject" });
      expect(windowHandler).not.toHaveBeenCalled();

      // zweimal schnell hintereinander -> höchstens ein Aufruf
      fireEvent.keyDown(reject, { key: "Escape" });
      expect(onDecision).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener("keydown", windowHandler);
    }
  });

  it("T6: ein gehaltenes Enter (repeat) unmittelbar nach dem Öffnen wird verworfen (A5)", () => {
    const onDecision = vi.fn();
    renderDialog(event, onDecision);
    const reject = screen.getByRole("button", { name: rejectLabel });
    const notPrevented = fireEvent.keyDown(reject, { key: "Enter", code: "Enter", repeat: true });
    expect(notPrevented).toBe(false);
    expect(onDecision).not.toHaveBeenCalled();
  });

  it("T7: Hintergrund-Klick und Fokusverlust lösen keine Entscheidung aus, Fokus kehrt in den Dialog zurück (A3, A5)", () => {
    const onDecision = vi.fn();
    renderDialog(event, onDecision);
    const dialog = screen.getByRole(role);
    const reject = screen.getByRole("button", { name: rejectLabel });
    const overlay = dialog.parentElement as HTMLElement;

    // (a) Klick auf den Hintergrund löst nichts aus.
    fireEvent.click(overlay);
    expect(onDecision).not.toHaveBeenCalled();

    // (b) Programmatischer Fokus auf ein Element außerhalb -> zurück in den Dialog.
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();
    expect(document.activeElement).toBe(reject);
    document.body.removeChild(outside);

    // (c) blur() auf reject (Fokus geht auf body) -> zurück in den Dialog.
    reject.focus();
    reject.blur();
    expect(document.activeElement).toBe(reject);

    expect(onDecision).not.toHaveBeenCalled();
  });

  it("T8: Klick auf die ablehnende bzw. vertrauende Schaltfläche ruft genau diese Entscheidung auf", () => {
    const onDecisionReject = vi.fn();
    const { unmount } = renderDialog(event, onDecisionReject);
    fireEvent.click(screen.getByRole("button", { name: rejectLabel }));
    expect(onDecisionReject).toHaveBeenCalledTimes(1);
    expect(onDecisionReject).toHaveBeenCalledWith({ decision: "reject" });
    unmount();

    const onDecisionTrust = vi.fn();
    renderEnabledDialog(event, onDecisionTrust);
    fireEvent.click(screen.getByRole("button", { name: trustLabel }));
    expect(onDecisionTrust).toHaveBeenCalledTimes(1);
    expect(onDecisionTrust).toHaveBeenCalledWith({ decision: "trust" });
  });

  it("T13: „vertrauen“ ist erst nach der Wartezeit bedienbar, auch mit der Tastatur (A8.1)", () => {
    vi.useFakeTimers();
    try {
      const onDecision = vi.fn();
      renderDialog(event, onDecision);
      const reject = screen.getByRole("button", { name: rejectLabel });
      const trust = screen.getByRole("button", { name: trustLabel });

      expect(reject).toBeEnabled();
      expect(trust).toBeDisabled();
      fireEvent.keyDown(reject, { key: "Tab" });
      expect(document.activeElement).toBe(reject);
      clickDisabled(trust);
      act(() => vi.advanceTimersByTime(TRUST_ENABLE_DELAY_MS - 1));
      expect(trust).toBeDisabled();
      expect(onDecision).not.toHaveBeenCalled();

      act(() => vi.advanceTimersByTime(1));
      expect(trust).toBeEnabled();
      // Enabling it does not move the focus off the rejecting button.
      expect(document.activeElement).toBe(reject);
      fireEvent.keyDown(reject, { key: "Tab" });
      expect(document.activeElement).toBe(trust);
      fireEvent.click(trust);
      expect(onDecision).toHaveBeenCalledWith({ decision: "trust" });
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("HostKeyDialog — Zweig- und Ereigniswechsel", () => {
  it("T2 (adversarial): Anfangsfokus bleibt bei Rerender mit neuem Ereignis oder gewechseltem Zweig auf reject, nie auf trust oder body", () => {
    const onDecision = vi.fn();
    const { rerender } = render(
      <I18nextProvider i18n={testI18n}>
        <HostKeyDialog event={unknownEvent} onDecision={onDecision} />
      </I18nextProvider>,
    );
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Ablehnen" }));
    expect(document.activeElement).not.toBe(document.body);

    // Neues Ereignis, gleicher Zweig.
    const secondUnknownEvent: HostKeyInfo = { ...unknownEvent, fingerprint: "SHA256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb" };
    rerender(
      <I18nextProvider i18n={testI18n}>
        <HostKeyDialog event={secondUnknownEvent} onDecision={onDecision} />
      </I18nextProvider>,
    );
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Ablehnen" }));
    expect(document.activeElement).not.toBe(document.body);

    // Zweigwechsel unbekannt -> geändert.
    rerender(
      <I18nextProvider i18n={testI18n}>
        <HostKeyDialog event={mismatchEvent} onDecision={onDecision} />
      </I18nextProvider>,
    );
    const mismatchReject = screen.getByRole("button", { name: "Verbindung abbrechen" });
    expect(document.activeElement).toBe(mismatchReject);
    expect(document.activeElement).not.toBe(screen.queryByRole("button", { name: "Trotzdem vertrauen" }));
    expect(document.activeElement).not.toBe(document.body);
  });

  it("T10: nach der Entscheidung kehrt der Fokus auf das vorher fokussierte Element zurück (A7)", () => {
    const outside = document.createElement("button");
    outside.textContent = "außerhalb";
    document.body.appendChild(outside);
    outside.focus();

    const onDecision = vi.fn();
    const { unmount } = renderDialog(unknownEvent, onDecision);
    const reject = screen.getByRole("button", { name: "Ablehnen" });
    // Liegt nach A2 ohnehin schon hier; der Test setzt es explizit, um die
    // Reihenfolge aus der Spec (T10) nachzubilden.
    reject.focus();
    fireEvent.click(reject);
    unmount();

    expect(document.activeElement).toBe(outside);
    document.body.removeChild(outside);
  });

  // `main.tsx` rendert die App in `<StrictMode>`, das dort einmalig einen
  // zusätzlichen Mount→Cleanup→Mount-Zyklus simuliert — A7 muss auch danach
  // noch auf das richtige Element zeigen. Keine eigenständige
  // Regression zum alten Stand (der bestand diesen Lauf ebenfalls), aber
  // ein Gegenbeweis zu einer konkreten Zwischenfassung dieses Hooks: mit
  // dem Anfangsfokus-Effekt (A2) vor der Vorher-Fokus-Erfassung deklariert
  // scheitert dieser Test (und auch T10 ohne StrictMode), weil
  // `previouslyFocusedRef` dann die eigene `reject`-Schaltfläche statt
  // `outside` festhält.
  it("T10 unter React StrictMode: Fokus-Rückgabe bleibt korrekt", () => {
    const outside = document.createElement("button");
    outside.textContent = "außerhalb";
    document.body.appendChild(outside);
    outside.focus();

    const onDecision = vi.fn();
    const { unmount } = render(
      <StrictMode>
        <I18nextProvider i18n={testI18n}>
          <HostKeyDialog event={unknownEvent} onDecision={onDecision} />
        </I18nextProvider>
      </StrictMode>,
    );
    const reject = screen.getByRole("button", { name: "Ablehnen" });
    reject.focus();
    fireEvent.click(reject);
    unmount();

    expect(document.activeElement).toBe(outside);
    document.body.removeChild(outside);
  });

  // Review-Fund (Spec 0100, Runde 1): Entfernt sich der fokussierte Knoten
  // aus dem DOM, ohne dass ein `focusout` feuert (gemessen in `jsdom`,
  // entspricht Chrome/WebKit laut Review), fällt der Fokus klammheimlich
  // auf `document.body` zurück — außerhalb jedes React-Teilbaums. A4
  // verlangt, dass Escape *trotzdem* ablehnt und nicht an `window`
  // durchgereicht wird.
  it("A4 (Gegenbeweis): Escape lehnt auch dann ab, wenn der Fokus auf document.body gefallen ist", () => {
    const onDecision = vi.fn();
    const windowHandler = vi.fn();
    window.addEventListener("keydown", windowHandler);
    try {
      renderDialog(unknownEvent, onDecision);
      const reject = screen.getByRole("button", { name: "Ablehnen" });
      reject.remove(); // kein `focusout` dafür in jsdom — Fokus fällt auf body.
      expect(document.activeElement).toBe(document.body);

      fireEvent.keyDown(document.body, { key: "Escape" });
      expect(onDecision).toHaveBeenCalledTimes(1);
      expect(onDecision).toHaveBeenCalledWith({ decision: "reject" });
      expect(windowHandler).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener("keydown", windowHandler);
    }
  });

  // Review-Fund (Spec 0100, Runde 2, behoben mit 981dc3d): Der
  // `document`-Escape-Listener entsteht nur einmal (Effekt mit `[]`) und
  // schloss vor dem Fix über das `onEscape` des ersten Renders. Bleibt der
  // Dialog gemountet und ersetzt ein zweites, überlappendes Host-Key-
  // Ereignis das erste (zwei Verbindungen fragen gleichzeitig), lehnte
  // Escape das alte statt das aktuell angezeigte Ereignis ab. Scheitert am
  // Stand vor 981dc3d (Beleg im Bericht: Fix lokal entfernt, Lauf
  // beobachtet, Fix wiederhergestellt).
  it("T12: Escape nach überlappendem Ereigniswechsel entscheidet über das neue Ereignis, nie über das alte", () => {
    const onDecision1 = vi.fn();
    const onDecision2 = vi.fn();
    const { rerender } = render(
      <I18nextProvider i18n={testI18n}>
        <HostKeyDialog event={unknownEvent} onDecision={onDecision1} />
      </I18nextProvider>,
    );

    rerender(
      <I18nextProvider i18n={testI18n}>
        <HostKeyDialog event={mismatchEvent} onDecision={onDecision2} />
      </I18nextProvider>,
    );

    fireEvent.keyDown(document, { key: "Escape" });

    expect(onDecision2).toHaveBeenCalledTimes(1);
    expect(onDecision2).toHaveBeenCalledWith({ decision: "reject" });
    expect(onDecision1).not.toHaveBeenCalled();
  });
});

// Issue #12: Ein Host-Key-Dialog darf nie unsichtbar oder unerreichbar
// sein, egal welcher Tab gerade aktiv ist. `App.tsx` blendet inaktive
// Zweige (den `MainScreen` samt `ServerList`/`ServerForm`, und jeden
// nicht aktiven Session-Tab) per `display:none` aus, statt sie zu
// unmounten — ein `fixed`-Dialog *innerhalb* eines solchen Zweigs wäre
// mit ausgeblendet. Die Tests bilden dieses Layout nach: der Dialog wird
// im ausgeblendeten Zweig gerendert, während ein anderer Tab sichtbar ist
// und ein Element darin den Fokus hält. `jsdom` kennt die Tailwind-Klasse
// `hidden` nicht, deshalb hier `style="display:none"` — das wertet
// `toBeVisible` aus. Gegenbeweis (lokal, nicht eingecheckt): ohne
// `createPortal` (Dialog direkt im Zweig gerendert) scheitern "Portal",
// "sichtbar und fokussiert" und "Fokus bleibt im Dialog" in beiden Zweigen.
function renderInHiddenTab(event: HostKeyInfo, onDecision: (decision: HostKeyUserDecision) => void = vi.fn()) {
  const utils = render(
    <I18nextProvider i18n={testI18n}>
      <div data-testid="active-tab">
        <input aria-label="aktiver Tab" />
      </div>
      <div data-testid="hidden-tab" style={{ display: "none" }}>
        <HostKeyDialog event={event} onDecision={onDecision} />
      </div>
    </I18nextProvider>,
  );
  return {
    ...utils,
    activeTab: screen.getByTestId("active-tab"),
    hiddenTab: screen.getByTestId("hidden-tab"),
  };
}

describe.each(branches)("HostKeyDialog in einem ausgeblendeten Tab ($name, Issue #12)", ({ event, role, rejectLabel }) => {
  it("Portal: der Dialog hängt unter document.body, nicht im Teilbaum des Tabs", () => {
    const { hiddenTab, container } = renderInHiddenTab(event);
    const dialog = screen.getByRole(role);

    expect(hiddenTab).not.toContainElement(dialog);
    expect(container).not.toContainElement(dialog);
    // Overlay ist ein direktes Kind von body — kein Vorfahre zwischen
    // Dialog und body, der ihn per `display:none` ausblenden könnte.
    const overlay = dialog.parentElement as HTMLElement;
    expect(overlay.parentElement).toBe(document.body);
  });

  it("sichtbar und fokussiert, während ein anderer Tab aktiv ist", () => {
    const { activeTab, hiddenTab } = renderInHiddenTab(event);
    // Voraussetzung: der Testaufbau blendet den anfragenden Zweig wirklich aus.
    expect(hiddenTab).not.toBeVisible();
    expect(activeTab).toBeVisible();

    const dialog = screen.getByRole(role);
    expect(dialog).toBeVisible();
    const reject = screen.getByRole("button", { name: rejectLabel });
    expect(reject).toBeVisible();
    expect(document.activeElement).toBe(reject);
  });

  it("Fokus bleibt im Dialog, auch wenn der aktive Tab ihn an sich ziehen will", () => {
    renderInHiddenTab(event);
    const reject = screen.getByRole("button", { name: rejectLabel });
    const activeInput = screen.getByLabelText("aktiver Tab");

    activeInput.focus();
    expect(document.activeElement).toBe(reject);
  });

  it("Escape lehnt auch aus dem ausgeblendeten Tab heraus ab", () => {
    const onDecision = vi.fn();
    renderInHiddenTab(event, onDecision);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(onDecision).toHaveBeenCalledTimes(1);
    expect(onDecision).toHaveBeenCalledWith({ decision: "reject" });
  });
});

describe("HostKeyDialog — unbekannt und geändert bleiben unterscheidbar (Issue #12)", () => {
  function snapshot(event: HostKeyInfo) {
    const { unmount } = renderDialog(event);
    const dialog = screen.getByRole(event.kind === "mismatch" ? "alertdialog" : "dialog");
    const result = {
      role: dialog.getAttribute("role"),
      heading: screen.getByRole("heading", { level: 2 }).textContent,
      className: dialog.className,
      buttons: screen.getAllByRole("button").map((b) => b.textContent),
      text: dialog.textContent ?? "",
    };
    unmount();
    return result;
  }

  it("unterscheiden sich in Rolle, Titel, Farbe und Schaltflächen", () => {
    const unknown = snapshot(unknownEvent);
    const mismatch = snapshot(mismatchEvent);

    expect(unknown.role).toBe("dialog");
    expect(mismatch.role).toBe("alertdialog");

    expect(unknown.heading).toBe("Unbekannter Host");
    expect(mismatch.heading).toBe("Der Schlüssel dieses Servers ist nicht mehr derselbe.");

    expect(unknown.className).toContain("border-border-strong");
    expect(unknown.className).not.toContain("red");
    expect(mismatch.className).toContain("border-danger-border");
    expect(unknown.className).not.toContain("border-danger-border");
    expect(mismatch.className).toContain("bg-surface-raised");

    expect(unknown.buttons).toEqual(["Ablehnen", "Vertrauen"]);
    expect(mismatch.buttons).toEqual(["Verbindung abbrechen", "Trotzdem vertrauen"]);

    // Nur der geänderte Schlüssel warnt vor einem Man-in-the-Middle und
    // zeigt beide Fingerprints nebeneinander.
    expect(mismatch.text).toContain("Man-in-the-Middle");
    expect(unknown.text).not.toContain("Man-in-the-Middle");
    expect(mismatch.text).toContain(mismatchEvent.expectedFingerprint as string);
    expect(mismatch.text).toContain(mismatchEvent.fingerprint);
  });
});

// Issue #182: the offered key's algorithm is shown next to host:port and the
// fingerprint; `null` renders the prompt without it.
describe.each(branches)("HostKeyDialog key type ($name)", ({ event }) => {
  it("shows the key type of the offered key", () => {
    renderDialog({ ...event, keyType: "ssh-ed25519" });
    expect(screen.getByTestId("host-key-type")).toHaveTextContent("Schlüsseltypssh-ed25519");
    expect(screen.getByText("ssh-ed25519")).toHaveClass("select-text");
    expect(screen.getByText("example.com:22")).toBeInTheDocument();
    expect(screen.getByText(event.fingerprint)).toBeInTheDocument();
  });

  it.each([null, undefined])("renders without a key type line for %s", (keyType) => {
    renderDialog({ ...event, keyType });
    expect(screen.queryByTestId("host-key-type")).toBeNull();
    expect(screen.getByText(event.fingerprint)).toBeInTheDocument();
  });
});

// Spec 0005 6.1/6.3: a known host offering a key of another type gets the
// changed-key dialog, which names every stored key with its type.
describe("HostKeyDialog mismatch with keys of other types", () => {
  it("lists each known key with its type instead of the single known fingerprint", () => {
    renderDialog({
      ...mismatchEvent,
      expectedFingerprint: "SHA256:oldrsa, SHA256:oldecdsa",
      keyType: "ssh-ed25519",
      knownKeys: [
        { algorithm: "ecdsa-sha2-nistp256", fingerprint: "SHA256:oldecdsa" },
        { algorithm: "ssh-rsa", fingerprint: "SHA256:oldrsa" },
      ],
    });
    const rows = screen.getAllByTestId("host-key-known-key");
    expect(rows).toHaveLength(2);
    expect(rows[0]).toHaveTextContent("Bekanntecdsa-sha2-nistp256 SHA256:oldecdsa");
    expect(rows[1]).toHaveTextContent("Bekanntssh-rsa SHA256:oldrsa");
    expect(screen.queryByText("SHA256:oldrsa, SHA256:oldecdsa")).toBeNull();
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
  });

  it("keeps the single known fingerprint row without known keys", () => {
    renderDialog({ ...mismatchEvent, knownKeys: [] });
    expect(screen.queryByTestId("host-key-known-key")).toBeNull();
    expect(screen.getByText(mismatchEvent.expectedFingerprint as string)).toBeInTheDocument();
  });
});

describe("HostKeyDialog above other modals (issue #1150)", () => {
  it("renders after (above) a modal that was already open, with the same z-index, and keeps the focus", () => {
    render(
      <I18nextProvider i18n={testI18n}>
        <DialogFrame layer="app" title="Other" onClose={vi.fn()}>
          <button type="button">other action</button>
        </DialogFrame>
        <HostKeyDialog event={unknownEvent} onDecision={vi.fn()} />
      </I18nextProvider>,
    );
    const backdrops = Array.from(document.body.querySelectorAll<HTMLElement>("[data-modal-backdrop]"));
    expect(backdrops).toHaveLength(2);
    // Same z-index: the later portal child is painted on top.
    expect(backdrops[1]).toContainElement(screen.getByRole("button", { name: "Ablehnen" }));
    expect(backdrops[1]).toHaveClass("z-50");
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Ablehnen" }));
  });
});

describe("HostKeyDialog server name", () => {
  it("shows the saved server's name as the first line, plus host:port", () => {
    renderDialog({ ...unknownEvent, serverName: "web-01" });
    const name = screen.getByTestId("host-key-server-name");
    expect(name).toHaveTextContent("web-01");
    expect(screen.getByTestId("host-key-address")).toHaveTextContent("example.com:22");
    expect(name.parentElement?.firstElementChild).toBe(name);
  });

  it("shows no name line without a server name (unsaved server)", () => {
    renderDialog(unknownEvent);
    expect(screen.queryByTestId("host-key-server-name")).toBeNull();
    expect(screen.getByTestId("host-key-address")).toHaveTextContent("example.com:22");
  });
});
