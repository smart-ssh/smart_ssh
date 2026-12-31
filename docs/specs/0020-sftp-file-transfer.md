# Spec 0020 — Dateitransfer (SFTP): Dateibrowser und KI-Dateizugriff

Status: umgesetzt
Zweck: Wie Smart SSH Dateien auf einem Server zeigt, überträgt und ändert. Es gibt zwei Wege mit unterschiedlicher Kontrolle: den Dateibrowser, den der Nutzer selbst bedient, und Dateiaktionen, die die KI vorschlägt.
Bezüge: Spec 0002 (Filter-Engine), Spec 0005 (Verbindung, Kanäle), Spec 0006 (Redaktion), Spec 0017 (Sitzungs-Tabs), Spec 0018 (Sudo-Passwort), Spec 0019 (Notiz-Diff), Spec 0028 (MCP), Spec 0054 (Aktionen im Dateibrowser), Spec 0067 (erhöhter Modus), Spec 0068 Teil 3 (Sudo-Ankündigung), Spec 0086 (Größengrenzen im Browser).

## 1. Ziel und Abgrenzung

Zwei Anwendungsfälle teilen sich dieselbe Verbindung, sind aber unterschiedlich
reguliert:

1. **Manueller Dateibrowser.** Der Nutzer navigiert selbst durch das
   Dateisystem des Servers, lädt Dateien hoch und herunter. Das ist eine
   direkte Nutzeraktion, vergleichbar mit dem interaktiven Terminal
   (Spec 0005): **keine Prüfung durch die Filter-Engine**, der Nutzer tut es
   selbst und sieht, was er tut.
2. **KI-Dateizugriff.** Die KI schlägt vor, eine Datei zu lesen oder zu
   schreiben. Das ist ein Vorschlag wie jeder andere und unterliegt derselben
   Kontrolle wie ein Shell-Kommando (Abschnitt 4).

## 2. Warum die KI Dateien über SFTP bekommt

Die KI kann Dateien auch über Shell-Kommandos schreiben (`echo`,
`cat <<EOF`), die durch die Filter-Engine laufen. Der Dateizugriff ist
nicht notwendig, aber besser kontrollierbar:

- **Echter Diff statt Kommandotext.** Bei einer Änderung an einer
  bestehenden Datei liest die App den alten Inhalt und zeigt einen
  Zeilen-Diff. Der Nutzer sieht, *was sich ändert*, nicht *was geschrieben
  wird*.
- **Keine Quoting-Fallstricke.** Sonderzeichen, Anführungszeichen,
  Backslashes und `$foo`-artige Inhalte brauchen bei Heredocs sorgfältiges
  Escaping; Fehler erzeugen still falsche Dateien. Bei der Dateiübertragung
  entfällt das Risiko.
- **Keine Längengrenzen** der Kommandozeile.

Der Dateizugriff schwächt die bestehende Kontrolle nicht: Ohne die Regeln aus
Abschnitt 4 wäre ein Dateischreibvorgang eine stille Umgehung der
Filter-Engine.

## 3. Transport

Dateizugriffe laufen als weiterer Kanal über **dieselbe** Verbindung wie
Kommandos und Terminal (Spec 0005): kein zweiter Verbindungsaufbau, keine
erneute Anmeldung, keine erneute Host-Key-Prüfung, auch nicht über eine
Jump-Host-Kette. Es wird ausschließlich das SFTP-Protokoll verwendet, kein
SCP; die Oberfläche verhält sich wie ein klassischer Transfer-Client.
Bietet der Server kein SFTP-Subsystem, wird `sftp-server` beim Verbinden und
bei einer Wiederverbindung (nicht erhöht) über Exec gestartet (Spec 0057 §10).
KI-Dateiaktionen starten nie einen Prozess auf dem Server.

Angeboten werden: Verzeichnis auflisten, Datei lesen, Datei schreiben,
Eintrag abfragen, löschen, umbenennen/verschieben, Ordner anlegen und
Rechte setzen. Je Eintrag sind Name, Pfad, Typ, Größe, Rechte und
Änderungszeit bekannt.

Der Dateikanal einer Sitzung wird beim Verbinden geöffnet (nach einer
Wiederverbindung sofort neu); gelingt das nicht, öffnet ihn der nächste
Dateizugriff nur als SFTP-Subsystem. Er bleibt für die Dauer der Sitzung offen. Er gehört der Sitzung; kein Code
außerhalb der Anwendungslogik kann ihn ersetzen (Spec 0085 A3).

## 4. KI-Zugriff: Aktionen und ihre Kontrolle

Zusätzlich zu `SuggestCommand` kennt die KI zwei Dateiaktionen:
`ReadRemoteFile` (Datei lesen) und `WriteRemoteFile` (Datei schreiben).

**Nur ein schlichter absoluter Pfad läuft automatisch.** Eine Lese- oder
Schreibaktion (4.1, 4.2) braucht mindestens eine Bestätigung, auch bei einer
passenden Allow-Regel oder einer Allow-Regel für alles, wenn ihr normalisierter
Pfad nicht schlicht absolut ist. Schlicht absolut heißt: er beginnt mit `/` und
besteht nur aus ASCII-Buchstaben, Ziffern und den Zeichen `/ . _ - + , : @`. Ein
relativer Pfad (er würde relativ zum Login-Verzeichnis geöffnet) sowie jeder
Pfad mit Leerzeichen, Steuer- oder Formatzeichen, Anführungszeichen,
Shell-Operatoren oder Expansionszeichen ist nicht schlicht. Die
Bestätigungskarte nennt dafür einen eigenen Grund, wenn die Regeln die Aktion
sonst automatisch erlauben würden; fragt schon die Regelprüfung nach oder lehnt
sie ab, bleibt deren Grund stehen.

