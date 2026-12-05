import { AutoReconnectSettings } from "./AutoReconnectSettings";
import { ChatRetentionSettings } from "./ChatRetentionSettings";
import { ElevatedIdleSettings } from "./ElevatedIdleSettings";

/** Kategorie "Sitzungen & Daten": drei gleichrangige Abschnitte —
 * Chat-Aufbewahrung (Spec 0034, Abschnitt 5), automatisches Wiederverbinden
 * und Leerlauf des erhöhten Kanals. `SettingsScreen` rendert den
 * Kategorie-Titel selbst, daher keine eigene Überschrift. */
export function SessionsAndDataSettings() {
  return (
    <div>
      <ChatRetentionSettings />
      <AutoReconnectSettings />
      <ElevatedIdleSettings />
    </div>
  );
}
