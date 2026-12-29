/** Extension registry (Spec 0038, section 4; cleaned up in Spec 0045): holds
 * contributions to settings, document actions, server form sections and
 * settings tabs, group form sections, Manage views, the session header, the
 * chat composer, AI provider kinds and the first-run notice, instead of hard-wiring them into the
 * app components. This lets another edition's binary add contributions without
 * forking the community frontend components (the counterpart of `Wiring` on the
 * Rust side, see `crates/app-shell/src/wiring.rs`).
 *
 * Spec 0045, section 2: a registry slot exists only with a real, rendering
 * consumer. A slot without a renderer is dead vocabulary that silently hides
 * the feature relying on it; add one back together with its renderer.
 *
 * The registry is a plain module singleton, not a React context. Contributions
 * are normally registered as an import-time side effect (see
 * `registerBuiltinExtensions.ts`) before any component renders. A later
 * registration (e.g. after an async check) is also allowed: every slot is
 * covered by a `subscribe…` function (compatible with `useSyncExternalStore`) so that
 * already mounted UI picks up the new contribution. Each slot is built by
 * `createSlot`; the form, tab, header, Manage and AI provider slots share one
 * channel (`subscribeRegistry`). Registering the same `id`
 * again replaces the contribution.
 *
 * It lives as an ordinary module under `src/extensions/` rather than as the
 * separate package Spec 0038 section 4 sketches: a package boundary would need
 * a real npm workspace (hoisting, a single `react` copy to avoid "Invalid hook
 * call", CI and lockfile changes). */

import type { ComponentType, ReactNode } from "react";
import type { IconName } from "../components/ui/Icon";
import type { Entitlements, FeatureLockedPayload } from "./entitlements";

export interface SettingsSectionContribution {
  id: string;
  component: ComponentType;
  /** Text of the entry in the settings navigation: either plain display text
   * or an i18next key. The registry stays i18n-independent; whether `label` is
   * a key is decided at render time by `resolveSectionLabel`
   * (`lib/resolveSectionLabel.ts`) via `i18next.exists(label)`. Optional so that
   * existing registrations keep compiling; without it the nav shows the raw
   * `id` instead of dropping the section (Spec 0050). */
  label?: string;
  /** Optional icon for the narrow settings list; without it the list shows the generic `sliders` icon. */
  icon?: IconName;
  /** Optional target category. When set (e.g. `"data-backup"`), the
   * contribution is NOT a top-level category but renders as a section inside
   * that built-in category, after its built-in content. Without it the
   * contribution is a top-level category as before. */
  category?: string;
  /** Sort position among sections of the same `category` (ascending; ties
   * keep registration order). Default 0. Ignored without `category`. */
  order?: number;
}

/** Kontext, den `ChatPanel`s Dokument-Karte (Spec 0012) einer registrierten
 * [`DocumentAction`] beim Klick übergibt — Markdown-Inhalt + Titel, analog
 * zum bestehenden Markdown-Export-Button (Spec 0045, Abschnitt 3). */
export interface DocumentContext {
  contentMarkdown: string;
  title: string;
}

/** Andockpunkt für Aktionen an einem KI-generierten Dokument (Spec 0045),
 * gerendert neben dem bestehenden Markdown-Export-Button in `ChatPanel`s
 * Dokument-Karte. Bewusst entitlement-agnostisch — die Registry kennt kein
 * `Feature`/`Entitlements`, damit sie reiner Andockpunkt bleibt; ob eine
 * Aktion gesperrt ist, entscheidet der Registrierende über `disabled`/
 * `disabledReason`. */
export interface DocumentAction {
  id: string;
  label: string;
  onInvoke: (doc: DocumentContext) => void;
  disabled?: boolean;
  disabledReason?: string;
}

/** Props of the settings form of an AI provider kind contributed by the
 * embedding application. The form edits the kind's `extension_settings` JSON.
 * It never receives the credential: the API key field belongs to the dialog. */
