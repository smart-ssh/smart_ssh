import { useTranslation } from "react-i18next";
import { type RemoteEntryDto } from "../../api/types";
import { Menu, MenuItem, MenuSeparator } from "../ui";
import { currentCaps, findMenuTrigger, focusMenuTrigger } from "./shared";

type MenuKey =
  | "download" | "downloadTo" | "copyContent" | "copyFile" | "openLocally" | "copyPath"
  | "properties" | "refresh" | "chmod" | "chown" | "rename" | "cut" | "delete";

/** Spec 0054, Teil 1: the ONE action list rendered by both the three-dot menu
 * and the context menu (right click) — "both ways show the same actions".
 * `point` (context menu) or the entry's ⋮ button anchors it; `className` only
 * positions it. Read-only/local actions come first (download, copy, open
 * locally, properties, refresh), then, after a separator, the actions that
 * change the server (chmod, chown, rename, cut, delete). Items depend on
 * platform capabilities and on whether the entry is a directory. */
export function FileEntryMenu({
  entry,
  narrow,
  className,
  point,
  onClose,
  onOpenLocally,
  onDownloadDefault,
  onDownloadChoose,
  onCopyContent,
  onCopyFile,
  onCopyPath,
  onShowProperties,
  onRefresh,
  onRename,
  onCut,
  onChmod,
  onChown,
  onDelete,
}: {
  entry: RemoteEntryDto;
  /** Issue #584: render as a bottom sheet across the viewport width. */
  narrow: boolean;
  className: string;
  /** Context menu: opens at this viewport point; otherwise anchored to the ⋮ button. */
  point?: { x: number; y: number };
  onClose: () => void;
  onOpenLocally: (entry: RemoteEntryDto) => void;
  onDownloadDefault: (entry: RemoteEntryDto) => void;
  onDownloadChoose: (entry: RemoteEntryDto) => void;
  onCopyContent: (entry: RemoteEntryDto) => void;
  onCopyFile: (entry: RemoteEntryDto) => void;
  onCopyPath: (entry: RemoteEntryDto) => void;
  onShowProperties: (entry: RemoteEntryDto) => void;
  onRefresh: () => void;
  onRename: (entry: RemoteEntryDto) => void;
  onCut: (entry: RemoteEntryDto) => void;
  onChmod: (entry: RemoteEntryDto) => void;
  onChown: (entry: RemoteEntryDto) => void;
  onDelete: (entry: RemoteEntryDto) => void;
}) {
  const caps = currentCaps();
  const { t } = useTranslation();
  // The menu unmounts when an action runs. Focus the ⋮ button first, so a
  // dialog opened by the action remembers it and gives focus back on close.
  const act = (fn: () => void) => () => {
    focusMenuTrigger(entry.path);
    fn();
  };
  const item = (key: MenuKey, onClick: () => void, danger = false) => (
    <MenuItem narrow={narrow} danger={danger} onClick={onClick}>
      {t(`fileBrowser.menu.${key}`)}
    </MenuItem>
  );
  return (
    <Menu
      label={entry.name}
      anchor={() => point ?? findMenuTrigger(entry.path)}
      onClose={onClose}
      returnFocusTo={point ? undefined : () => findMenuTrigger(entry.path)}
      narrow={narrow}
      align={point ? "start" : "end"}
      gap={point ? 0 : 4}
      className={`${className.replace(/^fixed\s*/, "")} w-52`.trim()}
    >
      {item("download", act(() => onDownloadDefault(entry)))}
      {(caps.folderPicker || !entry.isDir) && item("downloadTo", act(() => onDownloadChoose(entry)))}
      {!entry.isDir && item("copyContent", act(() => onCopyContent(entry)))}
      {!entry.isDir && caps.fileClipboard && item("copyFile", act(() => onCopyFile(entry)))}
      {!entry.isDir && item("openLocally", act(() => onOpenLocally(entry)))}
      {item("copyPath", act(() => onCopyPath(entry)))}
      {item("properties", act(() => onShowProperties(entry)))}
      {item("refresh", act(onRefresh))}
      <MenuSeparator />
      {item("chmod", act(() => onChmod(entry)))}
      {item("chown", act(() => onChown(entry)))}
      {item("rename", act(() => onRename(entry)))}
      {item("cut", act(() => onCut(entry)))}
      {item("delete", act(() => onDelete(entry)), true)}
    </Menu>
  );
}
