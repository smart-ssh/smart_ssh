// Spec 0050, Teil 2 ("Testbarkeit"): "Format-Hinweis: falscher Präfix →
// Warnung, Speichern trotzdem möglich; generischer Provider → keine
// Warnung."
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  addAiProvider,
  deleteAiProvider,
  discoverModels,
  listAiProviders,
  setActiveAiProvider,
  testAiProviderCredentials,
  updateAiProvider,
} from "../api/api";
import type { AiProviderConfigDto } from "../api/types";
import { registerAiProviderKind, resetRegistryForTests } from "../extensions/registry";
import { testI18n } from "../testI18n";
import { AiProviderSettings } from "./AiProviderSettings";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([])),
    addAiProvider: vi.fn(() => Promise.resolve("new-id")),
    deleteAiProvider: vi.fn(),
    // Spec 0069, Teil B1: jeder dieser Tests mountet die Komponente ohne
    // vorhandenen Ollama-Provider — das löst die automatische Probe aus
    // (`runOllamaProbe`, ruft `discoverModels` auf). Ein bewusst
    // fehlschlagender Default (statt eines unkonfigurierten `vi.fn()`, der
    // `undefined` zurückgäbe und `models.length` crashen ließe) hält diese
    // Hintergrund-Probe in Tests, die sie nicht selbst konfigurieren, aus
    // dem Weg — Ergebnis "otherError", also keine Karte (s. Spec 0069 §3.B3
    // "jeder andere Fehler → keine Karte").
    discoverModels: vi.fn(() =>
      Promise.reject(new Error("not configured in this test")),
    ),
    fetchAttestationInfo: vi.fn(),
    setActiveAiProvider: vi.fn(),
    testAiProviderCredentials: vi.fn(),
    updateAiProvider: vi.fn(() => Promise.resolve()),
  }),
);

vi.mock("../settings/riskSettings", () => ({
  loadRiskClassifierSettings: vi.fn(() =>
    Promise.resolve({ enabled: false, providerId: null }),
  ),
  saveRiskClassifierSettings: vi.fn(),
  loadRedRiskAlwaysConfirm: vi.fn(() => Promise.resolve(true)),
  saveRedRiskAlwaysConfirm: vi.fn(),
}));

// Spec 0069, Teil B, Tests 21/24/25: ohne diesen Reset würden sich
// Aufrufe (`addAiProvider`/`discoverModels`/`setActiveAiProvider`) über
// Testfälle hinweg auf demselben Mock ansammeln — die neuen Tests unten
// prüfen exakte Aufrufzahlen bzw. "nie aufgerufen", was nur mit einem
// sauberen Mock-Zustand pro Test aussagekräftig ist. Löscht nur die
// Aufruf-Historie (`mock.calls`), nicht die in `vi.mock(...)` oben
// hinterlegten Standard-Implementierungen.
beforeEach(() => {
  vi.clearAllMocks();
});

function renderForm() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <AiProviderSettings onProvidersChanged={vi.fn()} />
    </I18nextProvider>,
  );
}

/** Issue #603: the add form lives in a dialog opened from "Provider hinzufügen". */
function renderFormWithDialog() {
  const result = renderForm();
  fireEvent.click(screen.getByRole("button", { name: "Provider hinzufügen" }));
  return result;
}

/** The probe's outcome renders nothing for the cases asserted by absence, so the DOM gives no
 * "done" signal: wait for the call, then for its (rejected) promise after the component's own
 * `catch` handler has run. */
async function settleOllamaProbe() {
  await waitFor(() => expect(discoverModels).toHaveBeenCalledTimes(1));
  await act(async () => {
    await vi.mocked(discoverModels).mock.results[0].value.catch(() => undefined);
  });
}

describe("AiProviderSettings API-key format hint (Spec 0050, Teil 2)", () => {
  it("shows a non-blocking hint for an Anthropic key with the wrong prefix, and the submit button stays enabled", () => {
    renderFormWithDialog();

    // Default provider type is "openai" (emptyForm()); switch to Anthropic.
    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "anthropic" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "totally-wrong-format" },
    });

    expect(
      screen.getByText(/Sieht nicht wie ein Anthropic-Key aus/),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Hinzufügen" }),
    ).not.toBeDisabled();
  });

  it("shows no hint once the key matches the expected prefix", () => {
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "anthropic" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-ant-abc123" },
    });

    expect(screen.queryByText(/Sieht nicht wie ein/)).not.toBeInTheDocument();
  });

  it("shows no hint for a generic OpenAI-compatible provider regardless of key content", () => {
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "generic_openai_compatible" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "whatever-format-this-self-hosted-endpoint-uses" },
    });

    expect(screen.queryByText(/Sieht nicht wie ein/)).not.toBeInTheDocument();
  });

  it("shows no hint while the key field is still empty", () => {
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "anthropic" },
    });

    expect(screen.queryByText(/Sieht nicht wie ein/)).not.toBeInTheDocument();
  });
});

// Spec 0072, B2/B3: der "Modelle laden"-Button (`supportsModelDiscovery`)
// war für `anthropic` bislang ausgeblendet (Spec 0025, Abschnitt 2 nahm an,
// Anthropic habe kein äquivalentes `/models`-Endpoint-Verhalten — traf nicht
// zu, s. Spec 0072 §1). *Gegenbeweis:* vor der Erweiterung von
// `supportsModelDiscovery` fehlte der Button hier, dieser Test schlug fehl.
describe('AiProviderSettings "Modelle laden"-Button (Spec 0072, B2/B3)', () => {
  it("erscheint auch für den Provider-Typ anthropic", () => {
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "anthropic" },
    });

    expect(
      screen.getByRole("button", { name: "Modelle laden" }),
    ).toBeInTheDocument();
  });
});

