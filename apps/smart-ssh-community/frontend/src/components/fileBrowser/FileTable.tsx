import { EntryIcon, entryTitle, isBrokenLink, LinkMarker } from "./LinkMarker";
import { useTranslation } from "react-i18next";
import { formatDateTime } from "../../lib/formatDateTime";
import { formatOwner } from "../../lib/fileOwner";
import { formatBytes } from "../../lib/format";
import type { FileSort, FileSortColumn } from "../../lib/fileSort";
import type { FileManagerColumnWidths, HideableFileColumn } from "../../settings/layoutSettings";
import type { RemoteEntryDto } from "../../api/types";
import { ColumnResizeHandle } from "./ColumnResizeHandle";
import { ACTIONS_COLUMN_WIDTH, COLUMN_ORDER, NAME_MIN_WIDTH, STICKY_TH, type OpenEntryMenu } from "./shared";
import { Button, Icon } from "../ui";

interface FileTableProps {
  entries: RemoteEntryDto[];
  fileSort: FileSort;
  hiddenColumns: HideableFileColumn[];
  columnWidths: FileManagerColumnWidths;
  openMenu: OpenEntryMenu | null;
  setOpenMenu: (menu: OpenEntryMenu | null) => void;
  setDirMenu: (point: { x: number; y: number } | null) => void;
  setColumnsMenu: (point: { x: number; y: number } | null) => void;
  load: (path: string) => void;
  onSort: (column: FileSortColumn) => void;
  onColumnDrag: (column: keyof FileManagerColumnWidths) => (deltaX: number) => void;
  onColumnDragEnd: () => void;
  renderEntryMenu: (entry: RemoteEntryDto, className: string) => React.ReactNode;
}

/** The wide-layout entry table: column group, sortable/resizable header, rows.
 * Right click on the header opens the columns menu, on a row the entry menu
 * (at the click point); the ⋮ button toggles the entry menu anchored to it. */
