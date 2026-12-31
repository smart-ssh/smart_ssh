// Spec 0079: Schließen-Knopf (A1) und "Später" (A2/A3) für die
// Notiz-ist-groß-Karte, dazu die Nicht-Vormerkung durch "Mache ich selbst"
// (A5).
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { i18n as I18n } from "i18next";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { onNoteShrinkFailed, onNoteShrinkSuggested } from "../api/events";
import { publishRequestServerNoteEdit } from "../buses/navigationBus";
import { testI18n } from "../testI18n";
import type { NoteShrinkFailedEvent, NoteShrinkSuggestedEvent } from "../api/types";
import {
  NoteShrinkSuggestionToast,
  resetSnoozedNoteShrinkServersForTests,
} from "./NoteShrinkSuggestionToast";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    requestNoteShrink: vi.fn(() => Promise.resolve()),
  }),
);

vi.mock("../api/events", () => ({
  onNoteShrinkSuggested: vi.fn(() => Promise.resolve(() => {})),
  onNoteShrinkFailed: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock("../buses/navigationBus", () => ({
  publishRequestServerNoteEdit: vi.fn(),
}));

/** Fängt den Handler ab, den `NoteShrinkSuggestionToast` beim Mounten bei
 * `onNoteShrinkSuggested` registriert, und liefert eine Funktion, mit der
 * ein Test ein Event so simuliert, als käme es vom Backend. */
async function renderToastAndCaptureEmit(i18n: I18n = testI18n) {
  let handler: ((event: NoteShrinkSuggestedEvent) => void) | null = null;
  vi.mocked(onNoteShrinkSuggested).mockImplementation((h) => {
    handler = h;
    return Promise.resolve(() => {});
  });

  const view = render(
    <I18nextProvider i18n={i18n}>
      <NoteShrinkSuggestionToast />
    </I18nextProvider>,
  );
  await waitFor(() => expect(handler).not.toBeNull());

  // `act()`, nicht der bloße direkte Aufruf: der simulierte Handler löst
  // ein `setState` außerhalb jeder von Testing-Library verwalteten
  // Interaktion aus (kein `fireEvent`) — ohne `act()` ist der Re-Render
  // nicht garantiert abgeschlossen, bevor der Test direkt danach das DOM
  // abfragt, und eine `queryByText(...)`-Abwesenheitsprüfung könnte grün
  // erscheinen, obwohl sie nur "noch nicht gerendert" statt "unterdrückt"
  // misst.
  const emit = (event: NoteShrinkSuggestedEvent) => act(() => handler!(event));
  return { ...view, emit };
}

describe("NoteShrinkSuggestionToast failure notice (issue #2110)", () => {
  it("shows the translation of the error code instead of the backend text", async () => {
    let failed: ((event: NoteShrinkFailedEvent) => void) | null = null;
    vi.mocked(onNoteShrinkFailed).mockImplementation((h) => {
      failed = h;
      return Promise.resolve(() => {});
    });
    render(
      <I18nextProvider i18n={testI18n}>
        <NoteShrinkSuggestionToast />
      </I18nextProvider>,
    );
    await waitFor(() => expect(failed).not.toBeNull());
    act(() =>
      failed!({
        serverId: "server-a",
        message: "backend text",
        code: "ACTION_BASE_CHANGED_NOTE",
      }),
    );
    expect(
      await screen.findByText(testI18n.t("errors.ACTION_BASE_CHANGED_NOTE")),
    ).toBeInTheDocument();
    expect(screen.queryByText("backend text")).toBeNull();
    act(() => failed!({ serverId: "server-a", message: "plain text", code: null }));
    expect(await screen.findByText("plain text")).toBeInTheDocument();
  });
});

const serverA: NoteShrinkSuggestedEvent = { serverId: "server-a", serverName: "Server A" };
const serverB: NoteShrinkSuggestedEvent = { serverId: "server-b", serverName: "Server B" };

describe("NoteShrinkSuggestionToast (Spec 0079)", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // A3: die Merkmenge lebt auf Modulebene und überlebt sonst über Tests
    // hinweg — ohne diesen Reset würde ein "Später" aus einem früheren Test
    // in den nächsten durchsickern.
    resetSnoozedNoteShrinkServersForTests();
  });

  it("T1: 'Hinweis schließen' entfernt nur die aktuelle Karte, ein erneutes Event zeigt sie wieder", async () => {
    const { emit } = await renderToastAndCaptureEmit();

    emit(serverA);
    expect(await screen.findByText("Notiz für Server „Server A“ ist sehr groß")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Hinweis schließen" }));
    expect(screen.queryByText("Notiz für Server „Server A“ ist sehr groß")).toBeNull();

    emit(serverA);
    expect(await screen.findByText("Notiz für Server „Server A“ ist sehr groß")).toBeInTheDocument();
  });

  it("T2: 'Später' unterdrückt weitere Events für denselben Server, andere Server bleiben unberührt", async () => {
    const { emit } = await renderToastAndCaptureEmit();

    emit(serverA);
    await screen.findByText("Notiz für Server „Server A“ ist sehr groß");
    fireEvent.click(screen.getByRole("button", { name: "Später" }));
    expect(screen.queryByText("Notiz für Server „Server A“ ist sehr groß")).toBeNull();

    emit(serverA);
    // Kein `findBy` (das würde auf ein Erscheinen warten, das nie kommt) —
    // synchron prüfen, dass NICHTS gerendert wurde.
    expect(screen.queryByText("Notiz für Server „Server A“ ist sehr groß")).toBeNull();

    emit(serverB);
    expect(await screen.findByText("Notiz für Server „Server B“ ist sehr groß")).toBeInTheDocument();
  });

  it("T3: 'Später' überlebt ein Aushängen und erneutes Einhängen der Komponente", async () => {
    const { emit, unmount } = await renderToastAndCaptureEmit();

    emit(serverA);
    await screen.findByText("Notiz für Server „Server A“ ist sehr groß");
    fireEvent.click(screen.getByRole("button", { name: "Später" }));
    unmount();

    const { emit: emitAgain } = await renderToastAndCaptureEmit();
    emitAgain(serverA);

    expect(screen.queryByText("Notiz für Server „Server A“ ist sehr groß")).toBeNull();
  });

  it("T4: 'Mache ich selbst' merkt den Server NICHT vor — ein späteres Event zeigt die Karte wieder", async () => {
    const { emit } = await renderToastAndCaptureEmit();

    emit(serverA);
    await screen.findByText("Notiz für Server „Server A“ ist sehr groß");
    fireEvent.click(screen.getByRole("button", { name: "Mache ich selbst" }));
    expect(publishRequestServerNoteEdit).toHaveBeenCalledWith("server-a");
    expect(screen.queryByText("Notiz für Server „Server A“ ist sehr groß")).toBeNull();

    emit(serverA);
    expect(await screen.findByText("Notiz für Server „Server A“ ist sehr groß")).toBeInTheDocument();
  });

  // Issue #116: Mit englischer Oberfläche erscheint die Karte vollständig
  // auf Englisch (vorher fest deutsch).
  it("zeigt die Karte auf Englisch, wenn die UI-Sprache Englisch ist", async () => {
    const { emit } = await renderToastAndCaptureEmit(testI18n.cloneInstance({ lng: "en" }));

    emit(serverA);
    expect(await screen.findByText('Note for server "Server A" is very large')).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Dismiss notice" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Later" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "I'll do it myself" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Yes, summarize" })).toBeInTheDocument();
    expect(screen.queryByText(/Notiz/)).toBeNull();
  });
});
