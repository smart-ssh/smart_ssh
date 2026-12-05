import { invoke } from "@tauri-apps/api/core";
import { locale as systemLocale } from "@tauri-apps/plugin-os";
import { load, type Store } from "@tauri-apps/plugin-store";
import i18next from "i18next";
import { getAppInfo } from "./api/api";
import { initReactI18next } from "react-i18next";
import {
  DEFAULT_LANGUAGE,
  isSupportedLanguage,
  LANGUAGE_REGISTRY,
  languageForLocale,
  SUPPORTED_LANGUAGES,
  type SupportedLanguage,
} from "./lib/languages";

export { SUPPORTED_LANGUAGES, type SupportedLanguage };

// Spec 0024, Abschnitt 3/4: `react-i18next` mit den Sprachpaketen der
// `LANGUAGE_REGISTRY` als mitgebundene JSON-Ressourcen (kein Nachladen über
// HTTP nötig — die App läuft ohnehin nur lokal) und einem einzigen
// `common`-Namensraum, solange der nicht zu unübersichtlich wird (Spec nennt
// `servers.json` etc. als spätere Option, aktuell nicht nötig).

// Issue #911: translation keys are type-checked. `src/i18next.d.ts` declares
// the English `common` bundle as the key set, so `t("unknown.key")` fails
// `tsc`. Keys assembled at run time go through `dynamicKey()` from
// `i18nTypes.ts` (a documented cast to `TranslationKey`); helpers that take
// `t` as a parameter use `TranslateFn`. An extension namespace is added to the
// types by merging into `ExtensionNamespaces` (`i18nTypes.ts`) and is then
// used with `useTranslation("ns")` or `t(key, { ns: "ns" })`. In development
// builds a key that is missing at run time is logged once (see `initI18n`).

/** Spec 0024, Abschnitt 4: eigene Store-Datei statt der SQLite-Datenbank —
 * eine einzelne, nicht sicherheitsrelevante UI-Einstellung braucht keine
 * eigene Migration. Auch künftige weitere reine UI-Einstellungen (Theme
 * o. Ä.) gehören laut Spec hierher. `autoSave: false`: wir rufen `save()`
 * selbst genau dann auf, wenn sich die Sprache tatsächlich ändert — kein
 * Bedarf für automatisches Debounce-Speichern bei jedem `.set()`. */
const STORE_FILE = "settings.json";
const LANGUAGE_KEY = "language";

let storePromise: Promise<Store> | null = null;
/** Exportiert (Spec 0026, Abschnitt 4, Punkt 1: `risk_classifier_enabled`/
 * `risk_classifier_provider_id` gehören in denselben Store wie die
 * Sprache — s. `riskSettings.ts`), damit nicht zwei unabhängige
 * `load(STORE_FILE, ...)`-Aufrufe an verschiedenen Stellen entstehen. */
export function settingsStore(): Promise<Store> {
  if (!storePromise) {
    // Spec 0101, A16/Klarstellung 9: Im Passwort-Modus ist das
    // `store`-Plugin vor der Entsperrung **nicht registriert** — `load()`
    // scheitert dann mit „plugin store not found". Ein gescheitertes
    // Versprechen hier zwischengespeichert zu lassen hieße, dass der Store
    // für den ganzen Programmlauf kaputt bleibt: Nach dem Entsperren wären
    // Sprachwahl (Spec 0024) und Risiko-Einstellungen (Spec 0026) dauerhaft
    // nicht speicherbar, obwohl das Plugin längst da ist.
    // Issue #1313: with a data-directory override the store lives inside it;
    // the backend hands out the absolute path (an absolute path is not
    // re-based onto the app data dir). Without one the bare name is unchanged.
    // `get_app_info` is on the startup gate's allow list, so it also works
    // before the password-mode unlock; a failure is not cached (see above) and
    // never falls back to the default directory.
    storePromise = getAppInfo()
      .then((info) => load(info.settingsStorePath ?? STORE_FILE, { autoSave: false }))
      .catch((err: unknown) => {
        storePromise = null;
        throw err;
      });
  }
  return storePromise;
}

/** Issue #862: the webview can only read the settings store. A UI preference
 * is written by the backend, which accepts registered keys and value shapes
 * only (`set_ui_preference`, rejects with `UI_PREFERENCE_REJECTED`). */
export function setUiPreference(key: string, value: unknown): Promise<void> {
  return invoke<void>("set_ui_preference", { key, value });
}

/** Erster Teil der Spec-0024-Abschnitt-4-Ermittlung: gespeicherte
 * Nutzerwahl hat Vorrang vor der System-Locale — einmal explizit gewählt,
 * soll sich die Sprache nicht bei jedem Start wieder an das System
 * anpassen. */
