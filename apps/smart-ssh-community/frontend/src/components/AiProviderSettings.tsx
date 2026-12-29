import { useContext, useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { providerTypeLabel } from "../lib/providerTypeLabel";
import {
  addAiProvider,
  commandErrorCode,
  deleteAiProvider,
  discoverModels,
  fetchAttestationInfo,
  listAiProviders,
  setActiveAiProvider,
  updateAiProvider,
} from "../api/api";
import { Badge, Button, ErrorBoundary, Field, FIELD_CONTROL_CLASS, Icon } from "./ui";
import { SettingsActionSlotContext, SettingsSectionAction } from "./SettingsSectionAction";
import { AddAiProviderDialog, type AddAiProviderResult } from "./AddAiProviderDialog";
import { CARD_CLASS } from "./aiProviderFormStyles";
import { commandErrorText } from "../api/errorCodes";
import { listAiProviderKinds, subscribeRegistry } from "../extensions/registry";
import { OLLAMA_BASE_URL, OLLAMA_PLACEHOLDER_API_KEY } from "../lib/ollama";
import {
  loadRedRiskAlwaysConfirm,
  loadRiskClassifierSettings,
  saveRedRiskAlwaysConfirm,
  saveRiskClassifierSettings,
} from "../settings/riskSettings";
import {
  type AiProviderConfigDto,
  supportsWebResearch,
} from "../api/types";

/** Spec 0069, Teil B3: die fünf unterscheidbaren Anzeigezustände der
 * Ollama-Erkennungskarte. Kein eigener `idle`-artiger Zustand nötig —
 * `null` (statt eines Werts dieses Typs) heißt "keine Karte", s.
 * `AiProviderSettings`s `ollamaProbe`-State. */
type OllamaProbeState =
  | { status: "loading" }
  | { status: "found"; models: string[] }
  | { status: "empty" }
  | { status: "unreachable" }
  | { status: "otherError" };


/** Switch visual on a native checkbox: the input keeps its checkbox
 * semantics (name, checked state, keyboard), the track is decoration. */
function SwitchRow({
  checked,
  busy,
  onChange,
  children,
}: {
  checked: boolean;
  /** Save in progress: changes are ignored, but the input is not `disabled`
   * (a disabled input drops keyboard focus), so it is `aria-disabled`. */
  busy?: boolean;
  onChange: (checked: boolean) => void;
  children: ReactNode;
}) {
  return (
    <label className="flex cursor-pointer items-center gap-3 text-sm text-fg-muted">
      <span className="relative inline-block h-4 w-8 shrink-0">
        <input
          type="checkbox"
          className="focus-ring peer absolute inset-0 m-0 cursor-pointer appearance-none border border-border-strong bg-surface-sunken checked:border-accent-border checked:bg-accent-subtle aria-disabled:opacity-50"
          checked={checked}
          aria-disabled={busy || undefined}
          onChange={(e) => {
            if (!busy) onChange(e.target.checked);
          }}
        />
        <span
          aria-hidden="true"
          className="pointer-events-none absolute top-[3px] left-[3px] h-2.5 w-2.5 bg-fg-muted transition-transform peer-checked:translate-x-4 peer-checked:bg-accent"
        />
      </span>
      {children}
    </label>
  );
}

interface AiProviderSettingsProps {
  /** Löst neu laden von `list_ai_providers` im Elternscreen aus (z. B. für
   * den "kein Provider konfiguriert"-Hinweis), sobald sich hier etwas
   * ändert — dafür reicht ein Callback, es gibt keinen globalen
   * State-Store. */
  onProvidersChanged: () => void;
}

/** Spec 0050, Teil 1: reine Kategorie-Inhaltskomponente für "KI-Provider"
 * in der zweispaltigen Settings-Struktur (`SettingsScreen.tsx`) — ohne
 * Modal-Rahmen; Sprachumschalter, Log-Verzeichnis-Button und registrierte
 * Sektionen sind eigene Kategorien (`LanguageSettings.tsx`,
 * `DiagnosticsSettings.tsx`, generisches Rendern in `SettingsScreen.tsx`). */
export function AiProviderSettings({ onProvidersChanged }: AiProviderSettingsProps) {
  const { t } = useTranslation();
  // Spec 0071, A13: Die beiden Lade-Effekte
  // unten laufen genau einmal beim Mount. `t` direkt zu verwenden hätte sie
  // an die Sprachwahl gekoppelt (und damit bei jedem Sprachwechsel neu
  // geladen); ein Ref hält die jeweils aktuelle Übersetzungsfunktion, ohne
  // die Abhängigkeitsliste aufzublähen.
  const tRef = useRef(t);
  useEffect(() => {
    tRef.current = t;
  }, [t]);
  const [providers, setProviders] = useState<AiProviderConfigDto[]>([]);
  const registeredKinds = useSyncExternalStore(subscribeRegistry, listAiProviderKinds);
  /** A contributed kind the backend flags unavailable, or that has no frontend
   * registration (Spec 0007 §8.3). Shared by the list and the classifier select. */
  const isUnavailable = (provider: AiProviderConfigDto) =>
    provider.providerType === "extension" &&
    (!provider.available || !registeredKinds.some((k) => k.id === provider.extensionKind));
  const [error, setError] = useState<string | null>(null);
  const [addDialogOpen, setAddDialogOpen] = useState(false);
  const [editingProvider, setEditingProvider] = useState<AiProviderConfigDto | null>(null);
  const addButtonRef = useRef<HTMLButtonElement>(null);
  const [attestationResults, setAttestationResults] = useState<Record<string, string>>({});
  const [attestationLoading, setAttestationLoading] = useState<Record<string, boolean>>({});
  const [attestationErrors, setAttestationErrors] = useState<Record<string, string>>({});
  const [riskClassifierEnabled, setRiskClassifierEnabled] = useState(false);
  const [riskClassifierProviderId, setRiskClassifierProviderId] = useState<string | null>(null);
  const [riskSettingsSaving, setRiskSettingsSaving] = useState(false);
  /** Spec 0092, A1.4: unabhängig von `riskClassifierEnabled` bedienbar —
   * eigener State, eigene Ladung, eigener Speicherpfad. Fail-safe-Default
   * `true`, bis geladen (deckt sich mit A1.2, s. `riskSettings.ts`). */
  const [redRiskAlwaysConfirm, setRedRiskAlwaysConfirm] = useState(true);
  const [redRiskSettingSaving, setRedRiskSettingSaving] = useState(false);
  // Spec 0069, Teil B: Ollama-Erkennung. `providersLoaded` gate für B1
  // ("... UND die Provider-Liste geladen ist") — ohne dieses Flag würde
  // die Probe schon vor dem ersten `listAiProviders()`-Ergebnis über eine
  // noch leere `providers`-Liste fälschlich "kein Ollama-Provider"
  // schließen. `ollamaDismissed` ist reiner Komponenten-State (kein
  // Storage) — "Nein danke" blendet die Karte bis zum nächsten Öffnen der
  // Einstellungen aus (Spec B3), also bis zum nächsten Mount dieser
  // Komponente.
  const [providersLoaded, setProvidersLoaded] = useState(false);
  const [ollamaProbe, setOllamaProbe] = useState<OllamaProbeState | null>(null);
  const [ollamaDismissed, setOllamaDismissed] = useState(false);
  const [ollamaSelectedModel, setOllamaSelectedModel] = useState("");
  const [ollamaAdding, setOllamaAdding] = useState(false);

  useEffect(() => {
    loadRiskClassifierSettings()
      .then((settings) => {
        setRiskClassifierEnabled(settings.enabled);
        setRiskClassifierProviderId(settings.providerId);
      })
      .catch((err) => setError(commandErrorText(tRef.current, err)));
  }, []);

  /** Spec 0026, Abschnitt 3, Punkt 1: erst bei der nächsten `connect()`
   * wirksam (s. `riskSettings.ts`-Doc-Kommentar) — trotzdem sofort
   * gespeichert, damit die Einstellung nicht verloren geht. */
  const handleRiskClassifierChange = async (enabled: boolean, providerId: string | null) => {
    if (riskSettingsSaving) return;
    const previousEnabled = riskClassifierEnabled;
    const previousProviderId = riskClassifierProviderId;
    setRiskClassifierEnabled(enabled);
    setRiskClassifierProviderId(providerId);
    setRiskSettingsSaving(true);
    try {
      await saveRiskClassifierSettings({ enabled, providerId });
    } catch (err) {
      // Spec 0092, A1.6: never show a value that was not saved.
      setRiskClassifierEnabled(previousEnabled);
      setRiskClassifierProviderId(previousProviderId);
      setError(commandErrorText(t, err));
    } finally {
      setRiskSettingsSaving(false);
    }
  };

  // Spec 0092, A1.4: eigener Lade-Effekt, unabhängig vom Zweitmeinungs-Block
  // oben — der Schalter ist bedienbar, auch wenn die Zweitmeinung nie
  // geladen/aktiviert wird.
  useEffect(() => {
    loadRedRiskAlwaysConfirm()
      .then(setRedRiskAlwaysConfirm)
      .catch((err) => setError(commandErrorText(tRef.current, err)));
  }, []);

  /** Spec 0092, A1.3: erst bei der nächsten `connect()` wirksam — trotzdem
   * sofort gespeichert (dasselbe Muster wie `handleRiskClassifierChange`
   * oben). */
  const handleRedRiskAlwaysConfirmChange = async (value: boolean) => {
    if (redRiskSettingSaving) return;
    setRedRiskAlwaysConfirm(value);
    setRedRiskSettingSaving(true);
    try {
      await saveRedRiskAlwaysConfirm(value);
    } catch (err) {
      setRedRiskAlwaysConfirm(!value);
      setError(commandErrorText(t, err));
    } finally {
      setRedRiskSettingSaving(false);
    }
  };

  const reload = () => {
    listAiProviders()
      .then((list) => {
        setProviders(list);
        setProvidersLoaded(true);
      })
      .catch((err) => setError(commandErrorText(tRef.current, err)));
  };

  useEffect(reload, []);

  /** Spec 0069, Teil B2: über den bestehenden `discover_models`-Command,
   * kein neuer Tauri-Command, kein neuer HTTP-Pfad — Timeout/Logging
   * kommen unverändert aus `discovery.rs` (Spec 0068, Teil 5a). Die
   * übrigen Formularfelder in diesem synthetischen Konfigurationsobjekt
   * sind für `discover_models` irrelevant (das Backend liest nur
   * `providerType`/`baseUrl`/`apiKey`/`extraHeaders`), aber vom Typ
   * `AiProviderConfigInput` verlangt. */
  const runOllamaProbe = async () => {
    setOllamaProbe({ status: "loading" });
    try {
      const models = await discoverModels({
        providerType: "ollama",
        displayName: "",
        baseUrl: OLLAMA_BASE_URL,
        model: "",
        supportsNativeToolCalling: true,
        apiKey: OLLAMA_PLACEHOLDER_API_KEY,
        extraHeaders: [],
        attestationUrl: null,
        maxTokensOverride: null,
        webResearchEnabled: true,
        extensionKind: null,
        extensionSettings: null,
      });
      if (models.length > 0) {
        setOllamaProbe({ status: "found", models });
        setOllamaSelectedModel(models[0]);
      } else {
        setOllamaProbe({ status: "empty" });
      }
    } catch (err) {
      // Spec 0069, Teil B3: jeder andere Fehler (z. B. ein anderer Dienst
      // auf Port 11434) zeigt gar keine Karte — nicht `unreachable`, das
      // ist nur für den erwarteten "kein lokales Ollama"-Fall.
      setOllamaProbe(
        commandErrorCode(err) === "AI_LOCAL_PROVIDER_UNREACHABLE"
          ? { status: "unreachable" }
          : { status: "otherError" },
      );
    }
  };

  /** Spec 0069, Teil B1 (E1): Probe genau dann, wenn die Provider-Liste
   * geladen ist UND kein Provider vom Typ `ollama` existiert. Hängt
   * bewusst NUR von `providersLoaded` ab (nicht von `providers` selbst)
   * — sonst würde jedes spätere `reload()` (z. B. nach Hinzufügen/
   * Löschen eines *anderen* Providers) die Probe erneut auslösen, was
   * B1 als "kein Retry-Loop, kein Aufruf außerhalb dieser Komponente
   * [nach dem einen Mount-Zeitpunkt]" ausschließt. Der einzige weitere
   * Auslöser ist der "Erneut suchen"-Klick (`runOllamaProbe` direkt). */
  useEffect(() => {
    if (!providersLoaded) return;
    if (providers.some((p) => p.providerType === "ollama")) return;
    void runOllamaProbe();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- probe runs once when the providers have loaded
  }, [providersLoaded]);

  /** Spec 0069, Teil B4 (E2): Bestätigung des Nutzers ist der Klick selbst
   * — kein automatisches Übernehmen. */
  const handleAdoptOllama = async () => {
    if (ollamaProbe?.status !== "found") return;
    setOllamaAdding(true);
    setError(null);
    try {
      const wasAnyProviderActive = providers.some((p) => p.isActive);
      const newId = await addAiProvider({
        providerType: "ollama",
        displayName: t("aiProvider.ollamaProviderName"),
        baseUrl: OLLAMA_BASE_URL,
        model: ollamaSelectedModel,
        supportsNativeToolCalling: true,
        apiKey: OLLAMA_PLACEHOLDER_API_KEY,
        extraHeaders: [],
        attestationUrl: null,
        maxTokensOverride: null,
        webResearchEnabled: true,
        extensionKind: null,
        extensionSettings: null,
      });
      if (!wasAnyProviderActive) {
        await setActiveAiProvider(newId);
      }
      setOllamaProbe(null);
      reload();
      onProvidersChanged();
    } catch (err) {
      // Spec 0069, Teil B4: "Fehler wie bei jedem anderen Hinzufügen" —
      // derselbe Weg wie `handleSubmit`s `catch` unten (Spec 0071:
      // `translateErrorCode` statt des rohen `Display`-Texts, z. B. für
      // `KEYCHAIN_UNAVAILABLE`), nichts aktiv gesetzt (der
      // `setActiveAiProvider`-Aufruf oben ist nie erreicht, wenn schon
      // `addAiProvider` wirft).
      setError(commandErrorText(t, err));
    } finally {
      setOllamaAdding(false);
    }
  };

  /** Spec 0025, Abschnitt 4: "auf Wunsch erneut" abrufbar — pro
   * Provider-Zeile in der Liste nutzbar, nicht nur direkt nach dem
   * Speichern. */
  const handleFetchAttestation = async (providerId: string) => {
    setAttestationLoading((prev) => ({ ...prev, [providerId]: true }));
    setAttestationErrors((prev) => ({ ...prev, [providerId]: "" }));
    try {
      const info = await fetchAttestationInfo(providerId);
      setAttestationResults((prev) => ({ ...prev, [providerId]: info }));
    } catch (err) {
      setAttestationErrors((prev) => ({
        ...prev,
        [providerId]: commandErrorText(t, err),
      }));
    } finally {
      setAttestationLoading((prev) => ({ ...prev, [providerId]: false }));
    }
  };

  /** Issue #603: the dialog saved the provider (and tried to activate it). */
  const handleAdded = ({ newId, fetchAttestation, activationError }: AddAiProviderResult) => {
    setAddDialogOpen(false);
    setError(null);
    // Spec 0025, Abschnitt 4: "beim Speichern ... abrufen" - automatisch,
    // wenn eine Attestierungs-URL hinterlegt wurde.
    if (fetchAttestation) {
      void handleFetchAttestation(newId);
    }
    reload();
    onProvidersChanged();
    if (activationError !== null) {
      setError(commandErrorText(t, activationError));
    }
  };

  const handleDelete = async (id: string) => {
    setError(null);
    try {
      await deleteAiProvider(id);
      reload();
      onProvidersChanged();
    } catch (err) {
      setError(commandErrorText(t, err));
    }
  };

  const handleSetActive = async (id: string) => {
    setError(null);
    try {
      await setActiveAiProvider(id);
      reload();
      onProvidersChanged();
    } catch (err) {
      setError(commandErrorText(t, err));
    }
  };

  /** Spec 0105: Web-Recherche eines bestehenden Providers ein-/ausschalten.
   * Leerer `apiKey` = Zugangsdaten unverändert (s. `update_ai_provider`). */
  const handleWebResearchChange = async (provider: AiProviderConfigDto, enabled: boolean) => {
    setError(null);
    try {
      await updateAiProvider(provider.id, {
        providerType: provider.providerType,
        displayName: provider.displayName,
        baseUrl: provider.baseUrl,
        model: provider.model,
        supportsNativeToolCalling: provider.supportsNativeToolCalling,
        apiKey: "",
        extraHeaders: provider.extraHeaders,
        attestationUrl: provider.attestationUrl,
        maxTokensOverride: provider.maxTokensOverride,
        webResearchEnabled: enabled,
        extensionKind: null,
        extensionSettings: null,
      });
      reload();
      onProvidersChanged();
    } catch (err) {
      setError(commandErrorText(t, err));
    }
  };

  // Spec 0069, Teil B3: `otherError` (und `unreachable`, wenn dessen
  // Sichtbarkeits-Bedingung nicht zutrifft) zeigen "still" gar keine
  // Karte — nicht nur einen leeren Kartenrahmen. Als eigene Variable
  // statt der Bedingung direkt im JSX, damit der leere-Rahmen-Fall
  // strukturell ausgeschlossen ist (derselbe `<section>` wird nur
  // gerendert, wenn er auch Inhalt hat).
  const settingsSlot = useContext(SettingsActionSlotContext);
  const inSettingsSlot = settingsSlot !== null;
  const addButton = (
    <Button
      ref={addButtonRef}
      variant="primary"
      size="sm"
      onClick={() => setAddDialogOpen(true)}
    >
      <Icon name="plus" className="mr-1 inline align-text-bottom" />
      {t("aiProvider.addProvider")}
    </Button>
  );

  const showOllamaCard =
    ollamaProbe !== null &&
    !ollamaDismissed &&
    (ollamaProbe.status === "loading" ||
      ollamaProbe.status === "found" ||
      ollamaProbe.status === "empty" ||
      (ollamaProbe.status === "unreachable" &&
        providers.length === 0));

  const noticeKind = (() => {
    const selected = providers.find((p) => p.id === riskClassifierProviderId);
    if (!selected || selected.providerType !== "extension") return undefined;
    return registeredKinds.find((k) => k.id === selected.extensionKind);
  })();
  const RoleNotice = noticeKind?.roleNotice;
  /** Informational only (supplied by the kind); nothing here feeds a decision. */
  const riskClassifierNotice =
    RoleNotice && riskClassifierProviderId ? (
      <div role="note" className="mt-2 break-words pl-11 text-xs text-fg-subtle">
        {typeof RoleNotice === "string" ? (
          <p>{RoleNotice}</p>
        ) : (
          <ErrorBoundary
            id={`ai-provider-role-notice:${noticeKind?.id}`}
            resetKeys={[riskClassifierProviderId]}
          >
            <RoleNotice providerId={riskClassifierProviderId} />
          </ErrorBoundary>
        )}
      </div>
    ) : null;

  return (
    <div>
      <SettingsSectionAction>{addButton}</SettingsSectionAction>
      {error && (
        <p className="mb-4 bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft">{error}</p>
      )}

      {/* Spec 0056, Teil 3: eigener Bereich "was ist bereits
       * konfiguriert", getrennt vom Dialog zum Anlegen eines neuen
       * Providers. Die Liste trennt ihre Zeilen per `divide-y` und hat
       * einen dunkleren Innenhintergrund als die umgebende Fläche. */}
      <section className="mb-6">
        <h3 className="mb-3 font-mono text-xs uppercase tracking-wider text-fg-subtle">
          {t("aiProvider.configuredProvidersTitle")}
        </h3>
        <ul className="divide-y divide-border border border-border bg-surface-sunken/40 lg:grid lg:grid-cols-[minmax(0,1fr)_minmax(11rem,1fr)_auto_minmax(min-content,11rem)] lg:gap-x-4">
          {providers.length === 0 && (
            <li className="px-4 py-3 text-sm text-fg-subtle lg:col-span-full">{t("aiProvider.noProviders")}</li>
          )}
          {providers.map((provider) => {
            const typeLabel = providerTypeLabel(t, provider.providerType, provider.extensionKind);
            // A contributed kind the backend flags unavailable, or that has no
            // frontend registration, can only be deleted.
            const unavailable = isUnavailable(provider);
            const connection = provider.baseUrl
              ? `${t("aiProvider.typeLabel")}: ${typeLabel} · ${provider.baseUrl}`
              : `${t("aiProvider.typeLabel")}: ${typeLabel}`;
            return (
            <li
              key={provider.id}
              data-active={provider.isActive ? "true" : undefined}
              className={`px-4 py-3 lg:col-span-full lg:grid lg:grid-cols-subgrid ${provider.isActive ? "bg-accent-subtle shadow-[inset_2px_0_0_var(--color-accent)]" : ""}`}
            >
              <div className="grid grid-cols-1 items-center gap-x-4 gap-y-2 lg:col-span-full lg:grid-cols-subgrid">
                <div className="min-w-0">
                  <p className="truncate font-medium text-fg" title={provider.displayName}>
                    {provider.displayName}
                  </p>
                  <p className="truncate text-sm text-fg-subtle" title={connection}>
                    {connection}
                  </p>
                  {unavailable && (
                    <p className="text-xs text-warning-fg-soft">{t("aiProvider.unavailableNote")}</p>
                  )}
                </div>
                <p className="truncate font-mono text-sm text-fg-muted" title={provider.model}>
                  {provider.model}
                </p>
                <div>
                  {provider.isActive && (
                    <Badge tone="success" square>
                      {t("aiProvider.active")}
                    </Badge>
                  )}
                </div>
                <div className="flex shrink-0 flex-wrap justify-end gap-2">
                  {!provider.isActive && (
                    <Button size="sm" disabled={unavailable} onClick={() => handleSetActive(provider.id)}>
                      {t("aiProvider.setActive")}
                    </Button>
                  )}
                  <Button size="sm" disabled={unavailable} onClick={() => setEditingProvider(provider)}>
                    <Icon name="edit" className="mr-1 inline align-text-bottom" />
                    {t("common.edit")}
                  </Button>
                  <Button size="sm" variant="danger" onClick={() => handleDelete(provider.id)}>
                    <Icon name="trash" className="mr-1 inline align-text-bottom" />
                    {t("common.delete")}
                  </Button>
                </div>
              </div>

              {supportsWebResearch(provider.providerType, provider.baseUrl) && (
                <div className="mt-2 lg:col-span-full">
                  <SwitchRow
                    checked={provider.webResearchEnabled}
                    onChange={(checked) => handleWebResearchChange(provider, checked)}
                  >
                    {t("aiProvider.webResearch")}
                  </SwitchRow>
                </div>
              )}

              {provider.attestationUrl && (
                <div className="mt-2 space-y-1.5 lg:col-span-full">
                  <Button size="sm"
                    onClick={() => handleFetchAttestation(provider.id)}
                    disabled={attestationLoading[provider.id]}
                    
                  >
                    {attestationLoading[provider.id]
                      ? t("aiProvider.attestationFetching")
                      : t("aiProvider.attestationFetch")}
                  </Button>
                  {attestationErrors[provider.id] && (
                    <p className="text-xs text-danger-fg">{attestationErrors[provider.id]}</p>
                  )}
                  {attestationResults[provider.id] && (
                    <div className="space-y-1">
                      <p className="text-xs text-warning-fg-soft">
                        {t("aiProvider.attestationDisclaimerBeforeNot")}
                        <strong>{t("aiProvider.attestationDisclaimerNot")}</strong>
                        {t("aiProvider.attestationDisclaimerAfterNot")}
                      </p>
                      <p className="text-xs font-semibold text-fg-subtle">
                        {t("aiProvider.attestationResultLabel")}
                      </p>
                      <pre className="max-h-40 overflow-auto border border-border bg-surface-sunken p-2 text-xs whitespace-pre-wrap text-fg-muted">
                        {attestationResults[provider.id]}
                      </pre>
                    </div>
                  )}
                </div>
              )}
            </li>
            );
          })}
        </ul>
        {!inSettingsSlot && addButton}
      </section>

      {/* Spec 0026, Abschnitt 3, Punkt 1: eigener Abschnitt für die
       * optionale KI-Zweitmeinung zur Daten-Risiko-Achse — standardmäßig
       * deaktiviert (Opt-in), separat wählbarer Provider, Hinweis auf ein
       * empfohlenes lokales Modell. Spec 0056, Teil 3: eigene Karte, optisch
       * von der Provider-Liste getrennt. */}
      <section className={`mb-6 ${CARD_CLASS}`}>
        <h3 className="font-heading mb-2 text-sm font-semibold tracking-wide text-fg-soft">
          {t("aiProvider.riskClassifierTitle")}
        </h3>
        <SwitchRow
          checked={riskClassifierEnabled}
          onChange={(checked) => handleRiskClassifierChange(checked, riskClassifierProviderId)}
          busy={riskSettingsSaving}
        >
          {t("aiProvider.riskClassifierEnable")}
        </SwitchRow>
        <p className="mt-1 pl-11 text-xs text-fg-subtle">{t("aiProvider.riskClassifierHint")}</p>
        {riskClassifierEnabled && (
          <Field label={t("aiProvider.riskClassifierProvider")} className="mt-3 pl-11 md:flex-row! md:items-center md:gap-3">
            {(control) => (
            <select
              {...control}
              value={riskClassifierProviderId ?? ""}
              onChange={(e) => handleRiskClassifierChange(true, e.target.value || null)}
              aria-disabled={riskSettingsSaving || undefined}
              className={`w-full aria-disabled:opacity-50 md:w-auto ${FIELD_CONTROL_CLASS}`}
            >
              <option value="">{t("aiProvider.riskClassifierNoProvider")}</option>
              {/* Unavailable kinds are not offered; one that is the stored choice
               * stays visible but not selectable, the stored value is untouched. */}
              {providers
                .filter((p) => !isUnavailable(p) || p.id === riskClassifierProviderId)
                .map((provider) => (
                  <option key={provider.id} value={provider.id} disabled={isUnavailable(provider)}>
                    {provider.displayName}
                  </option>
                ))}
            </select>
            )}
          </Field>
        )}
        {riskClassifierEnabled && riskClassifierNotice}

        {/* Spec 0092, A1.4: independent of the second opinion above (rule-based
         * red works without it), separated by a 1 px rule inside the card. */}
        <div className="my-4 border-t border-border" />
        <h3 className="font-heading mb-2 text-sm font-semibold tracking-wide text-fg-soft">
          {t("aiProvider.redRiskAlwaysConfirmTitle")}
        </h3>
        <SwitchRow
          checked={redRiskAlwaysConfirm}
          busy={redRiskSettingSaving}
          onChange={handleRedRiskAlwaysConfirmChange}
        >
          {t("aiProvider.redRiskAlwaysConfirmEnable")}
        </SwitchRow>
        <p className="mt-1 pl-11 text-xs text-fg-subtle">{t("aiProvider.redRiskAlwaysConfirmHint")}</p>
      </section>

      {/* Spec 0069, Teil B3: eine Karte je nach Probe-Ergebnis. `ollamaDismissed` blendet
       * sie für den Rest dieses Mounts komplett aus (auch einen später
       * per "Erneut suchen" neu gesetzten Zustand) — "Nein danke" heißt
       * "nicht mehr fragen, bis die Einstellungen erneut geöffnet
       * werden". */}
      {showOllamaCard && ollamaProbe && (
        <section className={`mb-6 ${CARD_CLASS}`}>
          {ollamaProbe.status === "loading" && (
            <p className="text-sm text-fg-subtle">{t("aiProvider.ollamaProbeSearching")}</p>
          )}

          {ollamaProbe.status === "found" && (
            <div className="space-y-2">
              <p className="text-sm font-medium text-fg">
                {t("aiProvider.ollamaProbeFoundHeading")}
              </p>
              <Field label={t("aiProvider.model")}>
                {(control) => (
                <select
                  {...control}
                  value={ollamaSelectedModel}
                  onChange={(e) => setOllamaSelectedModel(e.target.value)}
                  className={`w-full ${FIELD_CONTROL_CLASS}`}
                >
                  {ollamaProbe.models.map((model) => (
                    <option key={model} value={model}>
                      {model}
                    </option>
                  ))}
                </select>
                )}
              </Field>
              <p className="text-xs text-fg-subtle">
                {providers.some((p) => p.isActive)
                  ? t("aiProvider.ollamaProbeFoundHintInactive")
                  : t("aiProvider.ollamaProbeFoundHintWillActivate")}
              </p>
              <div className="flex items-center gap-3">
                <Button size="sm"
                  onClick={handleAdoptOllama}
                  disabled={ollamaAdding}
                  
                >
                  {ollamaAdding ? t("aiProvider.adding") : t("aiProvider.ollamaProbeAdopt")}
                </Button>
                <Button variant="ghost" size="sm" onClick={() => setOllamaDismissed(true)}>
                  {t("aiProvider.ollamaProbeDismiss")}
                </Button>
              </div>
            </div>
          )}

          {ollamaProbe.status === "empty" && (
            <div className="space-y-2">
              <p className="text-sm font-medium text-fg">
                {t("aiProvider.ollamaProbeEmptyHeading")}
              </p>
              <p className="text-xs text-fg-subtle">{t("aiProvider.ollamaProbePullHint")}</p>
              <Button size="sm" onClick={runOllamaProbe} >
                {t("aiProvider.ollamaProbeRetry")}
              </Button>
            </div>
          )}

          {/* Spec 0069, Teil B3: die "nicht gefunden"-Anleitung nur, wenn
           * gar kein Provider konfiguriert ist oder im Formular der Typ
           * Ollama gewählt ist — wer bereits z. B. Anthropic nutzt,
           * bekommt keinen Ollama-Hinweis aufgedrängt. */}
          {ollamaProbe.status === "unreachable" &&
            providers.length === 0 && (
              <div className="space-y-2">
                <p className="text-sm font-medium text-fg">
                  {t("aiProvider.ollamaProbeNotFoundHeading")}
                </p>
                <p className="text-xs text-fg-subtle">
                  {t("aiProvider.ollamaProbeNotFoundInstructions")}
                </p>
                <Button size="sm" onClick={runOllamaProbe} >
                  {t("aiProvider.ollamaProbeRetry")}
                </Button>
              </div>
            )}

          {/* `otherError` (und `unreachable`, wenn die Sichtbarkeits-
           * Bedingung oben nicht zutrifft): bewusst keine Karte (Spec
           * 0069 §3.B3, "still"). */}
        </section>
      )}

      {editingProvider && (
        <AddAiProviderDialog
          key={editingProvider.id}
          provider={editingProvider}
          willActivate={false}
          onClose={() => setEditingProvider(null)}
          onAdded={() => undefined}
          onUpdated={() => {
            setEditingProvider(null);
            setError(null);
            reload();
            onProvidersChanged();
          }}
        />
      )}

      {addDialogOpen && (
        <AddAiProviderDialog
          willActivate={providersLoaded && !providers.some((p) => p.isActive)}
          onClose={() => setAddDialogOpen(false)}
          onAdded={handleAdded}
        />
      )}
    </div>
  );
}
