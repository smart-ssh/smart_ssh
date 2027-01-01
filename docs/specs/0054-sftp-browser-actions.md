# Spec 0054 — Dateibrowser: Aktionen und Menüs

Status: umgesetzt
Zweck: Welche Aktionen der Dateibrowser dem Nutzer anbietet, wie er sie bestätigt und welche Schutzmechanismen für manuelle, server-verändernde Aktionen gelten, darunter der Ablauf „Lokal öffnen, bearbeiten, Upload anbieten“.
Bezüge: Spec 0020 (Dateibrowser, Freigabe lokaler Pfade), Spec 0053 (Layout), Spec 0058 (Meldungen), Spec 0067 (erhöhter Modus, Erfolgsmeldungen), Spec 0086 (Größengrenzen), ADR 0144 (Ordner-Upload), ADR 0182 (Werkzeugwahl des erhöhten rekursiven Befehls).

## Sicherheitsmodell

**Manuelle Dateibrowser-Aktionen laufen weder durch die Filter-Engine noch
durch die KI-Zweitmeinung.** Die Filter-Engine schützt vor der **KI**, deren
Vorschläge geprüft werden müssen. Löst der **Nutzer selbst** im Browser eine
Aktion aus, ist er der vertrauenswürdige Akteur, wie beim Tippen im
Terminal.

Stattdessen gelten für manuelle Aktionen:

1. **Bestätigung bei gefährlichen oder irreversiblen Aktionen:** Löschen und
   Überschreiben. Harmlose Aktionen (Herunterladen, Kopieren, Umbenennen)
   haben keinen Dialog.
2. **Protokollierbarkeit.** Server-verändernde Aktionen (Löschen,
   Umbenennen, Verschieben, Ordner anlegen, Rechte ändern, Hochladen) sind so
   gebaut, dass sie die Quelle „manuell“ tragen. Im erhöhten Modus
   (Spec 0067) hinterlässt jede solche Aktion eine Protokollzeile mit
   Aktion, Pfad, Erfolg und Zielnutzer, nie mit Dateiinhalt. Ein zentrales
   Audit-Log für den normalen Modus gibt es nicht.
3. **Bestehende Schutzmechanismen bleiben:** die Diff-Vorschau beim
   Überschreiben, die Freigabe lokaler Pfade (Spec 0020, Abschnitt 5.2) und
   die Pfad-Validierung.

## Teil 0: Menü öffnet und schließt zuverlässig

Das Drei-Punkte-Menü hinter jedem Eintrag öffnet sich auf Klick, und ein
Klick außerhalb schließt es. Ein Klick auf das Drei-Punkte-Symbol eines
anderen Eintrags wechselt das Menü zu diesem Eintrag, statt es zu schließen
oder offen zu lassen. Es trägt dieselben Aktionen wie das Kontextmenü.

## Teil 1: Kontextmenü und Drei-Punkte-Menü

Rechtsklick auf einen Eintrag öffnet das Kontextmenü; das Drei-Punkte-Menü am
Zeilenende zeigt **dieselben** Aktionen. Welche erscheinen, hängt vom Typ ab
(Datei oder Ordner); „Dateiinhalt kopieren“, „Datei kopieren“ und „Lokal
öffnen“ gibt es nur für Dateien. Die Reihenfolge ist: lesende und lokale Aktionen, ein Trenner,
dann die server-verändernden Aktionen.

Rechtsklick auf **leere Fläche** der Dateiliste (unter den Zeilen oder in einem
leeren Verzeichnis) öffnet an der Mauszeigerposition ein eigenes Menü mit
„Neuer Ordner“, „Neue Datei“ und „Aktualisieren“ (lädt nur die Liste des
aktuellen Ordners neu, wie der Eintrag im Eintragsmenü); das eingebaute Menü des Webviews erscheint
dort nicht. Ist gerade ein Eintrag ausgeschnitten, enthält es zusätzlich
„Einfügen“ (dieselbe Verschiebung wie die Schaltfläche in der Werkzeugleiste),
sonst nicht. Ein Rechtsklick auf eine Zeile öffnet weiterhin das Eintragsmenü.
Klick außerhalb und Escape schließen das Menü; es ist per Tastatur bedienbar
und beschriftet.

Solange das Kontextmenü oder das Drei-Punkte-Menü eines Eintrags offen ist,
bleibt dessen Zeile deutlich hervorgehoben (stärker als beim Überfahren) –
bis das Menü schließt (Escape, Klick außerhalb, Aktion). Es ist immer höchstens
eine Zeile so markiert. Die überfahrene Zeile ist besser sichtbar als zuvor,
und ihr Dateiname ist unterstrichen. Tastaturfokus in einer Zeile nutzt
dieselbe Hervorhebung wie die aktive Zeile; der Kontrast genügt im hellen und
im dunklen Erscheinungsbild.

In der Release-Version unterdrückt die App das eingebaute Webview-Menü (mit
„Neu laden“, das Tabs und Layout verwerfen würde) überall, außer in
Eingabefeldern, Textbereichen und dem Terminal, wo Ausschneiden/Kopieren/
Einfügen bzw. Kopieren der Auswahl erhalten bleiben. Entwicklungs-Builds
behalten das Webview-Menü.

Alle Menüs und Popups des Dateibrowsers (Eintragsmenü per Rechtsklick und
Drei-Punkte-Menü, Menü der leeren Fläche, Rechteerhöhung (Knopf mit Chevron-nach-unten-Symbol) mit dem Formular
„Ziel-Nutzer“) liegen immer vollständig im Fenster: Sie öffnen nach unten und
rechts, klappen am unteren bzw. rechten Fensterrand nach oben bzw. links auf
und werden notfalls verschoben; ist das Fenster kleiner als das Menü, scrollt
das Menü. Beim Ändern der Fenstergröße wird neu platziert. Im schmalen Layout bleiben die Menüs
unten angedockt.

## Teil 2: Lesende und lokale Aktionen (ohne Bestätigung)

- **Herunterladen** direkt in den Download-Ordner des Betriebssystems, oder
  **Herunterladen nach…** mit Dialog in einen gewählten Pfad. Ordner werden
  rekursiv heruntergeladen und landen als `<Zielordner>/<Ordnername>/…`.
  Jede Datei erscheint als eigene Übertragung mit Fortschritt.
- **Geschwindigkeit und Restzeit:** Jede laufende Übertragung zeigt unter dem
  Fortschrittsbalken die übertragenen und die gesamten Bytes, die
  Geschwindigkeit (gleitender Mittelwert der letzten ca. 5 Sekunden, in KB/s
  oder MB/s) und die geschätzte Restzeit (`mm:ss` bzw. `h:mm:ss`). Ist die
  Gesamtgröße unbekannt oder die Geschwindigkeit 0, steht statt der Werte „—“.
  Bei Ordnerübertragungen gelten die Werte für den ganzen Ordner. Die Anzeige
  aktualisiert sich höchstens etwa zweimal pro Sekunde; die Zahlen haben eine
  feste Breite, damit die Zeile nicht springt.
- **Dateiinhalt kopieren:** Der Text der Datei geht in die Zwischenablage.
  Binärdateien und Dateien über der Grenze aus Spec 0086 (50 MB) werden mit
  einer Meldung abgelehnt; große Dateien zeigen Fortschritt und lassen sich
  abbrechen.
- **Datei kopieren:** Eine einzelne Remote-Datei beliebigen Typs geht als
  Datei in die Zwischenablage; im Dateimanager des Betriebssystems (Finder,
  Explorer, Linux-Dateimanager) lässt sie sich einfügen. Gilt nicht für Ordner
  und nicht für mehrere Einträge. Die Obergrenze ist 50 MB wie bei „Dateiinhalt
  kopieren“; darüber erscheint dieselbe Meldung und nichts wird geladen.
  Fortschritt und Abbrechen wie dort; ein Abbruch hinterlässt keine Datei und
  ändert die Zwischenablage nicht. Die Aktion arbeitet im normalen und im
  erhöhten Kanal. Die Datei wird mit ihrem Namen in einen privaten
  Zwischenordner der App geladen (nur für den eigenen Nutzer lesbar); die
  Zwischenablage verweist darauf. Die App öffnet oder startet die Datei nie.
  Eine neue „Datei kopieren“-Aktion ersetzt die vorige Zwischendatei. Kann die
  Plattform oder Sitzung keine Datei in die Zwischenablage legen, erscheint
  eine Meldung und sonst ändert sich nichts.
- **Pfad kopieren:** der Remote-Pfad in die Zwischenablage.
- **Eigenschaften:** Name, Pfad, Typ, Größe, Rechte (symbolisch und
  numerisch), Besitzer, Gruppe und Änderungsdatum.
