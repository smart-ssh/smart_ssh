import { useEffect, useState } from "react";
import { getChatSessionRetentionDays } from "../api/api";
import { AutoReconnectSettings } from "./AutoReconnectSettings";
import { NoteSuggestionSettings } from "./NoteSuggestionSettings";
import { ChatRetentionSettings } from "./ChatRetentionSettings";
import { ElevatedIdleSettings } from "./ElevatedIdleSettings";
import { PendingRequestSettings } from "./PendingRequestSettings";

/** Kategorie "Sitzungen & Daten": fünf gleichrangige Abschnitte —
 * Chat-Aufbewahrung (Spec 0034, Abschnitt 5), automatisches Wiederverbinden,
 * Leerlauf des erhöhten Kanals, Hinweise bei wartenden Anfragen und
 * Notiz-Vorschläge beim Schließen (Issue #2120). `SettingsScreen` rendert den
 * Kategorie-Titel selbst, daher keine eigene Überschrift und kein
 * `border-t`/`pt-4`-Rahmen um die Kategorie: ein oberer Trennstrich direkt
 * unter dem Header von `SettingsScreen` sähe wie eine doppelte Linie aus.
 *
 * Die Kategorie bleibt leer, bis die Aufbewahrungsfrist geladen ist (auch
 * bei einem Ladefehler), damit die Abschnitte nicht nachträglich nach unten
 * rutschen. */
export function SessionsAndDataSettings() {
  const [retentionDays, setRetentionDays] = useState<number | null>(null);
  const [loaded, setLoaded] = useState(false);

  useEffect(() => {
    getChatSessionRetentionDays()
      .then((value) => {
        setRetentionDays(value);
        setLoaded(true);
      })
      .catch(() => {
        // Without a loaded retention value the category stays hidden.
      });
  }, []);

  if (!loaded) return null;

  return (
    <div>
      <ChatRetentionSettings initialDays={retentionDays} />
      <AutoReconnectSettings />
      <ElevatedIdleSettings />
      <PendingRequestSettings />
      <NoteSuggestionSettings />
    </div>
  );
}
