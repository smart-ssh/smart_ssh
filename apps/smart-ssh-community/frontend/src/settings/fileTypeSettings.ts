import { invoke } from "@tauri-apps/api/core";

/** Spec 0054, Teil 5: pro Dateiendung ein lokales Standardprogramm — kein
 * Server-Bezug. Reiht sich in denselben `tauri-plugin-store`-Ablageort wie
 * Sprache (`i18n.ts`), Risiko-Zweitmeinung (`riskSettings.ts`) und
 * Layout-Präferenzen (`layoutSettings.ts`) ein. Anders als diese liest das
 * Backend die Einstellung selbst und schreibt sie allein: das Programm
 * kommt nur aus dem Dateidialog des Backends (`pick_file_type_program`) und
 * liegt in einer Datei, die nur das Backend liest und schreibt; die Webview
 * bekommt die Liste über `list_file_type_programs` (Issue #2111).
 * `open_edit_copy` nimmt das Programm von dort und lehnt Shells, Interpreter, Terminals, Starter, nicht
 * auffindbare Programme und solche in den App-Ordnern ab; ein Dateityp, den
 * das System ausführen würde, öffnet nur mit einem hier gesetzten Programm.
 *
 * Schlüssel im Store sind bereits normalisierte Endungen (klein
 * geschrieben, mit führendem Punkt, z. B. `".conf"`) auf einen lokalen
 * Programmpfad. Global (nicht pro Server/Session) — eine reine
 * Nutzerpräferenz für "wie öffne ICH diesen Dateityp lokal", unabhängig
 * davon, von welchem Server die Datei kam. */
export interface FileTypeAppSettings {
  [extension: string]: string;
}

/** Normalisiert eine vom Nutzer eingegebene Endung auf das im Store
 * verwendete Format (klein geschrieben, mit führendem Punkt) — sowohl
 * `"conf"` als auch `".CONF"` sollen auf denselben Schlüssel treffen. */
export function normalizeExtension(extension: string): string {
  const trimmed = extension.trim().toLowerCase();
  if (trimmed === "") return "";
  return trimmed.startsWith(".") ? trimmed : `.${trimmed}`;
}

/** Kann `extension` (nach `normalizeExtension`) die Endung eines Dateinamens
 * sein? Dieselbe Regel wie `normalized_extension` im Backend: nichts außer
 * dem führenden Punkt, kein weiterer Punkt, kein Pfadtrenner, kein
 * Leerraum, kein Steuerzeichen. */
export function isValidExtension(extension: string): boolean {
  const normalized = normalizeExtension(extension);
  // eslint-disable-next-line no-control-regex -- control characters are exactly what is refused
  return normalized.length > 1 && !/[./\\\s\u0000-\u001f\u007f-\u009f]/u.test(normalized.slice(1));
}

/** Nur String-Werte mit einer gültigen, nicht-leeren Endung als Schlüssel
 * gelten — eine von Hand editierte oder durch eine künftige Formatänderung
 * unpassend gewordene Datei darf nie zu kaputten Einträgen
 * (leere Endung, `null`/Objekt als "Programmpfad") führen. */
export async function loadFileTypeApps(): Promise<FileTypeAppSettings> {
  const stored = await invoke<unknown>("list_file_type_programs");
  // `typeof [] === "object"` in JS — ohne den expliziten `Array.isArray`-
  // Ausschluss würde ein gespeichertes Array über `Object.entries` seine
  // numerischen Indizes ("0", "1", …) als vermeintliche Endungen liefern.
  if (!stored || typeof stored !== "object" || Array.isArray(stored)) return {};
  const result: FileTypeAppSettings = {};
  for (const [key, value] of Object.entries(stored as Record<string, unknown>)) {
    const extension = normalizeExtension(key);
    if (extension !== "" && typeof value === "string" && value.trim() !== "") {
      result[extension] = value;
    }
  }
  return result;
}

/** Issue #2111: the backend opens its own file dialog (only `title` goes to
 * it), checks the chosen program like `open_edit_copy` does and stores it for
 * `extension`. Resolves with the stored path, `null` when the dialog was
 * cancelled (nothing changes), rejects when the program is refused. */
export async function pickFileTypeProgram(
  extension: string,
  title: string,
): Promise<string | null> {
  return invoke<string | null>("pick_file_type_program", { extension, title });
}

/** Removes the program of `extension` (the backend writes the store). */
export async function removeFileTypeProgram(extension: string): Promise<void> {
  await invoke("remove_file_type_program", { extension });
}

/** Spec 0054, Teil 4: welches lokale Programm (falls eines festgelegt ist)
 * soll `fileName` öffnen? `null` bedeutet "kein Eintrag — OS-Standard
 * verwenden" (Spec: "Fallback: OS-Standard"). Schlüssel ist die letzte
 * Endung in Kleinbuchstaben (`.env.local` → `.local`); ein Name, dessen
 * einziger Punkt der führende ist (`.bashrc`), ist selbst der Schlüssel.
 * Ohne Punkt (`README`) gibt es keinen Eintrag. Dieselbe Regel wie
 * `configured_app_on` im Backend. */
export function appForFileName(apps: FileTypeAppSettings, fileName: string): string | null {
  const dotIndex = fileName.lastIndexOf(".");
  if (dotIndex < 0) return null;
  const key = (dotIndex === 0 ? fileName : fileName.slice(dotIndex)).toLowerCase();
  if (key.length < 2) return null;
  return apps[key] ?? null;
}