// Spec 0050, Teil 3 ("Testbarkeit"): "Testen-Button: gültiger Key →
// 'gültig', falscher → 'Auth fehlgeschlagen', unerreichbar → 'nicht
// erreichbar'" — the Rust-side three-way classification itself is already
// covered against a mock AiProvider (crates/app-shell/src/commands.rs's
// credential_test_tests); these tests cover the other half: that the
// button actually calls testAiProviderCredentials with the current,
// unsaved form data and renders each of the three outcomes distinctly.
describe("AiProviderSettings credentials test button (Spec 0050, Teil 3)", () => {
  it("is disabled until an API key is entered", () => {
    renderFormWithDialog();

    expect(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    ).toBeDisabled();

    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    expect(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    ).not.toBeDisabled();
  });

  /** Spec-Reviewer-Fund (Spec 0050, Review dieses Schritts): ohne diese
   * Sperre könnte ein Klick vor dem Ausfüllen der Base-URL den API-Key an
   * den Backend-Fallback (OpenAI) statt an den gewählten,
   * selbstgehosteten Endpunkt schicken — dieselbe Gefahr, gegen die der
   * "Modelle laden"-Button bereits abgesichert ist. */
  it("stays disabled for a generic OpenAI-compatible provider until the base URL is filled in, even with a key entered", () => {
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "generic_openai_compatible" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    expect(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    ).toBeDisabled();

    fireEvent.change(screen.getByLabelText("Base-URL"), {
      target: { value: "https://my-gateway.example/v1" },
    });

    expect(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    ).not.toBeDisabled();
  });

  it("shows a valid result", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({ kind: "valid" });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    const valid = await screen.findByText("Zugangsdaten gültig");
    expect(valid).toBeInTheDocument();
    expect(valid.querySelector("svg")?.getAttribute("data-icon")).toBe("check");
    expect(testAiProviderCredentials).toHaveBeenCalledWith(
      expect.objectContaining({ apiKey: "sk-abc" }),
    );
  });

  it("shows an authentication-failed result", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({
      kind: "authenticationFailed",
    });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-wrong" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    const failed = await screen.findByText("Authentifizierung fehlgeschlagen – API-Key prüfen");
    expect(failed).toBeInTheDocument();
    expect(failed.querySelector("svg")?.getAttribute("data-icon")).toBe("x");
  });

  it("shows an unreachable result including the message", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({
      kind: "unreachable",
      message: "connection refused",
    });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    expect(await screen.findByText("Provider nicht erreichbar: connection refused")).toBeInTheDocument();
  });

  // Spec 0069, Teil A5, Test 19: `unreachable` mit `AI_RATE_LIMITED` zeigt
  // den eigenen "testResultRateLimited"-Text (nicht den generischen
  // "Provider nicht erreichbar: ..."-Fallback — die Zugangsdaten sind ja
  // vermutlich gültig, nur gerade gedrosselt).
  it("shows the rate-limited-specific text for AI_RATE_LIMITED, not the generic unreachable text", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({
      kind: "unreachable",
      message: "HTTP 429: too many requests",
      code: "AI_RATE_LIMITED",
    });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    expect(await screen.findByText("Zugangsdaten vermutlich gültig, der Anbieter drosselt aber gerade. In einer Minute erneut testen.")).toBeInTheDocument();
    expect(
      screen.queryByText(/Provider nicht erreichbar/),
    ).not.toBeInTheDocument();
  });

  // Spec 0069, Teil A5, Test 19: mit `AI_MODEL_NOT_FOUND` zeigt die Box
  // den übersetzten Text statt des rohen `message`-Strings.
  it("shows the translated text for AI_MODEL_NOT_FOUND instead of the raw message", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({
      kind: "unreachable",
      message: "HTTP 404: model_not_found",
      code: "AI_MODEL_NOT_FOUND",
    });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    expect(await screen.findByText(/kennt dieses Modell nicht/)).toBeInTheDocument();
    expect(
      screen.queryByText(/HTTP 404: model_not_found/),
    ).not.toBeInTheDocument();
  });

  it("shows the translated text for AI_MODEL_NO_TOOL_SUPPORT instead of the raw message", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({
      kind: "unreachable",
      message: "HTTP 400: m does not support tools",
      code: "AI_MODEL_NO_TOOL_SUPPORT",
    });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });

    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );

    expect(await screen.findByText(/unterstützt keine Tool-Aufrufe/)).toBeInTheDocument();
    expect(
      screen.queryByText(/does not support tools/),
    ).not.toBeInTheDocument();
  });

  it("clears a stale result once the key is edited again", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({ kind: "valid" });
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });
    fireEvent.click(
      screen.getByRole("button", { name: "Zugangsdaten testen" }),
    );
    expect(await screen.findByText("Zugangsdaten gültig")).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc-changed" },
    });

    expect(screen.queryByText("Zugangsdaten gültig")).not.toBeInTheDocument();
  });
});

// Spec 0056, Teil 3 ("Testbarkeit"): "Komponententests für die Präsenz der
// neuen Struktur-Elemente" — die drei neu eingeführten Karten-Abschnitte
// ("Konfigurierte Provider" / "Risiko-Indikatoren — KI-Zweitmeinung" /
// "Provider hinzufügen") müssen alle gerendert werden, inklusive der
// dafür neu eingeführten Überschrift "Konfigurierte Provider" (vorher gab
// es dafür gar keine eigene Überschrift).
describe("AiProviderSettings visual structure (Spec 0056, Teil 3)", () => {
  it("renders all three card sections with their headings", () => {
    renderFormWithDialog();

    expect(
      screen.getByRole("heading", { name: "Konfigurierte Provider" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", {
        name: "Risiko-Indikatoren — KI-Zweitmeinung",
      }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "Provider hinzufügen" }),
    ).toBeInTheDocument();
  });
});

// Spec 0065, Teil 4: optionaler max_tokens-Override im "Erweitert"-Bereich.
describe("AiProviderSettings max_tokens override (Spec 0065, Teil 4)", () => {
  function openAdvanced() {
    fireEvent.click(screen.getByRole("button", { name: /Erweitert/ }));
  }

  it("defaults to empty (Automatisch) and is not sent as 0", async () => {
    renderFormWithDialog();
    openAdvanced();

    const field = screen.getByLabelText("Max. Antwortlänge (Tokens)", {
      exact: false,
    });
    expect(field).toHaveValue(null);

    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Prov" },
    });
    fireEvent.change(screen.getByLabelText("Modell"), {
      target: { value: "gpt-4o" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));

    await waitFor(() => expect(addAiProvider).toHaveBeenCalled());
    expect(
      vi.mocked(addAiProvider).mock.calls.at(-1)?.[0].maxTokensOverride,
    ).toBeNull();
  });

  it("sends the entered value as a number", async () => {
    renderFormWithDialog();
    openAdvanced();

    fireEvent.change(
      screen.getByLabelText("Max. Antwortlänge (Tokens)", { exact: false }),
      {
        target: { value: "20000" },
      },
    );
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Prov" },
    });
    fireEvent.change(screen.getByLabelText("Modell"), {
      target: { value: "gpt-4o" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));

    await waitFor(() => expect(addAiProvider).toHaveBeenCalled());
    expect(
      vi.mocked(addAiProvider).mock.calls.at(-1)?.[0].maxTokensOverride,
    ).toBe(20000);
  });

  it("shows a validation hint and disables submit for 0", () => {
    renderFormWithDialog();
    openAdvanced();

    fireEvent.change(
      screen.getByLabelText("Max. Antwortlänge (Tokens)", { exact: false }),
      {
        target: { value: "0" },
      },
    );

    expect(
      screen.getByText("Max. Antwortlänge muss größer als 0 sein"),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Hinzufügen" })).toBeDisabled();
  });
});

// Spec 0069, Teil B: Ollama-Erkennung.
function ollamaProvider(
  overrides: Partial<AiProviderConfigDto> = {},
): AiProviderConfigDto {
  return {
    id: "existing-ollama",
    providerType: "ollama",
    displayName: "Ollama (lokal)",
    baseUrl: "http://127.0.0.1:11434/v1",
    model: "llama3",
    supportsNativeToolCalling: true,
    isActive: false,
    extraHeaders: [],
    attestationUrl: null,
    maxTokensOverride: null,
    webResearchEnabled: true,
    extensionKind: null,
    extensionSettings: null,
    available: true,
    ...overrides,
  };
}

function activeAnthropicProvider(): AiProviderConfigDto {
  return {
    id: "existing-anthropic",
    providerType: "anthropic",
    displayName: "Claude",
    baseUrl: null,
    model: "claude-sonnet",
    supportsNativeToolCalling: true,
    isActive: true,
    extraHeaders: [],
    attestationUrl: null,
    maxTokensOverride: null,
    webResearchEnabled: true,
    extensionKind: null,
    extensionSettings: null,
    available: true,
  };
}

