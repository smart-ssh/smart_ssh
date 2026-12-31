# Spec 0053 — Dateimanager-Layout: verstellbare Spalten und Bereiche

Status: umgesetzt
Zweck: Der Nutzer passt das Layout des Dateimanagers und die Aufteilung zwischen KI-Bereich und SSH-/SFTP-Bereich an seine Arbeitsweise an. Beides ist reine Darstellung; es berührt keinen Zugriff auf den Server.
Bezüge: Spec 0020 (Dateibrowser, Abschnitt 5.1), Spec 0054 (Aktionsspalte).

## Teil 1: Verstellbare Spaltenbreiten

Die Dateiliste hat die Spalten Name, Größe, Rechte, Änderungsdatum und
Besitzer (in dieser Reihenfolge) sowie eine schmale Aktionsspalte
(Drei-Punkte-Menü, 44 px). Ohne gespeichertes Layout sind die Breiten Größe
110, Rechte 130, Änderungsdatum 170 und Besitzer 150 px; gespeicherte Breiten
und ausgeblendete Spalten gelten weiterhin vor diesen Vorgaben. Die Kopfzeile
liegt auf einem abgesenkten Streifen mit Großbuchstaben-Beschriftung, die
Zeilen sind 32 px hoch mit einer 1-px-Linie darunter; Größe steht rechtsbündig,
Rechte, Besitzer und Änderungsdatum in einer 12-px-Festbreitenschrift.

- Zwischen den Spaltenköpfen sitzt ein Ziehgriff. Ziehen ändert die Breite
  der Spalte links davon. Der Mauszeiger zeigt den Griff als
  Spaltengrenze an.
- Jede verstellbare Spalte hat eine Mindestbreite und lässt sich nicht auf
  0 zusammenziehen. Auch eine sehr breit gezogene Nachbarspalte drückt die
  Name-Spalte nie unter ihre eigene Mindestbreite.
- Die **Name-Spalte** hat keine feste Breite und nimmt den Rest ein. Größe,
  Rechte, Besitzer und Änderungsdatum sind verstellbar; die Aktionsspalte ist fest und
  hat keinen Griff.
- **Persistenz:** Die gewählten Breiten bleiben über einen Neustart
  erhalten. Sie gelten global, nicht je Server oder Sitzung. Ein fehlender,
  kaputter oder unplausibler gespeicherter Wert (nicht endlich, nicht
  positiv, absurd groß) wird verworfen und durch den Standardwert ersetzt.
  Die Layout-Einstellungen (Breiten, Aufteilung, Spalten, Sortierung) schreibt
  das Backend; die Oberfläche liest sie nur.

### Besitzer-Spalte und Spalten ein-/ausblenden

- Die Spalte **Besitzer** zeigt `Benutzer:Gruppe`. Ist ein Name unbekannt,
  steht an seiner Stelle die Zahl (uid bzw. gid); ist beides unbekannt, ein
  Strich. Sie ist standardmäßig sichtbar.
- Liefert der Server nur Zahlen (SFTP v3), werden die Namen einmal je
  Sitzung aus `/etc/passwd` und `/etc/group` gelesen — ausschließlich per
  SFTP, nie über einen Shell-Befehl. Sind die Dateien nicht lesbar, bleiben
  die Zahlen stehen; das ist kein Fehler.
- Ein Rechtsklick auf die Kopfzeile oder die Werkzeugleisten-Schaltfläche
  „Spalten ein- oder ausblenden“ öffnet ein Menü mit je einem Häkchen für
  Größe, Rechte, Änderungsdatum und Besitzer (die Schaltfläche verankert es an
  sich selbst). Die Name-Spalte steht dort
  nicht und lässt sich nicht ausblenden. Das Menü bleibt beim Umschalten
  offen und schließt per Klick daneben oder Escape.
- Die Auswahl gilt global und bleibt über einen Neustart erhalten; Unbekanntes
  im gespeicherten Wert wird verworfen. Das Verstellen der Breiten funktioniert
  mit ausgeblendeten Spalten unverändert.