Deny- und Confirm-Regeln werden bei
Dateiaktionen zusätzlich gegen den Pfad als eine Zeichenkette geprüft
(`sftp-read <pfad>` ungeteilt): Eine Regel, die den Pfad als Ganzes erfasst,
lehnt ab bzw. fragt nach, auch wenn er Leerzeichen oder Operatorzeichen
enthält. Allow-Regeln werden nicht so geprüft. Grund: Die Regelprüfung liest
das Kommando sonst wortweise (sie fasst Leerraum zusammen, normalisiert jedes
Wort für sich und trennt an Operatorzeichen), der Dateizugriff öffnet den Pfad
als Ganzes; bei solchen Pfaden könnten beide Seiten verschiedene Dateien
meinen, sodass eine Allow-Regel den Pfad nicht verlässlich erfasst. Grenze:
Ein relativer Pfad wird nicht gegen das Anmeldeverzeichnis aufgelöst; eine
Regel für einen absoluten Pfad erfasst ihn daher nicht, er braucht aber immer
eine Bestätigung.

In einer Deny- oder Confirm-Regel erfasst bei diesem Vergleich auch der
Platzhalter `.` eines regulären Ausdrucks Zeilenumbrüche. Bei einer
Glob-Regel der Form `<wort> /<pfad>` wird der Pfad der Regel zusätzlich als
eine Zeichenkette normalisiert (`//`, `.`, `..`), auch über Leerzeichen
hinweg; reguläre Ausdrücke und exakte Regeln gelten wie geschrieben.

**Ein Pfad mit NUL-Zeichen wird abgelehnt** (Lesen wie Schreiben, unabhängig
von den Regeln): Ein Server könnte ihn nur bis zu diesem Zeichen lesen und
damit eine andere Datei öffnen als die geprüfte.

### 4.1 Lesen

Lesen wird wie ein lesendes Kommando behandelt und läuft durch die
**Filter-Engine**. Dafür wird die Aktion auf ein gleichwertiges Kommando
abgebildet: `sftp-read <pfad>`. Nutzer schreiben damit gewöhnliche Regeln
(z. B. Allow für `sftp-read /etc/nginx/*`, Deny für `sftp-read /etc/shadow`)
mit derselben Syntax und Präzedenz wie für Shell-Kommandos. Pfade werden vor
der Auswertung normalisiert (`.`, `..`, doppelte `/`), damit sich ein Muster
nicht über Pfadumwege umgehen lässt (Spec 0060).

Der gelesene Inhalt läuft vor der Rückgabe an die KI durch die Redaktion
(Spec 0006), wie jede Kommandoausgabe, und wird im KI-Kontext als nicht
vertrauenswürdig gekennzeichnet (Spec 0039).

Dateien über **256 KB** werden mit klarer Meldung an Nutzer und KI abgelehnt,
statt vollständig in den KI-Kontext geladen zu werden. Die Grenze ist fest,
nicht einstellbar. Sie wird anhand der vorab abgefragten Größe geprüft;
zusätzlich begrenzt das Lesen selbst die Datenmenge, sodass auch eine Datei
ohne verwertbare Größenangabe oder eine zwischen Abfrage und Lesen gewachsene
Datei nie vollständig geladen wird, sondern abgelehnt wird.

### 4.2 Schreiben

Die sicherheitskritischste Aktion dieser Spec. Ablauf:

1. **Filter-Engine.** Die Aktion wird auf `sftp-write <pfad>` abgebildet und
   wie in 4.1 ausgewertet. Eine Deny-Regel blockiert wie gewohnt. Erlaubt
   eine Allow-Regel einen Pfad, der nicht schlicht absolut ist (Einleitung von
   Abschnitt 4), nennt die Bestätigung diesen Grund statt „Schreiben immer
   bestätigen“.
2. **Nie ohne Anzeige.** Auch bei einer Allow-Regel wird nie ohne
   Bestätigung geschrieben; es gibt hier kein automatisches Ausführen. Ein
   Dateischreibvorgang ist schwerer rückgängig zu machen und zu überblicken
   als ein Kommando, und typische Allow-Regeln mit Platzhaltern
   (`sftp-write /etc/nginx/*`) würden sonst weitreichende, unsichtbare
   Änderungen erlauben. Aktionen, die über MCP kommen, brauchen ebenfalls
   immer eine Bestätigung (Spec 0028).
3. **Änderungs-Vorschau.** Vor der Bestätigung liest die App die Zieldatei
   (sofern vorhanden) und zeigt im Dialog den Diff zwischen altem und neuem
   Inhalt, mit derselben zeilenbasierten Darstellung wie bei
   Notiz-Vorschlägen (Spec 0019). Existiert die Datei nicht, zeigt der
   Dialog den vollen Inhalt als neue Datei ohne Hervorhebung. Ist die
   bestehende Datei nicht als Text lesbar (Binärdatei), zeigt der Dialog
   stattdessen einen Hinweis mit alter und neuer Größe. Die App liest dafür
   höchstens 1 MiB der bestehenden Datei; ist sie größer, zeigt der Dialog
   keinen Diff, sondern den ehrlichen Hinweis „Datei ist größer als 1 MiB,
   kein Textvergleich“ mit der neuen Größe (kein Binärdatei-Hinweis, die alte
   Größe wird nicht angezeigt). Für eine
   vom Filter abgelehnte Aktion liest die App die Zieldatei gar nicht. Auch
   `ReadRemoteFile` liest nie mehr als die Lese-Obergrenze, selbst wenn die
   Größenabfrage fehlschlägt oder 0 meldet (z. B. Spezialdateien).