export interface AiProviderKindFormProps {
  /** Current settings (`defaultSettings` for a new provider, the stored
   * settings when editing). */
  settings: unknown;
  /** Reports every change together with whether the settings are valid. The
   * dialog assumes `defaultSettings` are valid until the form reports
   * otherwise (call it on mount if they are not). Save is disabled while the
   * last report is invalid. */
  onChange: (settings: unknown, valid: boolean) => void;
  /** Whether the dialog edits a saved provider. */
  editing: boolean;
}

/** What a kind's `gate` decides for the current entitlements: usable,
 * absent from the "Add provider" type list, or listed but locked (choosing it
 * opens the feature-locked dialog instead of the form). */
export type AiProviderKindGateResult = "open" | "hidden" | { locked: FeatureLockedPayload };

/** An AI provider kind the embedding application contributes next to the
 * built-in ones (storage and factory live in the backend, `Wiring`). */
export interface AiProviderKindContribution {
  /** Kind id; the same id the backend registered. */
  id: string;
  /** Display name in the type list. */
  label: string;
  description?: string;
  /** Whether the dialog shows an API key field for this kind. */
  needsCredential: boolean;
  /** Settings of a new provider of this kind. */
  defaultSettings: unknown;
  /** Model the "Add provider" dialog prefills when the user picks this kind,
   * for kinds whose backing service chooses the model itself. The field stays
   * editable and required (it must hold a value); a stored provider keeps its
   * own model. Without it the field starts empty. */
  defaultModel?: string;
  SettingsForm: ComponentType<AiProviderKindFormProps>;
  /** Hides or locks the kind depending on the entitlements. Without it the
   * kind is always usable. Only applies to adding; existing configs stay
   * editable. */
  gate?: (entitlements: Entitlements) => AiProviderKindGateResult;
  /** Informational note the settings show directly below the risk-classifier
   * provider select while a provider of this kind is selected, e.g. to disclose
   * a data-flow property of the kind. A string is rendered as text, a component
   * gets the selected provider's id. Purely informational: it never changes
   * what can be selected or saved and is not used to decide anything. */
  roleNotice?: string | ComponentType<{ providerId: string }>;
}

/** Handler, den eine Erststart-Hinweis-Erweiterung über `onContinue`
 * anmeldet. Darf synchron oder asynchron sein; ein Wurf bzw. eine
 * Ablehnung wird protokolliert und blockiert nichts (Spec 0031,
 * Abschnitt 6). */
export type FirstRunNoticeContinueHandler = () => void | Promise<void>;

/** Kontext, den `FirstRunNoticeScreen` jeder registrierten Erweiterung
 * übergibt (Spec 0031, Abschnitt 6). Bewusst nur `onContinue`: Eine
 * Erweiterung sieht weder den Hinweistext noch die Pflicht-Checkbox noch,
 * ob "Weiter" aktiv ist, und kann nichts davon ändern. */
export interface FirstRunNoticeExtensionContext {
  /** Meldet einen Handler an, der genau einmal aufgerufen wird, nachdem
   * die Pflicht-Bestätigung gespeichert ist. Je Erweiterung gilt ein
   * Handler — ein erneuter Aufruf (z. B. bei jedem Render) ersetzt den
   * vorherigen, statt einen zweiten anzuhängen. */
  onContinue: (handler: FirstRunNoticeContinueHandler) => void;
}

/** Andockpunkt für optionale Inhalte im Erststart-Hinweis (Spec 0031,
 * Abschnitt 6; Registry-Regeln aus Spec 0045). Gerendert in
 * `FirstRunNoticeScreen`, je Erweiterung in einem eigenen, abgesetzten
 * Bereich unter der Pflicht-Bestätigung, aufsteigend nach `order`.
 *
 * **Regel für Autoren:** Jedes optionale Element (Checkbox, Feld, …) ist
 * beim Anzeigen aus bzw. leer. Nichts darf vorausgewählt sein — der
 * Nutzer entscheidet sich aktiv dafür, wie bei der Pflicht-Checkbox. */
export interface FirstRunNoticeExtension {
  id: string;
  order: number;
  Component: ComponentType<FirstRunNoticeExtensionContext>;
}

