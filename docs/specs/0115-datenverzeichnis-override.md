# Spec 0115 — Eigenes Datenverzeichnis pro Instanz

Status: umgesetzt
Zweck: Eine zweite Kopie der Desktop-App (z. B. eine duplizierte App zum Testen) arbeitet mit einem eigenen Datenverzeichnis und liest und schreibt nichts außerhalb davon. Das Fenster zeigt, welches Verzeichnis die Instanz benutzt.
Bezüge: ADR 0032 (Debug-Build-Datenverzeichnis und Override), Spec 0016 (Logging), Spec 0052 (Versionsanzeige), ADR 0105 (MCP-Einstellungen), `docs/datenpfade.md`.

## 1. Quellen und Vorrang

Das Datenverzeichnis wird beim Start genau einmal bestimmt, in dieser Reihenfolge (höchste zuerst):

1. Kommandozeilenargument `--data-dir <pfad>` oder `--data-dir=<pfad>`.
2. Umgebungsvariable `SMART_SSH_DATA_DIR`.
3. Zeigerdatei neben der App (Abschnitt 2).
4. Plattform-Standard (unverändert, auch der Debug-Suffix aus ADR 0032).

Ein leerer Wert gilt als nicht gesetzt. Unbekannte Argumente werden ignoriert. Auf Android gibt es keine Zeigerdatei.

## 2. Zeigerdatei

Eine Textdatei neben der App; die erste nicht leere Zeile ist der Pfad. `~` wird zum Home-Verzeichnis, ein relativer Pfad gilt relativ zum Ordner der Zeigerdatei. Eine leere Zeigerdatei (nur Leerraum) gilt als nicht gesetzt (Standardverzeichnis). Beginnt der Pfad mit `~`, das Home-Verzeichnis ist aber unbekannt, erscheint das Startfehlerfenster (Quelle Zeigerdatei, Ursache: Home-Verzeichnis unbekannt); die App weicht nicht auf das Standardverzeichnis aus.

- macOS: `<Ordner der .app>/<Bundle-Name ohne .app>.data-dir` (z. B. `Smart SSH Test.data-dir`). Das Bundle bleibt unverändert, seine Signatur gültig.
- Windows: `<Ordner der .exe>\<Name der .exe ohne Endung>.data-dir`.
- Linux: neben dem AppImage (`$APPIMAGE`), sonst neben der ausführbaren Datei, `<Name>.data-dir`.

Eine Kopie der App ohne Zeigerdatei benutzt den Standard.

## 3. Was im Verzeichnis liegt

Mit einem Override liegt alles darin, und die Instanz legt, liest und schreibt keine Datei außerhalb: Datenbank samt Host-Keys und Schlüsseldatei, Logs (`logs/`), `settings.json` (auch MCP-Einstellungen) und Sprachmodelle (`speech-models/`). Ohne Override bleiben alle Pfade wie bisher; es gibt keine Migration.

Nicht Teil des Verzeichnisses: Einträge im Schlüsselbund des Betriebssystems; sie werden weiterhin von allen Instanzen gemeinsam benutzt.

## 4. Fehlerverhalten

Lässt sich das gewählte Verzeichnis nicht anlegen oder benutzen, erscheint das Startfehlerfenster mit Pfad und Quelle (Argument, Umgebungsvariable oder Zeigerdatei). Die App weicht nie auf das Standardverzeichnis aus und legt dort nichts an.

### 4.1 Wer die Dateien ändern darf

Ein Override gilt nur, wenn andere lokale Konten die Zeigerdatei und das Datenverzeichnis nicht verändern können; sonst erscheint dasselbe Startfehlerfenster (Ursache z. B. „the pointer file can be modified by other users“, „the data directory is not owned by you“), ohne Ausweichen auf das Standardverzeichnis.

