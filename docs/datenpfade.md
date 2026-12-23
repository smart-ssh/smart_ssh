# Wo Smart SSH seine Daten ablegt

Die Pfade der laufenden Instanz zeigt die App selbst unter
**Einstellungen → Diagnose → Datenpfade**: jeden Pfad zum Kopieren und mit
„Ordner öffnen". Diese Seite listet die Standardorte je Plattform.

## Standardpfade (Release-Build)

| Was | macOS | Linux | Windows |
|---|---|---|---|
| Datenbank (auch Host-Keys und Sicherheitseinstellungen) | `~/Library/Application Support/Smart SSH/smart-ssh.db` | `~/.local/share/smart-ssh/smart-ssh.db` | `%APPDATA%\Smart SSH\smart-ssh.db` |
| Schlüsseldatei des Master-Passworts | `~/Library/Application Support/Smart SSH/smart-ssh.db.master-key` | `~/.local/share/smart-ssh/smart-ssh.db.master-key` | `%APPDATA%\Smart SSH\smart-ssh.db.master-key` |
| Logs (Ordner) | `~/Library/Logs/Smart SSH/` | `~/.local/state/smart-ssh/logs/` | `%APPDATA%\Smart SSH\logs\` |
| MCP- und App-Einstellungen | `~/Library/Application Support/com.smartssh.desktop/settings.json` | `~/.local/share/com.smartssh.desktop/settings.json` | `%APPDATA%\com.smartssh.desktop\settings.json` |
| Sitzungen | in der Datenbank | in der Datenbank | in der Datenbank |

Hinweise:

- **Linux:** `~/.local/share` steht für `$XDG_DATA_HOME`, `~/.local/state`
  für `$XDG_STATE_HOME`, falls gesetzt.
- **Windows:** `%APPDATA%` ist der Roaming-Ordner
  (`C:\Users\<Name>\AppData\Roaming`).
- **Schlüsseldatei des Master-Passworts:** existiert nur, wenn ein
  Master-Passwort eingerichtet ist (Spec 0101). Ohne Master-Passwort liegt
  der Datenbankschlüssel im Schlüsselbund des Betriebssystems.
- **Sperrdatei `smart-ssh.lock`** liegt neben der Datenbank. Solange Smart
  SSH läuft, hält es darauf eine Sperre des Betriebssystems, damit kein
  zweiter Prozess dieselben Daten öffnet (Issue #19). Die Datei selbst ist
  leer und darf liegen bleiben. Eine übrig gebliebene Datei blockiert
  keinen Start, nur ein laufender Prozess tut das.
- **Host-Keys** (die vertrauten Server-Schlüssel) und die
  Sicherheitseinstellungen liegen verschlüsselt in der Datenbank, nicht in
  einer eigenen Datei (Spec 0101, A12.1). Eine alte Host-Key-Datei (bis zum Umzug "host_keys.json") wird nur
  einmal beim Umzug gelesen und danach entfernt; die Datenpfad-Anzeige nennt
  sie nicht.
- **Sitzungen** (Chat-Verlauf, Prompt-Historie, Protokoll) haben keine
  eigene Datei, sie liegen verschlüsselt in der Datenbank.
- `settings.json` enthält neben den MCP-Einstellungen auch weitere
  App-Einstellungen (z. B. Sprache, Layout, die Notiz von Localhost). Das
  MCP-Token und die Sicherheitseinstellungen (u. a. die Tags von Localhost)
  liegen nicht dort, sondern in der Datenbank.
- `file_type_programs.json` liegt im selben Ordner wie `settings.json` (auch
  bei einem Datenordner-Override) und hält das Programm je Dateiendung für
  „Lokal öffnen“; nur die App selbst liest und schreibt sie.

## Entwicklungs-Build

Ein Debug-Build (`cargo tauri dev`) nutzt ein eigenes Datenverzeichnis, damit
er die Datenbank einer installierten Version nicht verändert (ADR 0032):
`Smart SSH (dev)` statt `Smart SSH` auf macOS und Windows, `smart-ssh-dev`
statt `smart-ssh` auf Linux. Das betrifft Datenbank und
Schlüsseldatei; Logs und `settings.json` liegen am selben Ort wie oben (außer mit Override).

## Eigenes Datenverzeichnis (Spec 0115)

Quellen, höchste zuerst: `--data-dir <pfad>`, Umgebungsvariable
`SMART_SSH_DATA_DIR`, Zeigerdatei neben der App
(`<App-Name>.data-dir`, erste Zeile = Pfad), Standard. Ein leerer Wert gilt
als nicht gesetzt.

```sh
SMART_SSH_DATA_DIR=/pfad/zu/testdaten smart-ssh
smart-ssh --data-dir /pfad/zu/testdaten
```

Mit einem Override liegen **alle** Dateien darin: Datenbank,
Schlüsseldatei, dem Ordner `logs`, `settings.json` und dem Ordner `speech-models`, in Release-
und Debug-Builds gleichermaßen, ohne Debug-Suffix. Schlüsselbund-Einträge
bleiben gemeinsam. Die Anzeige in den Einstellungen zeigt immer die
tatsächlich wirksamen Pfade.
