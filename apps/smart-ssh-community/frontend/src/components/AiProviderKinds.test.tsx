// Issue #1640: AI provider kinds contributed by the embedding application
// appear in the add dialog and the provider list.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { addAiProvider, deleteAiProvider, listAiProviders, testAiProviderCredentials, updateAiProvider } from "../api/api";
import type { AiProviderConfigDto } from "../api/types";
import { resetRegistryForTests, registerAiProviderKind } from "../extensions/registry";
import type { AiProviderKindContribution } from "../extensions/registry";
import { subscribeFeatureLocked } from "../extensions/featureLockedBus";
import { loadRiskClassifierSettings } from "../settings/riskSettings";
import { testI18n } from "../testI18n";
import { AiProviderSettings } from "./AiProviderSettings";

vi.mock("../api/api", async () =>
  (await import("../test/apiMock")).createApiMock({
    listAiProviders: vi.fn(() => Promise.resolve([])),
    addAiProvider: vi.fn(() => Promise.resolve("new-id")),
    deleteAiProvider: vi.fn(() => Promise.resolve()),
    discoverModels: vi.fn(() => Promise.reject(new Error("not configured in this test"))),
    fetchAttestationInfo: vi.fn(),
    setActiveAiProvider: vi.fn(),
    testAiProviderCredentials: vi.fn(),
    updateAiProvider: vi.fn(() => Promise.resolve()),
  }),
);

vi.mock("../settings/riskSettings", () => ({
  loadRiskClassifierSettings: vi.fn(() => Promise.resolve({ enabled: false, providerId: null })),
  saveRiskClassifierSettings: vi.fn(),
  loadRedRiskAlwaysConfirm: vi.fn(() => Promise.resolve(true)),
  saveRedRiskAlwaysConfirm: vi.fn(),
}));

// `useEntitlements` reads the entitlements through Tauri's `invoke`.
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(() =>
    Promise.resolve({ tier: "free", features: [], seats: null, expiresAt: null, nonCommercial: false, licensee: null }),
  ),
}));

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => undefined)) }));

beforeEach(() => {
  vi.clearAllMocks();
});
afterEach(() => resetRegistryForTests());

function kind(overrides: Partial<AiProviderKindContribution> = {}): AiProviderKindContribution {
  return {
    id: "acme",
    label: "Acme AI",
    description: "Acme hosted models",
    needsCredential: false,
    defaultSettings: { region: "eu" },
    SettingsForm: ({ settings, onChange }) => {
      const region = (settings as { region: string }).region;
      return (
        <label>
          Region
          <input
            value={region}
            onChange={(e) => onChange({ region: e.target.value }, e.target.value !== "")}
          />
        </label>
      );
    },
    ...overrides,
  };
}

function provider(overrides: Partial<AiProviderConfigDto> = {}): AiProviderConfigDto {
  return {
    id: "p1",
    providerType: "extension",
    displayName: "Acme main",
    baseUrl: null,
    model: "acme-1",
    supportsNativeToolCalling: true,
    isActive: false,
    extraHeaders: [],
    attestationUrl: null,
    maxTokensOverride: null,
    webResearchEnabled: false,
    extensionKind: "acme",
    extensionSettings: { region: "us" },
    available: true,
    ...overrides,
  };
}

function renderSettings() {
  return render(
    <I18nextProvider i18n={testI18n}>
      <AiProviderSettings onProvidersChanged={vi.fn()} />
    </I18nextProvider>,
  );
}

async function openAddDialog() {
  renderSettings();
  fireEvent.click(await screen.findByRole("button", { name: "Provider hinzufügen" }));
  return screen.findByRole("dialog");
}