- **Aktualisieren:** lädt den aktuellen Ordner neu.
- **Lokal öffnen:** siehe Teil 4.

## Teil 3: Server-verändernde Aktionen

Kein Filter- oder KI-Gate; Bestätigung bei Irreversiblem.

- **Rechte bearbeiten (chmod):** Ein Dialog mit Checkbox-Matrix
  (Besitzer/Gruppe/andere × lesen/schreiben/ausführen) und numerischer
  Eingabe sowie eigenen Kästchen für setuid, setgid und sticky (mit kurzem
  Hinweis). Für Ordner optional rekursiv, deutlich gekennzeichnet; das
  Ergebnis nennt die Zahl der geänderten Einträge (nicht, wenn die Änderung
  im erhöhten Modus als Befehl auf dem Server läuft, s. u.). Rekursiv arbeitet es wie
  `chmod -R` mit großem `X`: Dateien erhalten genau die gewählten neun
  Rechtebits; Ordner erhalten dieselben Bits plus „ausführen“ für jede
  Klasse (Besitzer/Gruppe/andere), die „lesen“ hat, damit sie betretbar
  bleiben. Sonderbits setzt die rekursive Anwendung nie auf Dateien; Ordner
  behalten ihre eigenen Sonderbits, außer der Nutzer hat sie im Dialog
  geändert – dann erhalten nur Ordner die gewählten. Rekursiv folgt es
  symbolischen Links nicht (Links unterhalb des Ordners bleiben unberührt,
  ebenso ihr Ziel). Bei gesetztem
  „rekursiv“ zeigt der Dialog eine Zeile wie „Ordner: 755, Dateien: 644“.
  Ohne „rekursiv“ wird genau der Dialogwert gesetzt. Die Eigenschaften
  zeigen die Rechte ebenfalls vierstellig.
- **Besitzer ändern (chown):** Der Menüeintrag „Besitzer ändern…“ (Dateien und
  Ordner) öffnet einen Dialog mit Benutzer und Gruppe, vorbelegt mit dem
  aktuellen Namen (oder der Nummer, wenn der Name unbekannt ist). Eingabe ist
  ein Name oder eine Nummer. Namen werden über `/etc/passwd` und `/etc/group`
  des Servers (wie die Besitzer-Spalte) in Nummern aufgelöst; ein unbekannter
  Name bricht mit einer klaren Meldung ab, ohne etwas zu ändern. Eine Seite,
  die der Nutzer nicht verändert (oder leer lässt), bleibt unverändert; sind
  beide unverändert, ist „Übernehmen“ gesperrt. Für Ordner optional „auf den
  Inhalt anwenden“ mit Warnhinweis: Es läuft denselben Baum ab wie das
  rekursive chmod (erst lesen, dann von unten nach oben ändern), folgt
  symbolischen Links nicht (Links unterhalb des Ordners bleiben unberührt),
  zeigt eine Fortschrittszeile mit Abbrechen-Knopf („Besitzer ändern: …“)
  und meldet am Ende die Zahl geänderter Einträge (nicht bei einem Befehl
  auf dem Server, s. u.); bei einem Fehler mitten
  im Baum bleibt Geändertes geändert und der Fehler wird gezeigt. Ohne erhöhte
  Rechte entscheidet der Server (meist darf nur root den Besitzer ändern); ein
  Rechtefehler wird klar angezeigt. Im erhöhten Modus (Spec 0067/0085) läuft
  die Änderung über den erhöhten Kanal mit denselben Prüfungen wie die
  anderen Aktionen (Vermerk im Dialog, Protokollzeile als erhöhte Änderung,
  Hinweis „(als <Nutzer>)“ am Ende der Meldung); wurde der erhöhte Modus vor
  dem Start ausgeschaltet, scheitert die Aktion mit der Meldung zum
  inaktiven erhöhten Modus und ändert nichts.
- **Ordner ohne „ausführen“:** Liefert das Auflisten eines Ordners keine
  Einträge und hat der Ordner selbst kein „ausführen“-Bit, zeigt die Liste
  „Keine Berechtigung, diesen Ordner zu öffnen (x fehlt)“ statt eines leeren
  Ordners.
- **Löschen:** Datei oder Ordner, **Bestätigung immer**. Bei Ordnern zeigt
  der Dialog vorab, wie viele Dateien und Ordner gelöscht werden (Vorschau
  wie beim zweistufigen Löschen eines Servers). Ordner werden von unten nach
  oben geleert und entfernt.
- **Baum ändert sich während der Aktion:** Rekursives Löschen, chmod und chown
  bleiben im gewählten Ordner, auch wenn sich der Baum ändert, während sie
  laufen. Vor jedem Auflisten und jeder Änderung prüft die App, dass der Pfad
  noch an dieselbe Stelle unterhalb des gewählten Ordners führt und keiner der
  Ordner auf dem Weg (bei chmod/chown auch der Eintrag selbst) inzwischen ein
  Link ist (eine Anfrage nach dem kanonischen Pfad, sonst ein `lstat` je
  Ebene). Ist das nicht mehr so, bricht die Aktion an dieser Stelle mit
  einer übersetzten Meldung ab, die sagt, dass sich der Ordner geändert hat,
  und den nächsten Schritt nennt (Fehlercode `SSH_SFTP_TREE_CHANGED`). Im erhöhten Modus prüft die App außerdem vor der
  ersten Änderung, dass die Ordner über dem gewählten Eintrag unverändert
  sind, auch bei Dateien und bei chmod/chown ohne Rekursion: Der kanonische
  Pfad des Servers für die Wurzel (bei einem einzelnen Eintrag für dessen
  Elternordner) muss der gewählte Pfad sein; antwortet der Server darauf
  nicht, muss jeder Ordner von `/` bis dorthin per `lstat` ein Ordner und
  kein Link sein. Sonst endet die Aktion ebenso, bevor etwas geändert wird;
  ein kanonischer Pfad, der sich später in einem Lauf ändert oder auf den der
  Server später nicht mehr antwortet, gilt als Änderung und wird nicht erneut
  per `lstat` unterhalb der Wurzel geprüft; hat der Server von Anfang an nicht
  geantwortet, geht jede Prüfung des Laufs die `lstat`-Kette erneut von `/` aus.
  Ein relativer gewählter Pfad (`./name`, `name`) wird einmal
  anhand des Pfads von `.` in einen absoluten umgesetzt, bevor der Befehl auf
  dem Server und die Prüfungen laufen (bei einem Server ohne die Erweiterung
  zum Auflösen von Links genügt die einfache SFTP-Abfrage von `.`; die Ordner
  darüber prüft dann die `lstat`-Kette ab `/`). Das gilt auch in der
  Standardansicht (Home-Ordner), deren Einträge relative Pfade haben: rekursives
  Löschen, chmod und chown können dort ebenso als Befehl auf dem Server laufen
  (Bedingungen unten).
  Die Pfadleiste zeigt weiter den geöffneten Ordner und die Vorgangszeile den
  gewählten Eintrag, und die übersetzte Meldung zu `SSH_SFTP_TREE_CHANGED` nennt keinen aufgelösten
  Pfad; andere Fehler der Einzelschritte (zum Beispiel „nicht gefunden“)
  können den aufgelösten absoluten Pfad nennen. Antwortet der Server auf die
  Abfrage von `.` gar nicht oder nicht mit einem absoluten Pfad, endet die Aktion mit
  `SSH_SFTP_TREE_CHANGED`, ohne etwas zu ändern, auch nicht über die
  Einzelschritte. Liegt im Pfad des Home-Ordners ein Link, gilt die Antwort
  des Servers: Nennt sie das Ziel des Links, läuft die Aktion auf dem Pfad im
  Ziel; enthält sie noch den Link, endet die Aktion mit
  `SSH_SFTP_TREE_CHANGED`, ohne etwas zu ändern. Bei den Einzelschritten setzt
  das voraus, dass der Server beim kanonischen Pfad Links auflöst oder nicht
  antwortet; meldet er den Pfad mit dem Link als kanonisch, erkennen sie den
  Link nicht. Ebenso endet chmod und
  chown auf einen einzelnen Eintrag, der inzwischen ein Link ist (die
  Änderung träfe das Ziel); Löschen eines einzelnen Eintrags entfernt nur
  diesen und folgt nichts. Im normalen Modus bleibt es bei den Prüfungen
  unterhalb der Wurzel und der `lstat`-Prüfung der Wurzel bei rekursivem
  chmod/chown.
  Nicht erkannt wird ein Ordner, den ein anderer Benutzer im selben
  Elternordner auf den gewählten Namen umbenennt (die Auflistung liefert
  weder Gerät noch Inode, ADR 0183); die Aktion trifft dann diesen Ordner;
  schon Gelöschtes bzw. Geändertes bleibt. Die Prüfung engt das Fenster ein,
  schließt es aber nicht: Prüfung und Aktion sind getrennte Anfragen, es
  bleibt ein kurzes Restfenster (Threat Model, Abschnitt 6). Kosten: je
  Eintrag eine zusätzliche Anfrage, ohne die Erweiterung eine je Ebene.