- **Zeigerdatei** (nur wenn der Override von ihr kommt): Unter Linux und macOS gehört sie dem aktuellen Benutzer oder root und ist weder für die Gruppe noch für alle beschreibbar. Ein symbolischer Link oder eine Datei, die keine reguläre Datei ist (z. B. eine benannte Pipe), wird abgelehnt. Unter Windows wird jeder Reparse-Punkt als Zeigerdatei abgelehnt (Symlink, Junction, auch Cloud-Platzhalter); Besitzer und Zugriffsliste werden an der geöffneten Datei geprüft. Sie gehört dem aktuellen Benutzer, den Administratoren, SYSTEM oder TrustedInstaller (ein erhöht gestarteter Prozess legt Dateien für die Administratoren an), und ihre Zugriffsliste darf Everyone, Authenticated Users, BUILTIN\Users, Guests, Anonymous und INTERACTIVE kein Schreib-, Änderungs-, Lösch- oder Besitzrecht geben.
- **Datenverzeichnis** (für jede Quelle: Argument, Umgebungsvariable, Zeigerdatei): Ein vorhandenes Verzeichnis gehört unter Linux und macOS dem aktuellen Benutzer und ist nicht für alle beschreibbar; unter Windows gehört es dem aktuellen Benutzer, den Administratoren, SYSTEM oder TrustedInstaller und es gilt dieselbe Zugriffslisten-Regel (auch Zugriffseinträge mit Bedingung oder Objektbezug zählen). Für die Gruppe beschreibbar ist erlaubt (Benutzergruppen mit umask 002); das Start-Log enthält dann eine Warnung. Legt die App das Verzeichnis selbst an, ist es unter Linux und macOS nur für den Benutzer zugänglich (Modus 0700; fehlende übergeordnete Ordner legt die App ebenfalls mit Modus 0700 an, und zwar erst, nachdem der vorhandene Teil der Kette geprüft wurde – wird er abgelehnt, entsteht nichts; vorhandene übergeordnete Ordner behalten ihren Modus), unter Windows hat es eine geschützte Zugriffsliste ohne geerbte Einträge, die nur dem aktuellen Benutzer Vollzugriff gibt (an neue Inhalte vererbt). Ein selbst angelegtes Verzeichnis wird danach wie ein vorhandenes geprüft.
- **Übergeordnete Ordner** (Zeigerdatei und Datenverzeichnis): Unter Linux und macOS wird die Kette der übergeordneten Ordner bis zur Wurzel Schritt für Schritt aufgelöst und geprüft; zusätzlich wird jeder Ordner samt seinen übergeordneten Ordnern geprüft, der einen symbolischen Link auf dem Weg enthält; ein gefolgter Link muss dem aktuellen Benutzer oder root gehören (Ursache z. B. „the symbolic link /tmp/x on the way to the data directory is not owned by you or root“). Verwendet wird danach der aufgelöste Pfad (ohne Links und `..`); `..` im Pfad wird wie bei `realpath` aufgelöst. Ein Ordner wird abgelehnt, wenn er weder dem aktuellen Benutzer noch root gehört (auch mit Sticky-Bit), oder wenn er für alle oder für die Gruppe beschreibbar ist. Ausnahmen: Ein Ordner mit Sticky-Bit (wie `/tmp`), der dem Benutzer oder root gehört, ist zulässig; ebenso ein Ordner, der root gehört und nur für die Administrator-Gruppe der Plattform beschreibbar ist (Gruppe von root, in der Regel `root` oder `wheel`, unter macOS auch `admin`, z. B. `/Applications`). Ein für die eigene Gruppe beschreibbarer Ordner des Benutzers (auch ein Home-Verzeichnis mit Modus 0775) wird abgelehnt. Die Ursache nennt den Ordner (z. B. „the parent directory /srv/x of the data directory can be modified by other users“). Übliche Ordner wie `/`, `/home` oder das Home-Verzeichnis (Modus 0755 oder 0700) bleiben zulässig. Fehlt das Datenverzeichnis samt Teilen seiner Kette, wird der vorhandene Teil der Kette vor dem Anlegen genauso geprüft (bei Ablehnung wird nichts angelegt); folgt `..` auf einen noch nicht vorhandenen Ordner, wird das Anlegen abgelehnt (Ursache „cannot create it: a \"..\" follows a folder that does not exist“). Unter Windows wird der Pfad ebenso aufgelöst und geprüft, aber ein fehlendes Datenverzeichnis samt fehlenden übergeordneten Ordnern legt die App zuerst an (diese erben die Zugriffsliste ihres Elternordners), danach wird die Kette geprüft und bei Ablehnung nichts weiter verwendet; die Ablehnung von `..` nach einem fehlenden Ordner gibt es nur unter Linux und macOS. Unter Windows wird außerdem ein Pfadbestandteil abgelehnt, der auf ein Leerzeichen oder einen Punkt endet, weil Windows ihn beim Öffnen stillschweigend auf einen anderen Namen abbildet (Ursache „the path component … ends in a space or a dot“). Im eingegebenen Pfad (Argument, Umgebungsvariable, Zeigerdatei) bildet Windows vor der Prüfung ein abschließendes Leerzeichen oder einen Punkt im letzten Teil sowie einen einzelnen abschließenden Punkt in einem mittleren Teil ab, sodass geprüfter und verwendeter Pfad übereinstimmen; abgelehnt werden dort ein mittlerer Teil, der auf ein Leerzeichen endet, ein Pfad, der nach einem solchen Teil auf ein Trennzeichen endet, und Pfade mit Präfix `\\?\`; ebenso jeder solche Bestandteil im Ziel eines Links. Der Pfad wird Schritt für Schritt aufgelöst (Symlinks und Junctions werden aufgelöst, auch solche innerhalb des Ziels eines Links; ein anderer Reparse-Punkt ohne Pfadziel, etwa ein Cloud-Platzhalter, lässt sich nicht auflösen und wird abgelehnt; der Ordner mit dem Link wird samt seinen übergeordneten Ordnern geprüft, der Link selbst gehört dem aktuellen Benutzer, den Administratoren, SYSTEM oder TrustedInstaller), und verwendet wird der aufgelöste Pfad. Jeder Ordner der Kette gehört dem aktuellen Benutzer, den Administratoren, SYSTEM oder TrustedInstaller, und seine Zugriffsliste darf Everyone, Authenticated Users, BUILTIN\Users, Guests, Anonymous und INTERACTIVE kein Lösch-, Zugriffslisten-, Besitz- oder allgemeines Schreibrecht geben (Löschen des Ordners oder seiner Einträge, Zugriffsliste ändern, Besitz übernehmen). „Dateien/Ordner erstellen“ (z. B. für Benutzer auf `C:\`) und nur vererbte Einträge, die nicht für den Ordner selbst gelten, zählen nicht, denn sie ändern keinen vorhandenen Eintrag; für das Datenverzeichnis und die Zeigerdatei selbst bleibt es bei der strengeren Regel oben. Ist eine Zugriffsliste nicht lesbar, wird abgelehnt. Die Ursache nennt den Ordner (z. B. „the parent directory C:\x of the data directory can be modified by other users“); bei einem Link z. B. „the link C:\x\l on the way to the data directory is not owned by you“. Übliche Ordner wie `C:\`, `C:\Users`, der Profilordner und `C:\Program Files` bleiben zulässig.
- **POSIX-Zugriffslisten (ACL)**: Unter Linux wird zusätzlich die Zugriffsliste der Zeigerdatei, des Datenverzeichnisses und jedes geprüften übergeordneten Ordners (außer solchen mit Sticky-Bit) gelesen. Jeder benannte Benutzer- oder Gruppeneintrag mit wirksamem Schreibrecht (die Maske schneidet es nicht weg), z. B. nach `setfacl -m u:other:rwx`, wird abgelehnt, auch wenn er den eigenen Benutzer oder root nennt; die Ursache nennt den Ordner und „ACL“. Nur lesende Einträge sind zulässig. Ohne ACL oder auf einem Dateisystem ohne erweiterte Attribute gilt allein die Prüfung von Besitzer und Modus; lässt sich die ACL aus einem anderen Grund nicht lesen oder nicht auswerten, wird abgelehnt. Beim Datenverzeichnis selbst wird zusätzlich dessen Standard-ACL (`system.posix_acl_default`) gelesen, weil neue Dateien und Ordner darin sie erben; sie wird wie die Zugriffsliste beurteilt (gleiche Fehlerbehandlung), und die Ursache nennt den Ordner und „default ACL“. Standard-ACLs der übergeordneten Ordner und der Zeigerdatei werden nicht gelesen, da von dort nichts in die Daten der App vererbt wird. Unter macOS werden erweiterte ACLs nicht ausgewertet (nur Besitzer und Modus). Auch unter Linux werden nicht-POSIX-ACLs (NFSv4) nicht ausgewertet; Ordner mit Sticky-Bit werden übersprungen.
- Das Standardverzeichnis (ohne Override) wird nicht geprüft.

## 5. Anzeige

- Mit einem Override zeigt die Titelzeile neben der Version „Daten: ~/Pfad“ (Home mit `~` gekürzt, voller Pfad als Tooltip). Ohne Override erscheint nichts.
- Einstellungen → Diagnose → Datenpfade listet die wirksamen Pfade, auch Logs, Einstellungsdatei und Sprachmodelle.
- Der Start-Logeintrag nennt die Quelle des Verzeichnisses, nicht den Inhalt der Zeigerdatei.

## 6. Mehrere Instanzen

Instanzen mit unterschiedlichen Verzeichnissen laufen gleichzeitig; das Fokussieren einer bereits laufenden Instanz ist mit Override aus, die Sperre je Verzeichnis bleibt. Ist der Port des MCP-Servers schon von der anderen Instanz belegt, zeigt die zweite den bestehenden MCP-Fehlerzustand und läuft weiter.