describe("AiProviderSettings Ollama probe trigger (Spec 0069, Teil B1, Test 21)", () => {
  it("mounts without an Ollama provider -> exactly one discoverModels call against 127.0.0.1:11434/v1", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce([]);

    renderForm();

    await waitFor(() => expect(discoverModels).toHaveBeenCalledTimes(1));
    const [config] = vi.mocked(discoverModels).mock.calls[0];
    expect(config.providerType).toBe("ollama");
    expect(config.baseUrl).toBe("http://127.0.0.1:11434/v1");
  });

  it("mounts with an existing Ollama provider -> no discoverModels call", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([ollamaProvider()]);

    renderForm();

    // Auf das Laden der Liste warten (sichtbar an der Provider-Zeile),
    // damit der Test nicht zufällig vor dem Effekt endet.
    await screen.findByText("Ollama (lokal)");
    expect(discoverModels).not.toHaveBeenCalled();
  });

  it('"Erneut suchen" triggers another discoverModels call', async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce([]); // -> empty state, shows "Erneut suchen"

    renderForm();
    await waitFor(() => expect(discoverModels).toHaveBeenCalledTimes(1));
    await screen.findByText("Erneut suchen");

    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3"]);
    fireEvent.click(screen.getByRole("button", { name: "Erneut suchen" }));

    await waitFor(() => expect(discoverModels).toHaveBeenCalledTimes(2));
  });
});

describe("AiProviderSettings Ollama probe results (Spec 0069, Teil B3, Test 23)", () => {
  it("models found -> suggestion card with a model select", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3", "mistral"]);

    renderForm();

    await screen.findByText("Ollama läuft auf diesem Rechner.");
    expect(
      screen.getByRole("button", { name: "Ollama übernehmen" }),
    ).toBeInTheDocument();
  });

  it("empty model list -> pull instructions, no suggestion card", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce([]);

    renderForm();

    await screen.findByText(
      "Ollama läuft, aber es ist noch kein Modell geladen.",
    );
    expect(
      screen.queryByRole("button", { name: "Ollama übernehmen" }),
    ).not.toBeInTheDocument();
  });

  it("AI_LOCAL_PROVIDER_UNREACHABLE with no providers configured -> install instructions", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockRejectedValueOnce({
      code: "AI_LOCAL_PROVIDER_UNREACHABLE",
    });

    renderForm();

    await screen.findByText(
      "Kein lokales Ollama gefunden (Standard-Port 11434).",
    );
  });

  it("AI_LOCAL_PROVIDER_UNREACHABLE with an already-configured (non-Ollama) provider -> no card", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([
      activeAnthropicProvider(),
    ]);
    vi.mocked(discoverModels).mockRejectedValueOnce({
      code: "AI_LOCAL_PROVIDER_UNREACHABLE",
    });

    renderForm();

    await settleOllamaProbe();
    expect(
      screen.queryByText("Kein lokales Ollama gefunden (Standard-Port 11434)."),
    ).not.toBeInTheDocument();
  });

  it("any other error -> no card at all (stays silent)", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockRejectedValueOnce({
      code: "AI_NETWORK_ERROR",
    });

    renderForm();

    await settleOllamaProbe();
    expect(
      screen.queryByText("Kein lokales Ollama gefunden (Standard-Port 11434)."),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("Ollama läuft auf diesem Rechner."),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("Ollama läuft, aber es ist noch kein Modell geladen."),
    ).not.toBeInTheDocument();
  });
});

describe('AiProviderSettings "Ollama übernehmen" (Spec 0069, Teil B4, Test 24/25)', () => {
  it("without an active provider -> addAiProvider with the expected fields, then setActiveAiProvider", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3"]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-ollama-id");

    renderForm();
    await screen.findByText("Ollama läuft auf diesem Rechner.");

    fireEvent.click(screen.getByRole("button", { name: "Ollama übernehmen" }));

    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    expect(addAiProvider).toHaveBeenCalledWith(
      expect.objectContaining({
        providerType: "ollama",
        baseUrl: "http://127.0.0.1:11434/v1",
        model: "llama3",
        apiKey: "ollama-no-key",
      }),
    );
    await waitFor(() =>
      expect(setActiveAiProvider).toHaveBeenCalledWith("new-ollama-id"),
    );
  });

  it("with an already-active provider -> addAiProvider but no setActiveAiProvider", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([
      activeAnthropicProvider(),
    ]);
    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3"]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-ollama-id");

    renderForm();
    await screen.findByText("Ollama läuft auf diesem Rechner.");

    fireEvent.click(screen.getByRole("button", { name: "Ollama übernehmen" }));

    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    // Kein setActiveAiProvider -- gibt genug Zeit für einen fälschlichen
    // Aufruf, bevor negativ geprüft wird.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(setActiveAiProvider).not.toHaveBeenCalled();
  });

  it("addAiProvider failing -> no setActiveAiProvider call, error shown like any other add failure", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3"]);
    vi.mocked(addAiProvider).mockRejectedValueOnce(new Error("boom"));

    renderForm();
    await screen.findByText("Ollama läuft auf diesem Rechner.");

    fireEvent.click(screen.getByRole("button", { name: "Ollama übernehmen" }));

    // Spec 0071 merge: `commandErrorMessage` extrahiert jetzt `.message`
    // statt eines rohen `String(err)` — ein natives `Error`-Objekt liefert
    // hier "boom", nicht mehr "Error: boom" (s. Mock oben).
    expect(await screen.findByText("boom")).toBeInTheDocument();
    expect(setActiveAiProvider).not.toHaveBeenCalled();
  });

  // Test 25: ohne Klick wird nie addAiProvider aufgerufen, auch nicht nach
  // einer erfolgreichen Probe.
  it("never calls addAiProvider without a click, even after a successful probe", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(discoverModels).mockResolvedValueOnce(["llama3"]);

    renderForm();
    await screen.findByText("Ollama läuft auf diesem Rechner.");

    expect(addAiProvider).not.toHaveBeenCalled();
  });
});

