import { type FormEvent, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { providerTypeLabel } from "../lib/providerTypeLabel";
import { apiKeyFormatWarning } from "../lib/apiKeyFormat";
import {
  addAiProvider,
  commandErrorCode,
  discoverModels,
  setActiveAiProvider,
  testAiProviderCredentials,
  updateAiProvider,
} from "../api/api";
import { Button, Field, FIELD_CONTROL_CLASS, Icon } from "./ui";
import { DialogFrame } from "./ui/DialogFrame";
import { commandErrorText, translateErrorCode } from "../api/errorCodes";
import { effectiveApiKey, OLLAMA_BASE_URL } from "../lib/ollama";
import {
  type AiProviderConfigDto,
  type AiProviderConfigInput,
  type ProviderType,
  type TestAiProviderCredentialsResult,
  needsBaseUrl,
  supportsAttestation,
  supportsExtraHeaders,
  supportsModelDiscovery,
  supportsWebResearch,
} from "../api/types";
import { TECHNICAL_INPUT_PROPS } from "../lib/technicalInputProps";
import {
  type DiscoveryInputs,
  discoveryInputsOf,
  sameDiscoveryInputs,
  shouldAutoDiscover,
} from "../lib/modelDiscoveryTrigger";
import { CARD_CLASS } from "./aiProviderFormStyles";
import { listAiProviderKinds, subscribeRegistry } from "../extensions/registry";
import type { AiProviderKindContribution } from "../extensions/registry";
import { publishFeatureLocked } from "../extensions/featureLockedBus";
import { useEntitlements } from "../extensions/useEntitlements";

const PROVIDER_TYPES: ProviderType[] = [
  "openai",
  "anthropic",
  "generic_openai_compatible",
  "ollama",
];

/** Option value of a kind contributed by the embedding application; the
 * built-in kinds use their `ProviderType` as value. */
const EXTENSION_OPTION_PREFIX = "extension:";

function emptyForm(): AiProviderConfigInput {
  return {
    providerType: "openai",
    displayName: "",
    baseUrl: null,
    model: "",
    supportsNativeToolCalling: true,
    apiKey: "",
    extraHeaders: [],
    attestationUrl: null,
    maxTokensOverride: null,
    // Spec 0105: Default an.
    webResearchEnabled: true,
    extensionKind: null,
    extensionSettings: null,
  };
}

const MODEL_DATALIST_ID = "ai-provider-model-options";

/** Result of a successful save, handed to the parent so it can reload the
 * list and show an activation error on the page (Spec 0069, B6). */
export interface AddAiProviderResult {
  newId: string;
  /** The form carried an attestation URL: the parent fetches it. */
  fetchAttestation: boolean;
  /** Saving worked but making the provider active failed. */
  activationError: unknown;
}

function formFromProvider(provider: AiProviderConfigDto): AiProviderConfigInput {
  return {
    providerType: provider.providerType,
    displayName: provider.displayName,
    baseUrl: provider.baseUrl,
    model: provider.model,
    supportsNativeToolCalling: provider.supportsNativeToolCalling,
    // The stored key never reaches the frontend; empty = unchanged.
    apiKey: "",
    extraHeaders: provider.extraHeaders.map(([k, v]) => [k, v] as [string, string]),
    attestationUrl: provider.attestationUrl,
    maxTokensOverride: provider.maxTokensOverride,
    webResearchEnabled: provider.webResearchEnabled,
    extensionKind: provider.extensionKind,
    extensionSettings: provider.extensionSettings,
  };
}

interface AddAiProviderDialogProps {
  /** Issue #690: edit mode - the saved provider to edit. The type is shown
   * but fixed; an empty API key field keeps the stored credential. */
  provider?: AiProviderConfigDto;
  /** Edit mode: called after `update_ai_provider` succeeded. */
  onUpdated?: () => void;
  /** The provider list is loaded and none is active: the new provider is
   * activated (Spec 0069, B6). */
  willActivate: boolean;
  onClose: () => void;
  onAdded: (result: AddAiProviderResult) => void;
}

/** Issue #603 (Spec 0025): the add-provider form (or, with `provider`, the
 * edit form, Issue #690) in a dialog stacked over the Settings modal. All form-local state lives here, so closing the dialog
 * (Cancel, Escape) discards the entries - including the API key - and
 * reopening starts from scratch: empty when adding, from the stored provider
 * when editing. */
export function AddAiProviderDialog({
  provider,
  onUpdated,
  willActivate,
  onClose,
  onAdded,
}: AddAiProviderDialogProps) {
  const { t } = useTranslation();
  const typeSelectRef = useRef<HTMLSelectElement>(null);
  const [error, setError] = useState<string | null>(null);
  const editing = provider !== undefined;
  const [form, setForm] = useState<AiProviderConfigInput>(() =>
    provider ? formFromProvider(provider) : emptyForm(),
  );
  // Issue #602: the name mirrors the model until the user edits the name.
  // The dialog remounts per open, so this resets with it.
  const [nameEditedByUser, setNameEditedByUser] = useState(editing);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [models, setModels] = useState<string[]>([]);
  const [modelsLoading, setModelsLoading] = useState(false);
  const [modelsFailed, setModelsFailed] = useState(false);
  // Spec 0069, Teil A5: bekannter Backend-Code des letzten Discovery-
  // Fehlschlags, für den übersetzten Grund unter dem generischen Hinweis —
  // `null` sowohl "kein Fehlschlag" als auch "Fehlschlag ohne bekannten
  // Code" (dann bleibt nur der generische Hinweis stehen).
  const [modelsFailedCode, setModelsFailedCode] = useState<string | null>(null);
  // Issue #326 (Spec 0025, Abschnitt 2): eine leere Liste ist kein gültiges
  // Ergebnis (Spec 0072 B-T4) — eigener neutraler Hinweis statt stillem
  // "Erfolg". `AI_AUTH_FAILED` bekommt einen eigenen, roten Zustand am
  // Key-Feld statt des generischen Discovery-Hinweises.
  const [modelsEmpty, setModelsEmpty] = useState(false);
  const [modelsAuthFailed, setModelsAuthFailed] = useState(false);
  // Issue #326: Eingaben (Typ, Base-URL, Key) der letzten automatischen
  // oder manuellen Discovery in diesem Formular — ein erneutes Verlassen
  // des Felds mit denselben Eingaben löst keine zweite Anfrage aus. Nur im
  // Speicher dieser Komponente, wie `form` selbst; nie geloggt.
  const lastDiscoveryInputsRef = useRef<DiscoveryInputs | null>(null);
  // Höchstens eine Discovery je Formular gleichzeitig; `formRef` liefert
  // beim Eintreffen der Antwort den aktuellen Stand, um das Ergebnis einer
  // inzwischen veralteten Anfrage zu verwerfen.
  const discoveryInFlightRef = useRef(false);
  const formRef = useRef(form);
  useEffect(() => {
    formRef.current = form;
  }, [form]);
  const [credentialTestRunning, setCredentialTestRunning] = useState(false);
  const [credentialTestResult, setCredentialTestResult] =
    useState<TestAiProviderCredentialsResult | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const registeredKinds = useSyncExternalStore(subscribeRegistry, listAiProviderKinds);
  // Only gated kinds need the entitlements; without any, nothing is loaded.
  const { entitlements } = useEntitlements(registeredKinds.some((k) => k.gate !== undefined));
  // Whether the contributed kind's form reported valid settings (see
  // `AiProviderKindFormProps.onChange`); defaults count as valid.
  const [extensionSettingsValid, setExtensionSettingsValid] = useState(true);
  const isExtension = form.providerType === "extension";
  const extensionKind: AiProviderKindContribution | undefined = isExtension
    ? registeredKinds.find((k) => k.id === form.extensionKind)
    : undefined;
  // A contributed kind needs a registration and valid settings before Save or
  // the credential test is enabled.
  const extensionReady = !isExtension || (extensionKind !== undefined && extensionSettingsValid);
  // The key field exists for every built-in kind and for contributed kinds
  // that declare a credential.
  const showApiKey = !isExtension || extensionKind?.needsCredential === true;
  // The contributed kinds the gate leaves visible.
  const offeredKinds = registeredKinds.filter((k) => {
    if (!k.gate) return true;
    return entitlements !== null && k.gate(entitlements) !== "hidden";
  });

  // Editing a contributed config offers only its own kind (regardless of the
  // gate); editing a built-in config offers the built-in kinds only. Adding
  // offers the built-in kinds followed by the visible contributed ones.
  const typeOptions = editing
    ? isExtension
      ? registeredKinds
          .filter((k) => k.id === form.extensionKind)
          .map((kind) => ({ value: `${EXTENSION_OPTION_PREFIX}${kind.id}`, label: kind.label }))
      : PROVIDER_TYPES.map((type) => ({ value: type as string, label: providerTypeLabel(t, type, null) }))
    : [
        ...PROVIDER_TYPES.map((type) => ({ value: type as string, label: providerTypeLabel(t, type, null) })),
        ...offeredKinds.map((kind) => ({ value: `${EXTENSION_OPTION_PREFIX}${kind.id}`, label: kind.label })),
      ];

  const handleTypeChange = (value: string) => {
    setCredentialTestResult(null);
    setModelsAuthFailed(false);
    // A model that is still the previous contributed kind's default is not the
    // user's input: drop it so it does not leak into the next kind.
    const clearedModel = () =>
      extensionKind?.defaultModel !== undefined && form.model === extensionKind.defaultModel
        ? ""
        : form.model;
    if (value.startsWith(EXTENSION_OPTION_PREFIX)) {
      const kind = registeredKinds.find((k) => k.id === value.slice(EXTENSION_OPTION_PREFIX.length));
      if (!kind) return;
      const verdict = kind.gate && entitlements ? kind.gate(entitlements) : "open";
      if (typeof verdict === "object") {
        // Locked: explain instead of showing the form; the selection stays.
        publishFeatureLocked(verdict.locked);
        return;
      }
      setExtensionSettingsValid(true);
      const model = kind.defaultModel ?? clearedModel();
      setForm({
        ...form,
        model,
        displayName: nameEditedByUser ? form.displayName : model,
        providerType: "extension",
        extensionKind: kind.id,
        extensionSettings: kind.defaultSettings,
        baseUrl: null,
        apiKey: "",
        extraHeaders: [],
        attestationUrl: null,
      });
      return;
    }
    const nextType = value as ProviderType;
    const model = clearedModel();
    setForm({
      ...form,
      model,
      displayName: nameEditedByUser ? form.displayName : model,
      providerType: nextType,
      extensionKind: null,
      extensionSettings: null,
      // Spec 0069, Teil B5: Base-URL bei Wechsel zu Ollama
      // vorbelegen, wenn sie noch leer ist — sichtbar,
      // änderbar, nie ein bereits eingegebener Wert
      // überschrieben.
      baseUrl:
        nextType === "ollama" && !form.baseUrl?.trim() ? OLLAMA_BASE_URL : form.baseUrl,
    });
  };

  const handleSubmit = async (event: FormEvent) => {
    event.preventDefault();
    setSubmitting(true);
    setError(null);
    try {
      if (provider) {
        // Issue #690: empty key = keep the stored credential.
        await updateAiProvider(provider.id, form);
        onUpdated?.();
        return;
      }
      // Spec 0069, Teil B5: Ollama mit leerem Key -> Platzhalter statt des
      // (dann leeren) `form.apiKey` - jeder andere Providertyp unverändert.
      const newId = await addAiProvider({ ...form, apiKey: effectiveApiKey(form) });
      // Spec 0069, Teil B6: Schlägt das Aktiv-Setzen fehl, ist der Provider
      // trotzdem gespeichert - der Dialog schließt, der Elternscreen zeigt
      // den Fehler (kein Löschen, kein doppeltes Anlegen).
      let activationError: unknown = null;
      if (willActivate) {
        try {
          await setActiveAiProvider(newId);
        } catch (err) {
          activationError = err;
        }
      }
      onAdded({ newId, fetchAttestation: Boolean(form.attestationUrl), activationError });
    } catch (err) {
      // The dialog stays open with all entered values.
      setError(commandErrorText(t, err));
      setSubmitting(false);
    }
  };

  // Edit mode: an empty field stays empty so the backend uses the stored key.
  const keyForRequest = (f: AiProviderConfigInput) => (editing ? f.apiKey : effectiveApiKey(f));

  /** Spec 0025, Abschnitt 2: läuft mit den aktuellen Formulardaten, auch
   * bevor der Provider gespeichert ist — schlägt der Aufruf fehl (nicht
   * jeder Anbieter unterstützt den Endpunkt zuverlässig), bleibt das
   * Modellfeld einfach ein normales Freitextfeld (kein `setError`, kein
   * blockierender Zustand).
   *
   * Issue #326: gemeinsamer Pfad für "Modelle laden" und den automatischen
   * Auslöser beim Verlassen des Key-/Base-URL-Felds. Höchstens eine
   * Anfrage je Formular gleichzeitig; ändern sich Typ, Base-URL oder Key,
   * während sie läuft, wird ihr Ergebnis verworfen. Der Key geht nur
   * an `discover_models`, nirgends sonst hin. */
  const runModelDiscovery = async () => {
    if (discoveryInFlightRef.current) return;
    const requestForm = form;
    const requestInputs = discoveryInputsOf(requestForm);
    discoveryInFlightRef.current = true;
    lastDiscoveryInputsRef.current = requestInputs;
    setModelsLoading(true);
    setModelsFailed(false);
    setModelsFailedCode(null);
    setModelsEmpty(false);
    setModelsAuthFailed(false);
    const isCurrent = () =>
      sameDiscoveryInputs(requestInputs, discoveryInputsOf(formRef.current));
    try {
      const requestConfig = { ...requestForm, apiKey: keyForRequest(requestForm) };
      const discovered = provider
        ? await discoverModels(requestConfig, provider.id)
        : await discoverModels(requestConfig);
      if (!isCurrent()) return;
      setModels(discovered);
      setModelsEmpty(discovered.length === 0);
    } catch (err) {
      if (!isCurrent()) return;
      const code = commandErrorCode(err);
      setModels([]);
      if (code === "AI_AUTH_FAILED") {
        setModelsAuthFailed(true);
      } else {
        setModelsFailed(true);
        setModelsFailedCode(code);
      }
    } finally {
      discoveryInFlightRef.current = false;
      setModelsLoading(false);
    }
  };

  const handleDiscoverModels = () => {
    void runModelDiscovery();
  };

  /** Issue #326: das Verlassen des API-Key- oder Base-URL-Felds gilt als
   * Nutzeraktion, die die Modellsuche auslöst — bloßes Tippen nie. */
  const handleDiscoveryFieldBlur = () => {
    if (discoveryInFlightRef.current) return;
    if (!shouldAutoDiscover(form, lastDiscoveryInputsRef.current)) return;
    void runModelDiscovery();
  };

  /** Spec 0050, Teil 3: testet die gerade eingegebenen, noch nicht
   * gespeicherten Formulardaten mit einem echten Mini-Request — analog zu
   * `handleDiscoverModels` oben, aber mit einem klar dreiwertigen Ergebnis
   * statt "Erfolg oder Fallback aufs Freitextfeld". Ein `catch` hier ist
   * ein echter Bedienfehler (z. B. kein API-Key gesetzt), nicht einer der
   * drei regulären Testausgänge — die kommen als normaler Rückgabewert,
   * kein Wurf. */
  const handleTestCredentials = async () => {
    setCredentialTestRunning(true);
    setCredentialTestResult(null);
    try {
      const testConfig = { ...form, apiKey: keyForRequest(form) };
      const result = provider
        ? await testAiProviderCredentials(testConfig, provider.id)
        : await testAiProviderCredentials(testConfig);
      setCredentialTestResult(result);
    } catch (err) {
      setError(commandErrorText(t, err));
    } finally {
      setCredentialTestRunning(false);
    }
  };

  const updateExtraHeader = (index: number, key: string, value: string) => {
    const next = [...form.extraHeaders];
    next[index] = [key, value];
    setForm({ ...form, extraHeaders: next });
  };

  const addExtraHeader = () => setForm({ ...form, extraHeaders: [...form.extraHeaders, ["", ""]] });

  const removeExtraHeader = (index: number) =>
    setForm({ ...form, extraHeaders: form.extraHeaders.filter((_, i) => i !== index) });

  const apiKeyWarning = apiKeyFormatWarning(form.providerType, form.baseUrl, form.apiKey);

  return (
    <DialogFrame
      layer="app"
      size="lg"
      title={editing ? t("aiProvider.editProvider") : t("aiProvider.addProvider")}
      onClose={onClose}
      onSubmit={handleSubmit}
      initialFocusRef={typeSelectRef}
      actions={
        <>
          <Button onClick={onClose}>{t("common.cancel")}</Button>
          <Button
            type="submit"
            variant="primary"
            disabled={
              submitting ||
              (form.maxTokensOverride !== null && form.maxTokensOverride <= 0) ||
              !extensionReady
            }
          >
            {editing
              ? submitting
                ? t("common.saving")
                : t("common.save")
              : submitting
                ? t("aiProvider.adding")
                : t("aiProvider.add")}
          </Button>
        </>
      }
    >
      <div className="space-y-4 p-0.5">
        {error && (
          <p role="alert" className="rounded bg-danger-subtle px-3 py-2 text-sm text-danger-fg-soft">
            {error}
          </p>
        )}
        <section className={`${CARD_CLASS} space-y-3`}>
          <Field label={t("aiProvider.type")} help={extensionKind?.description}>
            {(control) => (
            <select
              {...control}
              ref={typeSelectRef}
              value={isExtension ? `${EXTENSION_OPTION_PREFIX}${form.extensionKind}` : form.providerType}
              disabled={editing}
              onChange={(e) => handleTypeChange(e.target.value)}
              className={`w-full ${FIELD_CONTROL_CLASS}`}
            >
              {typeOptions.map(({ value, label }) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
            )}
          </Field>

          <Field label={t("aiProvider.providerName")}>
            {(control) => (
            <input
              {...control}
              {...TECHNICAL_INPUT_PROPS}
              type="text"
              required
              value={form.displayName}
              onChange={(e) => {
                setNameEditedByUser(true);
                setForm({ ...form, displayName: e.target.value });
              }}
              className={`w-full ${FIELD_CONTROL_CLASS}`}
            />
            )}
          </Field>

          <Field
            label={t("aiProvider.model")}
            help={
              modelsEmpty || modelsFailed ? (
                <>
                  {modelsEmpty && <span className="block">{t("aiProvider.modelDiscoveryEmptyHint")}</span>}
                  {modelsFailed && (
                    <>
                      <span className="block">{t("aiProvider.modelDiscoveryFailedHint")}</span>
                      {/* Spec 0069, Teil A5: translated reason when the error
                       * carries a known code, below the unchanged hint. */}
                      {modelsFailedCode && translateErrorCode(t, modelsFailedCode, "") && (
                        <span className="mt-0.5 block">
                          {translateErrorCode(t, modelsFailedCode, "")}
                        </span>
                      )}
                    </>
                  )}
                </>
              ) : undefined
            }
          >
            {(control) => (
            <>
            <div className="flex gap-2">
              <input
                {...control}
                {...TECHNICAL_INPUT_PROPS}
                type="text"
                required
                list={supportsModelDiscovery(form.providerType) ? MODEL_DATALIST_ID : undefined}
                placeholder={t("aiProvider.modelPlaceholder")}
                value={form.model}
                onChange={(e) =>
                  setForm({
                    ...form,
                    model: e.target.value,
                    displayName: nameEditedByUser ? form.displayName : e.target.value,
                  })
                }
                className={`w-full ${FIELD_CONTROL_CLASS}`}
              />
              {supportsModelDiscovery(form.providerType) && (
                <Button size="sm"
                  onClick={handleDiscoverModels}
                  // Dieser Button ist `type="button"`, das `required`-Attribut des
                  // Base-URL-Felds greift also nicht, solange der Nutzer
                  // nicht submitted. Ohne diese Sperre könnte ein Klick vor
                  // dem Ausfüllen der Base-URL den API-Key an den
                  // Backend-Fallback (OpenAI) statt an den gewählten
                  // Endpunkt schicken (serverseitig zusätzlich in
                  // `discover_models` abgefangen).
                  disabled={
                    modelsLoading ||
                    (needsBaseUrl(form.providerType) && !form.baseUrl?.trim())
                  }
                  
                >
                  {modelsLoading ? t("aiProvider.discoveringModels") : t("aiProvider.discoverModels")}
                </Button>
              )}
            </div>
            {/* Spec 0025, Abschnitt 2: `<datalist>` macht das Feld
             * durchsuchbar (Browser-Autocomplete über die entdeckten
             * Modelle), bleibt aber immer ein normales Freitextfeld — genau
             * der geforderte Fallback, falls die Discovery fehlschlägt oder
             * gar nicht erst versucht wird. */}
            <datalist id={MODEL_DATALIST_ID}>
              {models.map((model) => (
                <option key={model} value={model} aria-label={model} />
              ))}
            </datalist>
            </>
            )}
          </Field>

          {needsBaseUrl(form.providerType) && (
            <Field label={t("aiProvider.baseUrl")}>
              {(control) => (
              <input
                {...control}
                {...TECHNICAL_INPUT_PROPS}
                type="text"
                required
                placeholder={t("aiProvider.baseUrlPlaceholder")}
                value={form.baseUrl ?? ""}
                onChange={(e) => {
                  setForm({ ...form, baseUrl: e.target.value });
                  setModelsAuthFailed(false);
                }}
                onBlur={handleDiscoveryFieldBlur}
                className={`w-full ${FIELD_CONTROL_CLASS}`}
              />
              )}
            </Field>
          )}

          {extensionKind && (
            <extensionKind.SettingsForm
              settings={form.extensionSettings}
              editing={editing}
              onChange={(settings, valid) => {
                setForm((prev) => ({ ...prev, extensionSettings: settings }));
                setExtensionSettingsValid(valid);
              }}
            />
          )}

          {showApiKey && (
          <Field
            label={
              <>
              {t("aiProvider.apiKey")}
              {/* Spec 0069, Teil B5: Ollama braucht keinen Key. */}
              {form.providerType === "ollama" && (
                <span className="ml-1 font-normal text-fg-subtle">
                  {t("aiProvider.apiKeyNotNeededForOllama")}
                </span>
              )}
              </>
            }
          >
            {(control) => (
            <input
              {...control}
              {...TECHNICAL_INPUT_PROPS}
              type="password"
              required={!editing && form.providerType !== "ollama"}
              placeholder={editing ? t("aiProvider.apiKeyUnchangedPlaceholder") : undefined}
              value={form.apiKey}
              onChange={(e) => {
                setForm({ ...form, apiKey: e.target.value });
                // Spec 0050, Teil 3: ein Testergebnis bezieht sich auf den
                // Stand zum Testzeitpunkt — ändert sich der Key danach,
                // wäre ein weiterhin angezeigtes "gültig" irreführend.
                setCredentialTestResult(null);
                // Issue #326: "Zugangsdaten abgelehnt" gilt nur für den
                // Key, mit dem die Modellsuche lief.
                setModelsAuthFailed(false);
              }}
              onBlur={handleDiscoveryFieldBlur}
              className={`w-full ${FIELD_CONTROL_CLASS}`}
            />
            )}
          </Field>
          )}
          {/* Issue #326: eigener Zustand für `AI_AUTH_FAILED` aus der
           * Modellsuche, im selben roten Stil wie das Ergebnis von
           * "Zugangsdaten testen" — nicht der generische Discovery-Hinweis. */}
          {modelsAuthFailed && (
            <p
              role="alert"
              className="rounded border border-danger-border bg-danger-subtle/40 px-2.5 py-1.5 text-xs text-danger-fg"
            >
              <Icon name="x" className="mr-1 inline align-text-bottom" />
              {t("aiProvider.modelDiscoveryAuthFailed")}
            </p>
          )}
          {/* Spec 0050, Teil 2 / Spec 0056, Teil 1: reiner
           * Offline-Hinweis, kein Blockieren — `apiKeyFormatWarning`
           * liefert `null`, solange das Feld leer ist, der Provider kein
           * vorhersagbares Format hat, oder das Präfix passt. Der
           * Submit-Handler prüft dieses Ergebnis nicht; Speichern bleibt in
           * jedem Fall möglich. Spec 0056, Teil 3: eigene, klar
           * umrandete Hinweisbox, damit er sich vom Rest des Formulars
           * abhebt. */}
          {apiKeyWarning && (
            <p className="rounded border border-warning-border bg-warning-subtle/40 px-2.5 py-1.5 text-xs text-warning-fg-soft">
              {t("aiProvider.apiKeyFormatHint", {
                providerLabel: providerTypeLabel(t, form.providerType, form.extensionKind),
                expectedPrefix: apiKeyWarning.expectedPrefix,
              })}
            </p>
          )}

          {/* Spec 0050, Teil 3 / Spec 0056, Teil 2: "Testen"-
           * Button — analog zum "Verbindung testen" bei Servern (Spec
           * 0008), nutzt die gerade eingegebenen, noch nicht gespeicherten
           * Formulardaten. Drei-Ergebnis-Unterscheidung
           * (gültig/Auth fehlgeschlagen/nicht erreichbar, Spec 0056) und
           * derselbe Base-URL-Guard wie bei "Modelle laden". */}
          <div>
            <Button size="sm"
              onClick={handleTestCredentials}
              // Spec 0050: dieselbe Sperre wie beim "Modelle laden"-Button oben — ohne
              // sie würde der eingegebene API-Key bei generic_openai_
              // compatible/ollama ohne ausgefüllte Base-URL an den
              // Backend-Fallback (OpenAI) statt an den gewählten Endpunkt
              // gehen (serverseitig zusätzlich in
              // `test_ai_provider_credentials` abgefangen).
              disabled={
                credentialTestRunning ||
                // Spec 0069, Teil B5: bei Ollama ist ein leerer Key kein
                // Grund zu sperren — "Zugangsdaten testen" ist ohne Key
                // freigegeben.
                (!editing && showApiKey && form.providerType !== "ollama" && !form.apiKey.trim()) ||
                (needsBaseUrl(form.providerType) && !form.baseUrl?.trim()) ||
                // Contributed kind: same gate as Save (Spec 0007 §8.3).
                !extensionReady
              }
            >
              {credentialTestRunning ? t("aiProvider.testingCredentials") : t("aiProvider.testCredentials")}
            </Button>
            {credentialTestResult && (
              <p
                className={`mt-1.5 rounded border px-2.5 py-1.5 text-xs ${
                  credentialTestResult.kind === "valid"
                    ? "border-success-border bg-success-subtle/40 text-success-fg"
                    : "border-danger-border bg-danger-subtle/40 text-danger-fg"
                }`}
              >
                <Icon
                  name={credentialTestResult.kind === "valid" ? "check" : "x"}
                  className="mr-1 inline align-text-bottom"
                />
                {credentialTestResult.kind === "valid" && t("aiProvider.testResultValid")}
                {credentialTestResult.kind === "authenticationFailed" &&
                  t("aiProvider.testResultAuthFailed")}
                {credentialTestResult.kind === "unreachable" &&
                  // Spec 0069, Teil A5: bekannter Code → übersetzte
                  // Meldung statt des rohen Backend-Texts. Sonderfall
                  // AI_RATE_LIMITED: eigener Text (die Chat-Meldung sagt
                  // "Nachricht erneut senden" — passt im Testen-Kontext
                  // nicht). Ohne bekannten Code: generischer Text mit der Backend-Meldung.
                  (credentialTestResult.code === "AI_RATE_LIMITED"
                    ? t("aiProvider.testResultRateLimited")
                    : translateErrorCode(
                        t,
                        credentialTestResult.code,
                        t("aiProvider.testResultUnreachable", {
                          message: credentialTestResult.message,
                        }),
                      ))}
              </p>
            )}
          </div>

          <label className="flex items-center gap-2 text-sm text-fg-muted">
            <input
              type="checkbox"
              checked={form.supportsNativeToolCalling}
              onChange={(e) =>
                setForm({ ...form, supportsNativeToolCalling: e.target.checked })
              }
            />
            {t("aiProvider.nativeToolCalling")}
          </label>

          {supportsWebResearch(form.providerType, form.baseUrl) && (
            <div>
              <label className="flex items-center gap-2 text-sm text-fg-muted">
                <input
                  type="checkbox"
                  checked={form.webResearchEnabled}
                  onChange={(e) => setForm({ ...form, webResearchEnabled: e.target.checked })}
                />
                {t("aiProvider.webResearch")}
              </label>
              <p className="mt-1 text-xs text-fg-subtle">{t("aiProvider.webResearchHint")}</p>
            </div>
          )}

          {/* Spec 0025, Abschnitt 3/4: Zusatz-Header und Attestierungs-URL
           * hinter einem "Erweitert"-Bereich, damit das Formular für den
           * Normalfall übersichtlich bleibt. Spec 0056, Teil 3: der
           * aufgeklappte Bereich hat einen eigenen, leicht
           * abgesetzten Innenrahmen (dunkler als die umgebende Karte) —
           * macht sichtbar, dass das eine verschachtelte, optionale
           * Untergruppe ist, nicht gleichrangig mit den Kernfeldern
           * darüber. */}
          <div className="border-t border-border/60 pt-3">
            <Button
              variant="ghost"
              size="sm"
              aria-expanded={showAdvanced}
              onClick={() => setShowAdvanced((prev) => !prev)}
              className="font-heading tracking-wide uppercase"
            >
              <Icon name={showAdvanced ? "chev-d" : "chev-r"} className="mr-1 inline align-text-bottom" />
              {t("aiProvider.advanced")}
            </Button>

            {showAdvanced && (
              <div className="mt-3 space-y-3 rounded-md border border-surface-raised bg-surface-sunken/30 p-3">
                {supportsExtraHeaders(form.providerType) && (
                <div>
                  <p className="text-sm text-fg-muted">{t("aiProvider.extraHeadersLabel")}</p>
                  <p className="mt-0.5 text-xs text-fg-subtle">{t("aiProvider.extraHeadersHint")}</p>
                  <div className="mt-2 space-y-2">
                    {form.extraHeaders.map(([key, value], index) => (
                      <div key={index} className="flex gap-2">
                        <input
                          {...TECHNICAL_INPUT_PROPS}
                          type="text"
                          aria-label={t("aiProvider.extraHeaderKeyPlaceholder")}
                          placeholder={t("aiProvider.extraHeaderKeyPlaceholder")}
                          value={key}
                          onChange={(e) => updateExtraHeader(index, e.target.value, value)}
                          className={`w-1/2 text-sm ${FIELD_CONTROL_CLASS}`}
                        />
                        <input
                          {...TECHNICAL_INPUT_PROPS}
                          type="text"
                          aria-label={t("aiProvider.extraHeaderValuePlaceholder")}
                          placeholder={t("aiProvider.extraHeaderValuePlaceholder")}
                          value={value}
                          onChange={(e) => updateExtraHeader(index, key, e.target.value)}
                          className={`w-1/2 text-sm ${FIELD_CONTROL_CLASS}`}
                        />
                        <Button
                          size="sm"
                          onClick={() => removeExtraHeader(index)}
                          aria-label={t("aiProvider.extraHeaderRemoveAria")}
                          className="shrink-0"
                        >
                          <Icon name="x" />
                        </Button>
                      </div>
                    ))}
                  </div>
                  <Button size="sm" onClick={addExtraHeader} className="mt-2">
                    {t("aiProvider.extraHeaderAdd")}
                  </Button>
                </div>
                )}

                {supportsAttestation(form.providerType) && (
                <Field label={t("aiProvider.attestationUrlLabel")}>
                  {(control) => (
                  <input
                    {...control}
                    {...TECHNICAL_INPUT_PROPS}
                    type="text"
                    placeholder={t("aiProvider.attestationUrlPlaceholder")}
                    value={form.attestationUrl ?? ""}
                    onChange={(e) =>
                      setForm({ ...form, attestationUrl: e.target.value || null })
                    }
                    className={`w-full ${FIELD_CONTROL_CLASS}`}
                  />
                  )}
                </Field>
                )}

                {/* Spec 0065, Teil 4: optionaler max_tokens-Override, Default
                 * "Automatisch" (leer). Serverseitig nochmals validiert
                 * (`AiProviderConfigInput::validate_max_tokens_override`) —
                 * diese Prüfung ist nur die schnelle, clientseitige
                 * Rückmeldung. */}
                <Field
                  label={t("aiProvider.maxTokensOverrideLabel")}
                  help={t("aiProvider.maxTokensOverrideHint")}
                  error={
                    form.maxTokensOverride !== null && form.maxTokensOverride <= 0
                      ? t("aiProvider.maxTokensOverrideMustBePositive")
                      : undefined
                  }
                >
                  {(control) => (
                  <input
                    {...control}
                    type="number"
                    min={1}
                    placeholder={t("aiProvider.maxTokensOverridePlaceholder")}
                    value={form.maxTokensOverride ?? ""}
                    onChange={(e) => {
                      const raw = e.target.value;
                      setForm({
                        ...form,
                        maxTokensOverride: raw === "" ? null : Number(raw),
                      });
                    }}
                    className={`w-full ${FIELD_CONTROL_CLASS}`}
                  />
                  )}
                </Field>
              </div>
            )}
          </div>
        </section>

        {/* Spec 0069, Teil B6: Hinweis vor dem Speichern, nur solange kein
            Provider aktiv ist. */}
        {!editing && willActivate && (
          <p className="text-xs text-fg-subtle">{t("aiProvider.addHintWillActivate")}</p>
        )}
      </div>
    </DialogFrame>
  );
}