## Teil 2: Verstellbare Bereichsgröße

Zwischen dem KI-Bereich (links) und dem SSH-/SFTP-Bereich (rechts) liegt ein
senkrechter Ziehgriff.

- Ziehen verändert die Breite des rechten Bereichs. Beide Bereiche haben eine
  Mindestbreite und lassen sich nicht auf 0 ziehen.
- **Persistenz** wie bei Teil 1: Die gewählte Breite bleibt über einen
  Neustart erhalten.
- **Kleine Fenster:** Passen beide Mindestbreiten nicht nebeneinander, gilt
  eine Aufteilung, in der der rechte Bereich nie breiter als das halbe Fenster
  und nie breiter als die Standardbreite ist. Ab einer Fensterbreite unter
  640 px gilt stattdessen das schmale Layout (Spec 0113 §4). Die gespeicherte Vorliebe bleibt dabei erhalten; sie
  wird weder durch die Anzeige in einem zu kleinen Fenster noch durch eine
  Ziehgeste dort überschrieben, und die Geste hat in diesem Zustand keine
  Wirkung. Wird das Fenster wieder größer, gilt die gespeicherte Breite.
- Wird das Fenster verkleinert, so dass die gespeicherte Breite dem linken
  Bereich nicht mehr seine Mindestbreite lässt, wird nur die angezeigte
  Breite begrenzt.

## Teil 3: Sortierung per Spaltenkopf

- Die Spaltenköpfe (Name, Größe, Rechte, Änderungsdatum) sind Schaltflächen
  und per Tastatur bedienbar. Ein Klick sortiert die Liste nach dieser
  Spalte aufsteigend; ein zweiter Klick auf dieselbe Spalte kehrt die
  Reihenfolge um, eine andere Spalte beginnt wieder aufsteigend.
- Die aktive Spalte zeigt einen Winkel (nach oben aufsteigend, nach unten absteigend),
  jede andere sortierbare Spalte einen schwachen Winkel nach rechts; die aktive trägt `aria-sort`; alle anderen Köpfe `aria-sort="none"`.
- **Ordner stehen immer oben**; beide Gruppen werden nach der gewählten
  Spalte sortiert. Name: natürliche Reihenfolge ohne Beachtung der
  Groß-/Kleinschreibung („a2“ vor „a10“). Größe: numerisch (Ordner nach
  Name). Änderungsdatum: nach Zeitstempel, Einträge ohne Zeitstempel zuerst.
  Rechte: nach der Rechte-Zeichenfolge. Bei Gleichstand entscheidet der Name
  aufsteigend.
- Standard ist Name aufsteigend. Die Sortierung gilt für alle Verzeichnisse
  und Sitzungen, bleibt beim Navigieren und über einen Neustart erhalten;
  ein fehlender oder ungültiger gespeicherter Wert wird durch den Standard
  ersetzt.
- Ändert man die Sortierung in einem Dateimanager-Panel, übernehmen alle
  anderen geöffneten Panels im selben Fenster sie sofort (Reihenfolge,
  Pfeil und `aria-sort`); ein erneuter Klick kehrt von diesem gemeinsamen
  Stand aus um.
- Ein Klick auf einen Ziehgriff ändert die Sortierung nie.
- Im schmalen Layout gibt es keine Spaltenköpfe; die Liste folgt dort der
  gespeicherten Sortierung.

## Schmales Layout

- Unter 640 px Fensterbreite zeigt der Dateimanager keine Spalten, sondern zweizeilige Einträge; Spaltenbreiten sind dort nicht verstellbar und die gespeicherten Breiten bleiben unverändert (Spec 0113, Abschnitt 5b).

## Server ohne Shell oder ohne SFTP

