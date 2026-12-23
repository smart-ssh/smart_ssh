import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { characterCount } from "../lib/passwordLength";
import type { StartupPromptAnswer, StartupPromptKind, StartupPromptRequest } from "../api/types";
import { Button, DialogFrame, Field, FIELD_CONTROL_CLASS } from "./ui";
import type { ButtonVariant } from "./ui";
import { TECHNICAL_INPUT_PROPS } from "../lib/technicalInputProps";

/** Spec 0101, A13: Mindestlänge des Master-Passworts.
 *
 * Das Backend prüft dieselbe Grenze und lehnt mit
 * `MASTER_PASSWORD_REJECTED` ab — diese hier ist die freundliche Hälfte
 * (der Knopf bleibt aus, statt den Nutzer erst abschicken zu lassen), nicht
 * die maßgebliche. */
const MINIMUM_PASSWORD_LENGTH = 12;

interface StartupPromptDialogProps {
  request: StartupPromptRequest;
  /** Schickt die Antwort ans Backend. `password`/`repeated` und die
   * Bestätigung der Warnung (A13/E10, Klarstellung 12) nur bei
   * `newMasterPassword`. */
  onAnswer: (
    answer: StartupPromptAnswer,
    password?: string,
    repeated?: string,
    warningConfirmed?: boolean,
  ) => void;
  /** Nur für `notice`: wegklicken, **ohne** eine Antwort zu schicken
   * (Klarstellung 10e — das Backend wartet dort auf keine). */
  onDismiss: () => void;
}

/** Welche Knöpfe eine Frageart zeigen darf, **in Anzeigereihenfolge**
 * (docs/ui-guidelines.md, Issue #408): Quit/Cancel zuerst, die
 * Hauptaktion zuletzt.
 *
 * Welche Knöpfe eine Frageart zeigen darf.
 *
 * **Die Liste ist eine Positivliste** (A3): Das Frontend bildet die Knöpfe
 * ab, die das Backend je Frageart vorsieht, und erfindet keine. Ein Knopf,
 * der hier nicht steht, erscheint nicht — und das Backend würde eine
 * erfundene Antwort ohnehin in „beenden" übersetzen
 * (`window_prompt::choice_for`). Doppelt, weil die Antwort über IPC geht.
 */
const ANSWERS_BY_KIND: Record<StartupPromptKind, StartupPromptAnswer[]> = {
  retryOrQuit: ["quit", "retry"],
  retrySkipOrQuit: ["quit", "continueWithoutMigration", "retry"],
  retrySetUpOrQuit: ["quit", "setUpMasterPassword", "retry"],
  startOverOrQuit: ["quit", "startOver"],
  newKeyOrQuit: ["quit", "generateNewKey"],
  convertOrQuit: ["quit", "convertAndContinue"],
  confirmStartOver: ["cancel", "confirm"],
  confirmNewKey: ["cancel", "confirm"],
  newMasterPassword: ["cancel", "confirm"],
  notice: [],
};

/** Die Wahlen, die Daten aufgeben oder einen neuen Schlüssel erzeugen (A3,
 * A5) — rot, damit sie sich vom Normalfall unterscheiden. */
const DESTRUCTIVE: ReadonlySet<StartupPromptAnswer> = new Set<StartupPromptAnswer>([
  "startOver",
  "generateNewKey",
  "continueWithoutMigration",
]);

/**
 * Spec 0101, §2 Frage 3: die Startdialoge **im Fenster** (D1–D4, die
 * zweiten Bestätigungen aus A5, die Eingabe eines neuen Master-Passworts
 * aus A13 und der Hinweis nach dem Umbenennen).
 *
 * **Titel und Text kommen fertig aus dem Backend** (`app_logic::
 * startup_choice_dialogs`): Sie nennen Dateinamen, die Ursache und den
 * nächsten Schritt, und sie entstehen in der Sprache, die der Start einmal
 * aus der Umgebung bestimmt hat (ADR 0095 §8). Hier stehen nur die
 * Knopfbeschriftungen — sonst gäbe es zwei Quellen für denselben Text.
 *
 * **Ein Hinweis wartet auf keine Antwort** (Klarstellung 10e): Bei `notice`
 * schickt „OK" **nichts** ans Backend; der Startablauf ist dort längst
 * weitergelaufen. Ein `answerStartupPrompt` darauf wäre eine Antwort ohne
 * Frage — und könnte im schlechtesten Fall die nächste, echte Frage
 * vorab beantworten.
 */