4. **Automatisches Backup.** Vor dem Überschreiben einer bestehenden Datei
   legt die App auf dem Server eine Sicherungskopie
   `<pfad>.smartssh-backup-<zeitstempel>` an. Der Backup-Pfad steht im
   Chat-Ergebnis. Eine Datei (oder ein Symlink), die unter diesem Namen schon
   existiert, wird nie überschrieben, durchschrieben oder entfernt: Die Aktion
   scheitert, bevor die Zieldatei angefasst wird. Beim regulären Schreiben ist die Kopie durch die Dateigröße
   vor dem Schreiben begrenzt: Liefert die Datei mehr Bytes (gewachsen, Endlos-Spezialdatei),
   scheitert die Aktion, die Zieldatei bleibt unverändert und eine
   angefangene Sicherungskopie wird entfernt. Die Fehlermeldung im Chat nennt
   die Ursache (Datei größer als ihre gemeldete Größe, z. B. eine Spezialdatei
   unter `/proc`) und dass die Datei nicht geändert wurde; dieser Fall löst
   nie den Sudo-Rückfall aus.
   Ebenfalls beim regulären
   Schreiben gilt: Nach dem Kopieren liest die App die Datei über ihren Pfad
   noch einmal (mit derselben Größenbegrenzung) und vergleicht deren SHA-256
   mit dem der kopierten Bytes. Weicht er ab, hat sich die Datei während des
   Kopierens geändert (ersetzt oder an Ort und Stelle umgeschrieben, auch bei
   gleicher Größe, Änderungszeit, Rechten und Eigentümer, und auch wenn der
   Server keine Änderungszeit meldet). Nach dem erneuten Lesen prüft die App
   noch einmal Größe und Änderungszeit der Datei (mit offener Datei außerdem
   Rechte und Eigentümer). Die Änderungszeit wird sekundengenau so verglichen,
   wie der Server sie meldet; meldet er keine, zählt nur die Größe. Eine Änderung an einem Teil, den das erneute Lesen
   schon hinter sich hat, erkennt die App daher nur, wenn sie Größe oder
   Änderungszeit ändert; Rechte oder Eigentümer allein erkennt sie dabei nur
   mit offener Datei. In allen diesen Fällen scheitert die Aktion:
   Es wird nicht geschrieben, eine angefangene Sicherungskopie wird entfernt.
   Die Meldung „Datei beim Sichern geändert“ erscheint bei abweichendem
   SHA-256 und bei geänderter Größe, Änderungszeit, Rechten oder Eigentümer
   nach dem Kopieren; ist die Datei beim erneuten Lesen größer als gemeldet,
   erscheint die Größen-Meldung oben; scheitert das erneute Lesen oder eine
   Abfrage des Dateizustands, zeigt der Chat den jeweiligen Lesefehler (ein
   Rechtefehler dabei startet weiterhin den Sudo-Rückfall). Ausnahme: Scheitert
   das erneute Lesen (an einem beliebigen Stück) oder die Abfrage nach dem
   Kopieren an einem Rechtefehler, erscheint „Datei beim Sichern geändert“
   (die Datei ließ sich nicht prüfen), und der Sudo-Rückfall startet nicht. Keine Meldung
   enthält Dateiinhalt. Kann die Sitzung die Datei während des Kopierens
   geöffnet halten, stammen alle Stücke aus genau dieser einen Datei. Nicht
   erkannt wird außerdem eine Änderung nach der letzten Prüfung und vor dem
   Schreiben. Das erneute Lesen verdoppelt die
   Lesezeit des Backups.

   **Der Chat merkt sich das Backup.** Nach einem erfolgreichen Schreiben, das
   ein Backup angelegt hat (regulär und über den Sudo-Rückfall, 4.3 Punkt 4),
   speichert die App einen Eintrag zum gespeicherten Chat der Sitzung
   (Spec 0034): Original-Pfad, Backup-Pfad, Zeitpunkt (UTC) und ob es mit Sudo
   entstand. Ein fehlgeschlagenes Schreiben und das Anlegen einer neuen Datei
   (kein Backup) speichern nichts; scheitert nur das Speichern des Eintrags,
   gelingt das Schreiben trotzdem, und das Protokoll nennt keinen Pfad. Der
   lokale Pseudo-Server, MCP-Sitzungen (Spec 0104) und Sitzungen ohne
   gespeicherten Chat dieses Servers speichern nichts. Ändert die Schwärzung (Spec 0034 §3)
   einen der beiden Pfade, wird für dieses Schreiben nichts gespeichert; das
   Chat-Ergebnis zeigt den geschwärzten Pfad wie bisher. Die Einträge gehören
   zum Chat: Sie überstehen Trennen, Wiederverbinden, Neustart und Fortsetzen
   und verschwinden mit dem Chat (Löschen, Aufbewahrungsfrist, Löschen des
   Servers). „Neuer Chat“ beginnt mit leerer Liste; der frühere Chat behält
   seine Einträge. Chat-Ergebnis, Verlaufszeile und Aktivitätsereignis bleiben
   unverändert.

   **Die KI kennt die Backups.** Hat der aktuelle Chat mindestens einen
   Eintrag, enthält jede Anfrage an die KI einen kurzen Abschnitt, der für
   jede Nutzernachricht neu aufgebaut wird (wie die Fähigkeiten in 4.5): die
   Backups, neueste zuerst, höchstens 50 (danach „und N ältere“), je mit
   Backup-Pfad, Original-Pfad, Zeitpunkt und „mit Sudo angelegt“; ein Eintrag,
   dessen Pfad die Schwärzung (Spec 0034 §3) der Sitzung verändern würde,
   fehlt. Der Abschnitt
   sagt, dass es Sicherungen sind, die die App in diesem Chat vor dem
   Überschreiben angelegt hat, dass manche inzwischen entfernt sein können,
   dass Entfernen über einen vorgeschlagenen normalen Befehl geschieht (etwa
   `rm -- '<backup-pfad>'`, bei Sudo-Einträgen mit `sudo`), der die üblichen
   Prüfungen und die Bestätigung durchläuft, und dass der Nutzer sie ohne
   Befehlsausführung auf dem Server selbst entfernen muss. Die Pfade stehen
   als nicht vertrauenswürdiger Inhalt gefencet (Spec 0039, Art
   `file_backups`). Der Abschnitt steht hinter dem zwischengespeicherten,
   stabilen Teil des Systemprompts (Spec 0064), wird nie von der Verdichtung
   entfernt (Spec 0057) und existiert in jeder Prompt-Sprache. Ohne Einträge
   gibt es keinen Abschnitt, der Prompt ist unverändert.