async function savedLanguage(): Promise<SupportedLanguage | null> {
  try {
    const store = await settingsStore();
    const value = await store.get<string>(LANGUAGE_KEY);
    return isSupportedLanguage(value) ? value : null;
  } catch (err) {
    console.error("Gespeicherte Sprache konnte nicht gelesen werden:", err);
    return null;
  }
}

/** Spec 0024, Abschnitt 4: "System-Locale wird ermittelt (Tauri-API), bei
 * Übereinstimmung mit einer unterstützten Sprache wird diese automatisch
 * gewählt, sonst Fallback auf Englisch." `locale()` liefert Werte wie
 * `"de-DE"`/`"en-US"`/`null` — nur der Sprachteil vor dem Trenner zählt. */
async function detectedSystemLanguage(): Promise<SupportedLanguage> {
  try {
    const raw = await systemLocale();
    return languageForLocale(raw);
  } catch (err) {
    console.error("System-Locale konnte nicht ermittelt werden:", err);
    return DEFAULT_LANGUAGE;
  }
}

async function resolveInitialLanguage(): Promise<SupportedLanguage> {
  const saved = await savedLanguage();
  if (saved) return saved;
  return detectedSystemLanguage();
}

const warnedMissingKeys = new Set<string>();
/** Development builds only: logs each missing key once per run. */
function warnMissingKeyOnce(languages: readonly string[], ns: string, key: string): void {
  const id = `${ns}:${key}`;
  if (warnedMissingKeys.has(id)) return;
  warnedMissingKeys.add(id);
  console.warn(`[i18n] missing translation key "${key}" (namespace "${ns}", languages ${languages.join(", ")})`);
}

/** Muss vor dem ersten Render abgeschlossen sein (s. `bootstrap.tsx`, awaitet
 * dies vor `createRoot(...).render(...)`) — vermeidet ein sichtbares
 * Umschalten der Sprache kurz nach dem Start.
 *
 * `forced` setzt die Sprache **ohne** `store` und `os` zu fragen: Spec 0101,
 * ADR 0095 §8 — im Passwort-Modus sind beide Plugins vor der Entsperrung
 * nicht registriert, und Klarstellung 9 verlangt genau das
 * („Einstellungsdateien sind vor der Entsperrung nicht lesbar"). Die
 * Startmasken nehmen stattdessen die Sprache aus `StartupStateDto`, die das
 * Backend einmal aus der Umgebung bestimmt hat (Spec 0071, A11a/A11b: EINE
 * Sprachwahl für alle Startdialoge eines Programmlaufs). Nach der
 * Entsperrung holt [`applyStoredLanguage`] die gespeicherte Wahl nach. */
export async function initI18n(forced?: SupportedLanguage): Promise<void> {
  const language = forced ?? (await resolveInitialLanguage());
  await i18next.use(initReactI18next).init({
    resources: Object.fromEntries(
      LANGUAGE_REGISTRY.map((l) => [l.code, { common: l.resources }]),
    ),
    lng: language,
    fallbackLng: DEFAULT_LANGUAGE,
    defaultNS: "common",
    ...(import.meta.env.DEV ? { saveMissing: true, missingKeyHandler: warnMissingKeyOnce } : {}),
    interpolation: { escapeValue: false }, // React escaped bereits selbst
  });
  // `lang` am Wurzelelement: wählt die passende CJK-Glyphenvariante und
  // die Zeilenumbruchregeln (Issue #335).
  const setDocumentLang = (code: string) => {
    if (typeof document !== "undefined") document.documentElement.lang = code;
  };
  setDocumentLang(language);
  i18next.on("languageChanged", setDocumentLang);
}

/** Spec 0101, ADR 0095 §8: **Nach** der Entsperrung gilt wieder die
 * gespeicherte Wahl aus Spec 0024.
 *
 * Wird genau dann gebraucht, wenn [`initI18n`] mit `forced` gelaufen ist —
 * dann steht die Sprache der Startmasken, aber nicht die des Nutzers. Ein
 * Fehler hier ist kein Grund, die App nicht zu zeigen: Es bleibt bei der
 * Sprache der Startmaske, und die ist aus derselben Umgebung bestimmt. */
export async function applyStoredLanguage(): Promise<void> {
  const language = await resolveInitialLanguage();
  if (language !== i18next.language) {
    await i18next.changeLanguage(language);
  }
}

/** Spec 0024, Abschnitt 4: "Auswahl in den Einstellungen jederzeit
 * änderbar, Wirkung sofort ohne Neustart" — `i18next.changeLanguage`
 * löst automatisch ein Re-Render aller `useTranslation`-Verbraucher aus;
 * danach wird die Wahl als UI-Einstellung gespeichert. */
export async function setLanguage(language: SupportedLanguage): Promise<void> {
  await i18next.changeLanguage(language);
  await setUiPreference(LANGUAGE_KEY, language);
}
