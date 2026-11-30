// Issue #1619: the "+" / right-click menu of the Manage tree. One component for
// every row kind, so further entries (e.g. "Duplicate" on a server row) are
// added here without touching the group entries.
import { useTranslation } from "react-i18next";
import type { MenuAnchor } from "../hooks/useMenuPlacement";
import { Icon, Menu, MenuItem } from "./ui";

/** Where the menu was opened: the top level of the tree or one group row. */
export type TreeMenuTarget = { kind: "root" } | { kind: "group"; id: string; name: string };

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
}

export function ManageTreeMenu({
  target,
  anchor,
  narrow,
  onClose,
  returnFocusTo,
  onNewServer,
  onNewGroup,
}: ManageTreeMenuProps) {
  const { t } = useTranslation();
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