/** Spec 0038, Abschnitt 4: Kontext für einen Abschnitt im Server-Formular.
 * `serverId` ist immer gesetzt — für einen neuen, ungespeicherten Server
 * wird kein Abschnitt gerendert. `dirty` ist `true`, solange das Formular
 * ungespeicherte Änderungen hat. */
export interface ServerFormSectionContext {
  serverId: string;
  dirty: boolean;
}

/** Built-in tabs of the server settings (issue #608). */
export type ServerFormTabId = "general" | "connection" | "security" | "notes";

export interface ServerFormSectionContribution {
  id: string;
  /** Built-in tab the section is rendered at the bottom of. Default
   * `"general"`. */
  tab?: ServerFormTabId;
  component: ComponentType<ServerFormSectionContext>;
}

/** An extension's own tab in the
 * settings of a saved server. `label` is plain text or an i18n key (like
 * settings sections). The component only gets the server id. */
export interface ServerSettingsTabContribution {
  id: string;
  label: string;
  order?: number;
  component: ComponentType<{ serverId: string }>;
}

/** A small item in the header of a
 * connected (non-MCP) session, between the status and the reconnect /
 * Disconnect controls. The component gets ids only (no credentials, no
 * message content). `chatSessionId` is `null` for the local pseudo-server
 * and no-persist sessions. */
export interface SessionHeaderItemContribution {
  id: string;
  order?: number;
  component: ComponentType<{
    runtimeSessionId: string;
    serverId: string;
    chatSessionId: string | null;
  }>;
}

/** Kontext für einen Abschnitt im Gruppen-Formular (nur bestehende Gruppen). */
export interface GroupFormSectionContext {
  groupId: string;
  dirty: boolean;
}

export interface GroupFormSectionContribution {
  id: string;
  component: ComponentType<GroupFormSectionContext>;
}

/** Eigene Ansicht im Verwalten-Tab: erscheint als zusätzlicher Eintrag
 * unterhalb des Server-Baums in der Seitenleiste. `label` ist ein fester
 * Text oder ein i18next-Schlüssel (wie bei Settings-Abschnitten), `icon`
 * ein beliebiges React-Element (dekorativ). */
export interface ManageViewContribution {
  id: string;
  label: string;
  icon?: ReactNode;
  component: ComponentType;
}

/** Ein ausstehender Anhang im Eingabefeld.
 * Nur eine undurchsichtige `id` — nie ein Dateipfad im Webview. */
export interface ComposerAttachment {
  id: string;
  name: string;
  size: number;
  kind: "text" | "image" | "pdf";
  /** Zeigt am Chip den Hinweis „unredigiert gesendet". */
  unredactedHint?: boolean;
}

/** Was eine Composer-Aktion/ein Drop-Handler beim Aufruf bekommt. */
export interface ComposerContext {
  sessionId: string;
  addAttachment: (attachment: ComposerAttachment) => void;
  removeAttachment: (id: string) => void;
}

/** Andockpunkt neben dem Senden-Button des Chat-Eingabefelds (Spec 0110).
 * Wie `DocumentAction` entitlement-agnostisch: Sperrzustand über
 * `disabled`/`disabledReason`. `icon` ist ein beliebiges React-Element. */
export interface ComposerAction {
  id: string;
  label: string;
  icon: ReactNode;
  onInvoke: (ctx: ComposerContext) => void | Promise<void>;
  disabled?: boolean;
  disabledReason?: string;
}

/** Wird bei einem nativen Ablegen von Dateien auf den Chat aufgerufen. Das
 * Webview reicht keine Pfade weiter; der Handler holt sie im Backend ab
 * (ADR 0113). */
export type ComposerDropHandler = (ctx: ComposerContext) => void | Promise<void>;

/** One notification channel: a listener set that several slots can share.
 * Listeners are compatible with `useSyncExternalStore`. */
interface Channel {
  subscribe: (listener: () => void) => () => void;
  notify: () => void;
}