5. **Ergebnis.** Nach der Bestätigung wird geschrieben; Erfolg oder Fehler
   samt Backup-Pfad gehen als Ergebnis in den KI-Kontext zurück. Hat sich
   die Zieldatei seit der Vorschau geändert (oder ist sie neu entstanden),
   wird nicht geschrieben: Der Nutzer sieht einen Hinweis, die KI bekommt
   denselben Text und kann einen neuen Vorschlag machen. Verglichen wird
   zuerst der **Ort**: wohin der Pfad zeigt, nachdem jedem Link auf dem Weg und
   am Ende gefolgt wurde. Er wird beim Vorschlag festgehalten und vor jedem
   Schritt, der schreibt (Backup, Ersetzen oder Anlegen; regulär und mit Sudo),
   erneut bestimmt; zeigt der Pfad inzwischen woandershin, wird nicht
   geschrieben, auch wenn dort derselbe Inhalt steht. Eine Datei, die es beim
   Vorschlag nicht gab, wird **exklusiv** am festgehaltenen Ort angelegt: Was
   dort inzwischen entstanden ist, wird nicht überschrieben. Mit Sudo entsteht
   sie nur unter dem genehmigten Dateinamen (in dem Ordner, zu dem der Pfad
   führt): Ist dieser Name selbst ein Link, auch schon beim Vorschlag, wird
   nicht geschrieben. Wurde beim Vorschlag ein Ort festgehalten, muss der Pfad,
   unter dem root die Datei anlegt, genau dieser Ort sein; lässt er sich bei
   der Genehmigung nicht bestimmen, wird nicht geschrieben (das gilt für jeden
   Schritt, der schreibt). Lässt sich der Ort
   beim Vorschlag nicht bestimmen (ein Ordner auf dem Weg ist für den
   Login-Nutzer nicht durchsuchbar, ein Link nicht lesbar, eine Link-Schleife),
   wird er nicht verglichen und das Schreiben als nicht geprüft vermerkt.
   Außerdem verglichen wird, wo lesbar, der Inhalt, sonst Größe und Änderungszeit. War der Inhalt bei der
   Vorschau lesbar, bestätigt ihn nur wieder der Inhalt: Ist die Datei beim
   Schreiben nicht mehr lesbar oder prüfbar, wird nicht geschrieben (kein
   Ausweichen auf Größe und Änderungszeit). Beim Schreiben mit Sudo gilt das auch
   für die Sicherungskopie, die als Letztes vor dem Ersetzen entsteht: Ist
   ihr Inhalt nicht lesbar (etwa weil die Datei nur für root lesbar ist),
   vergleicht der Ablauf deren Größe und Änderungszeit mit der Vorschau; meldet
   die Kopie keine Größe oder keine Änderungszeit, obwohl die Vorschau eine
   hatte, wird nicht geschrieben. Ungeprüft bleibt ein Schreiben außerdem in zwei Fällen: War bei der
   Vorschau nichts feststellbar, gilt das Verhalten wie bisher; ebenso, wenn
   der Server für die Datei keine Größe meldet und kein Inhalt lesbar ist.
   Die Ablehnung steht im Aktivitätsprotokoll als
   fehlgeschlagenes Schreiben, spätere Aktionen derselben KI-Antwort
   brauchen danach eine Bestätigung; ein erfolgreiches Schreiben vermerkt, ob
   die Prüfung möglich war.

### 4.3 Privilegierte Schreibzugriffe

Die Dateisitzung läuft mit den Rechten des SSH-Login-Nutzers. Ein Schreiben
auf eine root-eigene Datei (`/etc/nginx/nginx.conf`) scheitert deshalb mit
„Zugriff verweigert“, sofern man nicht als root verbunden ist. Ist für den
Server ein Sudo-Passwort hinterlegt (Spec 0018), gilt:

1. Der reguläre Schreibversuch kommt zuerst. Gelingt er, ist nichts weiter
   zu tun.
2. **Keine stille Eskalation.** Dass das hinterlegte Sudo-Passwort für das
   Schreiben verwendet werden kann, steht **schon im Bestätigungsdialog**,
   bevor der Nutzer bestätigt (Spec 0068 Teil 3, Spec 0018 Abschnitt 7).
   Nur dann, wenn der Dialog es angekündigt hat, darf nach einem Rechte-Fehler
   mit Sudo geschrieben werden; eine zweite Rückfrage gibt es nicht.
3. Der Inhalt wird in eine temporäre Datei im Home-Verzeichnis des
   Login-Nutzers geschrieben (noch vor dem Backup aus Punkt 4) und dann mit
   `sudo -S install -m <modus> <temp> <ziel>` an den Zielort gebracht; die
   temporäre Datei wird danach entfernt.
   `install` setzt Rechte und Eigentümer des Ziels in einem Schritt, statt sie
   von der temporären Datei zu erben. Eine bestehende Datei behält ihren
   Modus, eine neue bekommt 0644. War die Zieldatei beim Vorschlag nicht
   vorhanden (4.2, Punkt 5), wird sie statt mit `install` mit `sudo -S sh -c`
   exklusiv angelegt (Umleitung unter `set -C`, `umask 022`, also 0644): Liegt
   dort inzwischen eine Datei, ein Link oder ein Ordner, wird nicht
   geschrieben. Dafür braucht die sudoers-Regel `sh`. Scheitert das Schreiben
   selbst erst nach dem Anlegen, meldet die App einen Fehler; eine
   unvollständige Datei kann zurückbleiben.
