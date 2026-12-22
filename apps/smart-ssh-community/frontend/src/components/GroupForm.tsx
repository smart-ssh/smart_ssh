import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { createGroup, deleteGroup, updateGroup } from "../api/api";
import { commandErrorText } from "../api/errorCodes";
import { GroupFormSections } from "../extensions/FormSlots";
import { flattenGroupOptions, groupOptionLabel } from "../lib/groupTree";
import type { DeleteGroupResult, GroupDto } from "../api/types";
import { NotesPanel } from "./NotesPanel";
import { TECHNICAL_INPUT_PROPS } from "../lib/technicalInputProps";
import { Button, Icon } from "./ui";
import { Field, FIELD_CONTROL_CLASS } from "./ui/Field";

/** Issue #63: neuer Ort des geöffneten Elements nach einem erfolgreichen
 * Verschieben per Drag-and-drop — `groupId` ist die neue Gruppe (Server)
 * bzw. Übergruppe (Gruppe), `null` = Wurzelebene. Ein neues Objekt je
 * Verschieben; das Formular übernimmt daraus nur dieses eine Feld. */
export interface MovedTo {
  groupId: string | null;
}

interface GroupFormProps {
  /** `null` = Neuanlage. */
  groupId: string | null;
  /** Nur bei Neuanlage relevant (z. B. „Neue Gruppe" aus dem „+"-Menü einer Gruppe). */
  defaultParentId: string | null;
  allGroups: GroupDto[];
  onSaved: () => void;
  onDeleted: () => void;
  /** Issue #63: s. [`MovedTo`]. `null`/fehlend = nicht verschoben. */
  movedTo?: MovedTo | null;
}

/** Spec 0008, Abschnitt 6: Name, Parent-Dropdown (schließt sich selbst und
 * eigene Nachfahren clientseitig aus), Notiz-Editor, Löschen mit
 * Cascade-Vorschau. */