- Bietet der Server keine Shell (nur Dateiübertragung), zeigt der Terminalbereich statt des Terminals den Hinweis „Keine Shell verfügbar“ mit dem Text, dass der Server nur Dateiübertragung erlaubt und die Dateien im Dateibrowser verwaltet werden. Es wird kein Terminal geöffnet.
- Ist die Shell nur aus, weil das Serverprofil auf „Nur Dateiübertragung (kein Terminal)“ steht, zeigt der Terminalbereich stattdessen „Terminal ausgeschaltet“ mit dem Text, dass der Server auf diese Einstellung gestellt ist, dass man sie in den Servereinstellungen ausschaltet, um das Terminal zu nutzen, und dass die Dateien im Dateibrowser verwaltet werden; der Hinweis nennt nicht den Server als Ursache und bleibt nach dem Neuverbinden erhalten.
- Wann die Einstellung wirkt (Issue #2337): Wird das Serverprofil mit eingeschaltetem „Nur Dateiübertragung (kein Terminal)“ gespeichert, gilt die Einstellung sofort auch für bereits offene Sitzungen zu diesem Server: Das Terminal und die Befehlsausführung der KI enden (ein laufender Befehl wird abgebrochen, ein bestätigter, noch nicht gestarteter nicht mehr ausgeführt), ein aktiver erhöhter Dateikanal wird widerrufen, und der Terminalbereich zeigt „Terminal ausgeschaltet“. Ist das Speichern abgeschlossen, geht keine Befehls-, Terminal- oder Shell-Anfrage mehr an den Server, auch nicht von Verbindungen, die noch im Aufbau sind. Was vor dem Speichern schon an die Verbindung übergeben war, kann noch beim Server ankommen (Einzelheiten in Spec 0057 §10). Eine Sitzung, die danach neu verbunden wird, schickt keine Befehlsanfrage mehr an den Server und bleibt Nur-Dateiübertragung. Wird die Einstellung ausgeschaltet, ändert das eine offene Sitzung nicht; sie gilt erst für neue Verbindungen.
- Sobald das bekannt wird (beim Öffnen der Sitzung oder später), wechselt das rechte Panel (die Ansicht im breiten Layout, auch wenn gerade der schmale Reiter KI aktiv ist) zu „Dateien“; im schmalen Layout wechselt der Reiter nur von „Terminal“ zu „Dateien“, der Reiter KI bleibt. Das geschieht einmal je Übergang zu „keine Shell“; ist später wieder eine Shell vorhanden (z. B. nach dem Neuverbinden) und fehlt sie erneut, wechselt das Panel erneut. Der Umschalter „Terminal“ bleibt sichtbar und zeigt den Hinweis; ein späteres Umschalten des Nutzers wird nicht rückgängig gemacht.
- Bietet der Server kein SFTP, zeigt der Dateibrowser-Bereich „Dateiübertragung nicht verfügbar“ mit dem Hinweis, das Terminal zu nutzen; es wird kein Verzeichnis angefragt. Läuft SFTP über einen Befehlskanal (Fallback), arbeitet der Dateibrowser wie gewohnt.
- Erscheint der Dateibrowser nach dem Hinweis wieder (SFTP wird später erkannt), startet er neu; sein Verzeichniszustand wird nicht behalten.
- Solange die Fähigkeiten der Sitzung noch nicht beantwortet sind, bleiben beide Bereiche leer; ist die Auskunft nicht abrufbar, gilt das bisherige Verhalten (Terminal und Dateibrowser verfügbar).
- Beide Hinweise erscheinen im schmalen Layout hinter dem jeweiligen Reiter; alle Texte sind in allen Sprachen vorhanden.

## Nicht Teil dieser Spec

- Rechte-Bearbeitung (chmod) und andere Aktionen: Spec 0054.
- Die Datei-Logik selbst (Navigation, Upload, Download, Anzeige) bleibt
  unverändert.

## Grenzen

- Ziehgriffe für Spalten und Bereich sind **nicht per Tastatur** bedienbar;
  nur Ziehen mit Maus oder Zeigegerät verändert die Breite.