// Spec 0071, A13: Der Provider-Dialog ist der Ort, an dem BL-0031 zuerst
// weh tut (§1.2: "der Fünf-Minuten-Pfad endet hier"). Ohne diesen Test
// prüfte nur `errorCodes.test.ts` die Übersetzungsfunktion — die auf
// diesem Pfad vorher gar nicht aufgerufen wurde (spec-reviewer-Fund).
describe("AiProviderSettings — Schlüsselbund nicht verfügbar (Spec 0071, A13)", () => {
  it("zeigt den übersetzten Text statt des rohen englischen Bibliothekstexts", async () => {
    vi.mocked(addAiProvider).mockRejectedValue({
      code: "KEYCHAIN_UNAVAILABLE",
      message: "Der Systemschlüsselbund ist nicht verfügbar.",
    });

    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Claude" },
    });
    fireEvent.change(screen.getByLabelText("Modell"), {
      target: { value: "sonnet" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-x" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));

    const error = await screen.findByText(
      /Systemschlüsselbund ist nicht verfügbar/,
    );
    // Der übersetzte Text nennt die blockierten Funktionen und den Ort mit
    // dem konkreten nächsten Schritt — der `message`-Fallback tut das nicht.
    expect(error).toHaveTextContent("Passphrase");
    expect(error).toHaveTextContent("Diagnose");
    expect(error).not.toHaveTextContent("No default store");
  });
});

// Spec 0092, A1.4: der Schalter „Bei rotem Risiko immer nachfragen" steht im
// Einstellungsbereich des Risiko-Klassifizierers und ist unabhängig davon
// bedienbar, ob die KI-Zweitmeinung (der Block direkt darüber) aktiv ist.
// *Gegenbeweis* (im Bericht dokumentiert): ohne den eigenen `useEffect`/
// State in `AiProviderSettings.tsx` bliebe die Checkbox entweder ungesetzt
// (kein `checked`-Wert) oder an `riskClassifierEnabled` gekoppelt — dieser
// Test schlägt dann fehl, weil er die Checkbox unabhängig von der
// Zweitmeinung anklickt.
describe("AiProviderSettings red-risk-always-confirm toggle (Spec 0092, A1.4)", () => {
  it("loads the fail-safe default (on) and is bedienbar without the second opinion enabled", async () => {
    renderForm();

    const toggle = await screen.findByLabelText(
      "Bei rotem Risiko immer nachfragen",
    );
    await waitFor(() => expect(toggle).toBeChecked());
    // Die KI-Zweitmeinung ist per Mock aus (`enabled: false`) — der Provider-
    // Auswahl-Bereich der Zweitmeinung ist deshalb nicht sichtbar, der neue
    // Schalter trotzdem.
    expect(
      screen.queryByLabelText("Provider für die Zweitmeinung"),
    ).not.toBeInTheDocument();
  });

  it("saves the new value via saveRedRiskAlwaysConfirm when toggled off", async () => {
    renderForm();
    const toggle = await screen.findByLabelText(
      "Bei rotem Risiko immer nachfragen",
    );
    await waitFor(() => expect(toggle).toBeChecked());

    fireEvent.click(toggle);

    await waitFor(() => expect(toggle).not.toBeChecked());
    const { saveRedRiskAlwaysConfirm } = await import("../settings/riskSettings");
    expect(saveRedRiskAlwaysConfirm).toHaveBeenCalledWith(false);
  });
});

// Spec 0069, Teil B6 (#95): Ein über das normale Formular angelegter
// Provider wird aktiv, wenn beim Speichern noch keiner aktiv ist.
describe("AiProviderSettings form submit activates the first provider (Spec 0069, Teil B6)", () => {
  function newOpenAiProvider(
    overrides: Partial<AiProviderConfigDto> = {},
  ): AiProviderConfigDto {
    return {
      id: "new-form-id",
      providerType: "openai",
      displayName: "Prov",
      baseUrl: null,
      model: "gpt-4o",
      supportsNativeToolCalling: true,
      isActive: false,
      extraHeaders: [],
      attestationUrl: null,
      maxTokensOverride: null,
      webResearchEnabled: true,
      extensionKind: null,
      extensionSettings: null,
      available: true,
      ...overrides,
    };
  }

  function fillAndSubmit() {
    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Prov" },
    });
    fireEvent.change(screen.getByLabelText("Modell"), {
      target: { value: "gpt-4o" },
    });
    fireEvent.change(screen.getByLabelText("API-Key"), {
      target: { value: "sk-abc" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));
  }

  const WILL_ACTIVATE_HINT =
    "Wird als aktiver Provider verwendet, da noch keiner aktiv ist.";

  it("without an active provider -> addAiProvider, then setActiveAiProvider with the returned id; the list shows it as active", async () => {
    vi.mocked(listAiProviders)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([newOpenAiProvider({ isActive: true })]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-form-id");
    vi.mocked(setActiveAiProvider).mockResolvedValueOnce(undefined);

    renderFormWithDialog();
    await screen.findByText(WILL_ACTIVATE_HINT);
    fillAndSubmit();

    await waitFor(() =>
      expect(setActiveAiProvider).toHaveBeenCalledWith("new-form-id"),
    );
    expect(addAiProvider).toHaveBeenCalledTimes(1);
    expect(vi.mocked(addAiProvider).mock.invocationCallOrder[0]).toBeLessThan(
      vi.mocked(setActiveAiProvider).mock.invocationCallOrder[0],
    );
    // Liste neu geladen: der neue Provider trägt die "Aktiv"-Markierung.
    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(screen.getByText("aktiv")).toBeInTheDocument();
    expect(
      screen.queryByRole("button", { name: "Aktiv setzen" }),
    ).not.toBeInTheDocument();
    // Ab jetzt ist ein Provider aktiv -> kein Hinweis mehr.
    expect(screen.queryByText(WILL_ACTIVATE_HINT)).not.toBeInTheDocument();
  });

  it("with an already-active provider -> addAiProvider only, no hint, the active provider stays active", async () => {
    vi.mocked(listAiProviders)
      .mockResolvedValueOnce([activeAnthropicProvider()])
      .mockResolvedValueOnce([activeAnthropicProvider(), newOpenAiProvider()]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-form-id");

    renderFormWithDialog();
    await screen.findByText("Claude");
    expect(screen.queryByText(WILL_ACTIVATE_HINT)).not.toBeInTheDocument();
    fillAndSubmit();

    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    // Zeit für einen fälschlichen Aufruf lassen, bevor negativ geprüft wird.
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(setActiveAiProvider).not.toHaveBeenCalled();
    // Nach dem Neuladen: Claude weiterhin aktiv, der neue Provider inaktiv.
    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(screen.getAllByText("aktiv")).toHaveLength(1);
    expect(
      screen.getAllByRole("button", { name: "Aktiv setzen" }),
    ).toHaveLength(1);
  });

  it("shows the will-become-active hint only while no provider is active", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([
      newOpenAiProvider({
        id: "inactive-one",
        displayName: "Inactive",
        isActive: false,
      }),
    ]);

    renderFormWithDialog();
    expect(await screen.findByText(WILL_ACTIVATE_HINT)).toBeInTheDocument();
  });

  it("addAiProvider failing -> no setActiveAiProvider call, error shown", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([]);
    vi.mocked(addAiProvider).mockRejectedValueOnce(new Error("add boom"));

    renderFormWithDialog();
    await screen.findByText(WILL_ACTIVATE_HINT);
    fillAndSubmit();

    expect(await screen.findByText("add boom")).toBeInTheDocument();
    expect(setActiveAiProvider).not.toHaveBeenCalled();
  });

  it("setActiveAiProvider failing after a successful add -> error shown, the provider stays in the list (inactive), nothing deleted", async () => {
    vi.mocked(listAiProviders)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([newOpenAiProvider({ isActive: false })]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-form-id");
    vi.mocked(setActiveAiProvider).mockRejectedValueOnce({
      code: "KEYCHAIN_UNAVAILABLE",
      message: "raw activation failure",
    });

    renderFormWithDialog();
    await screen.findByText(WILL_ACTIVATE_HINT);
    fillAndSubmit();

    // Fehler über `translateErrorCode` (übersetzter Text statt Rohtext).
    const error = await screen.findByText(
      /Systemschlüsselbund ist nicht verfügbar/,
    );
    expect(error).not.toHaveTextContent("raw activation failure");
    expect(setActiveAiProvider).toHaveBeenCalledWith("new-form-id");
    // Liste neu geladen, neuer Provider da und inaktiv.
    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: "Aktiv setzen" }),
    ).toBeInTheDocument();
    expect(deleteAiProvider).not.toHaveBeenCalled();
  });

  // #135: Ohne geladene Liste ist `providers` leer, sagt aber nichts über
  // den Backend-Zustand — ein dort schon aktiver Provider darf nicht
  // ersetzt werden.
  it("initial provider list failed to load -> addAiProvider, but no setActiveAiProvider", async () => {
    vi.mocked(listAiProviders)
      .mockRejectedValueOnce(new Error("list boom"))
      .mockResolvedValueOnce([activeAnthropicProvider(), newOpenAiProvider()]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-form-id");

    renderFormWithDialog();
    expect(await screen.findByText("list boom")).toBeInTheDocument();
    expect(screen.queryByText(WILL_ACTIVATE_HINT)).not.toBeInTheDocument();
    fillAndSubmit();

    // Rest des Erfolgspfads unverändert: Liste neu geladen.
    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(addAiProvider).toHaveBeenCalledTimes(1);
    expect(listAiProviders).toHaveBeenCalledTimes(2);
    expect(setActiveAiProvider).not.toHaveBeenCalled();
  });

  it("initial provider list still pending at submit time -> addAiProvider, but no setActiveAiProvider", async () => {
    // Bleibt für die Dauer des Tests offen.
    vi.mocked(listAiProviders)
      .mockReturnValueOnce(new Promise<AiProviderConfigDto[]>(() => {}))
      .mockResolvedValueOnce([activeAnthropicProvider(), newOpenAiProvider()]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("new-form-id");

    renderFormWithDialog();
    expect(screen.queryByText(WILL_ACTIVATE_HINT)).not.toBeInTheDocument();
    fillAndSubmit();

    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(addAiProvider).toHaveBeenCalledTimes(1);
    expect(setActiveAiProvider).not.toHaveBeenCalled();
  });
});