export function GroupForm({
  groupId,
  defaultParentId,
  allGroups,
  onSaved,
  onDeleted,
  movedTo = null,
}: GroupFormProps) {
  const { t } = useTranslation();
  const isCreate = groupId === null;
  const existing = useMemo(() => allGroups.find((g) => g.id === groupId) ?? null, [allGroups, groupId]);

  const [name, setName] = useState(existing?.name ?? "");
  const [parentId, setParentId] = useState<string | null>(existing?.parentId ?? defaultParentId);
  const [saving, setSaving] = useState(false);
  // Spec 0038, Abschnitt 4: ungespeicherte Änderungen für Erweiterungs-Abschnitte.
  const [dirty, setDirty] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [deletePreview, setDeletePreview] = useState<DeleteGroupResult | null>(null);
  const [deleting, setDeleting] = useState(false);

  // Issue #63: Felder nur dann aus `existing`/`defaultParentId` füllen,
  // wenn sich das bearbeitete Element selbst ändert (oder `existing` zum
  // ersten Mal verfügbar wird) — NICHT bei jedem Neuladen von `allGroups`.
  // `existing` ist nach jedem `reload()` ein neues Objekt; ein Abgleich bei
  // jedem Neuladen würde jede ungespeicherte Eingabe (z. B. den Namen)
  // zurücksetzen, etwa nach dem Verschieben einer beliebigen Gruppe oder
  // eines Servers.
  const syncedFor = useRef<string | null>(null);
  useEffect(() => {
    const identity = isCreate ? `new:${defaultParentId ?? ""}` : existing ? `group:${existing.id}` : null;
    if (identity === null || identity === syncedFor.current) return;
    syncedFor.current = identity;
    setName(existing?.name ?? "");
    setParentId(existing?.parentId ?? defaultParentId);
    setDeletePreview(null);
    setError(null);
  }, [isCreate, existing, defaultParentId]);

  // Issue #63: nach einem erfolgreichen Verschieben dieser Gruppe nur die
  // Übergruppe übernehmen — der Name und alles andere bleiben, wie der
  // Nutzer sie gerade eingetippt hat.
  useEffect(() => {
    if (movedTo) setParentId(movedTo.groupId);
  }, [movedTo]);

  // Spec 0008, Abschnitt 6: "schließt die Gruppe selbst und ihre
  // Nachfahren clientseitig aus der Auswahl aus".
  const excludedIds = useMemo(() => {
    if (!groupId) return new Set<string>();
    const excluded = new Set<string>([groupId]);
    let changed = true;
    while (changed) {
      changed = false;
      for (const g of allGroups) {
        if (g.parentId && excluded.has(g.parentId) && !excluded.has(g.id)) {
          excluded.add(g.id);
          changed = true;
        }
      }
    }
    return excluded;
  }, [groupId, allGroups]);

  // Issue #49: hierarchisch (eingerückter voller Pfad) statt flach.
  const availableParents = flattenGroupOptions(allGroups).filter(
    (option) => !excludedIds.has(option.group.id),
  );

  const handleSubmit = async (e: FormEvent) => {
    e.preventDefault();
    setSaving(true);
    setError(null);
    try {
      if (isCreate) {
        await createGroup(name, parentId);
      } else if (groupId) {
        await updateGroup(groupId, name, parentId);
      }
      setDirty(false);
      onSaved();
    } catch (err) {
      setError(commandErrorText(t, err));
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteClick = async () => {
    if (!groupId) return;
    setError(null);
    try {
      setDeletePreview(await deleteGroup(groupId, false));
    } catch (err) {
      setError(commandErrorText(t, err));
    }
  };

  const handleConfirmDelete = async () => {
    if (!groupId) return;
    setDeleting(true);
    setError(null);
    try {
      await deleteGroup(groupId, true);
      onDeleted();
    } catch (err) {
      setError(commandErrorText(t, err));
    } finally {
      setDeleting(false);
    }
  };

  return (
    <div className="max-w-xl space-y-6 p-4">
      <div className="flex items-center gap-3">
        <Icon name="folder" size={24} className="shrink-0 text-fg-muted" />
        <h2 className="min-w-0 flex-1 break-words font-heading text-2xl font-semibold uppercase tracking-wide text-fg-strong">
          {isCreate ? t("groupForm.titleNew") : t("groupForm.titleExisting", { name: existing?.name ?? "" })}
        </h2>
      </div>

      <form onSubmit={handleSubmit} onChange={() => setDirty(true)} className="space-y-3">
        <Field label={t("common.name")}>
          {(control) => (
            <input
              {...control}
              {...TECHNICAL_INPUT_PROPS}
              type="text"
              required
              value={name}
              onChange={(e) => setName(e.target.value)}
              className={`${FIELD_CONTROL_CLASS} w-full`}
            />
          )}
        </Field>

        <Field label={t("groupForm.parent")}>
          {(control) => (
            <select
              {...control}
              value={parentId ?? ""}
              onChange={(e) => setParentId(e.target.value || null)}
              className={`${FIELD_CONTROL_CLASS} w-full narrow:min-h-11`}
            >
              <option value="">{t("groupForm.noParent")}</option>
              {availableParents.map((option) => (
                <option key={option.group.id} value={option.group.id}>
                  {groupOptionLabel(option)}
                </option>
              ))}
            </select>
          )}
        </Field>

        {error && <p className="text-sm text-danger-fg">{error}</p>}

        <Button variant="primary"
          type="submit"
          disabled={saving}
          className="narrow:min-h-11 narrow:w-full"
        >
          {saving ? t("common.saving") : isCreate ? t("common.create") : t("common.save")}
        </Button>
      </form>

      {!isCreate && groupId && existing && (
        <>
          <GroupFormSections groupId={groupId} dirty={dirty} />
          <NotesPanel target={{ Group: groupId }} currentNotes={existing.notes} onNotesChanged={onSaved} />

          <div className="border-t border-border pt-4">
            <Button variant="danger" size="sm"
              onClick={handleDeleteClick}
            >
              {t("groupForm.delete")}
            </Button>

            {deletePreview && (
              <div className="mt-3 rounded border border-danger-border bg-danger-subtle p-3 text-sm">
                <p className="mb-2 font-medium text-danger-fg-softer">{t("groupForm.deleteImpactTitle")}</p>
                {deletePreview.childGroupsToDelete.length === 0 &&
                deletePreview.serversToUnassign.length === 0 &&
                deletePreview.unusableServersToUnassign.length === 0 ? (
                  <p className="text-danger-fg-softer">{t("groupForm.deleteNoImpact")}</p>
                ) : (
                  <ul className="mb-2 space-y-1 text-danger-fg-softer">
                    {deletePreview.childGroupsToDelete.map((g) => (
                      <li key={g.id}>{t("groupForm.childGroupWillBeDeleted", { name: g.name })}</li>
                    ))}
                    {deletePreview.serversToUnassign.map((s) => (
                      <li key={s.id}>{t("groupForm.serverWillBeUnassigned", { name: s.name })}</li>
                    ))}
                    {deletePreview.unusableServersToUnassign.map((s) => (
                      <li key={s.id}>
                        {t("groupForm.unusableServerWillBeUnassigned", { name: s.name })}
                      </li>
                    ))}
                  </ul>
                )}
                <div className="flex gap-2">
                  <Button size="sm"
                    onClick={() => setDeletePreview(null)}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button variant="danger" size="sm"
                    onClick={handleConfirmDelete}
                    disabled={deleting}
                  >
                    {deleting ? t("common.deleting") : t("groupForm.confirmDelete")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );
}
