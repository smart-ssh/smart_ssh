import { useState } from "react";
import { useTranslation } from "react-i18next";
import { deleteServer } from "../../api/api";
import { commandErrorText } from "../../api/errorCodes";
import type { DeleteServerResult } from "../../api/types";

interface Options {
  /** `null` = the server is not saved yet (nothing to delete). */
  serverId: string | null;
  setError: (message: string | null) => void;
  onDeleted: () => void;
}

/** Two-step delete of the server form (Spec 0046, Fund 1): the first call
 * (`confirm: false`) only returns the preview, the second one deletes.
 * `onDeleted` runs right after a delete without leftover secrets; with
 * leftovers it runs only when the notice is dismissed
 * (`dismissLeftoverSecrets`). */
export function useServerDelete({ serverId, setError, onDeleted }: Options) {
  const { t } = useTranslation();
  const [deleting, setDeleting] = useState(false);
  const [deletePreview, setDeletePreview] = useState<DeleteServerResult | null>(null);
  // Spec 0071, A17: the server is deleted, but at least one secret could not
  // be removed from the keychain. The entries are now orphaned (the server id
  // no longer exists); the user must learn that before the form closes.
  const [secretsLeftBehind, setSecretsLeftBehind] = useState<string[] | null>(null);

  const handleDeleteClick = async () => {
    if (!serverId) return;
    setError(null);
    try {
      setDeletePreview(await deleteServer(serverId, false));
    } catch (err) {
      setError(commandErrorText(t, err));
    }
  };

  /** Dismisses the leftover-secrets notice; the server is gone, so the form closes. */
  const dismissLeftoverSecrets = () => {
    setSecretsLeftBehind(null);
    onDeleted();
  };

  const handleConfirmDelete = async () => {
    if (!serverId) return;
    setDeleting(true);
    setError(null);
    try {
      const result = await deleteServer(serverId, true);
      // Spec 0071, A17: with leftovers, do not close silently — that would
      // signal a clean success; `onDeleted` waits for the notice to be dismissed.
      if (result.secretsLeftBehind.length > 0) {
        setDeletePreview(null);
        setSecretsLeftBehind(result.secretsLeftBehind);
        return;
      }
      onDeleted();
    } catch (err) {
      setError(commandErrorText(t, err));
    } finally {
      setDeleting(false);
    }
  };

  return {
    deleting,
    deletePreview,
    secretsLeftBehind,
    setDeletePreview,
    dismissLeftoverSecrets,
    handleDeleteClick,
    handleConfirmDelete,
  };
}