// Spec 0105: Web-Recherche-Schalter (Default an, nur bei Providern mit
// serverseitigen Web-Werkzeugen).
describe("AiProviderSettings web research toggle (Spec 0105)", () => {
  const LABEL = "Web-Recherche (im Web suchen und Seiten lesen)";

  it("is shown checked for a new Anthropic or OpenAI provider", () => {
    renderFormWithDialog();
    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "generic_openai_compatible" },
    });
    expect(screen.queryByLabelText(LABEL)).not.toBeInTheDocument();

    for (const type of ["anthropic", "openai"]) {
      fireEvent.change(screen.getByLabelText("Typ"), {
        target: { value: type },
      });
      expect(screen.getByLabelText(LABEL)).toBeChecked();
    }
  });

  it("is not offered for generic OpenAI-compatible endpoints and Ollama", () => {
    renderFormWithDialog();
    for (const type of ["generic_openai_compatible", "ollama"]) {
      fireEvent.change(screen.getByLabelText("Typ"), {
        target: { value: type },
      });
      expect(screen.queryByLabelText(LABEL)).not.toBeInTheDocument();
    }
  });

  it("turns web research off for an existing provider without touching its key", async () => {
    vi.mocked(listAiProviders).mockResolvedValue([activeAnthropicProvider()]);
    renderFormWithDialog();

    // The new-provider form (default type OpenAI) has its own switch now;
    // pick the one inside the configured provider's entry.
    const entry = (await screen.findByText("Claude")).closest(
      "div.rounded, li, div",
    )!;
    let node: HTMLElement | null = entry as HTMLElement;
    let toggle: HTMLElement | null = null;
    while (node && !toggle) {
      toggle = within(node).queryByLabelText(LABEL);
      node = node.parentElement;
    }
    expect(toggle).toBeChecked();
    fireEvent.click(toggle!);

    await waitFor(() => expect(updateAiProvider).toHaveBeenCalledTimes(1));
    const [id, config] = vi.mocked(updateAiProvider).mock.calls[0];
    expect(id).toBe("existing-anthropic");
    expect(config.webResearchEnabled).toBe(false);
    expect(config.apiKey).toBe("");
    expect(config.model).toBe("claude-sonnet");
    vi.mocked(listAiProviders).mockResolvedValue([]);
  });
});