export function StartupPromptDialog({
  request,
  onAnswer,
  onDismiss,
}: StartupPromptDialogProps) {
  const { t } = useTranslation();
  // Klarstellung 10e, zweite Hälfte: **ein geöffnetes Passwortfeld ist
  // leer.** Das trägt der Aufrufer mit: Er gibt dem Dialog je Frage einen
  // neuen `key`, also entsteht dieser Zustand je Frage neu. Ein Passwort
  // aus einem früheren, abgebrochenen Versuch kann hier nicht stehen (und
  // das Backend leert seinen Platz zusätzlich selbst).
  const [password, setPassword] = useState("");
  const [repeated, setRepeated] = useState("");
  const [acknowledged, setAcknowledged] = useState(false);

  const wantsPassword = request.kind === "newMasterPassword";
  // Die zweite Bestätigung aus A5 gibt den vorhandenen Verlauf auf bzw.
  // erzeugt einen neuen Schlüssel — sie gehört zu den roten Knöpfen, auch
  // wenn die Antwort nur „confirm" heißt.
  const confirmIsDestructive =
    request.kind === "confirmStartOver" || request.kind === "confirmNewKey";
  const passwordIsUsable =
    characterCount(password) >= MINIMUM_PASSWORD_LENGTH && password === repeated && acknowledged;

  const answer = (choice: StartupPromptAnswer) => {
    if (choice === "confirm" && wantsPassword) {
      // Klarstellung 12: Das Häkchen reist mit — geprüft wird es im
      // Backend (`LossWarning`), der ausgegraute Knopf ist nur die
      // freundliche Hälfte.
      onAnswer(choice, password, repeated, acknowledged);
      return;
    }
    onAnswer(choice);
  };

  // Initial focus (docs/ui-guidelines.md): the first field of the password
  // form, otherwise the safest button (Cancel/Quit, or OK for a notice).
  // Dialogs that wait for a decision from the backend have no neutral way
  // to close, so Escape only acts where a "cancel" answer exists (or for a
  // notice, which waits for nothing).
  const passwordRef = useRef<HTMLInputElement>(null);
  const safeButtonRef = useRef<HTMLButtonElement>(null);
  const answers = ANSWERS_BY_KIND[request.kind];
  const escapeChoice: "dismiss" | "cancel" | null =
    request.kind === "notice" ? "dismiss" : answers.includes("cancel") ? "cancel" : null;
  const onEscape = () => {
    if (escapeChoice === "dismiss") onDismiss();
    else if (escapeChoice === "cancel") answer("cancel");
  };
  const isSafeButton = (choice: StartupPromptAnswer) =>
    choice === "quit" || choice === "cancel";
  const variantFor = (choice: StartupPromptAnswer): ButtonVariant =>
    DESTRUCTIVE.has(choice) || (choice === "confirm" && confirmIsDestructive)
      ? "danger"
      : isSafeButton(choice)
        ? "secondary"
        : "primary";

  const passwordTooShort =
    password.length > 0 && characterCount(password) < MINIMUM_PASSWORD_LENGTH;
  const passwordsDiffer = repeated.length > 0 && password !== repeated;

  return (
    // Issue #163 / Spec 0014, Abschnitt 5: Die Drag-Leiste liegt in
    // Titelleistenhöhe über dem Backdrop; `reserveTitlebar` hält dort den
    // Rand frei (`pt-13`), kein Knopf und keine Eingabe rückt darunter.
    <DialogFrame
      layer="app"
      size="sm"
      reserveTitlebar
      ticks="accent"
      title={request.title}
      onClose={onEscape}
      initialFocusRef={wantsPassword ? passwordRef : safeButtonRef}
      onSubmit={
        wantsPassword
          ? (e) => {
              e.preventDefault();
              if (passwordIsUsable) answer("confirm");
            }
          : undefined
      }
      actions={
        request.kind === "notice" ? (
          <Button ref={safeButtonRef} variant="primary" onClick={onDismiss}>
            {t("common.ok")}
          </Button>
        ) : (
          answers.map((choice) => (
            <Button
              key={choice}
              ref={isSafeButton(choice) ? safeButtonRef : undefined}
              variant={variantFor(choice)}
              type={choice === "confirm" && wantsPassword ? "submit" : "button"}
              onClick={choice === "confirm" && wantsPassword ? undefined : () => answer(choice)}
              disabled={choice === "confirm" && wantsPassword && !passwordIsUsable}
            >
              {t(`startup.answers.${choice}`)}
            </Button>
          ))
        )
      }
    >
      {/* `whitespace-pre-line`: Die Backend-Texte gliedern Ursache,
       * Datenpfad und nächsten Schritt in Zeilen (Spec 0059). */}
      <p className="whitespace-pre-line break-words text-fg-muted">{request.message}</p>

      {wantsPassword && (
        <div className="mt-4 space-y-3">
          <Field label={t("startup.newPasswordLabel")}>
            {(control) => (
              <input
                {...control}
                {...TECHNICAL_INPUT_PROPS}
                ref={passwordRef}
                type="password"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          <Field
            label={t("startup.repeatPasswordLabel")}
            error={
              passwordTooShort
                ? t("startup.passwordTooShort", { minimum: MINIMUM_PASSWORD_LENGTH })
                : passwordsDiffer
                  ? t("startup.passwordsDiffer")
                  : undefined
            }
          >
            {(control) => (
              <input
                {...control}
                {...TECHNICAL_INPUT_PROPS}
                type="password"
                value={repeated}
                onChange={(e) => setRepeated(e.target.value)}
                className={FIELD_CONTROL_CLASS}
              />
            )}
          </Field>
          {/* A13/E10: die Warnung mit ausdrücklicher Bestätigung — ohne
           * Passwort sind die Daten verloren, es gibt keine
           * Wiederherstellung. */}
          <label className="flex items-start gap-2 text-sm text-fg-soft">
            <input
              type="checkbox"
              checked={acknowledged}
              onChange={(e) => setAcknowledged(e.target.checked)}
              className="mt-1 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-fg"
            />
            {t("startup.noRecoveryWarning")}
          </label>
        </div>
      )}
    </DialogFrame>
  );
}