- **Im erhöhten Modus auf dem Server:** Rekursives Löschen, chmod und chown
  laufen dort als ein einziger sudo-Befehl (`rm -rf -- <Name>` im betretenen Elternordner,
  `chmod -R -- <Modus> .` bzw. `chown -R -P -h -- <Besitzer> .` im
  betretenen Wurzelordner, unter `/bin/sh -c`, Pfad passend gequotet) – aber nur mit Werkzeugen, die
  den Baum über offene Ordner durchgehen und keinem Link folgen. Der Befehl
  prüft das selbst, bevor er etwas ändert: `rm` muss GNU
  coreutils oder BSD/macOS sein, `chmod` und `chown` nur GNU coreutils
  (BSD/macOS-`chmod` folgt einem Link als letzter Pfadteil, BSD/macOS-`chown`
  liest eine Zahl zuerst als Namen). BusyBox und alles Unbekannte gehen
  den Baum über Pfade durch und folgen einem während des Laufs ersetzten
  Ordner; dort läuft stets der geprüfte Einzelschritt-Weg, ebenso bei einem
  Pfad mit dem Ersatzzeichen U+FFFD (ein nicht-UTF-8-Name, der sich nicht
  ansprechen lässt). Vor dem Werkzeug prüft der Befehl die Wurzel: für chmod
  und chown muss sie ein Ordner und kein Link sein, für Löschen muss sie
  existieren (ein Link zählt, er selbst wird entfernt) und ihr Elternordner
  wird betreten (`cd -P`) und mit dem gewählten Pfad verglichen wie bei chmod
  und chown; `rm` löscht den Eintrag dann über seinen Namen im Elternordner.
  Ist der physische Pfad des betretenen Ordners nicht der gewählte (ein Ordner
  darüber wurde durch einen Link ersetzt), ändert der Befehl nichts und die
  Aktion endet mit `SSH_SFTP_TREE_CHANGED`, ohne die Einzelschritte zu
  starten; bei den übrigen Prüfungen ändert er
  nichts und die Einzelschritte laufen (und melden z. B. „nicht gefunden“).
  chmod und chown betreten die Wurzel (`cd`) und arbeiten auf `.`; ein
  Vergleich des physischen Arbeitsordners (`cd -P`, gelesen vom externen `pwd`-Programm statt vom Shell-Builtin; fehlt es, gilt die Prüfung als nicht bestanden und die Aktion endet mit `SSH_SFTP_TREE_CHANGED`) mit dem
  gewählten Pfad fängt eine dazwischen durch einen Link ersetzte Wurzel (oder
  einen ersetzten Ordner darüber) ab, gleich auf welchem Dateisystem das Ziel
  liegt (dann ändert der Befehl nichts, und die Aktion endet mit
  `SSH_SFTP_TREE_CHANGED`, ohne Einzelschritte); ein relativer Pfad ist zu diesem Zeitpunkt schon absolut (s. oben); bei
  jedem absoluten Pfad weicht der vom Server gelesene physische Pfad ab, wenn
  ein Ordner darüber ein Link ist oder anders geschrieben wurde, und die Aktion
  endet mit `SSH_SFTP_TREE_CHANGED` (bei chmod und chown endet auch ein
  Pfad mit doppeltem Schrägstrich so, beim Löschen nur einer, dessen
  doppelter Schrägstrich nicht unmittelbar vor dem letzten Namen steht; ein
  abschließender Schrägstrich wird ignoriert; in den Einzelschritten gilt
  ein doppelter Schrägstrich an jeder Stelle als dieselbe Stelle); ein Pfad mit `..`
  (auch ein relativer), ein `.`-Teil in einem absoluten Pfad, ein leerer Pfad
  und ein relativer Pfad, der nur aus `.`-Teilen besteht (der Home-Ordner
  selbst, auch für Löschen, chmod und chown), enden im erhöhten Modus so, noch
  bevor etwas geprüft oder geändert wird, auch auf Servern ohne die
  Erweiterung; sonst werden `.`-Teile eines relativen Pfads verworfen.
  Die Einzelschritte laufen nur, wenn der Befehl nichts geändert hat: wenn
  sudo ihn ablehnt, bevor die Shell darunter startet (Werkzeug nicht erlaubt,
  Passwort fehlt oder falsch), bei Ausstieg 70 (Werkzeuge nicht bekannt
  sicher) oder 71 (Wurzel nicht wie verlangt) der gestarteten Shell, oder
  wenn der Server die Ausführungsanfrage ausdrücklich ablehnt (ohne dass
  vorher Ausgabe, Fehlerausgabe, ein Ausstiegsstatus oder ein Ausstiegssignal
  eintraf) oder der Kanal dafür nicht geöffnet werden kann. Eine fehlende
  Startmarke gilt nur bei vollständigem Ergebnis (Ausstiegscode vorhanden,
  Ausgabe nicht abgeschnitten, Kanal vom Server geschlossen) als Ablehnung
  von sudo; endet der Datenstrom ohne Schließen des Kanals, ist es ein
  Fehler. Kann die Shell die Startmarke nicht ausgeben, endet sie sofort mit
  einem eigenen Ausstiegscode (73), noch bevor etwas anderes läuft; das gilt
  als Fehler, nicht als Ablehnung von sudo. Scheitert er
  auf andere Weise, nachdem das Werkzeug begonnen haben kann (anderer Ausstieg
  ungleich 0 der gestarteten Shell, abgerissene Verbindung, ein Startfehler
  nach dem Senden der Anfrage), endet die Aktion mit der übersetzten
  Meldung „teilweise ausgeführt“ (Fehlercode `SSH_SFTP_TREE_CHANGED`: Ordner prüfen,
  Aktion erneut ausführen); es folgen keine Einzelschritte. Ein Stopp oder der
  Entzug des erhöhten Modus bleibt ein Stopp, keine Fehlermeldung.
  Das **Restfenster** je Werkzeugfamilie: `rm` (GNU, BSD/macOS) und `chown` (GNU)
  folgen keinem Link unterhalb der Wurzel; wird die Wurzel von `rm` zwischen
  Prüfung und Start ersetzt, entfernt es den Link selbst, nicht dessen Ziel,
  und ein Elternordner, der nach dem Betreten ersetzt wird, wird nicht
  verfolgt;
  die Wurzel von chmod/chown ist nach dem Betreten kein Operand mehr (offen
  bleibt nur ein Tausch nach dem `cd`; das Werkzeug arbeitet dann auf dem
  betretenen, also dem gewählten Ordner). GNU-`chmod` ab 9.5 folgt keinem Link; ältere
  Versionen ändern jeden Eintrag über seinen Namen und folgen einem Link als
  letztem Teil: ein Eintrag unterhalb der Wurzel, der zwischen
  dem Lesen des Ordners und der Änderung dieses Eintrags durch einen Link
  ersetzt wird, wird verfolgt (Fenster: der Schritt eines Eintrags). Alle übrigen Fälle haben
  das Fenster der Einzelschritte (eine Anfrage zwischen Prüfung und
  Änderung). Werkzeugprüfung, Wurzelprüfung und Werkzeug laufen in einer
  Shell unter demselben sudo; die Shell setzt ihren `PATH` selbst auf
  `/usr/sbin:/usr/bin:/sbin:/bin`, sodass weder der Suchpfad des Aufrufers noch
  der von sudo bestimmt, welches Programm läuft. BSD/macOS gilt nur, wenn
  `uname` ein BSD nennt **und** das aufgelöste Werkzeug in einem dieser
  Systemordner liegt; sonst nimmt der Befehl die Einzelschritte. Der Besitzer
  geht als Zahl an das Werkzeug (GNU mit `+`, damit sie nie als Name gelesen
  wird). BSD/macOS liest eine Zahl zuerst als Namen: dort nimmt jedes chown
  mit Besitzer oder Gruppe immer die Einzelschritte. Das gespeicherte
  Sudo-Passwort geht nur an die eigene Passwortabfrage von sudo (Spec 0018,
  Abschnitte 5 und 8; auch dieser Befehl gehört zu den Aufrufern des
  gespeicherten Passworts). Das Löschen einer einzelnen Datei läuft im
  erhöhten Modus ebenso als Befehl auf dem Server. Die Zeile zeigt, dass die Aktion
  auf dem Server läuft (Spinner und „Läuft auf dem Server…“, ohne Zähler und
  ohne Abbrechen-Knopf; wird die Aktion gestoppt – Ausschalten oder
  Nutzerwechsel mit Bestätigung – oder der erhöhte Modus widerrufen, wird der
  Kanal des Befehls geschlossen und die Aktion in der App beendet; die Zeile
  zeigt „gestoppt“. Das ist nur eine Bitte an den Server: Das Werkzeug läuft
  ohne Terminal und ohne `exec`, kann also bis zum Ende weiterlaufen (nicht
  garantiert beendet); schon Geändertes bleibt; kurze Aktionen zeigen keine Zeile), und der Hinweis
  verschwindet bei Erfolg, Fehler und Rückfall sofort; bei einem Fehler
  bleibt die Zeile mit der Meldung stehen. Der Befehl hält die Verbindung
  nicht für die ganze Dauer gesperrt: Terminal, andere Dateiaktionen und
  Trennen bleiben möglich. Lässt sudo das Werkzeug nicht zu oder ist es nicht
  bekannt sicher, läuft die Aktion mit den geprüften Einzelschritten weiter;
  scheitert es, nachdem es begonnen haben kann, endet die Aktion als
  teilweise ausgeführt (siehe oben).
  Für chmod wird der gewählte Modus symbolisch übergeben: erst Ausführen für
  alle entziehen (`a-x`), dann Lesen und Schreiben wie gewählt, Ausführen wie
  gewählt plus `X` für jede Klasse mit Lesen (z. B. 640 →
  `a-x,u=rwX,g=rX,o-rwx`; die Teile mit `X` stehen vorn, „andere“ wird mit
  `+`/`-` gesetzt, damit ein Sticky-Bit an Ordnern bleibt). Dateien erhalten
  damit genau die gewählten Rechte (auch eine bisher ausführbare Datei: 644
  ergibt 644), Ordner dieselben wie bei den Einzelschritten; setuid und
  setgid an Ordnern bleiben (GNU-`chmod`). Enthält der Modus setuid, setgid
  oder Sticky oder sollen Sonderbits übernommen werden, laufen die
  Einzelschritte. Der Bestätigungsdialog ist unverändert. Im normalen Modus
  bleibt es bei den geprüften Einzelschritten. „Der Baum hat sich geändert“
  (`SSH_SFTP_TREE_CHANGED`) erscheint im Hinweis und in der Zeile in der
  Sprache der Oberfläche.
