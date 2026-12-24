// Spec 0054, Teil 5 ("Testbarkeit"): "Standardprogramme: pro Typ gesetzt,
// greift beim Öffnen, Fallback auf OS-Standard." Der "greift beim
// Öffnen"-Teil gehört zu Teil 4 (`fileTypeSettings.ts`s `appForFileName`,
// dort separat getestet) — hier geht es nur um "pro Typ gesetzt": die
// Einstellungs-UI selbst.
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { describe, expect, it, vi } from "vitest";
import {
  loadFileTypeApps,
  pickFileTypeProgram,
  removeFileTypeProgram,
} from "../settings/fileTypeSettings";
import { testI18n } from "../testI18n";
import { FileTypeSettings } from "./FileTypeSettings";

vi.mock("../settings/fileTypeSettings", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../settings/fileTypeSettings")>();
  return {
    ...actual,
    loadFileTypeApps: vi.fn(),
    pickFileTypeProgram: vi.fn(),
    removeFileTypeProgram: vi.fn(),
  };
});

function renderSettings() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <FileTypeSettings />
    </I18nextProvider>,
  );
}

/** The loaded (empty) settings replace the rows; adding a row before that would lose it. The empty
 * result gives the DOM no signal, so wait for the load promise after the component's own `.then`. */
async function settleInitialLoad() {
  await waitFor(() => expect(loadFileTypeApps).toHaveBeenCalled());
  await act(async () => {
    await vi.mocked(loadFileTypeApps).mock.results[0].value;
  });
}

async function addDraftRow(extension: string) {
  fireEvent.click(screen.getByText("+ Zuordnung"));
  fireEvent.change(screen.getByPlaceholderText(".conf"), { target: { value: extension } });
}