4. Das Backup aus 4.2, Punkt 4 entsteht in diesem Fall ebenfalls mit Sudo
   (`sudo -S cp -p`), weil die Zieldatei sonst nicht kopierbar wäre. Auch
   hier wird ein schon vorhandener Name oder Symlink am Backup-Pfad nie
   überschrieben oder durchgeschrieben: Die Kopie entsteht zuerst unter einem
   zufälligen Namen und wird dann ohne Überschreiben auf den Backup-Namen
   gelinkt. Die App prüft über SFTP vor dem Linken, dass der Backup-Name
   noch frei ist, und danach, dass er eine reguläre Datei ist, die mit der
   Zwischenkopie in Größe, Rechten, Eigentümer, Gruppe und Änderungszeit
   übereinstimmt; fehlt dem Eintrag der Dateityp, die Größe, der Eigentümer, die Gruppe
   oder die Änderungszeit (bei Backup-Name oder Zwischenkopie), gilt die
   Prüfung als fehlgeschlagen. Da `ln` ohne `-T` läuft, kann es den Link als Eintrag in einem
   Verzeichnis am Backup-Namen anlegen, wenn dieses Verzeichnis nach der
   Freiheitsprüfung erscheint oder die Prüfung es nicht sehen kann. Die
   Prüfung erkennt das (kein Backup wird akzeptiert), die Aktion scheitert vor
   dem Schreiben mit einer Meldung, die den Grund nennt; die Zwischenkopie
   und ein solcher Link werden nach Möglichkeit entfernt. Scheitert das Backup, scheitert der Schreibvorgang. Ein erfolgreiches Schreiben
   speichert das Backup im Chat wie in 4.2 Punkt 4, mit dem Vermerk „mit Sudo
   angelegt“.
   Auch hier gilt die Größenbegrenzung: Liefert die Datei beim Lesen mehr
   Bytes, als ihre Größenabfrage meldet, scheitert die Aktion, bevor ein
   Sudo-Befehl läuft – kein Backup, die Zieldatei bleibt unverändert; die
   Fehlermeldung im Chat ist dieselbe wie beim regulären Schreiben (Datei
   größer als ihre gemeldete Größe, Datei nicht geändert). Lässt
   sich die Datei ohne Sudo gar nicht lesen, läuft die Sudo-Kopie weiter; der
   SHA-256-Wert „vorher“ fehlt dann.
   Die Sudo-Kopie prüft nicht, ob sich die Datei währenddessen ändert, ist
   aber selbst größenbegrenzt: `cp -p` läuft unter einem Dateigrößen-Limit (`ulimit -f`) von der gemeldeten Größe der Datei
   plus einem Byte, aufgerundet auf ganze Blöcke. Wächst die Datei über das
   Limit (auch eine ohne Sudo nicht lesbare Datei), bricht die Kopie ab, die Teilkopie wird mit Sudo entfernt, die
   Zieldatei wird nicht geschrieben, und die Aktion endet mit demselben
   sichtbaren Fehler wie oben (Datei größer als ihre gemeldete Größe, Backup
   abgebrochen) und einem Eintrag „Datei-Schreiben fehlgeschlagen“ im Protokoll (Spec 0057).
   Die Sudo-Kopie läuft über eine Shell, also muss sudo das Ausführen von `sh`
   erlauben. Ist sudo auf bestimmte Befehle beschränkt (etwa `cp`, aber nicht
   `sh`), scheitert die Sudo-Kopie, damit das Backup und somit der
   Schreibvorgang; die Aktion endet mit einem sichtbaren Fehler, die Zieldatei
   bleibt unverändert. Es gibt keinen Ersatzweg ohne Größenbegrenzung.
5. Ist **kein** Sudo-Passwort hinterlegt (oder wurde es nicht angekündigt),
   wird der Fehler unverändert gemeldet, mit dem Hinweis, dass für den Pfad
   erhöhte Rechte nötig sind. Es gibt keinen stillen Ersatzweg.

