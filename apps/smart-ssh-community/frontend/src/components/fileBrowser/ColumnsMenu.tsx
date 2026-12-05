import { COLUMN_ORDER } from "./shared";
import { useTranslation } from "react-i18next";
import { type HideableFileColumn } from "../../settings/layoutSettings";
import { Menu, MenuItem, Icon } from "../ui";

/** Context menu of the header row, opened at `point`: one checkable item per
 * hideable column (all except Name); `onToggle` flips a column's visibility. */
export function ColumnsMenu({
  point,
  hidden,
  onToggle,
  onClose,
}: {
  point: { x: number; y: number };
  hidden: readonly HideableFileColumn[];
  onToggle: (column: HideableFileColumn) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  return (
    <Menu label={t("fileBrowser.columnsMenu")} anchor={point} onClose={onClose} className="z-10">
      {COLUMN_ORDER.map((c) => (
        <MenuItem
          key={c}
          checked={!hidden.includes(c)}
          icon={hidden.includes(c) ? "" : <Icon name="check" />}
          onClick={() => onToggle(c)}
        >
          {t(`fileBrowser.column.${c}`)}
        </MenuItem>
      ))}
    </Menu>
  );
}