export function FileTable({
  entries,
  fileSort,
  hiddenColumns,
  columnWidths,
  openMenu,
  setOpenMenu,
  setDirMenu,
  setColumnsMenu,
  load,
  onSort,
  onColumnDrag,
  onColumnDragEnd,
  renderEntryMenu,
}: FileTableProps) {
  const { t, i18n } = useTranslation();
  const language = i18n.language;
  const sortAria = (column: FileSortColumn): "ascending" | "descending" | "none" =>
    fileSort.column !== column ? "none" : fileSort.direction === "asc" ? "ascending" : "descending";
  const sortButton = (column: FileSortColumn) => (
    <Button variant="bare"
      type="button"
      onClick={() => onSort(column)}
      data-testid={`column-sort-${column}`}
      className="inline-flex max-w-full items-center gap-1 rounded font-normal uppercase hover:text-fg-soft focus-ring-flush"
    >
      <span className="truncate">{t(`fileBrowser.column.${column}`)}</span>
      {fileSort.column === column ? (
        <Icon name={fileSort.direction === "asc" ? "chev-u" : "chev-d"} />
      ) : (
        <Icon name="chev-r" className="text-fg-faint" />
      )}
    </Button>
  );

  return (
    <table
      className="w-full table-fixed border-separate border-spacing-0 text-left text-xs"
      style={{
        // Without a min width, `table-fixed` could collapse the Name column to
        // 0px when the SSH/SFTP area (Spec 0053, Teil 2) is narrower than the
        // other columns: names vanished instead of being truncated, because
        // `clampColumnWidth` only clamps while dragging a column. This way the
        // table outgrows its container and the surrounding `overflow-auto`
        // container (in `FileBrowserPanel`) scrolls horizontally instead.
        minWidth:
          COLUMN_ORDER.filter((c) => !hiddenColumns.includes(c)).reduce(
            (sum, c) => sum + columnWidths[c],
            0,
          ) +
          ACTIONS_COLUMN_WIDTH +
          NAME_MIN_WIDTH,
      }}
    >
      {/* `table-fixed` + `<colgroup>` so column widths can be set by dragging.
          The Name column deliberately has no `width`: under `table-fixed` it
          takes the remaining space (the "flexible rest" the spec asks for). */}
      <colgroup>
        <col />
        {COLUMN_ORDER.filter((c) => !hiddenColumns.includes(c)).map((c) => (
          <col key={c} style={{ width: columnWidths[c] }} />
        ))}
        <col style={{ width: ACTIONS_COLUMN_WIDTH }} />
      </colgroup>
      <thead className="text-label text-fg-subtle">
        <tr
          className="[&>th]:h-8 [&>th]:border-r [&>th]:border-border [&>th]:px-3 [&>th]:font-normal [&>th:last-child]:border-r-0"
          onContextMenu={(e) => {
            e.preventDefault();
            e.stopPropagation();
            setOpenMenu(null);
            setDirMenu(null);
            setColumnsMenu({ x: e.clientX, y: e.clientY });
          }}
        >
          <th className={STICKY_TH} aria-sort={sortAria("name")}>{sortButton("name")}</th>
          {COLUMN_ORDER.filter((c) => !hiddenColumns.includes(c)).map((c) => (
            <th
              key={c}
              className={`relative ${STICKY_TH}`}
              aria-sort={c === "owner" ? undefined : sortAria(c)}
            >
              {c === "owner" ? t("fileBrowser.column.owner") : sortButton(c)}
              <ColumnResizeHandle
                testId={`column-resize-${c}`}
                onDrag={onColumnDrag(c)}
                onDragEnd={onColumnDragEnd}
              />
            </th>
          ))}
          <th className={STICKY_TH}>
            <span className="sr-only">{t("fileBrowser.actionsColumn")}</span>
          </th>
        </tr>
      </thead>
      <tbody>
        {entries.map((entry) => (
          <tr
            key={entry.path}
            data-active={openMenu?.entry.path === entry.path ? "true" : undefined}
            className="group h-8 hover:bg-surface-hover focus-within:bg-surface-hover data-[active=true]:bg-surface-hover [&>td]:border-b [&>td]:border-border"
            // Spec 0054, Teil 1: right click opens the same menu as the ⋮ button,
            // anchored at the click point instead of the actions column.
            // `preventDefault` suppresses the native browser/OS context menu.
            onContextMenu={(e) => {
              e.preventDefault();
              e.stopPropagation();
              setDirMenu(null);
              setOpenMenu({ entry, anchor: { x: e.clientX, y: e.clientY } });
            }}
          >
            <td className="max-w-0 px-3 py-0">
              {entry.isDir ? (
                <Button variant="bare"
                  type="button"
                  onClick={() => load(entry.path)}
                  className="flex max-w-full items-center rounded text-left text-fg-soft hover:underline focus-ring-flush"
                  title={entryTitle(entry)}
                >
                  <EntryIcon entry={entry} />
                  <span className="min-w-0 truncate">{entry.name}</span>
                  <LinkMarker entry={entry} />
                </Button>
              ) : (
                <span className={`flex items-center text-fg-soft${isBrokenLink(entry) ? " opacity-50 italic" : ""}`} title={entryTitle(entry)}>
                  <EntryIcon entry={entry} />
                  <span className="min-w-0 truncate">{entry.name}</span>
                  <LinkMarker entry={entry} />
                </span>
              )}
            </td>
            {COLUMN_ORDER.filter((c) => !hiddenColumns.includes(c)).map((c) => (
              <td
                key={c}
                className={`px-3 py-0 whitespace-nowrap font-mono text-xs text-fg-subtle${c === "size" ? " text-right" : ""}${c === "owner" ? " truncate" : ""}`}
                title={c === "owner" ? formatOwner(entry) : undefined}
              >
                {c === "size" && (entry.isDir ? "—" : formatBytes(entry.size))}
                {c === "permissions" && entry.permissions}
                {c === "owner" && formatOwner(entry)}
                {c === "modified" &&
                  (entry.modified ? formatDateTime(entry.modified, language) : "—")}
              </td>
            ))}
            <td className="relative px-1 py-0 text-center">
              <Button variant="ghost"
                type="button"
                onClick={(e) => {
                  // The open `Menu` closes on any document click. Without
                  // `stopPropagation` this click would reach that still-mounted
                  // listener after `setOpenMenu` below and reset the state, so
                  // another entry's menu could never be opened and an open menu
                  // vanished instead of switching. A real click outside button
                  // and menu is unaffected and still closes it.
                  e.stopPropagation();
                  setOpenMenu(
                    openMenu?.anchor === "row" && openMenu.entry.path === entry.path
                      ? null
                      : { entry, anchor: "row" },
                  );
                }}
                data-menu-trigger={entry.path}
                aria-label={`${t("fileBrowser.actionsColumn")}: ${entry.name}`}
                aria-haspopup="true"
                aria-expanded={openMenu?.anchor === "row" && openMenu.entry.path === entry.path}
                iconOnly
                size="sm"
                className="text-fg-subtle hover:text-fg"
              >
                <Icon name="more" />
              </Button>
              {openMenu?.anchor === "row" && openMenu.entry.path === entry.path &&
                renderEntryMenu(entry, "fixed z-10")}
            </td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}
