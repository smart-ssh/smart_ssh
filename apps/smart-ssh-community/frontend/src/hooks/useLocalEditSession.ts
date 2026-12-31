import { useCallback, useEffect, useRef, useState } from "react";
import i18next from "i18next";
import { detectFallbackPlatform, platformCapabilities } from "../lib/platform";
import {
  closeEditSession,
  commandErrorCode,
  commandErrorMessage,
  localFileMtime,
  openEditCopy,
  readLocalTextPreview,
  sftpOpenForEditing,
  sftpReadText,
  sftpStat,
  sftpOverwritePreview,
  sftpUpload,
} from "../api/api";
import { translateErrorCode } from "../api/errorCodes";
import {
  type FileTypeAppSettings,
  loadFileTypeApps,
} from "../settings/fileTypeSettings";
import { classifyPreviewReadFailure, type PreviewReadFailure } from "../lib/previewReadFailure";
import type { RemoteEntryDto, ConfirmedOverwriteDto } from "../api/types";

/** Spec 0054, Teil 4: wie oft auf eine lokale Änderung der Bearbeitungskopie
 * geprüft wird. Ein Sekundenwert im niedrigen einstelligen Bereich ist für
 * eine EINE aktiv beobachtete Datei unauffällig — kein Grund, dafür einen
 * nativen Dateisystem-Watcher einzuführen (s. `crate::commands`-
 * Moduldoc-Kommentar zu `sftp_open_for_editing` für die volle Begründung). */
const POLL_INTERVAL_MS = 2000;

export type LocalEditStatus = "editing" | "changed" | "uploading";

export interface LocalEditSessionState {
  entry: RemoteEntryDto;
  localPath: string;
  status: LocalEditStatus;
  error: string | null;
  /** Spec 0067, A5: Ziel-Nutzer, wenn im erhöhten Modus geöffnet (sonst
   * `null`) → wird nur über den erhöhten Kanal wieder hochgeladen. Ist der
   * inzwischen weg, scheitert der Upload mit einer Meldung — nie still als
   * normaler Nutzer. */
  elevatedUser: string | null;
}

export interface UploadOffer {
  localText: string | null;
  localSize: number;
  remoteText: string | null;
  /** Issue #655: why `remoteText` is `null` (`null` if it is not). */
  remoteReadFailure: PreviewReadFailure | null;
  /** `true`, wenn sich die Remote-Datei laut `modified`-Zeitstempel seit
   * dem Download für diese Bearbeitung geändert hat — Spec 0054, Teil 4,
   * Punkt 5: "Warnung vor dem Überschreiben (Datenverlust vermeiden)".
   * Konservativ `true`, wenn einer der beiden Zeitstempel fehlt (nie
   * stillschweigend als "unverändert" werten, wenn es nicht sicher
   * feststellbar ist). */
  remoteChangedSinceDownload: boolean;
  /** Issue #2275: shown in the dialog and sent with the upload. */
  overwrite: ConfirmedOverwriteDto;
}

/** Whether `text` has only ASCII characters (an extension outside ASCII is
 * folded differently by the system and the backend). */
function isAscii(text: string): boolean {
  // eslint-disable-next-line no-control-regex
  return /^[\x00-\x7f]*$/.test(text);
}

/**
 * Spec 0054, Teil 4: "Lokal öffnen → bearbeiten → Upload anbieten". Hält
 * genau EINE aktive Bearbeitung gleichzeitig (bewusste Vereinfachung — der
 * Nutzer bearbeitet praktisch nie mehrere Dateien parallel über denselben
 * Flow; ein zweiter "Lokal öffnen"-Klick während eine Bearbeitung bereits
 * läuft beendet die alte zuerst, s. `startEditing`).
 */