- **Fortschritt und Abbruch bei Ordnern:** Das rekursive Löschen eines Ordners
  und das rekursive Ändern von Rechten erscheinen als Zeile in derselben Liste
  wie die Übertragungen („Löschen: /tmp/gross“ bzw. „Rechte ändern: …“) mit
  Fortschrittsbalken und „x von y Einträgen“ (bis die Gesamtzahl feststeht,
  nur der Zähler). Die Zahlen steigen nur und werden gedrosselt aktualisiert.
  Jede Zeile hat einen Abbrechen-Knopf: Der Vorgang stoppt vor dem nächsten
  Eintrag, schon Gelöschtes bzw. Geändertes bleibt, und die Zeile zeigt
  „abgebrochen“ mit der Zahl geänderter Einträge. Endet der Vorgang mit einem
  Fehler, zeigt die Zeile den Fehler und ebenfalls die Zahl geänderter
  Einträge. Eine einzelne Datei und ein nicht rekursives Ändern der Rechte
  zeigen keine Zeile; nur im erhöhten Modus kann auch eine einzelne Datei die
  Zeile „Läuft auf dem Server…“ zeigen, wenn der Befehl lange läuft. Im erhöhten Modus zählen diese Vorgänge zu den laufenden
  Operationen, die der Dialog zum Beenden der erhöhten Rechte mit
  „x von y Einträgen“ auflistet.
- **Umbenennen:** per Dialog. Existiert der Zielname schon, warnt die App.
- **Neuen Ordner anlegen** im aktuellen Verzeichnis, per Werkzeugleiste oder
  über das Menü auf leerer Fläche (Teil 1).
- **Neue Datei anlegen** im aktuellen Verzeichnis, über das Menü auf leerer
  Fläche: Ein Namensdialog (mit eigenem Titel) legt eine leere Datei an. Der
  Name darf nicht leer sein, kein „/“ enthalten und nicht „.“ oder „..“ sein;
  ein ungültiger Name wird im Dialog abgelehnt, ohne den Server zu fragen.
  **Ein vorhandener Name wird nie überschrieben:** Gibt es schon eine Datei
  oder einen Ordner dieses Namens, ändert sich nichts und ein Fehler-Hinweis
  sagt, dass der Name bereits existiert — für „Neue Datei“ und „Neuer Ordner“
  gleich. Fehlende Rechte werden einmal versucht und als „Zugriff verweigert“
  gemeldet, ohne Wiederholung. Im erhöhten Modus laufen beide Aktionen über
  den erhöhten Kanal als gewählter Nutzer und werden wie alle erhöhten
  Änderungen protokolliert. Nach Erfolg wird die Liste aktualisiert und ein
  Erfolgs-Hinweis erscheint.
- **Verschieben:** innerhalb des Servers per Ausschneiden und Einfügen.
  Existiert das Ziel schon, warnt die App. Umbenennen und Verschieben sind
  für den Server dieselbe Operation.
- **Überschreiben bei Umbenennen und Verschieben:** Bestätigt der Nutzer in
  der Warnung „Überschreiben“, ersetzt die Datei das vorhandene Ziel; die
  Quelle ist danach weg, das Ziel hat ihren Inhalt. Ohne Bestätigung wird nie
  ersetzt. Bietet der Server den atomaren Austausch an
  (`posix-rename@openssh.com`), geschieht er in einem Schritt. Sonst wird die
  Ziel-Datei zuerst entfernt und dann umbenannt; scheitert das Umbenennen
  danach, sagt die Fehlermeldung, dass das Ziel bereits entfernt wurde und die
  Quelle unverändert ist. **Ein Ordner als Ziel wird nie ersetzt:** Die
  Warnung sagt dann, dass der Zielordner existiert und nicht ersetzt werden
  kann, und bietet kein „Überschreiben“ an. Fehler zeigen den Grund des
  Servers (z. B. „Zugriff verweigert“). Im erhöhten Modus läuft alles über den
  erhöhten Kanal, mit denselben Widerrufsprüfungen und demselben Protokoll
  wie andere erhöhte Änderungen.
- **Dateien aus der Zwischenablage hochladen:** Liegen Dateien oder Ordner des
  Betriebssystems in der Zwischenablage (kopiert im Finder, Explorer oder
  Linux-Dateimanager, auch die Zwischendatei aus „Datei kopieren“ unter
  ihrem ursprünglichen Namen), bietet das Kontextmenü der leeren Fläche
  „Einfügen“ an. Das Menü prüft das beim Öffnen; enthält die Zwischenablage
  nur Text, ist sie leer oder nicht lesbar, fehlt der Eintrag. Ist gerade ein
  Eintrag ausgeschnitten, bedeutet „Einfügen“ weiterhin Verschieben und die
  Zwischenablage wird nicht gelesen. Nach dem Klick zeigt die App einen
  nativen Dialog mit den Dateien und dem Zielordner; erst nach „Hochladen“
  wird hochgeladen, bei „Abbrechen“ passiert nichts und nichts wird freigegeben.
  Der Upload läuft wie ein Ablegen: Ordner rekursiv, bestehende Ziele mit
  Überschreib-Vorschau bzw. Ordner-Bestätigung, Fortschritt in der
  Übertragungsliste, im erhöhten Kanal als gewählter Nutzer. Fehlt die
  Schreibberechtigung, erscheint einmal die Meldung „Zugriff verweigert“, ohne
  Wiederholung. Hat sich die Zwischenablage zwischen Menü und Klick geleert,
  erscheint nur ein Hinweis.