describe("AiProviderSettings automatic model discovery on blur (Spec 0025, Abschnitt 2, issue #326)", () => {
  const OLLAMA_PROBE_URL = "http://127.0.0.1:11434/v1";

  /** Die Ollama-Probe beim Mounten ruft ebenfalls `discoverModels` auf —
   * Antworten deshalb nach Base-URL verteilen statt per `...Once`, und nur
   * die Aufrufe des Formulars zählen. */
  function mockFormDiscovery(impl: () => Promise<string[]>) {
    vi.mocked(discoverModels).mockImplementation((config) =>
      config.baseUrl === OLLAMA_PROBE_URL
        ? Promise.reject(new Error("no ollama in this test"))
        : impl(),
    );
  }

  function formDiscoveryCalls() {
    return vi
      .mocked(discoverModels)
      .mock.calls.filter(([config]) => config.baseUrl !== OLLAMA_PROBE_URL);
  }

  // Labels tragen Zusatztexte (Ollama-Hinweis, Discovery-Hinweise), daher
  // Teiltreffer statt exaktem Label-Text.
  function keyField() {
    return screen.getByLabelText(/^API-Key/);
  }

  function modelField() {
    return screen.getByLabelText(/^Modell/, { selector: "input" });
  }

  function typeKey(value: string) {
    fireEvent.change(keyField(), { target: { value } });
  }

  function datalistValues(_container?: HTMLElement) {
    return Array.from(
      document.body.querySelectorAll("#ai-provider-model-options option"),
    ).map((o) => o.getAttribute("value"));
  }

  it("loads the model list after the key field is left, without another click", async () => {
    mockFormDiscovery(() => Promise.resolve(["gpt-4o", "gpt-4o-mini"]));
    const { container } = renderFormWithDialog();

    typeKey("sk-valid-key");
    fireEvent.blur(keyField());

    await waitFor(() =>
      expect(datalistValues(container)).toEqual(["gpt-4o", "gpt-4o-mini"]),
    );
    expect(formDiscoveryCalls()).toHaveLength(1);
    expect(formDiscoveryCalls()[0][0]).toMatchObject({
      providerType: "openai",
      apiKey: "sk-valid-key",
    });
  });

  it("typing without leaving the field triggers no request; ten characters then blur trigger exactly one", async () => {
    mockFormDiscovery(() => Promise.resolve(["gpt-4o"]));
    renderFormWithDialog();

    let typed = "";
    for (const ch of "sk-abcdefg") {
      typed += ch;
      typeKey(typed);
    }
    expect(typed).toHaveLength(10);
    expect(formDiscoveryCalls()).toHaveLength(0);

    fireEvent.blur(keyField());
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(1));
  });

  it("leaving the field again with unchanged type, URL and key triggers no new request", async () => {
    mockFormDiscovery(() => Promise.resolve(["gpt-4o"]));
    renderFormWithDialog();

    typeKey("sk-valid-key");
    fireEvent.blur(keyField());
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Modelle laden" }),
      ).not.toBeDisabled(),
    );
    expect(formDiscoveryCalls()).toHaveLength(1);

    fireEvent.focus(keyField());
    fireEvent.blur(keyField());
    await Promise.resolve();
    expect(formDiscoveryCalls()).toHaveLength(1);

    // Gegenprobe: ein geänderter Key löst wieder aus.
    typeKey("sk-other-key");
    fireEvent.blur(keyField());
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(2));
  });

  it("an empty key field on blur triggers no request", async () => {
    mockFormDiscovery(() => Promise.resolve(["gpt-4o"]));
    renderFormWithDialog();

    fireEvent.blur(keyField());
    typeKey("   ");
    fireEvent.blur(keyField());
    await Promise.resolve();
    expect(formDiscoveryCalls()).toHaveLength(0);
  });

  it("does not trigger for a generic provider until the base URL is set; leaving the URL field then triggers", async () => {
    mockFormDiscovery(() => Promise.resolve(["llama"]));
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "generic_openai_compatible" },
    });
    typeKey("key-123");
    fireEvent.blur(keyField());
    await Promise.resolve();
    expect(formDiscoveryCalls()).toHaveLength(0);

    const urlField = screen.getByLabelText("Base-URL");
    fireEvent.change(urlField, { target: { value: "https://llm.example/v1" } });
    fireEvent.blur(urlField);
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(1));
    expect(formDiscoveryCalls()[0][0]).toMatchObject({
      baseUrl: "https://llm.example/v1",
      apiKey: "key-123",
    });
  });

  it("never triggers automatically for Ollama", async () => {
    mockFormDiscovery(() => Promise.resolve(["llama3"]));
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Typ"), {
      target: { value: "ollama" },
    });
    typeKey("anything");
    fireEvent.blur(keyField());
    fireEvent.blur(screen.getByLabelText("Base-URL"));
    await Promise.resolve();
    // Die Probe beim Mounten läuft gegen dieselbe URL — die Formular-
    // Discovery wäre die mit dem eingegebenen Key.
    expect(
      vi
        .mocked(discoverModels)
        .mock.calls.filter(([config]) => config.apiKey === "anything"),
    ).toHaveLength(0);
  });

  it("AI_AUTH_FAILED shows the distinct 'credentials rejected' state, not the empty or generic hint", async () => {
    mockFormDiscovery(() =>
      Promise.reject({ code: "AI_AUTH_FAILED", message: "401" }),
    );
    renderFormWithDialog();

    typeKey("sk-wrong-key");
    fireEvent.blur(keyField());

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(/Zugangsdaten abgelehnt/);
    expect(alert.className).toMatch(/text-danger-fg/);
    expect(
      screen.queryByText(/Modelle konnten nicht automatisch geladen werden/),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText(/keine Modelle geliefert/),
    ).not.toBeInTheDocument();

    // Ein neuer Key nimmt den Zustand zurück.
    typeKey("sk-new-key");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("an empty model list shows the 'no models returned' hint", async () => {
    mockFormDiscovery(() => Promise.resolve([]));
    renderFormWithDialog();

    typeKey("sk-valid-key");
    fireEvent.blur(keyField());

    expect(
      await screen.findByText(
        "Der Anbieter hat keine Modelle geliefert. Modellname manuell eingeben.",
      ),
    ).toBeInTheDocument();
    expect(modelField()).not.toBeDisabled();
  });

  it("a network error leaves the model field as free text with the non-blocking hint, and the provider can be saved", async () => {
    mockFormDiscovery(() =>
      Promise.reject({ code: "AI_TIMEOUT", message: "timed out" }),
    );
    renderFormWithDialog();

    fireEvent.change(screen.getByLabelText("Name"), {
      target: { value: "Prov" },
    });
    typeKey("sk-valid-key");
    fireEvent.blur(keyField());

    expect(
      await screen.findByText(/Modelle konnten nicht automatisch geladen werden/),
    ).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();

    fireEvent.change(modelField(), {
      target: { value: "my-own-model" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));
    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    expect(vi.mocked(addAiProvider).mock.calls[0][0].model).toBe("my-own-model");
  });

  it("ignores the result of an outdated request and allows only one request at a time", async () => {
    let resolveFirst: (models: string[]) => void = () => {};
    let call = 0;
    mockFormDiscovery(() => {
      call += 1;
      return call === 1
        ? new Promise<string[]>((resolve) => {
            resolveFirst = resolve;
          })
        : Promise.resolve(["fresh-model"]);
    });
    const { container } = renderFormWithDialog();

    typeKey("sk-first");
    fireEvent.blur(keyField());
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(1));

    // Eingaben ändern sich, während die erste Anfrage läuft — ein Blur
    // startet keine zweite parallel.
    typeKey("sk-second");
    fireEvent.blur(keyField());
    await Promise.resolve();
    expect(formDiscoveryCalls()).toHaveLength(1);

    resolveFirst(["stale-model"]);
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Modelle laden" }),
      ).not.toBeDisabled(),
    );
    expect(datalistValues(container)).toEqual([]);
    expect(screen.queryByText(/keine Modelle geliefert/)).not.toBeInTheDocument();

    // Der nächste Blur startet eine neue Anfrage für die aktuellen Eingaben.
    fireEvent.blur(keyField());
    await waitFor(() =>
      expect(datalistValues(container)).toEqual(["fresh-model"]),
    );
    expect(formDiscoveryCalls()).toHaveLength(2);
    expect(formDiscoveryCalls()[1][0].apiKey).toBe("sk-second");
  });

  it('the "Modelle laden" button still works as a manual retry', async () => {
    mockFormDiscovery(() => Promise.resolve(["gpt-4o"]));
    renderFormWithDialog();

    typeKey("sk-valid-key");
    fireEvent.blur(keyField());
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(1));
    await waitFor(() =>
      expect(
        screen.getByRole("button", { name: "Modelle laden" }),
      ).not.toBeDisabled(),
    );

    fireEvent.click(screen.getByRole("button", { name: "Modelle laden" }));
    await waitFor(() => expect(formDiscoveryCalls()).toHaveLength(2));
  });
});

// Issue #603: the add form is a dialog opened from "Provider hinzufügen".
describe("AiProviderSettings add-provider dialog (issue #603)", () => {
  const openButton = () => screen.getByRole("button", { name: "Provider hinzufügen" });

  function fillForm() {
    fireEvent.change(screen.getByLabelText("Name"), { target: { value: "Prov" } });
    fireEvent.change(screen.getByLabelText("Modell"), { target: { value: "gpt-4o" } });
    fireEvent.change(screen.getByLabelText("API-Key"), { target: { value: "sk-abc" } });
  }

  it("shows no inline form; the button opens the dialog with the form fields", () => {
    renderForm();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("API-Key")).not.toBeInTheDocument();

    fireEvent.click(openButton());

    const dialog = screen.getByRole("dialog", { name: "Provider hinzufügen" });
    expect(within(dialog).getByLabelText("Typ")).toBeInTheDocument();
    expect(within(dialog).getByLabelText("API-Key")).toBeInTheDocument();
  });

  it("add success closes the dialog, reloads the list and shows the new provider", async () => {
    vi.mocked(listAiProviders)
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce([
        {
          id: "x1",
          providerType: "openai",
          displayName: "Prov",
          baseUrl: null,
          model: "gpt-4o",
          supportsNativeToolCalling: true,
          isActive: true,
          extraHeaders: [],
          attestationUrl: null,
          maxTokensOverride: null,
          webResearchEnabled: true,
          extensionKind: null,
          extensionSettings: null,
          available: true,
        },
      ]);
    vi.mocked(addAiProvider).mockResolvedValueOnce("x1");
    vi.mocked(setActiveAiProvider).mockResolvedValueOnce(undefined);
    renderFormWithDialog();
    fillForm();
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(await screen.findByText("Prov")).toBeInTheDocument();
    expect(screen.getByText("aktiv")).toBeInTheDocument();
  });

  it("add failure keeps the dialog open with the entered values and shows the error inside it", async () => {
    vi.mocked(addAiProvider).mockRejectedValueOnce(new Error("boom"));
    renderFormWithDialog();
    fillForm();
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));

    const dialog = screen.getByRole("dialog");
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeInTheDocument());
    expect(within(dialog).getByLabelText("Name")).toHaveValue("Prov");
    expect(within(dialog).getByLabelText("API-Key")).toHaveValue("sk-abc");
  });

  it("Cancel and Escape discard the entries; reopening shows an empty form; a backdrop click does not close", () => {
    renderForm();
    fireEvent.click(openButton());
    fillForm();

    fireEvent.click(document.querySelector("[data-modal-backdrop]") as HTMLElement);
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Abbrechen" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    fireEvent.click(openButton());
    expect(screen.getByLabelText("Name")).toHaveValue("");
    expect(screen.getByLabelText("API-Key")).toHaveValue("");
    fillForm();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(openButton());
    expect(screen.getByLabelText("Name")).toHaveValue("");
    expect(addAiProvider).not.toHaveBeenCalled();
  });
});