describe("registered AI provider kinds", () => {
  it("offers exactly the built-in kinds without registrations", async () => {
    const dialog = await openAddDialog();
    const options = within(within(dialog).getByLabelText("Typ")).getAllByRole("option");
    expect(options).toHaveLength(4);
    expect(options.map((o) => (o as HTMLOptionElement).value)).toEqual([
      "openai",
      "anthropic",
      "generic_openai_compatible",
      "ollama",
    ]);
  });

  it("lists a registered kind after the built-in ones, shows its form and saves as extension", async () => {
    registerAiProviderKind(kind());
    const dialog = await openAddDialog();
    const select = within(dialog).getByLabelText("Typ") as HTMLSelectElement;
    const values = within(select).getAllByRole("option").map((o) => (o as HTMLOptionElement).value);
    expect(values).toEqual(["openai", "anthropic", "generic_openai_compatible", "ollama", "extension:acme"]);

    fireEvent.change(select, { target: { value: "extension:acme" } });
    fireEvent.change(within(dialog).getByLabelText("Region"), { target: { value: "ap" } });
    fireEvent.change(within(dialog).getByLabelText("Modell"), { target: { value: "acme-1" } });
    // needsCredential is false: no key field, no base URL, no discovery, no headers.
    expect(within(dialog).queryByLabelText("API-Key")).toBeNull();
    expect(within(dialog).queryByLabelText("Base-URL")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Modelle laden" })).toBeNull();
    expect(within(dialog).queryByText("Zusatz-Header")).toBeNull();

    fireEvent.click(within(dialog).getByRole("button", { name: "Hinzufügen" }));
    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    expect(addAiProvider).toHaveBeenCalledWith(
      expect.objectContaining({
        providerType: "extension",
        extensionKind: "acme",
        extensionSettings: { region: "ap" },
        model: "acme-1",
        apiKey: "",
      }),
    );
  });

  it("offers native tool calling and the max response length for a contributed kind and sends both", async () => {
    // The backend hands both values to the kind's provider (Spec 0007, 8.3).
    registerAiProviderKind(kind());
    const dialog = await openAddDialog();
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    fireEvent.change(within(dialog).getByLabelText("Modell"), { target: { value: "acme-1" } });
    fireEvent.click(within(dialog).getByRole("checkbox", { name: "Natives Tool-Calling unterstützt" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Erweitert" }));
    fireEvent.change(within(dialog).getByLabelText("Max. Antwortlänge (Tokens)"), { target: { value: "2048" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Hinzufügen" }));
    await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
    expect(addAiProvider).toHaveBeenCalledWith(
      expect.objectContaining({
        providerType: "extension",
        supportsNativeToolCalling: false,
        maxTokensOverride: 2048,
      }),
    );
  });

  it("shows the key field only when the kind needs a credential", async () => {
    registerAiProviderKind(kind({ needsCredential: true }));
    const dialog = await openAddDialog();
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    expect(within(dialog).getByLabelText("API-Key")).toBeInTheDocument();
  });

  it("offers the credential test for a kind without a key and sends the kind's settings", async () => {
    vi.mocked(testAiProviderCredentials).mockResolvedValue({ kind: "valid" });
    registerAiProviderKind(kind());
    const dialog = await openAddDialog();
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    const button = within(dialog).getByRole("button", { name: "Zugangsdaten testen" });
    expect(button).toBeEnabled();
    fireEvent.click(button);
    await waitFor(() => expect(testAiProviderCredentials).toHaveBeenCalledTimes(1));
    expect(testAiProviderCredentials).toHaveBeenCalledWith(
      expect.objectContaining({ providerType: "extension", extensionKind: "acme", extensionSettings: { region: "eu" } }),
    );
  });

  it("blocks saving while the form reports invalid settings", async () => {
    registerAiProviderKind(kind());
    const dialog = await openAddDialog();
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    fireEvent.change(within(dialog).getByLabelText("Region"), { target: { value: "" } });
    expect(within(dialog).getByRole("button", { name: "Hinzufügen" })).toBeDisabled();
  });

  it("disables the credential test while the form reports invalid settings and re-enables it when valid", async () => {
    registerAiProviderKind(kind());
    const dialog = await openAddDialog();
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    const button = within(dialog).getByRole("button", { name: "Zugangsdaten testen" });
    fireEvent.change(within(dialog).getByLabelText("Region"), { target: { value: "" } });
    expect(button).toBeDisabled();
    fireEvent.change(within(dialog).getByLabelText("Region"), { target: { value: "eu" } });
    expect(button).toBeEnabled();
  });

  describe("defaultModel", () => {
    it("prefills the model, mirrors it into the name and keeps the field editable", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      const dialog = await openAddDialog();
      fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
      const model = within(dialog).getByLabelText("Modell");
      expect(model).toHaveValue("acme-default");
      expect(model).toBeRequired();
      fireEvent.change(model, { target: { value: "acme-2" } });
      expect(model).toHaveValue("acme-2");
      fireEvent.click(within(dialog).getByRole("button", { name: "Hinzufügen" }));
      await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
      expect(addAiProvider).toHaveBeenCalledWith(
        expect.objectContaining({ model: "acme-2", displayName: "acme-2" }),
      );
    });

    it("does not leave the default behind when switching to a built-in kind", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      const dialog = await openAddDialog();
      const select = within(dialog).getByLabelText("Typ");
      fireEvent.change(select, { target: { value: "extension:acme" } });
      fireEvent.change(select, { target: { value: "openai" } });
      expect(within(dialog).getByLabelText("Modell")).toHaveValue("");
      expect(within(dialog).getByLabelText("Modell")).toBeRequired();
    });

    it("mirrors the default into the name and saves both untouched", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      const dialog = await openAddDialog();
      fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
      expect(within(dialog).getByLabelText("Name")).toHaveValue("acme-default");
      fireEvent.click(within(dialog).getByRole("button", { name: "Hinzufügen" }));
      await waitFor(() => expect(addAiProvider).toHaveBeenCalledTimes(1));
      expect(addAiProvider).toHaveBeenCalledWith(
        expect.objectContaining({ model: "acme-default", displayName: "acme-default" }),
      );
    });

    it("clears the mirrored name when switching to a built-in kind", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      const dialog = await openAddDialog();
      const select = within(dialog).getByLabelText("Typ");
      fireEvent.change(select, { target: { value: "extension:acme" } });
      fireEvent.change(select, { target: { value: "openai" } });
      expect(within(dialog).getByLabelText("Name")).toHaveValue("");
    });

    it("switches the mirrored name between contributed kinds with and without a default", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      registerAiProviderKind(kind({ id: "other", label: "Other AI" }));
      registerAiProviderKind(kind({ id: "third", label: "Third AI", defaultModel: "third-default" }));
      const dialog = await openAddDialog();
      const select = within(dialog).getByLabelText("Typ");
      fireEvent.change(select, { target: { value: "extension:acme" } });
      expect(within(dialog).getByLabelText("Name")).toHaveValue("acme-default");
      fireEvent.change(select, { target: { value: "extension:other" } });
      expect(within(dialog).getByLabelText("Name")).toHaveValue("");
      fireEvent.change(select, { target: { value: "extension:third" } });
      expect(within(dialog).getByLabelText("Name")).toHaveValue("third-default");
    });

    it("keeps the stored model when editing a saved provider", async () => {
      registerAiProviderKind(kind({ defaultModel: "acme-default" }));
      vi.mocked(listAiProviders).mockResolvedValue([provider({ model: "stored-model" })]);
      renderSettings();
      fireEvent.click(await screen.findByRole("button", { name: /Bearbeiten/ }));
      const dialog = await screen.findByRole("dialog");
      expect(within(dialog).getByLabelText("Modell")).toHaveValue("stored-model");
    });

    it("leaves the model empty and required for a kind without defaultModel", async () => {
      registerAiProviderKind(kind());
      const dialog = await openAddDialog();
      fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
      expect(within(dialog).getByLabelText("Modell")).toHaveValue("");
      expect(within(dialog).getByLabelText("Modell")).toBeRequired();
    });
  });

  it.each([
    ["flagged unavailable by the backend", true, false],
    ["without a frontend registration", false, true],
  ])("does not offer a config %s in the risk-classifier select", async (_name, registered, available) => {
    registerAiProviderKind(kind({ id: "good", label: "Good AI" }));
    if (registered) registerAiProviderKind(kind());
    vi.mocked(loadRiskClassifierSettings).mockResolvedValueOnce({ enabled: true, providerId: null });
    vi.mocked(listAiProviders).mockResolvedValue([
      provider({ id: "bad", displayName: "Acme broken", available }),
      provider({ id: "good", extensionKind: "good", displayName: "Good contributed" }),
      provider({ id: "ok", providerType: "openai", extensionKind: null, displayName: "Plain OpenAI" }),
    ]);
    renderSettings();
    const select = await screen.findByLabelText("Provider für die Zweitmeinung");
    expect(await within(select).findByRole("option", { name: "Plain OpenAI" })).toBeInTheDocument();
    expect(await within(select).findByRole("option", { name: "Good contributed" })).toBeInTheDocument();
    expect(within(select).queryByRole("option", { name: "Acme broken" })).toBeNull();
  });

  it("keeps a selected but unavailable classifier provider as a disabled option", async () => {
    vi.mocked(loadRiskClassifierSettings).mockResolvedValueOnce({ enabled: true, providerId: "bad" });
    vi.mocked(listAiProviders).mockResolvedValue([provider({ id: "bad", displayName: "Acme broken" })]);
    renderSettings();
    const select = await screen.findByLabelText("Provider für die Zweitmeinung");
    expect(within(select).getByRole("option", { name: "Acme broken" })).toBeDisabled();
    expect(select).toHaveValue("bad");
  });

  it("pre-fills the kind's form with the stored settings when editing", async () => {
    registerAiProviderKind(kind());
    vi.mocked(listAiProviders).mockResolvedValue([provider()]);
    renderSettings();
    fireEvent.click(await screen.findByRole("button", { name: /Bearbeiten/ }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByLabelText("Region")).toHaveValue("us");
    fireEvent.change(within(dialog).getByLabelText("Region"), { target: { value: "eu" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Speichern" }));
    await waitFor(() => expect(updateAiProvider).toHaveBeenCalledTimes(1));
    expect(updateAiProvider).toHaveBeenCalledWith(
      "p1",
      expect.objectContaining({ extensionKind: "acme", extensionSettings: { region: "eu" } }),
    );
  });

  it.each([
    ["flagged unavailable by the backend", true, false],
    ["without a frontend registration", false, true],
  ])("shows a config %s with a note, no activation, but delete works", async (_name, registered, available) => {
    if (registered) registerAiProviderKind(kind());
    vi.mocked(listAiProviders).mockResolvedValue([provider({ available })]);
    renderSettings();
    expect(await screen.findByText(/Nicht verfügbar/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Aktiv setzen" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: /Löschen/ }));
    await waitFor(() => expect(deleteAiProvider).toHaveBeenCalledWith("p1"));
  });

  it("does not flag an available, registered config", async () => {
    registerAiProviderKind(kind());
    vi.mocked(listAiProviders).mockResolvedValue([provider()]);
    renderSettings();
    await screen.findByText("Acme main");
    expect(screen.queryByText(/Nicht verfügbar/)).toBeNull();
    expect(screen.getByRole("button", { name: "Aktiv setzen" })).toBeEnabled();
  });

  it("opens the feature-locked dialog instead of the form for a locked kind", async () => {
    const locked = vi.fn();
    const unsubscribe = subscribeFeatureLocked(locked);
    registerAiProviderKind(kind({ gate: () => ({ locked: { feature: "acme_ai", tier: "pro" } }) }));
    const dialog = await openAddDialog();
    await act(async () => {});
    fireEvent.change(within(dialog).getByLabelText("Typ"), { target: { value: "extension:acme" } });
    expect(locked).toHaveBeenCalledWith({ feature: "acme_ai", tier: "pro" });
    expect(within(dialog).queryByLabelText("Region")).toBeNull();
    unsubscribe();
  });

  it("hides a kind whose gate says hidden", async () => {
    registerAiProviderKind(kind({ gate: () => "hidden" }));
    const dialog = await openAddDialog();
    await act(async () => {});
    expect(within(within(dialog).getByLabelText("Typ")).getAllByRole("option")).toHaveLength(4);
  });
});