function createChannel(): Channel {
  const listeners = new Set<() => void>();
  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    notify() {
      // Copy so that a listener may unsubscribe during the call.
      for (const listener of Array.from(listeners)) listener();
    },
  };
}

/** One registry slot: the contributions by id, a cached snapshot and the
 * channel it notifies. */
interface Slot<T> {
  /** Adds or replaces (same `id`) a contribution and notifies. */
  set: (id: string, value: T) => void;
  /** Removes a contribution and notifies; unknown id: no-op. */
  delete: (id: string) => void;
  /** Same array reference between two changes (safe as `getSnapshot`);
   * do not mutate. */
  list: () => T[];
  /** Removes everything and notifies (tests). */
  clear: () => void;
  subscribe: Channel["subscribe"];
}

/** Creates a slot. Map insertion order is the registration order (a replace
 * keeps its position); `compare` re-sorts the snapshot, and since
 * `Array.prototype.sort` is stable, equal elements keep that order. Slots
 * given the same `channel` notify the same listeners; without one the slot
 * has its own. */
function createSlot<T>(
  options: { compare?: (a: T, b: T) => number; channel?: Channel } = {},
): Slot<T> {
  const items = new Map<string, T>();
  const channel = options.channel ?? createChannel();
  let snapshot: T[] = [];
  const changed = (): void => {
    snapshot = Array.from(items.values());
    if (options.compare) snapshot.sort(options.compare);
    channel.notify();
  };
  return {
    set(id, value) {
      items.set(id, value);
      changed();
    },
    delete(id) {
      if (items.delete(id)) changed();
    },
    list: () => snapshot,
    clear() {
      items.clear();
      changed();
    },
    subscribe: channel.subscribe,
  };
}

const byOrder = (a: { order?: number }, b: { order?: number }): number =>
  (a.order ?? 0) - (b.order ?? 0);

const settingsSections = createSlot<SettingsSectionContribution>();
const documentActions = createSlot<DocumentAction>();
const firstRunNoticeExtensions = createSlot<FirstRunNoticeExtension>({
  // Equal `order` falls back to `id`, so the order does not depend on import order.
  compare: (a, b) => a.order - b.order || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
});

// Server/group form sections, server settings tabs, session header items,
// Manage views and AI provider kinds share one notification channel
// (`subscribeRegistry`), so that a later registration appears without a reload.
const registryChannel = createChannel();
const serverFormSections = createSlot<ServerFormSectionContribution>({ channel: registryChannel });
const serverSettingsTabs = createSlot<ServerSettingsTabContribution>({
  compare: byOrder,
  channel: registryChannel,
});
const sessionHeaderItems = createSlot<SessionHeaderItemContribution>({
  compare: byOrder,
  channel: registryChannel,
});
const groupFormSections = createSlot<GroupFormSectionContribution>({ channel: registryChannel });
const manageViews = createSlot<ManageViewContribution>({ channel: registryChannel });
const aiProviderKinds = createSlot<AiProviderKindContribution>({ channel: registryChannel });

// Composer actions and drop handlers share the channel of `subscribeComposer`.
const composerChannel = createChannel();
const composerActions = createSlot<ComposerAction>({ channel: composerChannel });
const composerDropHandlers = createSlot<ComposerDropHandler>({ channel: composerChannel });

/** Registriert (bzw. ersetzt bei gleicher `id`, z. B. bei einem
 * Hot-Module-Reload) einen Settings-Abschnitt. */
export function registerSettingsSection(section: SettingsSectionContribution): void {
  settingsSections.set(section.id, section);
}

/** Removes a settings section; no-op for an unknown `id`. */
export function unregisterSettingsSection(id: string): void {
  settingsSections.delete(id);
}

/** Sections registered for the given built-in category, sorted by `order`
 * (stable). */
export function listSettingsSectionsForCategory(
  category: string,
): SettingsSectionContribution[] {
  return settingsSections
    .list()
    .filter((s) => s.category === category)
    .map((s, i) => ({ s, i }))
    .sort((a, b) => byOrder(a.s, b.s) || a.i - b.i)
    .map(({ s }) => s);
}

