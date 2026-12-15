import { confirm } from "@tauri-apps/plugin-dialog";

/** Texts of a confirmation dialog, already translated. */
export interface ConfirmTexts {
  title: string;
  message: string;
  okLabel: string;
  cancelLabel: string;
}

/**
 * Asks the user to confirm an action in a native dialog and resolves to `true`
 * only once they chose OK. Use this instead of `window.confirm` (the lint
 * configuration forbids it). If the dialog cannot be shown, this resolves to
 * `false`, so the action does not run.
 */
export async function confirmAction({ title, message, okLabel, cancelLabel }: ConfirmTexts): Promise<boolean> {
  try {
    return (await confirm(message, { title, kind: "warning", okLabel, cancelLabel })) === true;
  } catch (err) {
    console.error(err);
    return false;
  }
}
