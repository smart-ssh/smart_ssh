import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commandErrorText } from "../api/errorCodes";
import {
  isValidExtension,
  loadFileTypeApps,
  normalizeExtension,
  pickFileTypeProgram,
  removeFileTypeProgram,
  type FileTypeAppSettings,
} from "../settings/fileTypeSettings";
import { TECHNICAL_INPUT_PROPS } from "../lib/technicalInputProps";
import { Button, FIELD_CONTROL_CLASS, Icon } from "./ui";

interface Row {
  /** Stabiler React-`key`, unabhängig vom (während der Bearbeitung
   * flüchtigen) Endungs-Text. */
  id: string;
  extension: string;
  /** Das vom Backend gespeicherte Programm; leer bei einer neuen Zeile,
   * für die noch keines gewählt wurde. */
  appPath: string;
}

let nextRowId = 0;
function newRowId(): string {
  nextRowId += 1;
  return `row-${nextRowId}`;
}

function rowsFromSettings(apps: FileTypeAppSettings): Row[] {
  return Object.entries(apps).map(([extension, appPath]) => ({
    id: newRowId(),
    extension,
    appPath,
  }));
}

/** Spec 0054, Teil 5: pro Dateiendung ein lokales Standardprogramm — rein
 * lokal (kein Server-Bezug); der "Lokal öffnen"-Flow (Teil 4,
 * `useLocalEditSession`) liest diese Zuordnung.
 *
 * Issue #2111: Das Programm gibt es nur über den Dateidialog des Backends
 * ("Programm wählen…"); es gibt kein Textfeld dafür, und das Backend prüft
 * und speichert die Wahl selbst. Die Oberfläche zeigt nur an, was das
 * Backend zurückgibt. Eine Zeile ohne Programm ist ein Entwurf: nur dort ist
 * die Endung noch editierbar. */
export function FileTypeSettings() {
  const { t } = useTranslation();
  const [rows, setRows] = useState<Row[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  useEffect(() => {
    loadFileTypeApps()
      .then((apps) => setRows(rowsFromSettings(apps)))
      .catch((err) => {
        console.warn("Konnte Dateityp-Zuordnungen nicht laden:", err);
        setLoadError(t("fileTypes.loadFailed"));
      });
    // eslint-disable-next-line react-hooks/exhaustive-deps -- load once on mount
  }, []);

  const updateRow = (
    id: string,
    patch: Partial<Pick<Row, "extension" | "appPath">>,
  ) => {
    setRows((prev) =>
      prev.map((row) => (row.id === id ? { ...row, ...patch } : row)),
    );
  };

  const addRow = () => {
    setRows((prev) => [
      ...prev,
      { id: newRowId(), extension: "", appPath: "" },
    ]);
  };

  /** Abbruch des Dialogs ändert nichts; ein abgelehntes Programm wird nicht
   * gespeichert und mit dem übersetzten Fehlertext gemeldet. */
  const handleChoose = async (row: Row) => {
    const extension = normalizeExtension(row.extension);
    if (!canChoose(row)) return;
    setActionError(null);
    try {
      const program = await pickFileTypeProgram(
        extension,
        t("fileTypes.pickAppTitle"),
      );
      if (program !== null) {
        // The backend keeps one program per extension: other rows of the same
        // extension would show a program that is no longer stored.
        setRows((prev) =>
          prev
            .filter(
              (r) =>
                r.id === row.id ||
                normalizeExtension(r.extension) !== extension,
            )
            .map((r) =>
              r.id === row.id ? { ...r, extension, appPath: program } : r,
            ),
        );
      }
    } catch (err) {
      console.warn("Konnte kein Programm für den Dateityp wählen:", err);
      setActionError(commandErrorText(t, err));
    }
  };

  const handleRemove = async (row: Row) => {
    setActionError(null);
    if (row.appPath !== "") {
      try {
        await removeFileTypeProgram(row.extension);
      } catch (err) {
        console.warn("Konnte Dateityp-Zuordnung nicht entfernen:", err);
        setActionError(commandErrorText(t, err));
        return;
      }
    }
    setRows((prev) => prev.filter((r) => r.id !== row.id));
  };

  // A draft needs an extension the backend accepts; a row with a program can
  // be re-chosen under its stored key (also one that cannot be entered today).
  const canChoose = (row: Row) =>
    row.appPath !== ""
      ? normalizeExtension(row.extension) !== ""
      : isValidExtension(row.extension);
  const showsHint = (row: Row) =>
    row.appPath === "" &&
    row.extension.trim() !== "" &&
    !isValidExtension(row.extension);

  return (
    <div>
      <p className="mb-4 text-sm text-fg-subtle">
        {t("fileTypes.description")}
      </p>

      {loadError && (
        <p
          role="alert"
          className="mb-4 border-l-2 border-danger bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft"
        >
          {loadError}
        </p>
      )}
      {actionError && (
        <p
          role="alert"
          className="mb-4 border-l-2 border-danger bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft"
        >
          {actionError}
        </p>
      )}

      <div className="mb-3 divide-y divide-border border-y border-border">
        {rows.map((row) => (
          <div key={row.id} className="py-2">
            <div className="flex items-center gap-2">
              {row.appPath === "" ? (
                <input
                  {...TECHNICAL_INPUT_PROPS}
                  value={row.extension}
                  onChange={(e) =>
                    updateRow(row.id, { extension: e.target.value })
                  }
                  placeholder=".conf"
                  aria-label={t("fileTypes.extensionLabel")}
                  aria-invalid={showsHint(row) || undefined}
                  aria-describedby={
                    showsHint(row) ? `${row.id}-hint` : undefined
                  }
                  className={`${FIELD_CONTROL_CLASS} w-24 font-mono`}
                />
              ) : (
                <span
                  className="w-24 shrink-0 truncate font-mono text-sm"
                  title={row.extension}
                  data-testid="file-type-extension"
                >
                  {row.extension}
                </span>
              )}
              <span
                className="min-w-0 flex-1 truncate font-mono text-sm text-fg-subtle"
                title={row.appPath || undefined}
                data-testid="file-type-program"
              >
                {row.appPath}
              </span>
              <Button
                onClick={() => handleChoose(row)}
                disabled={!canChoose(row)}
                className="shrink-0"
              >
                {t("fileTypes.chooseProgram")}
              </Button>
              <Button
                variant="ghost"
                iconOnly
                onClick={() => handleRemove(row)}
                title={t("fileTypes.remove")}
                aria-label={t("fileTypes.remove")}
                className="shrink-0"
              >
                <Icon name="x" />
              </Button>
            </div>
            {showsHint(row) && (
              <p
                id={`${row.id}-hint`}
                role="alert"
                className="mt-1 text-xs text-danger-fg-soft"
              >
                {t("fileTypes.invalidExtension")}
              </p>
            )}
          </div>
        ))}
      </div>

      <Button onClick={addRow}>{t("fileTypes.addRow")}</Button>
    </div>
  );
}