/** Subscribes a listener that runs after every change of the settings
 * sections (register, replace, remove, clear). Returns the unsubscribe
 * function. */
export function subscribeSettingsSections(listener: () => void): () => void {
  return settingsSections.subscribe(listener);
}

/** Registers (or replaces, same `id`) a document action (Spec 0045),
 * rendered in the chat panel's document card next to the Markdown export.
 * Subscribers are notified. */
export function registerDocumentAction(action: DocumentAction): void {
  documentActions.set(action.id, action);
}

/** Removes a document action and notifies subscribers. Unknown id: no-op. */
export function unregisterDocumentAction(id: string): void {
  documentActions.delete(id);
}

/** Subscribes to changes of the document actions; returns the unsubscribe
 * function. Compatible with `useSyncExternalStore`. */
export function subscribeDocumentActions(listener: () => void): () => void {
  return documentActions.subscribe(listener);
}

/** Registrierte Settings-Abschnitte. Zwischen zwei Änderungen dieselbe
 * Array-Referenz (nicht verändern). */
export function listSettingsSections(): SettingsSectionContribution[] {
  return settingsSections.list();
}

/** Registered document actions. The list is reactive (see
 * `subscribeDocumentActions`); the same array reference is returned
 * until the next change (do not mutate). */
export function listDocumentActions(): DocumentAction[] {
  return documentActions.list();
}

/** Registers (or replaces, same `id`) a first-run notice extension
 * (Spec 0031, section 6). Subscribers are notified. */
export function registerFirstRunNoticeExtension(extension: FirstRunNoticeExtension): void {
  firstRunNoticeExtensions.set(extension.id, extension);
}

/** Removes a first-run notice extension and notifies subscribers. Unknown
 * id: no-op. */
export function unregisterFirstRunNoticeExtension(id: string): void {
  firstRunNoticeExtensions.delete(id);
}

/** Subscribes to changes of the first-run notice extensions; returns the
 * unsubscribe function. Compatible with `useSyncExternalStore`. */
export function subscribeFirstRunNoticeExtensions(listener: () => void): () => void {
  return firstRunNoticeExtensions.subscribe(listener);
}

/** Registrierte Erststart-Hinweis-Erweiterungen, aufsteigend nach `order`;
 * bei gleichem `order` nach `id`, damit die Reihenfolge nicht von der
 * Import-Reihenfolge abhängt. Zwischen zwei Änderungen dieselbe
 * Array-Referenz (nicht verändern). */
export function listFirstRunNoticeExtensions(): FirstRunNoticeExtension[] {
  return firstRunNoticeExtensions.list();
}

/** Subscribes to changes of the server form sections, server settings tabs,
 * group form sections, session header items, Manage views and AI provider
 * kinds; returns the unsubscribe function. The listener runs on every
 * register, replace and remove of any of these slots. The other slots (settings
 * sections, document actions, …) have their own `subscribe…` functions. */
export function subscribeRegistry(listener: () => void): () => void {
  return registryChannel.subscribe(listener);
}

/** Registriert (bzw. ersetzt bei gleicher `id`) einen Abschnitt im
 * Server-Formular (normale Server und lokaler Pseudo-Server). Ob er
 * gesperrt ist, entscheidet der Registrierende in der Komponente (die
 * Registry kennt keine Entitlements, s. `DocumentAction`). */
export function registerServerFormSection(section: ServerFormSectionContribution): void {
  serverFormSections.set(section.id, section);
}

/** Registers (or replaces, same `id`) a tab in the server settings. */
export function registerServerSettingsTab(tab: ServerSettingsTabContribution): void {
  serverSettingsTabs.set(tab.id, tab);
}

/** Removes a server settings tab; unknown id: no-op. */
export function unregisterServerSettingsTab(id: string): void {
  serverSettingsTabs.delete(id);
}

/** Registers (or replaces, same `id`) an item in the session header. */
export function registerSessionHeaderItem(item: SessionHeaderItemContribution): void {
  sessionHeaderItems.set(item.id, item);
}