- **Hochladen:** lokale Dateien in den aktuellen Remote-Ordner, per Dialog
  oder Drag-and-Drop. Überschreibt der Upload eine bestehende Datei, zeigt
  die App eine **Diff-Vorschau** (Spec 0020, Abschnitt 4.2); ist eine Seite
  zu groß oder keine Textdatei, zeigt sie stattdessen einen Größenvergleich.
  - **Neue Dateien entstehen exklusiv:** Der Upload legt das Ziel nur an, wenn
    der Name frei ist. Hat jemand den Namen seit der Prüfung belegt, wird
    nichts überschrieben; die App zeigt dann die Überschreib-Vorschau. Nur
    nach „Überschreiben“ ersetzt der Upload die Datei. Als belegt gilt jeder
    Eintrag unter dem Namen, auch ein Link (er wird nicht verfolgt); frei ist
    der Name nur, wenn der Server „nicht vorhanden“ meldet. Jeder andere
    Fehler der Prüfung wird gemeldet, nicht als „frei“ gewertet.
  - Eine Datei wird über **einen** Dateizugriff geschrieben, auch wenn sie in
    mehreren Teilen übertragen wird. Im erhöhten Modus wird vor jedem Teil
    und vor dem Schließen erneut geprüft, ob die erhöhten Rechte noch gelten.
  - **Bestätigtes Überschreiben (Issue #2275):** Die bestehende Datei bleibt
    unverändert, bis der neue Inhalt vollständig angekommen ist. Vier Fälle:
    1. **Normalfall:** Der Inhalt geht in eine neue Datei mit zufälligem Namen
       (`.smartssh-tmp-…`) im Ordner des Ziels. Bis zum Schluss darf nur der
       hochladende Nutzer sie lesen; das wird vor dem ersten Schreiben
       geprüft, sonst wird nichts geschrieben (unter Windows
       gelten beim lokalen Pseudo-Server die Rechte des Ordners). Ob
       Besitzer und Gruppe zu halten sind, wird an einer eigenen Datei
       erprobt; in eine Datei, die einem anderen gehörte, kommt nie Inhalt.
       Danach bekommt sie Rechte, Besitzer und Gruppe der alten Datei
       (ohne Set-UID und Set-GID: neuer Inhalt erbt sie nicht) und ersetzt sie in einem Schritt
       (`posix-rename@openssh.com`). Nach Stopp oder Fehler wird die
       temporäre Datei entfernt, auch im erhöhten Modus; das Ziel ist
       unverändert. Gelingt das Entfernen nicht, nennt die App die temporäre
       Datei. Lassen sich Rechte, Besitzer oder Gruppe nicht setzen, endet
       der Upload mit einem Fehler, und die alte Datei bleibt.
    2. **Server ohne atomaren Austausch:** Wie beim Umbenennen wird das Ziel
       entfernt und dann umbenannt. Scheitert das Umbenennen, bleibt der neue
       Inhalt unter dem temporären Namen, und die Meldung nennt ihn.
    3. **Ordner nicht beschreibbar, oder Besitzer und Gruppe nicht zu
       halten:** Die App schreibt in die bestehende Datei, nur bei einer
       normalen Datei. „Nicht zu halten“ heißt: Der Server verweigert die
       Änderung mit „keine Berechtigung“ oder wendet sie nicht an, oder er
       meldet Besitzer oder Gruppe nicht, obwohl sie abweichen; jeder
       andere Fehler beendet den Upload. Geleert wird die Datei erst, wenn
       die geöffnete Datei noch Besitzer, Gruppe und Rechte der geprüften
       hat. Die Überschreib-Vorschau sagt vorher, dass ein
       abgebrochener Upload die Datei unvollständig lassen kann; war das
       nicht angekündigt, wird nichts geschrieben. Im erhöhten Modus gibt es
       diesen Weg nicht: Der Upload endet mit einem Fehler, das Ziel ist
       unverändert.
    4. **Das Ziel ist ein Link:** Die Vorschau nennt die Datei, auf die er
       zeigt. Diese wird ersetzt, der Link bleibt. Zeigt er nach der
       Bestätigung auf eine andere Datei oder lässt sich sein Ziel nicht
       bestimmen (keine Datei, oder ein Server ohne
       `expand-path@openssh.com`), wird nichts hochgeladen, und die Meldung
       nennt den Grund.

    **Bestätigt ist genau eine Datei:** Führt ein verlinkter Ordner auf dem
    Weg zum Ziel woandershin, nennt die Vorschau auch dann die wirkliche
    Datei (sofern der Server Links auflösen kann), und alle Schritte
    geschehen dort. Führt der Pfad beim Start oder vor dem Austausch zu
    einer anderen Datei, oder haben sich Besitzer, Gruppe oder Rechte seit
    der Vorschau geändert, wird nichts ersetzt. Im erhöhten Modus muss der
    Ordner der Datei außerdem frei von Links sein; lässt sich das nicht
    feststellen, endet der Upload.

    Ein Ordner oder eine Sonderdatei wird nie ersetzt. Ist das Ziel
    inzwischen weg, wird die Datei exklusiv neu angelegt. **Nicht erhalten
    bleiben** beim Ersetzen: harte Links auf die alte Datei (sie behalten den
    alten Inhalt), Zugriffslisten (ACLs) und erweiterte Attribute; die neue
    Datei bekommt stattdessen die vererbten ACL-Einträge des Ordners. Beim
    Schreiben an Ort und Stelle (Fall 3) ändert sich der Inhalt unter allen
    harten Links. Eine temporäre Datei, die nicht (sicher) entfernt werden
    konnte, auch weil sie nicht mehr gefunden wird, nennt die Meldung.
    Um zu wissen, ob der Austausch möglich ist, legt die Vorschau ohne
    erhöhte Rechte kurz eine leere temporäre Datei neben dem Ziel an und
    entfernt sie wieder. Der lokale Pseudo-Server verhält sich genauso.
  - Bricht der Nutzer ab oder scheitert der Upload einer **neuen** Datei, wird
    die unvollständige Datei **im erhöhten Modus nie** entfernt: Sie bleibt,
    und die Zeile nennt ihren Pfad.
  - Ohne erhöhte Rechte wird sie entfernt, aber nur, wenn dieser Upload sie
    angelegt hat **und** der Pfad noch zu einer normalen Datei desselben
    Besitzers führt, den sie direkt nach dem Anlegen hatte. Ist ein Ordner
    darüber durch einen Link ersetzt worden oder der Name selbst ein Link oder
    Ordner geworden, wird nichts entfernt. Jeder Ordner von `/` an muss root
    oder diesem Besitzer gehören und darf für Gruppe und Andere nicht
    beschreibbar sein (ein Ordner mit Sticky-Bit ausgenommen); meldet der
    Server Besitzer oder Rechte nicht, gilt das als nicht erfüllt. Eine an
    Ort und Stelle beschriebene Datei (Fall 3) bleibt. In jedem Fall, in dem
    eine unvollständige Datei bleibt (auch bei einem Fehler, nicht nur beim
    Abbruch), nennt die Zeile ihren Pfad.
  - Antwortet der Server auf das Öffnen der Datei nicht (Zeitüberschreitung,
    Verbindung weg), kann sie angelegt oder geleert worden sein: Sie gilt als
    unvollständig, und die Zeile nennt ihren Pfad. Lehnt der Server das Öffnen
    ab oder verlässt die Anfrage die App gar nicht (der erhöhte Modus endet
    unmittelbar davor, die Verbindung ist schon geschlossen oder ein Limit
    des Servers ist erreicht), wird keine Datei genannt.
  - Im erhöhten Modus wird jeder Upload protokolliert, dessen Anfrage zum
    Öffnen der Datei abgeschickt wurde, auch wenn sie scheitert, unter dem
    Nutzer, mit dem sie abgeschickt wurde.
  - Wird das Anlegen abgelehnt, weil der Name inzwischen vergeben ist, entsteht
    keine Übertragungszeile; die App zeigt nur die Überschreib-Vorschau.
- **Ordner hochladen:** ein lokaler Ordner samt Unterordnern in den aktuellen
  Remote-Ordner, über den Eintrag „Ordner hochladen“ neben „Hochladen“ oder
  per Drag-and-Drop. Der Inhalt landet in
  `<aktueller Remote-Ordner>/<Ordnername>/`; die Struktur wird nachgebaut,
  ein leerer Ordner entsteht als leerer Remote-Ordner. Der Ordner ist nur
  hochladbar, wenn der Nutzer ihn gewählt oder abgelegt hat (Spec 0020,
  Abschnitt 5.2); jede Datei darunter wird kurz vor dem Lesen gegen diese
  Freigabe geprüft. Ein Pfad, der über `..` oder einen Link aus dem Ordner
  hinausführt, wird nie gelesen.
  - **Konflikte:** Würde der Upload bestehende Remote-Dateien
    überschreiben, zeigt die App **eine** Bestätigung für den ganzen Ordner,
    die jede dieser Dateien auflistet. Es gibt keine Diff-Vorschau je Datei;
    das ist die einzige Ausnahme von der Diff-Regel und gilt nur für
    Ordner-Uploads. Zu jedem Link nennt die Liste die Datei, auf die er zeigt,
    und sie markiert Dateien, die an Ort und Stelle beschrieben werden. Die
    bestätigten Dateien werden nach denselben vier Fällen ersetzt wie beim
    Einzel-Upload. Ein Eintrag, der nie ersetzt würde (Link ohne
    bestimmbares Ziel, Sonderdatei), steht nicht in der Liste und erscheint
    in der Zusammenfassung als fehlgeschlagen. Ohne Bestätigung wird nichts überschrieben: Bestehende
    Dateien, die nicht in der bestätigten Liste standen, bleiben unberührt und
    stehen als übersprungen in der Zusammenfassung. Bestehende Remote-Ordner
    werden wiederverwendet. Liegt an einem Zielpfad eine Datei statt eines
    Ordners (oder umgekehrt), schlägt dieser Eintrag fehl. Dateien, die es auf
    dem Server noch nicht gibt, brauchen keine Bestätigung.
    Ein Link an einem Ordnerpfad (auch am Zielordner) wird nicht verfolgt,
    sondern gilt als Konflikt mit einer Datei; darunter wird nichts
    geschrieben. Wird ein Ordner während des Uploads durch einen Link ersetzt, wird
    nichts mehr darin angelegt: Die Datei bzw. der Unterordner gilt als
    fehlgeschlagen. Ohne erhöhte Rechte ist diese Prüfung eine eigene Anfrage
    vor dem Anlegen; ein Ersetzen genau dazwischen erkennt sie nicht. Jede Datei wird wie beim Einzel-Upload exklusiv angelegt; überschrieben
    werden nur Dateien aus der bestätigten Liste. Hat jemand eine Datei nach
    der Bestätigung angelegt, wird sie nicht überschrieben, sondern als
    übersprungen bzw. fehlgeschlagen gemeldet. Scheitert die Prüfung auf
    Vorhandensein, wird diese Datei nicht hochgeladen und der Fehler genannt.
  - **Im erhöhten Modus nur in geschützte Ordner:** Ein Ordner wird mit
    erhöhten Rechten nur hochgeladen, wenn kein anderer Nutzer als root und der
    Zielnutzer dort schreiben kann. Der Zielordner, der hochgeladene Ordner und
    jeder schon vorhandene Unterordner, den der Upload nutzt, müssen root oder
    dem Zielnutzer gehören und dürfen für Gruppe und Andere nicht beschreibbar
    sein, auch nicht mit Sticky-Bit (z. B. `/tmp`). Jeder Ordner darüber bis
    `/` muss ebenfalls root oder dem Zielnutzer gehören; dort darf er für
    Gruppe und Andere beschreibbar sein, wenn er das Sticky-Bit trägt, weil
    andere dann nichts umbenennen können, was ihnen nicht gehört. Auf dem
    Weg bis zum Zielordner darf kein Link liegen (ein Link an einem
    Ordnerpfad darin gilt als Konflikt, s. o.). Meldet der Server Besitzer oder Rechte
    nicht, oder steht der Zielnutzer (außer root) nicht in `/etc/passwd` des
    Servers, gilt die Bedingung als nicht erfüllt. Die App lehnt dann schon vor
    der Überschreib-Bestätigung ab, lädt keine Datei hoch und nennt Grund und
    nächsten Schritt (anderes Ziel oder ohne erhöhte Rechte; Fehlercode
    `SFTP_UPLOAD_FOLDER_NOT_PRIVATE`). Vor jedem Anlegen wird der betroffene
    Ordner erneut geprüft, auch ein vom Upload selbst angelegter; erfüllt er
    die Bedingung nicht mehr, wird nichts darin angelegt. Zugriffslisten (ACLs),
    die sich nicht in den Rechtebits zeigen, sieht die App nicht. Für den
    Upload einzelner Dateien gilt diese Einschränkung nicht. Auch der
    Home-Ordner, den der Browser ohne Startordner zeigt, ist ein zulässiges
    Ziel; für ihn gilt dieselbe Bedingung.
  - **Symbolische Links** unterhalb des Ordners werden nie verfolgt: Sie
    werden übersprungen und in der Zusammenfassung genannt. Dasselbe gilt für
    Einträge, die keine normale Datei und kein Ordner sind, für Einträge
    außerhalb der Freigabe und für Ordner tiefer als 64 Ebenen. Ein Ordner mit
    mehr als 100 000 Einträgen wird abgelehnt, bevor etwas geschrieben wird.
  - **Teilweises Scheitern:** Scheitert eine Datei (lokal nicht lesbar,
    Remote-Rechte fehlen), macht der Upload mit den übrigen weiter.
    Scheitert das Anlegen eines Unterordners, werden die Dateien darin nicht
    versucht und als fehlgeschlagen gezählt. Scheitert der Zielordner selbst,
    wird nichts hochgeladen.
  - **Fortschritt und Zusammenfassung:** Jede Datei erscheint als eigene
    Übertragung in der Übertragungsliste. Am Ende zeigt die App die Zahl der
    hochgeladenen, übersprungenen und fehlgeschlagenen Dateien; gab es
    Übersprungenes oder Fehler, nennt eine Liste jeden Eintrag mit Grund.
  - Mit erhöhten Rechten (Spec 0067) wird jede geschriebene Remote-Datei und
    jeder angelegte Ordner einzeln protokolliert, wie beim Einzel-Upload.

## Teil 4: Lokal öffnen, bearbeiten, Upload anbieten

Wie „Edit with…“ in Transfer-Clients:

1. **Herunterladen** in einen kontrollierten temporären Ordner der App,
   getrennt je Sitzung. Datei und Ordner sind nur für den Nutzer lesbar.
   Eine Datei über 50 MB wird abgelehnt (Spec 0086, A1.2).
2. **Öffnen** mit dem Standardprogramm des Betriebssystems oder mit dem
   Programm, das der Nutzer für die Endung festgelegt hat (Teil 5).
   Eine Datei vom Server ist Inhalt zum Bearbeiten, nie ein Programm zum
   Starten: Dateitypen, die das System ausführt, installiert oder denen es
   folgt (Programme, Skripte, Installer, Verknüpfungen; je System eine feste
   Liste, z. B. `.exe`, `.bat`, `.lnk`, `.ps1` unter Windows, `.command`,
   `.pkg`, `.webloc` unter macOS, `.desktop`, `.AppImage` unter Linux),
   öffnet die App **nie** mit dem Standardprogramm, sondern nur mit einem für
   die Endung festgelegten Programm. Maßgeblich ist die letzte Endung, ohne
   Rücksicht auf Groß-/Kleinschreibung und auf Punkte oder Leerzeichen am
   Namensende; jeder Teil zwischen `:` wird zusätzlich für sich geprüft.
   Auf jedem System gilt eine Endung mit Zeichen außerhalb von ASCII als
   Programmtyp: Die Systeme falten Groß-/Kleinschreibung über ASCII hinaus
   (Windows `ſ` zu `S`, macOS das Kelvin-Zeichen zu `k`), was keine Liste
   abbilden kann. Die Listen
   folgen den Download-Dateitypen gängiger Browser; unter macOS zählen auch
   Profile, Zertifikate, Schlüsselbunde, Web-Archive und Erweiterungen.
   Unter Linux zählen auch Windows-Programmtypen, die Wine öffnet (z. B.
   `.exe`, `.msi`, `.bat`, `.lnk`, `.hta`, `.vbs`, `.reg`, `.url`). Bewusst
   nicht in der Linux-Liste stehen `.js`, `.py` und `.sh`: Sie sind dort
   alltägliche Textdateien zum Bearbeiten, und ein Standardprogramm, das sie
   ausführt statt öffnet, ist unüblich; wer ein solches eingerichtet hat,
   legt für die Endung ein Programm fest. Unter WSL (erkannt an der Interop-Registrierung
   oder am Kernel-Release) öffnet die App Dateien
   über die Windows-Shell, daher gelten dort die Linux- und die
   Windows-Liste. Unter Windows und WSL zählt auch eine Klassenkennung als
   Endung (`name.{…}`), weil die Windows-Shell dafür jedes registrierte
   Programm wählt. Ein Dateiname mit einem Steuerzeichen (Zeilenumbruch,
   Escape, NUL, DEL oder ein Zeichen des C1-Blocks) wird auf jedem System
   abgelehnt, für „Lokal öffnen“ wie für Downloads, mit einer eigenen
   Meldung. Sie nennt den Grund, sagt, dass die Datei auf dem Server
   umbenannt werden muss, und nennt bei einem Ordner-Download die betroffene
   Datei (Steuerzeichen ausgeschrieben). Unter Linux und WSL liest die App bei einem
   Namen, der kein Programmtyp ist, zusätzlich die ersten Bytes der
   Kopie, unabhängig von der Endung: Der Desktop kann auch bei Namen wie
   `.txt` oder `.csv` in den Inhalt sehen. Ist der Inhalt ein Programm (ELF, AppImage, Windows-,
   Mach-O-, Java-Klassen-, a.out- oder COFF-Datei, verschlüsseltes Windows-Skript), ein Paket (Debian, RPM, Flatpak), eine Verknüpfung
   oder ein Eintrag, den der Desktop folgt oder startet (Desktop-Eintrag,
   Internet-Verknüpfung, Java-Web-Start-Datei, Registry-Datei, Flatpak-
   Verweis), gilt die Datei als Programmtyp, mit derselben Meldung und
   derselben Regel für ein festgelegtes Programm; die Erkennung folgt den
   Signaturen der gemeinsamen MIME-Datenbank. Auch eine gewöhnliche Datei, die
   zufällig so beginnt, wird abgelehnt; ein für ihre Endung festgelegtes
   Programm öffnet sie. Eine Datei ganz ohne Endung
   und ohne führenden Punkt kann kein festgelegtes Programm bekommen und
   öffnet daher bei solchem Inhalt nie; bei einem Namen wie `.bashrc` gilt der
   ganze Name als Endung, dafür lässt sich ein Programm festlegen. Lässt sich der Inhalt nicht zuordnen (auch eine leere Datei,
   `README`, `Makefile`), öffnet die Datei wie bisher; ein Lesefehler lehnt
   das Öffnen ab. Unter Windows und macOS entscheidet nur der Name. Das Öffnen selbst übernimmt die App: Sie öffnet nur eine
   Kopie aus dem Bearbeitungsordner dieser Sitzung, leitet den Typ aus dem
   Namen auf der Platte erneut ab, liest das für die Endung festgelegte
   Programm selbst aus den Einstellungen und gibt einen Programmtyp nie an
   das Standardprogramm. Die Oberfläche nennt nur die Kopie und darf selbst
   keine Pfade öffnen; sie kann die Einstellung der Programme je Endung auch
   nicht schreiben (Teil 5), doch eine Einstellung aus einer früheren Version
   kann ein von Hand eingetragenes Programm enthalten. Deshalb prüft die App
   ein festgelegtes Programm bei jedem Öffnen erneut: Ein Name ohne
   Ordner wird über den Suchpfad aufgelöst (unter macOS auch in den
   Programmordnern), und die Datei, zu der er führt, auch über einen Symlink,
   wird zusätzlich zum eingestellten Namen beurteilt; dem System übergibt die
   App den aufgelösten Pfad. Als Programm gilt unter Windows nur eine
   `.exe`- oder `.com`-Datei, unter macOS nur ein Programmpaket (`.app`), unter
   Linux nur eine ausführbare Datei; ein Skript (`#!`-Zeile) zählt mit, weil
   Wrapper-Skripte gewöhnliche Programme sind, aber nur, wenn die
   `#!`-Zeile aus genau einem absoluten Pfad besteht, der zu einer Shell
   (`sh`, `bash`, `dash`, `ash`, `zsh`, `ksh`, `mksh`) führt, die selbst kein
   Skript ist, oder aus dem absoluten Pfad von `env` und genau einem Namen
   ohne Pfad, Option oder `NAME=wert`, den die Suchpfade zu einer solchen Shell
   auflösen. Jedes andere Skript wird abgelehnt, ebenso eine `#!`-Zeile, die
   nicht innerhalb der vom Kernel gelesenen Länge endet. Sie
   lehnt es ab und öffnet die Kopie
   dann nicht, wenn es eine Shell, ein Skript-Interpreter, ein Terminal, ein
   Lader oder ein Starter ist (z. B. `sh`, `bash`, `python`, `perl`, `node`,
   `osascript`, Terminal, `cmd`, `powershell`, `wscript`, `mshta`,
   `rundll32`, `crontab`, jeweils auch mit Versionsnummer wie `python3.12`),
   wenn es die Datei selbst an das Standardprogramm weitergibt (z. B.
   `xdg-open`, `open`, `gio`, `explorer`, Dateimanager wie `nautilus` oder
   `Finder`, Starter-Apps wie Automator), wenn es nicht auffindbar ist, wenn es
   in den eigenen Ordnern der App oder im Download-Ordner liegt oder wenn die
   Datei kein Programm der genannten Art ist. Die Prüfung ist eine Sperrliste
   bekannter Namen und kann nicht vollständig sein: Ein Programm, das nicht
   aufgeführt ist und die übergebene Datei ausführt, wird nicht erkannt. Fehlt ein Programm für einen
   Programmtyp, meldet die App, warum die Datei nicht geöffnet wurde und wo
   sich ein Programm festlegen lässt, und entfernt die Kopie wieder. Bei
   einer Endung mit Zeichen außerhalb von ASCII lässt sich kein Programm
   festlegen; dort nennt die Meldung nur den Grund, ohne diesen Hinweis.
   Die Gründe der Ablehnung erscheinen in der Sprache der App. Gewöhnliche Text- und Konfigurationsdateien
   öffnen unverändert, außer ihr Anfang gleicht unter Linux oder WSL einer der
   oben genannten Signaturen.
   Die Kopie trägt die Download-Markierung des Systems (Windows
   `Zone.Identifier` mit Internetzone, macOS `com.apple.quarantine`), damit
   das System sie wie einen Download behandelt. Lässt sich die Markierung
   nicht setzen (z. B. Dateisystem ohne diese Möglichkeit), öffnet die Kopie
   trotzdem; das Protokoll nennt den Fehler.

   Unter Windows entsteht eine Datei vom Server lokal nur unter einem Namen,
   den Windows genau so behält. Abgelehnt werden ein Name mit `:` (dort
   bezeichnet er einen Datenstrom) oder mit `/` oder `\`, ein Name, der auf
   Punkt oder Leerzeichen endet (Windows entfernt beides), und die Gerätenamen
   `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`–`COM9` und
   `LPT1`–`LPT9`, ohne Rücksicht auf
   Groß-/Kleinschreibung, mit und ohne Endung, auch mit Leerzeichen vor der
   Endung und mit ¹, ² oder ³ statt 1, 2 oder 3. Das gilt für Download,
   Ordner-Download (ein solcher Eintrag wird wie jeder andere abgelehnte Name
   behandelt), „Lokal öffnen“ und „Datei kopieren“. Die Meldung sagt, dass
   Windows unter diesem Namen keine Datei speichern kann, und nennt den Namen.
   Unter macOS und Linux sind Namen mit `:` oder `\`, mit Punkt oder
   Leerzeichen am Ende und Gerätenamen erlaubt. Wird dort ein Name abgelehnt,
   der sich nicht als lokaler Dateiname verwenden lässt, sagt die übersetzte
   Meldung genau das und nennt den Namen.
   Ausnahme: „Herunterladen nach…“ für eine einzelne Datei prüft den Namen
   nicht, auch nicht auf Steuerzeichen. Der Name vom Server ist dort nur der Vorschlag im Speichern-Dialog;
   Ziel und Name wählt der Nutzer.
3. **Überwachen** der lokalen Datei, solange sie in Bearbeitung ist.
4. **Änderung erkannt** (der Nutzer speichert im Programm): Die App meldet
   „Datei X wurde lokal geändert. Auf den Server hochladen?“.
5. **Bei Ja:** Hochladen mit **Diff-Vorschau** und **Konfliktprüfung**. Hat
   sich die Remote-Datei seit dem Download geändert (Änderungsdatum), warnt die
   App vor dem Überschreiben. Lässt sich der Zustand der Datei nicht
   bestimmen, gilt sie nie stillschweigend als unverändert. Wurde die Datei im
   erhöhten Modus geöffnet, läuft der Upload nur über den erhöhten Kanal
   (Spec 0067, A5). Kann die Remote-Seite der Vorschau nicht gelesen werden,
   nennt der Hinweis den Grund: Datei zu groß, Binärdatei, fehlende
   Leseberechtigung mit den aktuellen Rechten oder (mit kurzer Meldung) ein
   anderer Lesefehler. Dasselbe gilt für die Überschreib-Vorschau beim
   Hochladen.
6. **Sauberes Ende:** Die Überwachung stoppt, wenn der Nutzer den Ablauf
   beendet, die Ansicht schließt oder die Sitzung getrennt wird; die
   temporäre Kopie wird dann entfernt.
   Endet die App unsauber (Absturz, beendeter Prozess), bleibt die Kopie
   nicht dauerhaft liegen: Der nächste Start derselben Installation räumt
   alle liegengebliebenen Bearbeitungskopien weg, bevor eine Verbindung
   geöffnet werden kann. Bearbeitungskopien einer gleichzeitig laufenden
   anderen Installation mit eigenem Datenverzeichnis (z. B. Entwicklungs-
   neben installiertem Build) bleiben dabei unberührt. Symbolische Links im
   Temp-Ordner werden als Link entfernt, ihr Ziel nie. Scheitert das
   Aufräumen eines Eintrags, startet die App trotzdem; das Protokoll nennt
   Pfad und Fehler, nie den Dateiinhalt.

Fehlerfälle (lokales Programm nicht gefunden, Datei schon offen, Upload
scheitert) werden sichtbar gemeldet. Scheitert der Upload einer Bearbeitung,
erscheint die Meldung genau einmal, in der Leiste der Bearbeitung neben
„Hochladen“, „Später“ und „Bearbeitung beenden“ — weder als Hinweis noch als
Zeile in der Übertragungsliste. Ein erneuter Versuch ersetzt die Meldung,
statt eine weitere hinzuzufügen. Ein erfolgreicher Upload meldet sich wie
bisher.

**Dateien mit führendem Punkt** (`.env.local`, `.bashrc`, `.gitignore`) lassen
sich auf macOS, Linux und Windows gleich lokal öffnen. Geöffnet wird nur eine
Datei im Ordner der Bearbeitungskopien dieser Sitzung (die App prüft den
aufgelösten Pfad); Pfade außerhalb (auch Punkt-Dateien wie
`~/.ssh/id_ed25519`) und Pfade mit `..` bleiben abgelehnt.
Die Bearbeitungskopie behält den Originalnamen.

## Teil 5: Standardprogramme je Dateityp

- In den Einstellungen legt der Nutzer je Dateiendung ein Programm fest
  (z. B. `.conf` in einem Code-Editor). Ohne Eintrag gilt das
  Betriebssystem-Standardprogramm.
- **Das Programm wählt der Nutzer nur im Dateidialog der App.** Die Zeile
  einer Endung hat kein Textfeld für den Programmpfad, nur die Schaltfläche
  „Programm wählen…“ (sie ist erst nutzbar, wenn eine gültige Endung eingetragen ist)
  und die Anzeige des gewählten Programms. Den Dialog öffnet die App selbst;
  die Oberfläche übergibt weder einen Pfad noch kann sie die Einstellung
  schreiben, auch nicht über die Ablage der übrigen Einstellungen: die
  Programme liegen bei den Sicherheitseinstellungen in der verschlüsselten
  Datenbank, die nur die App selbst liest und schreibt. Ein Pfad, der nicht aus dem Dialog stammt, wird nie gespeichert.
  Die App prüft die Wahl wie beim Öffnen (Teil 4, Schritt 2) und speichert
  sie nur, wenn sie angenommen wird; sie speichert den aufgelösten Pfad. Eine
  abgelehnte Wahl erscheint als Fehlermeldung in der Sprache der App, und die
  Einstellung bleibt, wie sie war. Bricht der Nutzer den Dialog ab, ändert
  sich nichts. Eine Endung, die die App ablehnen würde (Leerraum, Schrägstrich oder
  ein weiterer Punkt darin), zeigt einen Hinweis, und „Programm wählen…“
  bleibt gesperrt. Gibt es eine Endung schon, ersetzt die neue Wahl deren
  Programm, und doppelte Zeilen verschwinden. Eine Zeile lässt sich
  entfernen; eine Zeile mit Programm kann mit „Programm wählen…“ neu gesetzt
  werden, ihre Endung nicht mehr. Unter
  Android gibt es keinen Programmdialog; dort bleibt es bei der bisherigen
  Einstellung.
- **Bestehende Einstellungen:** Ein früher von Hand eingetragenes Programm
  wird beim ersten Start einmalig in die Datenbank übernommen (danach wird
  die frühere Datei dafür nie wieder gelesen), bleibt erhalten und wird angezeigt; es lässt sich auch dann entfernen oder
  neu wählen, wenn seine Endung (z. B. `.tar.gz`) so nicht mehr eingegeben
  werden könnte. Es wird bei jedem Öffnen wie ein frisch
  gewähltes geprüft (Teil 4, Schritt 2); besteht es die Prüfung nicht, öffnet
  die App die Kopie nicht und meldet es. Es gilt, bis der Nutzer es neu wählt
  oder entfernt.
- Maßgeblich ist die letzte Endung ohne Rücksicht auf Groß-/Kleinschreibung
  (`.env.local` → `.local`). Ein Name, dessen einziger Punkt der führende
  ist (`.bashrc`, `.env`, `.gitignore`), gilt als Ganzes als Endung
  (`.bashrc` → `.bashrc`). Ein Name ohne Punkt hat keinen Eintrag.
- **Texteditor-Ersatz:** Kann das Betriebssystem eine Datei, die weder ein
  Programmtyp ist noch ein festgelegtes Programm hat, mit dem
  Standardprogramm nicht öffnen (z. B. `.env.local` unter macOS: kein
  Programm für den Typ), öffnet die App die Kopie in einem einfachen
  Texteditor: unter macOS im Standard-Texteditor des Nutzers, unter Windows
  in Notepad aus dem Systemordner. Unter Windows zeigt die Shell für einen
  Typ ohne Zuordnung meist ihren eigenen „Öffnen mit“-Dialog und
  meldet keinen Fehler; der Ersatz greift dort nur, wenn die Shell einen
  Fehler meldet. Unter Linux gibt es keinen Ersatz, weil es keinen
  portablen Standard-Texteditor gibt; dort gilt das Standardprogramm als
  gescheitert, wenn sich kein Programm für den Typ findet (das Startprogramm
  meldet einen Fehler), und die Meldung unten erscheint. Unter Linux startet die
  App nacheinander `xdg-open`, `gio open`, `gnome-open` oder `kde-open` (das erste
  vorhandene) und wartet nur kurz auf einen Fehler; läuft das Startprogramm
  dann noch, gilt die Datei als geöffnet. Ist keines davon installiert,
  öffnet die App die Datei wie sonst über die Systemfunktion; das gilt nicht
  als fehlendes Programm. Unter WSL gilt das nicht: dort öffnet die App die
  Datei über die Systemfunktion, die zuerst die Windows-Shell nutzt, sodass
  ein für den Typ registriertes Windows-Programm sie öffnet. WSL hat keinen
  Texteditor-Ersatz; die Meldung unten erscheint dort nur, wenn die
  Systemfunktion einen Fehler meldet. Der Ersatz gilt
  nie für einen Programmtyp und nie für ein festgelegtes Programm, das
  scheitert; er startet nie eine Shell, einen Interpreter oder ein Programm,
  das Datei oder Server benennen.
- Scheitern Standardprogramm und Ersatz (oder gibt es keinen Ersatz), meldet
  die Oberfläche in der Sprache des Nutzers, dass kein Programm auf diesem
  Computer den Dateityp öffnet und dass er unter Einstellungen → Dateien ein
  Programm festlegen kann; der Text des Startprogramms erscheint dort nicht.
- Die Einstellung ist rein lokal, ohne Bezug zum Server.
- Für ausführbare Dateitypen (Teil 4, Schritt 2) ist ein hier festgelegtes
  Programm die einzige Art, sie lokal zu öffnen.

## Invarianten

- Manuelle Aktionen laufen **nicht** durch Filter-Engine oder KI-Prüfung.
- Irreversible Aktionen (Löschen, Überschreiben) verlangen eine Bestätigung.
- Überschreiben beim Upload hat eine Diff-Vorschau und eine Konfliktprüfung;
  die einzige Ausnahme ist die aufgelistete Ordner-Bestätigung (Teil 3).
- Temporäre Bearbeitungskopien liegen in einem kontrollierten Pfad und werden
  spätestens beim nächsten Start entfernt, auch nach einem Absturz.
- Zwischendateien von „Datei kopieren“ liegen in einem privaten Ordner der
  App und werden beim Beenden und spätestens beim nächsten Start entfernt,
  auch nach einem Absturz.
- Lokale Pfade aus der Oberfläche werden nur gelesen, wenn sie freigegeben
  sind (Spec 0020, Abschnitt 5.2).

## Grenzen

- Nach dem Beenden der App ist eine kopierte Datei nicht mehr einfügbar, weil
  die Zwischendatei dann entfernt ist (unter Linux hält zudem nur der
  laufende Prozess die Zwischenablage). Unter Wayland steht die Datei über
  XWayland bereit; ein reiner Wayland-Dateimanager sieht sie womöglich nicht.
- Kopien, die eine Version vor Einführung des Aufräumens beim Start liegen
  gelassen hat, räumt die App nicht automatisch weg, weil sie noch zu einer
  laufenden älteren Installation gehören können.
- Der Download-Ordner ist der des Betriebssystems; ein eigener
  Standardordner ist nicht einstellbar.
- Das Lesen von Dateien aus der Zwischenablage hängt vom Betriebssystem ab
  (unter Linux X11 und Wayland, soweit der Dateimanager Dateiverweise
  bereitstellt); ist sie nicht lesbar, fehlt „Einfügen“ ohne Meldung.
- Verschieben per Drag-and-Drop zwischen Ordnern gibt es nicht, nur
  Ausschneiden und Einfügen.
