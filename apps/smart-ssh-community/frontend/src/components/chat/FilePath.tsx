import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { getServer } from "../../api/api";
import { filePathSegments } from "../../lib/hiddenChars";
import { isWindowsLike } from "../../lib/platform";
import { HiddenCharMark } from "./HiddenCharMark";

/** A drive (`C:\`) or UNC (`\\server`) path: absolute only for the local
 * server on Windows; on a remote server it is a relative file name. */
const WINDOWS_ABSOLUTE = /^([a-z]:[\\/]|\\\\)/i;

function useIsRelativePath(path: string, serverId: string): boolean {
  const windowsForm = WINDOWS_ABSOLUTE.test(path) && isWindowsLike();
  const [localServerId, setLocalServerId] = useState<string | null>(null);
  useEffect(() => {
    if (!windowsForm) return;
    let cancelled = false;
    getServer(serverId)
      .then((server) => {
        if (!cancelled && server.isLocal) setLocalServerId(serverId);
      })
      // The path stays flagged as relative: the cautious reading.
      .catch((err: unknown) => console.warn("get_server failed:", err));
    return () => {
      cancelled = true;
    };
  }, [windowsForm, serverId]);
  return !path.startsWith("/") && !(windowsForm && localServerId === serverId);
}

/**
 * The path of a file action, readable one-to-one (display only): letter case
 * stays, characters that would not be seen are highlighted marks, and a
 * relative path is flagged. Each segment is isolated left-to-right, so
 * right-to-left letters cannot swap segments; the clipping keeps stacked
 * combining marks inside the element.
 */
export function FilePath({ path, serverId }: { path: string; serverId: string }) {
  const { t } = useTranslation();
  const relative = useIsRelativePath(path, serverId);
  return (
    <>
      <bdi
        dir="ltr"
        data-testid="action-path"
        className="isolate min-w-0 overflow-hidden py-0.5 whitespace-pre-wrap break-all font-mono text-xs text-fg"
      >
        {filePathSegments(path).map((pieces, segment) => (
          // The path of a card never changes, so the position identifies the part.
          <bdi key={segment} dir="ltr">
            {pieces.map((piece, i) =>
              piece.marker ? <HiddenCharMark key={i} text={piece.text} /> : piece.text,
            )}
          </bdi>
        ))}
      </bdi>
      {relative && (
        <span data-testid="action-path-relative" className="text-xs text-warning-fg">
          {t("actionCard.relativePath")}
        </span>
      )}
    </>
  );
}