describe("AiProviderSettings name prefill from model (issue #602)", () => {
  const name = () => screen.getByLabelText("Name") as HTMLInputElement;
  const model = () => screen.getByLabelText("Modell");

  it("name follows each change of the model while untouched", () => {
    renderFormWithDialog();
    fireEvent.change(model(), { target: { value: "g" } });
    expect(name().value).toBe("g");
    fireEvent.change(model(), { target: { value: "gpt-5" } });
    expect(name().value).toBe("gpt-5");
    expect(model()).toHaveValue("gpt-5");
  });

  it("a name typed by the user is kept, also after clearing it", () => {
    renderFormWithDialog();
    fireEvent.change(model(), { target: { value: "gpt-5" } });
    fireEvent.change(name(), { target: { value: "Mine" } });
    fireEvent.change(model(), { target: { value: "gpt-6" } });
    expect(name().value).toBe("Mine");
    fireEvent.change(name(), { target: { value: "" } });
    fireEvent.change(model(), { target: { value: "gpt-7" } });
    expect(name().value).toBe("");
  });

  it("a name entered first is kept when a model is chosen", () => {
    renderFormWithDialog();
    fireEvent.change(name(), { target: { value: "Mine" } });
    fireEvent.change(model(), { target: { value: "gpt-5" } });
    expect(name().value).toBe("Mine");
  });

  it("stays auto-filled across a provider type switch and saves the name", async () => {
    renderFormWithDialog();
    fireEvent.change(model(), { target: { value: "m1" } });
    fireEvent.change(screen.getByLabelText("Typ"), { target: { value: "anthropic" } });
    fireEvent.change(model(), { target: { value: "claude-sonnet-5-5" } });
    expect(name().value).toBe("claude-sonnet-5-5");
    fireEvent.change(screen.getByLabelText("API-Key"), { target: { value: "sk-ant-x" } });
    fireEvent.click(screen.getByRole("button", { name: "Hinzufügen" }));
    await waitFor(() => expect(addAiProvider).toHaveBeenCalled());
    expect(vi.mocked(addAiProvider).mock.calls.at(-1)?.[0].displayName).toBe(
      "claude-sonnet-5-5",
    );
  });

  it("reopening the dialog resets the edited state", () => {
    renderFormWithDialog();
    fireEvent.change(name(), { target: { value: "Mine" } });
    fireEvent.click(screen.getByRole("button", { name: /Abbrechen/ }));
    fireEvent.click(screen.getByRole("button", { name: "Provider hinzufügen" }));
    fireEvent.change(model(), { target: { value: "gpt-5" } });
    expect(name().value).toBe("gpt-5");
  });
});