export function useLocalEditSession(sessionId: string) {
  const [session, setSession] = useState<LocalEditSessionState | null>(null);
  const lastSeenMtimeRef = useRef<string | null>(null);
  const remoteModifiedAtDownloadRef = useRef<string | null>(null);
  const pollTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const stopPolling = useCallback(() => {
    if (pollTimerRef.current !== null) {
      clearInterval(pollTimerRef.current);
      pollTimerRef.current = null;
    }
  }, []);

  // On unmount (the user closes the file browser tab without ending the flow)
  // only the polling stops. The edit copy itself is removed when the backend's
  // `disconnect()` cleans up this session's whole edit temp folder.
  useEffect(() => stopPolling, [stopPolling]);

  const poll = useCallback(
    (localPath: string) => {
      localFileMtime(sessionId, localPath)
        .then((mtime) => {
          if (mtime !== null && mtime !== lastSeenMtimeRef.current) {
            setSession((prev) => (prev ? { ...prev, status: "changed" } : prev));
          }
        })
        .catch((err) => console.warn("Konnte lokale Änderungszeit nicht abfragen:", err));
    },
    [sessionId],
  );

  const startEditing = useCallback(
    // Downloads the edit copy (as `elevatedUser` if set), opens it in the
    // external program where the platform has one, and starts polling it.
    // Rejects when download or open fails.
    async (entry: RemoteEntryDto, elevatedUser: string | null = null) => {
      // Ein bereits laufender Flow wird zuerst sauber beendet (s.
      // Moduldoc-Kommentar — nur eine aktive Bearbeitung gleichzeitig).
      if (session) {
        stopPolling();
        closeEditSession(sessionId, session.localPath).catch(() => {});
      }

      // Errors are rethrown for the caller to show (this hook stays UI-free,
      // see `buildUploadOffer`). But once the download succeeded, a later
      // failure (e.g. `openPath`: program not found) must remove the already
      // downloaded temp copy: without session state nothing could trigger
      // `close_edit_session` for it afterwards.
      const editSession = await sftpOpenForEditing(sessionId, entry.path, elevatedUser);
      try {
        remoteModifiedAtDownloadRef.current = editSession.remoteModified;

        // Issue #679: no external program on Android — the panel shows the
        // app's own editor on the edit copy instead.
        if (platformCapabilities(detectFallbackPlatform()).externalEditor) {
          // Spec 0054, Teil 4: a type the system would run, install or follow
          // never goes to its default application — only to one the user set
          // for that type. The backend decides and picks the program from the
          // settings itself; this check only words the message. A program
          // type is looked up under the extension the backend reported
          // (trailing dots or spaces already dropped).
          if (editSession.programType) {
            const apps: FileTypeAppSettings = await loadFileTypeApps().catch(() => ({}));
            // An extension outside ASCII is folded differently by the system
            // and the backend, so no program can be set for it: refuse
            // without pointing to a setting that cannot help.
            if (!isAscii(editSession.programType)) {
              throw new Error(i18next.t("fileToasts.programTypeNotOpenedNoApp"));
            }
            if (!apps[editSession.programType]?.trim()) {
              throw new Error(
                i18next.t("fileToasts.programTypeNotOpened", { extension: editSession.programType }),
              );
            }
          }
          await openEditCopy(sessionId, editSession.localPath);
        }

        lastSeenMtimeRef.current = await localFileMtime(sessionId, editSession.localPath);

        setSession({
          entry,
          localPath: editSession.localPath,
          status: "editing",
          error: null,
          elevatedUser,
        });
        stopPolling();
        pollTimerRef.current = setInterval(() => poll(editSession.localPath), POLL_INTERVAL_MS);
      } catch (err) {
        closeEditSession(sessionId, editSession.localPath).catch(() => {});
        throw err;
      }
    },
    [poll, session, sessionId, stopPolling],
  );

  /** Spec 0054, Teil 4, Punkt 5: baut die Upload-Angebot-Daten (lokaler +
   * Remote-Inhalt für die Diff-Vorschau, plus die
   * Remote-Änderungs-Konflikt-Prüfung) — zeigt selbst keinen Dialog, das
   * übernimmt der Aufrufer (`useLocalEditFlow`), damit dieser Hook UI-frei
   * bleibt. */
  const buildUploadOffer = useCallback(
    async (asUser?: string | null): Promise<UploadOffer | null> => {
    if (!session) return null;
    // Issue #656: `asUser` is the identity the user explicitly chose for this
    // upload (see `confirmUpload`); `undefined` keeps the session's own.
    const user = asUser === undefined ? session.elevatedUser : asUser;
    // Issue #2275: first, and alone: it refuses what is never overwritten.
    const overwrite = (await sftpOverwritePreview(sessionId, session.entry.path, user)) ?? {
      linkTarget: null,
      inPlace: false,
    };
    const [localPreview, remoteEntry, remoteRead] = await Promise.all([
      readLocalTextPreview(sessionId, session.localPath),
      sftpStat(sessionId, session.entry.path, user).catch(() => null),
      sftpReadText(sessionId, session.entry.path, user).then(
        (text) => ({ text, failure: null as PreviewReadFailure | null }),
        (err) => ({ text: null as string | null, failure: classifyPreviewReadFailure(err) }),
      ),
    ]);
    const remoteText = remoteRead.text;
    const remoteModifiedNow = remoteEntry?.modified ?? null;
    const baseline = remoteModifiedAtDownloadRef.current;
    // Explicit null checks instead of a plain `!==`: that yields `false` when
    // BOTH sides are `null` (server without `modified`, or `sftpStat` failed
    // above) - exactly the case where nothing could be checked and the file
    // must never count as unchanged (Spec 0054, part 4, point 5).
    const remoteChangedSinceDownload =
      baseline === null || remoteModifiedNow === null || remoteModifiedNow !== baseline;
    return {
      localText: localPreview.text,
      localSize: localPreview.size,
      remoteText,
      remoteReadFailure: remoteRead.failure,
      remoteChangedSinceDownload,
      overwrite,
    };
    },
    [session, sessionId],
  );

  /** Liefert `null` bei Erfolg, sonst die Fehlermeldung (Spec 0067, Teil B:
   * der Aufrufer zeigt daraus eine Meldung). */
  const confirmUpload = useCallback(
    async (overwrite: ConfirmedOverwriteDto, asUser?: string | null): Promise<string | null> => {
    if (!session) return null;
    // Issue #656: after an identity change the caller passes the CURRENT
    // identity explicitly (the "Upload as <user>" click). Without it the
    // session's old identity is sent and the backend refuses on a mismatch.
    const user = asUser === undefined ? session.elevatedUser : asUser;
    // Issue #655: a retry replaces the previous error, it never stacks.
    setSession((prev) => (prev ? { ...prev, status: "uploading", error: null } : prev));
    try {
      // The user saw the preview of this overwrite (Issue #2270).
      await sftpUpload(sessionId, session.localPath, session.entry.path, user, overwrite);
      const uploadedMtime = await localFileMtime(sessionId, session.localPath);
      lastSeenMtimeRef.current = uploadedMtime;
      remoteModifiedAtDownloadRef.current = await sftpStat(sessionId, session.entry.path, user)
        .then((e) => e.modified)
        .catch(() => remoteModifiedAtDownloadRef.current);
      // The edit session now belongs to the identity it was uploaded with.
      setSession((prev) =>
        prev ? { ...prev, status: "editing", error: null, elevatedUser: user } : prev,
      );
      return null;
    } catch (err) {
      const message = translateErrorCode(
        (key, options) => i18next.t(key, options),
        commandErrorCode(err),
        commandErrorMessage(err),
      );
      setSession((prev) => (prev ? { ...prev, status: "changed", error: message } : prev));
      return message;
    }
    },
    [session, sessionId],
  );

  /** "Später" — die Änderung wird nicht jetzt hochgeladen, der Watcher
   * beobachtet weiter (nächste Änderung fragt erneut). */
  const dismissChange = useCallback(() => {
    if (!session) return;
    localFileMtime(sessionId, session.localPath).then((mtime) => {
      lastSeenMtimeRef.current = mtime;
    });
    setSession((prev) => (prev ? { ...prev, status: "editing", error: null } : prev));
  }, [session, sessionId]);

  /** Stops polling, removes the edit copy and clears the session. */
  const endSession = useCallback(() => {
    if (!session) return;
    stopPolling();
    closeEditSession(sessionId, session.localPath).catch((err) =>
      console.warn("Konnte Temp-Datei nicht aufräumen:", err),
    );
    setSession(null);
  }, [session, sessionId, stopPolling]);

  return { session, startEditing, buildUploadOffer, confirmUpload, dismissChange, endSession };
}