describe("FileTypeSettings (Spec 0054, Teil 5; issue #2111)", () => {
  it("shows previously stored programs as text, without a path input", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({ ".conf": "/usr/bin/code" });

    renderSettings();

    expect(await screen.findByText("/usr/bin/code")).toBeInTheDocument();
    expect(screen.getByText(".conf")).toBeInTheDocument();
    // Only the extension of a new row is a text field; there is none for a program.
    expect(screen.queryAllByRole("textbox")).toHaveLength(0);
  });

  it("'Programm wählen…' stores the program the backend picked, for the normalized extension", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    vi.mocked(pickFileTypeProgram).mockResolvedValue("/usr/bin/less");
    renderSettings();
    await settleInitialLoad();

    await addDraftRow("LOG");
    fireEvent.click(screen.getByText("Programm wählen…"));

    expect(await screen.findByText("/usr/bin/less")).toBeInTheDocument();
    expect(pickFileTypeProgram).toHaveBeenCalledWith(".log", expect.any(String));
    expect(screen.getByText(".log")).toBeInTheDocument();
  });

  it("a second draft row of the same extension is dropped when the first one gets its program", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    vi.mocked(pickFileTypeProgram).mockResolvedValue("/usr/bin/less");
    renderSettings();
    await settleInitialLoad();

    fireEvent.click(screen.getByText("+ Zuordnung"));
    fireEvent.click(screen.getByText("+ Zuordnung"));
    const inputs = screen.getAllByPlaceholderText(".conf");
    fireEvent.change(inputs[0], { target: { value: "log" } });
    fireEvent.change(inputs[1], { target: { value: "LOG" } });
    fireEvent.click(screen.getAllByText("Programm wählen…")[0]);

    expect(await screen.findByText("/usr/bin/less")).toBeInTheDocument();
    expect(screen.getAllByTestId("file-type-program")).toHaveLength(1);
    expect(screen.queryAllByPlaceholderText(".conf")).toHaveLength(0);
  });

  it("an extension the backend would refuse shows a translated hint and cannot be chosen", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    vi.mocked(pickFileTypeProgram).mockClear();
    renderSettings();
    await settleInitialLoad();

    await addDraftRow("tar.gz");
    const hint = await screen.findByText(/Gib genau eine Endung/);
    expect(hint).toHaveAttribute("role", "alert");
    expect(screen.getByPlaceholderText(".conf")).toHaveAttribute("aria-describedby", hint.id);
    expect(screen.getByText("Programm wählen…").closest("button")).toBeDisabled();
    expect(pickFileTypeProgram).not.toHaveBeenCalled();
  });

  it("a stored program of an extension that cannot be entered today can be re-chosen", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({ ".tar.gz": "/usr/bin/old" });
    vi.mocked(pickFileTypeProgram).mockResolvedValue("/usr/bin/new");
    renderSettings();
    await screen.findByText("/usr/bin/old");

    fireEvent.click(screen.getByText("Programm wählen…"));
    expect(await screen.findByText("/usr/bin/new")).toBeInTheDocument();
    expect(pickFileTypeProgram).toHaveBeenCalledWith(".tar.gz", expect.any(String));
  });

  it("cancelling the picker leaves the row unchanged", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({ ".conf": "/usr/bin/code" });
    vi.mocked(pickFileTypeProgram).mockResolvedValue(null);
    renderSettings();
    await screen.findByText("/usr/bin/code");

    fireEvent.click(screen.getByText("Programm wählen…"));

    await waitFor(() => expect(pickFileTypeProgram).toHaveBeenCalled());
    expect(await screen.findByText("/usr/bin/code")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("shows the translated error for a refused program and keeps the row without a program", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    vi.mocked(pickFileTypeProgram).mockRejectedValue({
      message: "refused",
      code: "EDIT_COPY_PROGRAM_REFUSED",
    });
    renderSettings();
    await settleInitialLoad();

    await addDraftRow("sh");
    fireEvent.click(screen.getByText("Programm wählen…"));

    expect(await screen.findByRole("alert")).toHaveTextContent(/Dieses Programm kann nicht/);
    expect(screen.getByDisplayValue("sh")).toBeInTheDocument();
  });

  it("needs an extension before a program can be chosen", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    renderSettings();
    await settleInitialLoad();

    fireEvent.click(screen.getByText("+ Zuordnung"));

    expect(screen.getByText("Programm wählen…").closest("button")).toBeDisabled();
  });

  it("renders the remove buttons icon-only, keeping the accessible name", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({ ".conf": "/usr/bin/code" });
    renderSettings();
    const buttons = await screen.findAllByRole("button", { name: "Zeile entfernen" });
    for (const b of buttons) {
      expect(b.textContent?.trim()).toBe("");
      expect(b.querySelector("svg")).not.toBeNull();
    }
  });

  it("removes a stored row through the backend without touching the others", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({
      ".conf": "/usr/bin/code",
      ".log": "/usr/bin/less",
    });
    vi.mocked(removeFileTypeProgram).mockResolvedValue(undefined);
    renderSettings();
    await screen.findByText(".conf");

    fireEvent.click(screen.getAllByTitle("Zeile entfernen")[0]);

    await waitFor(() => expect(screen.queryByText(".conf")).not.toBeInTheDocument());
    expect(removeFileTypeProgram).toHaveBeenCalledWith(".conf");
    expect(screen.getByText(".log")).toBeInTheDocument();
  });

  it("removes a draft row without calling the backend", async () => {
    vi.mocked(loadFileTypeApps).mockResolvedValue({});
    vi.mocked(removeFileTypeProgram).mockClear();
    renderSettings();
    await settleInitialLoad();

    await addDraftRow("md");
    fireEvent.click(screen.getByTitle("Zeile entfernen"));

    expect(screen.queryByDisplayValue("md")).not.toBeInTheDocument();
    expect(removeFileTypeProgram).not.toHaveBeenCalled();
  });

  it("shows a visible error instead of crashing when loading fails", async () => {
    vi.mocked(loadFileTypeApps).mockRejectedValue(new Error("boom"));

    renderSettings();

    expect(
      await screen.findByText("Dateityp-Zuordnungen konnten nicht geladen werden."),
    ).toBeInTheDocument();
  });
});