describe("AiProviderSettings edit saved provider (issue #690)", () => {
  async function openEdit() {
    vi.mocked(listAiProviders).mockResolvedValue([activeAnthropicProvider()]);
    renderForm();
    await screen.findByText("Claude");
    fireEvent.click(screen.getByRole("button", { name: "Bearbeiten" }));
    return screen.getByRole("dialog");
  }

  it("opens prefilled with a fixed type and an empty key field with placeholder", async () => {
    const dialog = await openEdit();
    expect(within(dialog).getByText("Provider bearbeiten")).toBeInTheDocument();
    expect(within(dialog).getByLabelText("Typ")).toBeDisabled();
    expect(within(dialog).getByLabelText("Typ")).toHaveValue("anthropic");
    const key = within(dialog).getByLabelText("API-Key") as HTMLInputElement;
    expect(key.value).toBe("");
    expect(key.placeholder).toMatch(/^Unverändert/);
    expect(key).not.toBeRequired();
    expect(within(dialog).getByDisplayValue("claude-sonnet")).toBeInTheDocument();
  });

  it("saves changes with an empty key and leaves the active flag alone", async () => {
    const dialog = await openEdit();
    fireEvent.change(within(dialog).getByDisplayValue("claude-sonnet"), {
      target: { value: "claude-opus" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Speichern" }));
    await waitFor(() => expect(updateAiProvider).toHaveBeenCalledTimes(1));
    const [id, config] = vi.mocked(updateAiProvider).mock.calls[0];
    expect(id).toBe("existing-anthropic");
    expect(config.apiKey).toBe("");
    expect(config.model).toBe("claude-opus");
    expect(addAiProvider).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  it("sends a newly entered key on save", async () => {
    const dialog = await openEdit();
    fireEvent.change(within(dialog).getByLabelText("API-Key"), {
      target: { value: "sk-ant-new" },
    });
    fireEvent.click(within(dialog).getByRole("button", { name: "Speichern" }));
    await waitFor(() => expect(updateAiProvider).toHaveBeenCalledTimes(1));
    expect(vi.mocked(updateAiProvider).mock.calls[0][1].apiKey).toBe("sk-ant-new");
  });

  it("tests credentials with existingProviderId when the key is empty, with the new key otherwise", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({ kind: "valid" });
    const dialog = await openEdit();
    const testBtn = within(dialog).getByRole("button", { name: "Zugangsdaten testen" });
    fireEvent.click(testBtn);
    await waitFor(() => expect(testAiProviderCredentials).toHaveBeenCalledTimes(1));
    let [config, existing] = vi.mocked(testAiProviderCredentials).mock.calls[0];
    expect(config.apiKey).toBe("");
    expect(existing).toBe("existing-anthropic");

    fireEvent.change(within(dialog).getByLabelText("API-Key"), {
      target: { value: "sk-ant-new" },
    });
    fireEvent.click(testBtn);
    await waitFor(() => expect(testAiProviderCredentials).toHaveBeenCalledTimes(2));
    [config, existing] = vi.mocked(testAiProviderCredentials).mock.calls[1];
    expect(config.apiKey).toBe("sk-ant-new");
    expect(existing).toBe("existing-anthropic");
  });

  it("shows a save error inside the dialog and keeps it open", async () => {
    vi.mocked(updateAiProvider).mockRejectedValueOnce({ code: null, message: "boom" });
    const dialog = await openEdit();
    fireEvent.click(within(dialog).getByRole("button", { name: "Speichern" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("boom");
  });

  it("Cancel and Escape close without calling update", async () => {
    const dialog = await openEdit();
    fireEvent.click(within(dialog).getByRole("button", { name: "Abbrechen" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Bearbeiten" }));
    fireEvent.keyDown(screen.getByRole("dialog"), { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(updateAiProvider).not.toHaveBeenCalled();
  });
});

describe("AiProviderSettings provider grid and risk switches (issue #1377)", () => {
  it("shows type and base URL, the model and an active badge; the active row is highlighted", async () => {
    vi.mocked(listAiProviders).mockResolvedValueOnce([
      ollamaProvider({ isActive: true }),
      ollamaProvider({ id: "b", displayName: "Other", baseUrl: null, model: "m2" }),
    ]);
    renderForm();
    const row = (await screen.findByText("Ollama (lokal)")).closest("li")!;
    expect(row.dataset.active).toBe("true");
    expect(row.className).toMatch(/bg-accent-subtle/);
    expect(within(row).getByText(/http:\/\/127\.0\.0\.1:11434\/v1/)).toBeTruthy();
    expect(within(row).getByText("llama3").className).toMatch(/font-mono/);
    expect(within(row).getByText("aktiv")).toBeTruthy();
    const other = screen.getByText("Other").closest("li")!;
    expect(other.dataset.active).toBeUndefined();
  });

  it("renders both risk options as labelled checkboxes in a single card that toggle", async () => {
    // Non-default stored values, so the assertions below only hold after the load.
    const risk = await import("../settings/riskSettings");
    vi.mocked(risk.loadRiskClassifierSettings).mockResolvedValueOnce({ enabled: true, providerId: null });
    vi.mocked(risk.loadRedRiskAlwaysConfirm).mockResolvedValueOnce(false);
    renderForm();
    const redRisk = await screen.findByRole("checkbox", {
      name: testI18n.t("aiProvider.redRiskAlwaysConfirmEnable"),
    });
    const second = screen.getByRole("checkbox", {
      name: testI18n.t("aiProvider.riskClassifierEnable"),
    });
    // Wait for the settings load before asserting or toggling.
    await waitFor(() => expect((redRisk as HTMLInputElement).checked).toBe(false));
    await waitFor(() => expect((second as HTMLInputElement).checked).toBe(true));
    expect(redRisk.closest("section")).toBe(second.closest("section"));
    const { saveRiskClassifierSettings, saveRedRiskAlwaysConfirm } = await import(
      "../settings/riskSettings"
    );
    fireEvent.click(second);
    await waitFor(() => expect((second as HTMLInputElement).checked).toBe(false));
    expect(saveRiskClassifierSettings).toHaveBeenCalledWith({
      enabled: false,
      providerId: null,
    });
    fireEvent.click(redRisk);
    await waitFor(() => expect(saveRedRiskAlwaysConfirm).toHaveBeenCalledWith(true));
  });

  describe("risk-classifier roleNotice", () => {
    const extProvider = (id: string, kind: string) =>
      ollamaProvider({
        id,
        providerType: "extension",
        displayName: `Ext ${id}`,
        extensionKind: kind,
        extensionSettings: {},
      });
    const register = (roleNotice?: string | ((p: { providerId: string }) => React.ReactNode)) =>
      registerAiProviderKind({
        id: "ext",
        label: "Ext",
        needsCredential: false,
        defaultSettings: {},
        SettingsForm: () => null,
        roleNotice: roleNotice as never,
      });
    async function mountWith(selectedId: string | null, providers: AiProviderConfigDto[]) {
      const risk = await import("../settings/riskSettings");
      vi.mocked(risk.loadRiskClassifierSettings).mockResolvedValueOnce({
        enabled: true,
        providerId: selectedId,
      });
      vi.mocked(listAiProviders).mockResolvedValue(providers);
      renderForm();
      return screen.findByRole("combobox", {
        name: testI18n.t("aiProvider.riskClassifierProvider"),
      });
    }

    beforeEach(() => resetRegistryForTests());

    it("shows a string notice as text below the select and drops it when another provider is chosen", async () => {
      register("<b>Sends the raw command</b>");
      const select = await mountWith("e1", [extProvider("e1", "ext"), ollamaProvider()]);
      const note = await screen.findByRole("note");
      expect(note.textContent).toBe("<b>Sends the raw command</b>");
      expect(note.querySelector("b")).toBeNull();
      expect(select.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
      fireEvent.change(select, { target: { value: "existing-ollama" } });
      await waitFor(() => expect(screen.queryByRole("note")).toBeNull());
      fireEvent.change(select, { target: { value: "e1" } });
      expect(await screen.findByRole("note")).toBeTruthy();
      fireEvent.change(select, { target: { value: "" } });
      await waitFor(() => expect(screen.queryByRole("note")).toBeNull());
    });

    it("renders a component notice with the selected provider id", async () => {
      register(({ providerId }) => <span>notice for {providerId}</span>);
      await mountWith("e1", [extProvider("e1", "ext")]);
      const note = await screen.findByRole("note");
      expect(within(note).getByText("notice for e1")).toBeTruthy();
    });

    it("keeps the select usable and saving working when a component notice throws", async () => {
      const { saveRiskClassifierSettings } = await import("../settings/riskSettings");
      const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
      register(() => {
        throw new Error("boom");
      });
      const select = await mountWith("e1", [extProvider("e1", "ext"), ollamaProvider()]);
      await waitFor(() => expect(errSpy).toHaveBeenCalled());
      expect(select.isConnected).toBe(true);
      fireEvent.change(select, { target: { value: "existing-ollama" } });
      await waitFor(() =>
        expect(saveRiskClassifierSettings).toHaveBeenLastCalledWith({
          enabled: true,
          providerId: "existing-ollama",
        }),
      );
      errSpy.mockRestore();
    });

    it("renders the notice again after a failure once another provider is selected", async () => {
      const errSpy = vi.spyOn(console, "error").mockImplementation(() => {});
      register(({ providerId }) => {
        if (providerId === "e1") throw new Error("boom");
        return <span>notice for {providerId}</span>;
      });
      const select = await mountWith("e1", [extProvider("e1", "ext"), extProvider("e2", "ext")]);
      await waitFor(() => {
        expect(errSpy).toHaveBeenCalled();
        expect(screen.queryByText("notice for e1")).toBeNull();
      });
      fireEvent.change(select, { target: { value: "e2" } });
      expect(await screen.findByText("notice for e2")).toBeTruthy();
      errSpy.mockRestore();
    });

    it("shows no notice without a roleNotice", async () => {
      register();
      await mountWith("e1", [extProvider("e1", "ext")]);
      await screen.findByRole("combobox", { name: testI18n.t("aiProvider.riskClassifierProvider") });
      expect(screen.queryByRole("note")).toBeNull();
    });

    it("shows no notice for a built-in provider even if its kind field matches a registered kind", async () => {
      register("must not show");
      await mountWith("existing-ollama", [
        ollamaProvider({ extensionKind: "ext" }),
      ]);
      await screen.findByRole("combobox", { name: testI18n.t("aiProvider.riskClassifierProvider") });
      expect(screen.queryByRole("note")).toBeNull();
    });

    it("shows no notice while the risk classifier is switched off", async () => {
      register("must not show");
      const risk = await import("../settings/riskSettings");
      vi.mocked(risk.loadRiskClassifierSettings).mockResolvedValueOnce({
        enabled: false,
        providerId: "e1",
      });
      vi.mocked(listAiProviders).mockResolvedValue([extProvider("e1", "ext")]);
      renderForm();
      await screen.findByRole("checkbox", { name: testI18n.t("aiProvider.riskClassifierEnable") });
      await screen.findByText("Ext e1");
      expect(screen.queryByRole("combobox", { name: testI18n.t("aiProvider.riskClassifierProvider") })).toBeNull();
      expect(screen.queryByRole("note")).toBeNull();
    });

    it("leaves the selectable options and the saved value unchanged by a notice", async () => {
      const { saveRiskClassifierSettings } = await import("../settings/riskSettings");
      const options = async () => {
        const select = await mountWith("e1", [extProvider("e1", "ext"), ollamaProvider()]);
        const opts = Array.from(select.querySelectorAll("option")).map((o) => [o.value, o.disabled]);
        fireEvent.change(select, { target: { value: "existing-ollama" } });
        await waitFor(() =>
          expect(saveRiskClassifierSettings).toHaveBeenLastCalledWith({
            enabled: true,
            providerId: "existing-ollama",
          }),
        );
        return opts;
      };
      register();
      const without = await options();
      cleanup();
      resetRegistryForTests();
      register("note");
      expect(await options()).toEqual(without);
    });
  });
});