/** Removes a session header item; unknown id: no-op. */
export function unregisterSessionHeaderItem(id: string): void {
  sessionHeaderItems.delete(id);
}

/** Registers (or replaces, same `id`) a section in the group form. */
export function registerGroupFormSection(section: GroupFormSectionContribution): void {
  groupFormSections.set(section.id, section);
}

/** Registers (or replaces, same `id`) a view in the Manage tab. */
export function registerManageView(view: ManageViewContribution): void {
  manageViews.set(view.id, view);
}

/** Removes a Manage view and notifies registry subscribers. Unknown id: no-op. */
export function unregisterManageView(id: string): void {
  manageViews.delete(id);
}

/** Registers (or replaces, same `id`) an AI provider kind. Shares the
 * notification channel of `subscribeRegistry`. */
export function registerAiProviderKind(kind: AiProviderKindContribution): void {
  aiProviderKinds.set(kind.id, kind);
}

/** Registered AI provider kinds in registration order; same array reference
 * between two changes. */
export function listAiProviderKinds(): AiProviderKindContribution[] {
  return aiProviderKinds.list();
}

/** Slot lists of `subscribeRegistry`: the same array reference between two
 * changes (do not mutate). */
export function listServerFormSections(): ServerFormSectionContribution[] {
  return serverFormSections.list();
}
export function listServerSettingsTabs(): ServerSettingsTabContribution[] {
  return serverSettingsTabs.list();
}
export function listSessionHeaderItems(): SessionHeaderItemContribution[] {
  return sessionHeaderItems.list();
}
export function listGroupFormSections(): GroupFormSectionContribution[] {
  return groupFormSections.list();
}
export function listManageViews(): ManageViewContribution[] {
  return manageViews.list();
}

/** Nur für Tests: setzt die Registry zwischen Testfällen zurück, damit
 * Registrierungen aus einem Test nicht in den nächsten durchsickern. */
export function resetRegistryForTests(): void {
  settingsSections.clear();
  documentActions.clear();
  firstRunNoticeExtensions.clear();
  serverFormSections.clear();
  serverSettingsTabs.clear();
  sessionHeaderItems.clear();
  groupFormSections.clear();
  manageViews.clear();
  aiProviderKinds.clear();
}

/** Registriert (bzw. ersetzt bei gleicher `id`) eine Composer-Aktion
 * (Spec 0110). Die Community Edition registriert keine. */
export function registerComposerAction(action: ComposerAction): void {
  composerActions.set(action.id, action);
}

/** Removes a composer action and notifies composer subscribers. Unknown id: no-op. */
export function unregisterComposerAction(id: string): void {
  composerActions.delete(id);
}

/** Registriert (bzw. ersetzt bei gleicher `id`) einen Drop-Handler für
 * Dateien, die auf den Chat gezogen werden. */
export function registerComposerDropHandler(id: string, handler: ComposerDropHandler): void {
  composerDropHandlers.set(id, handler);
}

/** Entfernt einen Drop-Handler und benachrichtigt Abonnenten. Eine unbekannte
 * `id` ist ein No-op. */
export function unregisterComposerDropHandler(id: string): void {
  composerDropHandlers.delete(id);
}

/** Composer-Aktionen in Registrierungsreihenfolge; zwischen zwei Änderungen
 * dieselbe Array-Referenz (taugt als `getSnapshot`). */
export function listComposerActions(): ComposerAction[] {
  return composerActions.list();
}

/** Registrierte Drop-Handler; stabile Referenz wie oben. */
export function listComposerDropHandlers(): ComposerDropHandler[] {
  return composerDropHandlers.list();
}

/** Subscribes to changes of composer actions and drop handlers; returns the unsubscribe function. */
export function subscribeComposer(listener: () => void): () => void {
  return composerChannel.subscribe(listener);
}

/** Nur für Tests. */
export function resetComposerRegistryForTests(): void {
  composerActions.clear();
  composerDropHandlers.clear();
}