Die Sudo-Kommandos aus Punkt 3 und 4 (`cp`, `ln`, `rm`, `install`, das
exklusive Anlegen) laufen unter
`/bin/sh -c`, unabhängig von der Login-Shell des Kontos (bash, zsh, csh/tcsh,
fish …). Die Login-Shell liest nur einen festen Skripttext; die Pfade stehen
nicht darin, sondern folgen als Ziffernfolgen (je Byte drei Oktalziffern) und
werden erst von `/bin/sh` zurück in die genauen Bytes verwandelt. So sind
`'`, `\`, `!`, `$`, Backticks, Leerzeichen, Zeilenumbrüche und andere
Steuerzeichen im Pfad reine Daten. Die Pfade folgen an `cp`, `ln`, `rm` und
`install` nach `--`, damit keiner als Option gelesen wird (auch ein relativer
Pfad wie `-rf` nicht). Nur ein Pfad mit NUL-Byte wird vor dem ersten
Sudo-Kommando abgelehnt. Das Passwort bleibt allein auf stdin. Wie bisher
braucht der Backup-Kopierschritt `sh` in der sudoers-Regel (`sudo sh -c`), ebenso
das exklusive Anlegen;
`ln`, `rm` und `install` laufen direkt unter `sudo`.

Der Sudo-Fallback führt Kommandos aus. Erlaubt der Server keine
Befehlsausführung, wird er weder angekündigt noch versucht und löst keine
Bestätigung wegen des Sudo-Passworts aus; das Schreiben scheitert mit dem
Fehler „Zugriff verweigert“.

Auch Lesen kann an Rechten scheitern. Dort wird der Fehler gemeldet, ohne
Sudo-Eskalation; die KI kann stattdessen ein regulär geprüftes
`sudo cat <pfad>` vorschlagen.

### 4.4 Was die KI nicht darf

Löschen, Umbenennen und Ordner anlegen werden der KI **nicht** als
Dateiaktionen angeboten. Will sie etwas löschen oder verschieben, schlägt
sie ein gewöhnliches Shell-Kommando vor, das durch die Filter-Engine
inklusive der harten Sperrliste läuft (Spec 0002, Abschnitt 3.1). Für diese
Operationen bietet SFTP keinen der Vorteile aus Abschnitt 2 (kein Diff, kein
Quoting-Problem), aber ein zusätzliches Umgehungsrisiko; einen zweiten Weg
gibt es deshalb nicht.

### 4.5 Was der Server erlaubt

Die KI bekommt nur die Werkzeuge, die der Server der Sitzung anbietet:

- **Keine Befehlsausführung:** `suggest_command` entfällt. Ein Abschnitt nach
  den freigegebenen Befehlen sagt der KI (in jeder Prompt-Sprache), dass sie nur
  mit `read_remote_file` und `write_remote_file` Dateien lesen und schreiben kann.
- **Kein SFTP:** `read_remote_file` und `write_remote_file` entfallen; der
  Abschnitt sagt, dass die KI nur Befehle vorschlagen kann.
- **Weder Befehlsausführung noch SFTP** (z. B. nur eine Shell): beide Fälle
  zugleich; die KI bekommt keines der drei Werkzeuge, und der Abschnitt sagt,
  dass sie weder Befehle vorschlagen noch Dateien lesen oder schreiben kann.
- **Beides vorhanden:** Werkzeugliste und Prompt sind unverändert.

Werkzeugliste und Abschnitt werden bei jeder Nutzer-Nachricht aus den aktuellen
Fähigkeiten des Servers neu gebildet, nicht nur beim Verbinden; ändern sich die
Fähigkeiten in der Sitzung (z. B. nach einer Wiederverbindung), gilt das ab der
nächsten Nachricht. Fehlt der SFTP-Kanal (z. B. weil das Öffnen beim Verbinden
kurz fehlschlug), versucht die App vor dieser Neubildung einmal, ihn zu öffnen
(nur über das SFTP-Subsystem, nie über einen Exec-Kanal, zeitlich begrenzt
einschließlich der Wartezeit auf andere Zugriffe auf die Sitzung); gelingt das,
sind die Dateiwerkzeuge wieder da. Scheitert der Versuch, bleiben sie
verborgen, ohne Fehlermeldung und ohne die Nachricht über die Zeitgrenze hinaus
zu verzögern. Eine endgültige Absage des Servers – er lehnt das SFTP-Subsystem
ab oder beendet den Kanal, bevor er sich meldet – wird für die Sitzung gemerkt
(auch wenn sie schon beim Verbinden kam) und nicht bei jeder Nachricht neu
versucht, bis zu einer Wiederverbindung oder einem später gelungenen Öffnen
(etwa im Dateibrowser). Eine Zeitüberschreitung gilt nicht als endgültig; der
nächste Versuch kommt mit der nächsten Nachricht.

Schlägt die KI trotzdem eine Aktion einer entfallenen Art vor (und kommt ein
MCP-Client mit einer solchen Aktion), endet sie sofort mit einem Fehler – ohne
Bestätigungsdialog und ohne Filter-Auswertung. Der Chat zeigt je fehlender
Fähigkeit einen eigenen Text (Fehlercode `ACTION_EXEC_MISSING` bzw.
`ACTION_SFTP_MISSING`), der sagt, was fehlt und dass nichts ausgeführt wurde.
Das ist nur eine Ablehnung; sie gibt keine Aktion frei und ändert keine
Filter-Entscheidung. Wie eine blockierte oder abgelehnte Aktion zählt sie als
frühere Ablehnung derselben KI-Antwort (Spec 0068, Teil 4): eine spätere Aktion
derselben Antwort läuft dann nicht ohne Bestätigung. Vor der Ablehnung einer
Dateiaktion versucht die App einmal, den SFTP-Kanal (nur Subsystem) zu öffnen,
falls er zuvor wegen eines fehlgeschlagenen Öffnens als nicht verfügbar galt.

## 5. Manueller Dateibrowser

Der Nutzer kann Verzeichnisse auflisten und wechseln, Dateien herunterladen
und hochladen, Einträge löschen, umbenennen, verschieben, Ordner anlegen und
Rechte ändern; die einzelnen Aktionen und ihre Bestätigungen beschreibt
Spec 0054.

- **Keine Filter-Engine.** Direkte Nutzeraktionen, wie im interaktiven
  Terminal (Spec 0005, Abschnitt 1).
- **Nativer Dateidialog.** Herunterladen in einen gewählten Pfad und
  Hochladen laufen über den Dialog des Betriebssystems. Es wird nie ohne
  explizite Auswahl auf die lokale Festplatte geschrieben oder von ihr
  gelesen; welche lokalen Dateien gelesen werden dürfen, regelt 5.2.
- **Bestätigung.** Löschen verlangt immer eine Rückfrage, auch als
  Nutzeraktion, damit ein Fehlklick nichts zerstört.
- **Übertragungen** laufen asynchron, blockieren die Sitzung nicht und zeigen
  ihren Fortschritt.

### 5.1 Oberfläche

Der Dateibrowser ist eine umschaltbare Ansicht im rechten Bereich neben dem
Terminal. Der Umschalter „KI | Terminal | Dateien“ sitzt in der Kopfzeile der
Sitzung (ein Segment-Schalter mit Symbolen; der KI-Chat bleibt immer sichtbar,
Terminal und Dateien schließen sich im rechten Bereich aus, und die Markierung
der Rechteerhöhung bleibt am Segment „Dateien“). Der rechte Bereich ist der
„direkte Zugriff auf den Server“, links liegt der KI-Chat. Der Browser zeigt
eine Werkzeugleiste (Aufwärts, Ausgangsverzeichnis, Aktualisieren,
Neuer Ordner, Hochladen, Spaltenmenü, Rechteerhöhung), eine Pfadleiste und eine Dateiliste (Name, Größe, Rechte,
Änderungsdatum). Aktionen stehen im Kontextmenü und im Drei-Punkte-Menü
(Spec 0054), Upload geht per Button oder Drag-and-Drop aus dem
Betriebssystem. Spaltenbreiten und Bereichsaufteilung sind verstellbar
(Spec 0053).

Die **Pfadleiste** zeigt den aktuellen Pfad als Brotkrumen-Leiste in
Festbreitenschrift: Jedes übergeordnete Segment ist eine Schaltfläche, die
dieses Verzeichnis lädt; das letzte Segment ist hervorgehoben. Ein Klick auf
den leeren Teil der Leiste, auf das letzte Segment oder Strg/Cmd+L (bei Fokus
im Dateibrowser) wechselt zum bearbeitbaren Pfadfeld: Enter lädt den Pfad;
erst nach erfolgreichem Laden erscheint wieder die Brotkrumen-Leiste mit dem
neuen Pfad. Scheitert das Laden, bleibt das Feld mit dem getippten Text offen
und der Fehler wird angezeigt. Escape oder Fokusverlust stellt die
Brotkrumen-Leiste mit dem zuletzt geladenen Pfad wieder her. Beim Überfahren
des Namens eines symbolischen Links erscheint „Name -> Ziel“.

### 5.2 Welche lokalen Dateien gelesen werden dürfen

Die Oberfläche ist keine Vertrauensgrenze: Sie zeigt auch KI-erzeugte
Inhalte. Ein lokaler Pfad gilt deshalb nicht schon, weil die Oberfläche ihn
nennt. Für Upload, die Überschreib-Vorschau beim Upload und die
Änderungserkennung von „Lokal öffnen“ liest die App nur Dateien, die der
Nutzer in dieser Sitzung freigegeben hat:

- **Ausgewählt:** im nativen Öffnen-Dialog des Upload-Buttons oder im
  Ordner-Dialog von „Ordner hochladen“. Die App öffnet den Dialog selbst; die
  Oberfläche kann keinen Pfad vorgeben.
- **Abgelegt:** per Drag-and-Drop aus dem Betriebssystem auf das Fenster.
  Maßgeblich sind die Pfade, die das Betriebssystem beim Ablegen meldet, nicht
  ein von der Oberfläche genannter Pfad. Ein Ablegen gilt für die Sitzung, deren
  Dateibrowser es entgegennimmt, und verfällt nach kurzer Zeit, wenn es
  niemand entgegennimmt.
- **Eingefügt:** „Einfügen“ im Kontextmenü der leeren Fläche. Die App liest
  die Dateiverweise selbst aus der Zwischenablage und zeigt einen nativen
  Dialog mit den Dateien und dem Zielordner; nur nach „Hochladen“ werden die
  Pfade freigegeben, bei „Abbrechen“ nichts. Die Oberfläche kann keinen Pfad
  vorgeben und erfährt die Pfade erst nach der Bestätigung.
- **Eigene Bearbeitungskopie:** Dateien in der Bearbeitungskopie dieser
  Sitzung („Lokal öffnen“). Die Bearbeitungskopie einer anderen Sitzung zählt
  nicht.

Ist ein Ordner freigegeben, gelten auch die Dateien darunter als freigegeben;
darauf beruht der Ordner-Upload (Spec 0054, Teil 3), der jede Datei einzeln
gegen die Freigabe prüft, kurz bevor er sie liest. Ob ein Pfad unter einer
Freigabe liegt, wird am tatsächlichen Ziel entschieden: Ein Pfad mit `..`
oder ein symbolischer Link, der aus der Freigabe hinausführt, ist nicht
freigegeben.

Jeder andere lokale Pfad wird abgelehnt, bevor etwas gelesen wird: Upload und
Überschreib-Vorschau scheitern mit einer Meldung, die Änderungserkennung
meldet keinen Zeitstempel. Freigaben bestehen nur im Speicher und enden, wenn
die Sitzung getrennt wird.

### 5.3 Ergebnisse und Fehler

Jede Aktion meldet ihr Ergebnis (Spec 0067, Teil B). Ein Fehler beim
Dateizugriff erscheint mit verständlichem Grund, etwa fehlende Rechte,
bestehendes Ziel oder getrennte Verbindung; die Verbindung selbst bleibt
dabei bestehen.

### 5.4 Nur der aktive Tab nimmt Drops an

Jede geöffnete Sitzung bleibt beim Tab-Wechsel bestehen (Spec 0017). Ein
Ablegen aus dem Betriebssystem wird nur vom Dateibrowser des **aktiven Tabs**
entgegengenommen, und nur, solange dessen Ansicht „Dateien“ gewählt ist;
sonst würden mehrere Hintergrund-Tabs gleichzeitig zum Ziel.

Das Ziel richtet sich nach der **Zeigerposition**: Der Dateibrowser nimmt ein
Ablegen nur an, wenn der Zeiger über seinem sichtbaren Bereich liegt (das
ganze Dateien-Feld samt Werkzeugleiste). Ein Ablegen über dem Chat, dem
Terminal oder einer anderen Fläche lädt nichts hoch; über dem Chat geht es an
dessen Ablege-Handler (Spec 0110). Jedes Ablegen hat höchstens einen
Empfänger. Die Ablege-Markierung des Dateibrowsers erscheint nur, solange der
Zeiger beim Ziehen über ihm ist, und verschwindet beim Verlassen, beim
Abbruch und beim Ablegen.

Die Zeigerposition gilt auf jeder Plattform und bei jeder Anzeigeskalierung
für die Fläche, über der der Zeiger tatsächlich steht: Unter macOS liefert das
Betriebssystem sie bereits in logischen Pixeln, unter Windows und Linux in
physischen Pixeln; sie wird entsprechend umgerechnet, damit etwa bei
Retina-Skalierung ein Ablegen über dem Dateibrowser nicht beim Chat landet.

## 6. Zugesichertes Verhalten (durch automatische Tests belegt)

- Die Abbildung auf `sftp-read`/`sftp-write`, die Pfad-Normalisierung, die
  Größengrenze, die Redaktion gelesener Inhalte, der Backup-Pfad, die
  Diff-Vorschau und die Sudo-Ankündigung sind mit Test-Doubles geprüft.
- Werkzeugliste und Prompt-Abschnitt je Fähigkeit des Servers, die sofortige
  Ablehnung einer Aktion ohne die Fähigkeit (Chat und MCP) und der
  ausbleibende Sudo-Fallback samt Sudo-Ankündigung ohne Befehlsausführung, der
  Fall ohne beides und die Neubildung bei jeder Nachricht sind mit Test-Doubles
  geprüft (Abschnitt 4.5).
- Upload, Download, Verzeichnisliste, Umbenennen und Löschen sind gegen einen
  echten SFTP-Server im Test geprüft, auch über den erhöhten Kanal
  (Spec 0067).

## 7. Grenzen

- **Symbolische Links** werden mit einem Link-Symbol vor dem Namen
  (für Screenreader als „symbolic link" beschriftet) aufgelistet; hinter
  dem Namen steht das Linkziel als blasses „→ Ziel“ in Festbreitenschrift
  (gekürzt; der Hover-Text enthält das Ziel bis 200 Zeichen, längere Ziele
  werden dort mit „…“ abgeschnitten), sofern es lesbar ist; der Text bleibt
  reiner, maskierter Text. Die
  Liste löst pro Link das Ziel mit einem `stat` auf:
  - Ein Link auf einen **Ordner** erscheint mit dem Ordner-Link-Symbol, sortiert
    unter den Ordnern, ist wie ein Ordner anklickbar und hat das
    Ordner-Kontextmenü. Geöffnet wird der **logische Pfad** des Links (wie
    `cd` in der Shell): Das Pfadfeld zeigt den Linkpfad, „Nach oben" geht
    zum logischen Elternordner.
  - Ein Link auf eine **Datei** erscheint mit dem Link-Symbol
    und ist nicht navigierbar.
  - Ein **defekter** Link (Ziel fehlt oder ist nicht zugänglich) wird
    abgeblendet dargestellt, ist nicht navigierbar und lässt die Liste nicht
    scheitern.
  - Eigenschaften zeigen den Typ als Link (auf Ordner / auf Datei / defekt)
    und das Linkziel.
  - **Rekursive Operationen** (Löschen, chmod/chown rekursiv, Ordner-Download-Baum) folgen einem Link nie in den Zielordner;
    Löschen entfernt nur den Link. Wird ein Ordner im Baum erst während
    eines rekursiven Löschens, chmod oder chown durch einen Link ersetzt,
    bricht die Aktion ab, statt dem Link zu folgen; im erhöhten Modus laufen
    Löschen, chmod und chown dort als ein Befehl auf dem Server, soweit die
    Werkzeuge des Servers dafür als sicher erkannt werden, sonst als geprüfte
    Einzelschritte (Spec 0054, Teil 3).
    Ob ein Schreibvorgang das Ziel oder den
    Link ersetzt, ist nicht festgelegt und hängt vom Server ab; das betrifft
    etwa Pfade unter `sites-enabled`.
- **Backups** (`.smartssh-backup-*`) sammeln sich auf dem Server an; die App
  räumt sie nicht von selbst auf. Der Chat merkt sich die Backups, die er
  angelegt hat (4.2 Punkt 4); die KI kann einen Befehl zum Entfernen
  vorschlagen (mit der üblichen Bestätigung), und eine Erweiterung kann sie
  über die Erweiterungs-Schnittstelle (Spec 0038) auflisten und einzeln
  entfernen. Die Oberfläche des Kerns listet sie nicht. Bekannte Grenze: Ein
  Backup, das ein von der KI ausgeführter Befehl oder jemand außerhalb der App
  entfernt hat, bleibt in der Liste, bis ein Entfernen über die
  Erweiterungs-Schnittstelle „schon weg“ meldet. „Schon weg“ meldet sie nur,
  wenn der Server ausdrücklich „keine solche Datei“ antwortet; jeder andere
  Fehler lässt den Eintrag stehen. Ein Eintrag gilt nur in Sitzungen des
  Servers, zu dem sein Chat gehört.
- **Große Verzeichnisse** (mehrere tausend Einträge) werden vollständig
  geladen, ohne Seitenaufteilung.
- Die 256-KB-Grenze für die KI wird beim Lesen selbst durchgesetzt (4.1);
  eine zwischen Abfrage und Lesen gewachsene Datei wird abgelehnt. Für den Dateibrowser gilt die engere Regel aus Spec 0086.
