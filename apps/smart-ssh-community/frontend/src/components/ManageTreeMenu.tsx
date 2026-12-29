// Issue #1619: the "+" / right-click menu of the Manage tree. One component for
// every row kind (root, group, server), so an entry for one kind is added here
// without touching the entries of the others.
import { useTranslation } from "react-i18next";
import type { MenuAnchor } from "../hooks/useMenuPlacement";
import { Icon, Menu, MenuItem } from "./ui";

/** Where the menu was opened: the top level of the tree, one group row or one saved server row. */
export type TreeMenuTarget =
  | { kind: "root" }
  | { kind: "group"; id: string; name: string }
  /** Issue #1620: a saved remote server row (right-click, narrow "⋯"). */
  | { kind: "server"; id: string; name: string };

export interface ManageTreeMenuProps {
  target: TreeMenuTarget;
  anchor: MenuAnchor;
  narrow: boolean;
  onClose: () => void;
  /** Element that gets focus back on Escape (the "+" button, if any). */
  returnFocusTo?: () => Element | null;
  /** Create a server in `groupId` (null: top level). */
  onNewServer: (groupId: string | null) => void;
  /** Create a group in `parentId` (null: top level). */
  onNewGroup: (parentId: string | null) => void;
  /** Issue #1620: copy a server row's server. */
  onDuplicate: (serverId: string) => void;
  /** Issue #1620: open "Move to…" for a server row (narrow "⋯" menu only). */
  onMoveTo?: (serverId: string) => void;
}

export function ManageTreeMenu({
  target,
  anchor,
  narrow,
  onClose,
  returnFocusTo,
  onNewServer,
  onNewGroup,
  onDuplicate,
  onMoveTo,
}: ManageTreeMenuProps) {
  const { t } = useTranslation();
  if (target.kind === "server") {
    return (
      <Menu
        label={t("treeDrag.actionsFor", { name: target.name })}
        anchor={anchor}
        narrow={narrow}
        onClose={onClose}
        returnFocusTo={returnFocusTo}
        className="z-30 w-52"
      >
        <MenuItem narrow={narrow} icon={<Icon name="copy" />} onClick={() => onDuplicate(target.id)}>
          {t("serverForm.duplicate")}
        </MenuItem>
        {onMoveTo && (
          <MenuItem narrow={narrow} icon={<Icon name="folder" />} onClick={() => onMoveTo(target.id)}>
            {t("treeDrag.moveToEntry")}
          </MenuItem>
        )}
      </Menu>
    );
  }
  const folderId = target.kind === "group" ? target.id : null;
  const label =
    target.kind === "group" ? t("sidebar.addTo", { name: target.name }) : t("sidebar.addTopLevel");
  return (
    <Menu
      label={label}
      anchor={anchor}
      narrow={narrow}
      onClose={onClose}
      returnFocusTo={returnFocusTo}
      className="z-30 w-52"
    >
      <MenuItem narrow={narrow} icon={<Icon name="server" />} onClick={() => onNewServer(folderId)}>
        {t("sidebar.addServer")}
      </MenuItem>
      <MenuItem narrow={narrow} icon={<Icon name="folder" />} onClick={() => onNewGroup(folderId)}>
        {t("sidebar.addGroup")}
      </MenuItem>
    </Menu>
  );
}
