# Spec 0113 — Schmales Layout

Status: umgesetzt (Grundlage); die Anordnung je Bereich folgt in eigenen Änderungen (Dateibrowser: Abschnitt 5b)
Zweck: Ab einer bestimmten Fensterbreite ordnet die App ihre Oberfläche wie auf einem Telefon an. Die Funktionen bleiben dieselben.
Bezüge: Spec 0052 (Titelleiste), docs/ui-guidelines.md.

## 1. Schwelle

- Das Layout ist „schmal“, solange das Fenster schmaler als 640 px ist. Ab 640 px gilt das bisherige (breite) Layout.
- Der Wechsel geschieht live beim Ändern der Fenstergröße, ohne Neuladen und ohne Verlust von Eingaben oder offenen Sitzungen.
- Die Grundlage selbst ändert in keiner Fenstergröße etwas Sichtbares.

## 2. Grundsatz

- Das schmale Layout bietet dieselben Funktionen wie das breite. Es ändert nur die Anordnung, nichts wird weggelassen, nichts kommt hinzu.
- Die Seite scrollt nie waagerecht. Nur Inhalte wie Code, Tabellen oder das Terminal dürfen innen seitlich scrollen.
- Primäre Bedienelemente sind mindestens 44×44 px groß.

## 3. Rahmen

- Die Titelleiste zeigt nur eine Burger-Schaltfläche und den aktuellen Titel: auf den Übersichtsseiten das Logo mit dem App-Namen, in einer Sitzung Verbindungszustand und Servername (in Monospace). Die Burger-Schaltfläche ist mindestens 44 px groß. Reiter und die Navigation der Übersicht erscheinen nicht inline. Die Titelleiste ist dabei 56 px hoch; der Rest der Leiste bleibt ziehbar, die Fenster-Steuerung der Plattform bleibt frei.
- Die Burger-Schaltfläche öffnet ein Menü von der linken Kante, beschriftet als Navigationsmenü. Oben zeigt es einen Kopf mit Logo und einer Schließen-Schaltfläche (mit zugänglichem Namen). Es enthält Verbinden, Verwalten und Regeln als Zeilen mit Symbol und Großbuchstaben-Beschriftung (keinen eigenen Eintrag „Übersicht“); auf der Übersicht ist genau der angezeigte Eintrag als aktuell markiert, in einer Sitzung keiner der Navigationseinträge, sondern die Sitzung; darunter den Abschnitt „Offene Sitzungen“ mit jeder Sitzung samt Name, Zustand (verbindet, verbunden, fehlgeschlagen, Warnhinweis bei wartender Bestätigung) und Schließen-Schaltfläche; eine Sitzung mit wartender Bestätigung trägt das Kennzeichen „Bestätigung nötig“. Darunter steht der Eintrag „Neue Sitzung“, der die Verbinden-Ansicht öffnet. Am unteren Rand des Menüs stehen, nur solange Aktivitäten existieren, der Eintrag „Aktivitäten“ mit der Zahl der laufenden (öffnet das Aktivitätszentrum), und immer die Einstellungen; solange die Einstellungen angezeigt werden, ist dieser Eintrag als aktuell markiert (und kein anderer), und die Titelzeile zeigt „Einstellungen“. Jeder andere Eintrag verlässt die Einstellungen. Jede Zeile und jede Schaltfläche ist mindestens 44 px hoch. Jeder Eintrag führt genau dorthin wie sein Gegenstück im breiten Layout; das Schließen einer Sitzung verhält sich wie das Schließen ihres Reiters (gleiche Rückfrage, gleicher Verbindungsabbau) und lässt das Menü offen.
- Der aktuelle Eintrag ist markiert.
- Das Menü schließt bei Auswahl eines Eintrags, mit der Schließen-Schaltfläche, mit Escape, bei einem Tipp außerhalb und sobald das Fenster 640 px erreicht. Solange es offen ist, bleibt der Fokus darin; danach kehrt er zur Burger-Schaltfläche zurück.
- Die Tastenkürzel für Sitzungen gelten unverändert.

## 4. Sitzungsansicht

- Eine Sitzung mit KI zeigt die Reiter KI, Terminal und Dateien; jeweils einer ist sichtbar.
- Nach dem Verbinden ist bei einer Sitzung mit KI der Reiter KI aktiv. Die Wahl bleibt, solange die Sitzung offen ist; einzige Ausnahme: Wird bekannt, dass der Server keine Shell bietet, wechselt der Reiter „Terminal“ zu „Dateien“ (Spec 0053, Abschnitt „Server ohne Shell oder ohne SFTP“).
- Die Reiter sind per Pfeiltasten bedienbar. Der Reiter Dateien zeigt weiterhin die Markierung des erhöhten Modus.
- Es gibt keinen Trenner. Alle Bereiche der Sitzung bleiben geöffnet, auch die nicht sichtbaren; ihr Zustand geht beim Umschalten nicht verloren. Das Terminal passt sich beim Anzeigen der vollen Breite an.
- Beim Wechsel zum breiten Layout gilt wieder die Aufteilung mit der zuletzt gewählten Ansicht des rechten Bereichs (Ausnahme: Wird bekannt, dass der Server keine Shell bietet, steht der rechte Bereich auf „Dateien“, siehe Spec 0053); beim Zurückwechseln der zuletzt gewählte Reiter. Die gespeicherte Breite der Aufteilung wird im schmalen Layout weder benutzt noch verändert.
- Eine Sitzung ohne KI (Spec 0007, Abschnitt 8.4) hat nur die Reiter Terminal und Dateien. Nach dem Verbinden ist Terminal aktiv, bei einem Server ohne Shell Dateien. Solange noch nicht feststeht, ob die Sitzung eine KI hat, erscheint die Reiterleiste nicht.
- Eine MCP-Sitzung zeigt nur den Chat, ohne Reiter.
- Eine Sitzung hat im schmalen Layout keine eigene Kopfzeile: Servername und Verbindungszustand stehen in der Titelleiste, und rechts darin liegt die Schaltfläche mit den Sitzungsaktionen („Neu verbinden“, „Trennen“ und die Aktionen von Erweiterungen), mindestens 44 px groß und per Tastatur bedienbar. Das Terminal, der Chat und die Dateien gewinnen so die Höhe der früheren Kopfzeile.
- Statushinweise der Sitzung (Verbindung verloren, Neuverbindung läuft, Fehler) erscheinen als schmaler Streifen unter der Titelleiste, nur solange sie zutreffen; bei verlorener Verbindung enthält der Streifen eine Schaltfläche „Neu verbinden“ (mindestens 44 px, gesperrt während der Neuverbindung); die Aktion bleibt zusätzlich im Menü der Titelleiste.

## 4a. Chat

- Nachrichten nutzen fast die ganze Breite. Code-Blöcke scrollen innen seitlich (per Tastatur erreichbar), nie die Seite. Das Kopiersymbol oben rechts im Block bleibt dabei stehen und ist im schmalen Layout mindestens 44 px hoch.
- Das Eingabefeld steht unten und füllt die Breite. Darunter liegt eine kompakte Zeile mit Sprachaufnahme und Senden; die Aktionen von Erweiterungen liegen hinter einer Schaltfläche „+“ (je eine Berührung mehr, gleiche Aktionen, gleiche Reihenfolge).
- Die Bestätigungskarte für Kommandos zeigt den vollständigen Befehl umgebrochen, nie gekürzt; Ausführen und Ablehnen sind mindestens 44 px hoch. Die Regelvorschläge je Teilkommando klappen im Bestätigungsdialog inline unter der jeweiligen Zeile auf (kein Popup, Spec 0011); „Regeln speichern (N)“ ist ebenfalls mindestens 44 px hoch.
- Rückfrage-, Web-, Ausgabe-, Notiz-Diff- und Dokumentkarten samt Aktionszeile passen in die Breite. Die Anzeige „Automatik läuft“ und ihre Stopp-Schaltfläche bleiben sichtbar.

## 5. Dialoge und Zwei-Spalten-Ansichten

- Dialoge füllen das ganze Fenster; Titel und Aktionsleiste bleiben sichtbar, nur der Inhalt dazwischen scrollt. Aktionen brechen um, sodass jede Schaltfläche ganz sichtbar bleibt.
- Die Host-Key-Abfrage folgt denselben Regeln: Fingerabdrücke brechen um und bleiben kopierbar, die Abfrage bleibt modal und lässt sich nicht durch Tippen außerhalb schließen.
- Start- und Entsperransicht passen ohne waagerechtes Scrollen in 390 px Breite. Meldungen (Toasts) nutzen die Fensterbreite abzüglich des Randes; ihre Aktionen bleiben erreichbar.
- Ansichten mit zwei Bereichen (Liste und Detail) zeigen zuerst die Liste; die Auswahl öffnet das Detail, und ein Zurück-Element führt zur Liste.

## 5a. Verbinden-Ansicht

- Serverbaum, Sitzungsauswahl, Erstnutzungs-Hinweis und Verbindungs-Reiter nutzen die volle Breite mit kleinem Rand. Lange Namen, Hosts und Protokollzeilen brechen um, statt die Seite zu verbreitern.
- Zeilen des Serverbaums sind mindestens 52 px hoch. Der Pfeil an Ordnerzeilen ist 20 px groß; die Verbindungslinie der Einträge einer Gruppe läuft unter der Mitte dieses Pfeils, Anzahl, Striche, Statuszeichen und die Zeile des lokalen Servers wie in Abschnitt 3 der Spec 0033. Der Baum der Verbinden-Ansicht hat im schmalen Layout weder „⋯“ noch „Verschieben nach…“ noch „+“; Verschieben geht in der Verwalten-Ansicht („⋯“) und in der breiten Ansicht per Ziehen mit der Maus. Dort bleibt es dasselbe wie Ziehen und Ablegen (Spec 0103); eine Fingergeste zum Scrollen startet kein Ziehen.
- Die Sitzungsauswahl ist ein Vollbild-Dialog; die Liste nutzt die verfügbare Höhe, „Neue Unterhaltung“, Umbenennen und Löschen sind mindestens 44 px groß.
- Im Verbindungs-Reiter bleiben „Erneut versuchen“, „Schließen“ und „Abbrechen“ am unteren Rand sichtbar, auch bei langem Protokoll.

## 5b. Dateibrowser

- Die Liste zeigt je Eintrag eine Zeile von 56 px Höhe mit 1-px-Linie: Symbol (20 px, Ordner in der Akzentfarbe; der Name in der normalen Textfarbe) und Name in voller Breite, bei symbolischen Links folgt „→ Ziel“ (gekürzt) einmal hinter dem Namen, darunter in einer zweiten Zeile in kleiner, blasser Festbreitenschrift die Metadaten: bei Ordnern „Rechte · Besitzer · Datum“, bei Dateien „Rechte · Größe · Datum“ (Datum ohne Uhrzeit, `JJJJ-MM-TT`). Gruppe erscheint nicht in der Liste; sie bleibt wie alle Einzelheiten über „Eigenschaften“ erreichbar. Spalten lassen sich nicht verstellen; die gespeicherten Spaltenbreiten werden weder benutzt noch verändert und gelten beim Wechsel zum breiten Layout unverändert weiter.
- Unter der Liste steht eine Aktionsleiste mit „+ Ordner“ (sekundär) und „Hochladen“ (primär, mit Hochladen-Symbol); beide tun dasselbe wie die gleichnamigen Einträge im Blatt „Verzeichnisaktionen“, das alle seine Einträge behält.
- Jede Zeile hat eine sichtbare Schaltfläche „⋯“ (mindestens 44×44 px), die das Eintragsmenü öffnet.
- Die Werkzeugleiste zeigt die quadratische Schaltfläche „Übergeordnetes Verzeichnis“, die Pfadleiste (Brotkrumen in Festbreitenschrift, das letzte Segment hell; wie im breiten Layout bearbeitbar) und eine Schaltfläche „⋯“ mit der Beschriftung „Verzeichnisaktionen“. Dahinter liegen das Ausgangsverzeichnis und alle übrigen Aktionen der breiten Leiste: Neuer Ordner, Hochladen, Ordner hochladen, Einfügen und Ausschneiden verwerfen (solange etwas ausgeschnitten ist) sowie die Rechteerhöhung samt „Als anderer Benutzer…“. Das Formular für den Zielbenutzer erscheint am unteren Rand. Der Hinweis auf den erhöhten Modus bleibt oberhalb der Leiste sichtbar und mit seiner Schaltfläche zum Beenden bedienbar.
- Eintragsmenü, Menü der leeren Fläche und das Menü der Werkzeugleiste öffnen sich als Blatt am unteren Rand über die ganze Fensterbreite; ihre Einträge sind mindestens 44 px hoch. Sie schließen wie im breiten Layout (Escape, Tipp außerhalb, Auswahl).
- Die Dialoge des Dateibrowsers folgen Abschnitt 5; die Übertragungsliste passt sich der Breite an. Jede Übertragung ist ein Block mit Name, Abbrechen-Schaltfläche (mindestens 44 px), einem Fortschrittsbalken über die volle Breite (zugänglich mit Name und Wert) und einer Zeile mit erledigter Menge, Rate und Restzeit.

## 5c. Verwalten-Ansicht

- Die Verwalten-Ansicht zeigt zuerst die Liste (Server, Gruppen, Ansichten von Erweiterungen, „Gruppe“, „Server“, Import und Export) über die volle Breite. Die Auswahl eines Eintrags öffnet Formular oder Detail über die volle Breite, darüber steht eine Zeile mit „Zurück“ (Pfeilsymbol), dem Symbol des Eintrags und seinem Namen. Die Kopfzeile der Liste trägt „Server“ und ein „+“ (Menü „Neuer Server“ / „Neue Gruppe“ auf oberster Ebene), die Fußzeile „Import …“ und „Export …“. Gruppen lassen sich über einen eigenen Pfeil-Knopf (mindestens 44 px) auf- und zuklappen; der Zustand gilt wie im breiten Layout für die Sitzung. „Zurück“ führt zur Liste an derselben Scroll-Position. Wie beim Wechsel zwischen Einträgen im breiten Layout werden dabei ungespeicherte Eingaben verworfen.
- Jede Gruppenzeile hat ein immer sichtbares „+“ (mindestens 44 px) mit demselben Menü wie im breiten Layout (Spec 0008, Abschnitt 6), das als Bogen am unteren Rand erscheint.
- Jede Server- und Gruppenzeile der Liste (außer dem lokalen Server) hat wie in der Verbinden-Ansicht eine Schaltfläche „⋯“. Bei einer Gruppe öffnet sie „Verschieben nach…“ direkt, bei einem Server ein Menü (Bogen am unteren Rand) mit „Duplizieren“ (Spec 0008, Abschnitt 6) und „Verschieben nach…“; Ziehen per Fingergeste startet keinen Vorgang.
- Formulare haben eine Spalte, Beschriftungen stehen über den Feldern, Hinweise brechen um. Im Server-Formular bleibt „Speichern“ am unteren Rand sichtbar, bei einem gespeicherten Server mit „Verbinden“ in derselben Zeile und „Duplizieren“ (Hinweis „Zuerst Änderungen speichern“ darunter, solange es Änderungen gibt; „Duplizieren“ ist dann deaktiviert); die Reiter teilen die Zeile in gleich breite Felder; Löschen steht am Ende des Formulars.
- Notizen, Import und Export passen in die Breite. Abschnitte und Ansichten von Erweiterungen erhalten die volle Breite (siehe Abschnitt 6).

## 5d. Einstellungen und Filterregeln

- Die Einstellungen sind eine Ansicht im Inhaltsbereich unter der Titelleiste (kein Dialog) (Rahmen siehe Spec 0050, Teil 1). Zuerst erscheint die Liste aller Bereiche (eingebaute und von Erweiterungen, in der üblichen Reihenfolge, siehe Spec 0050, Abschnitt 1.1); jede Zeile ist 54 px hoch und zeigt Nummer, Symbol, Namen und einen Pfeil; die Zeilen sind durch eine 1 px dünne Linie getrennt. Erweiterungsbereiche können ein eigenes Symbol mitbringen (Sitzungen und Daten: Sprechblase, MCP-Server: Stecker), sonst erscheint ein allgemeines Regler-Symbol. Die Auswahl zeigt den Bereich in voller Breite mit einem Zurück-Pfeil links neben der Bereichskopfzeile. Es gibt weder „Schließen“ noch Escape-Schließen; verlassen wird über das Burger-Menü. Die zuletzt gewählte Liste/Auswahl-Ansicht bleibt beim Wechsel weg und zurück erhalten. Beim Zurückgehen steht der Fokus wieder auf dem zuletzt gewählten Bereich.
- Alle Bereiche passen in 390 px: zweispaltige Anordnungen werden einspaltig, breite Eingaben und Tabellen brechen um oder scrollen in ihrem eigenen Rahmen. Der Funktionsumfang der Bereiche ist unverändert; Erweiterungsbereiche erhalten die volle Breite.
- Die Filterregeln zeigen jede Regel als Zeile (Gruppen nach Geltungsbereich wie in Spec 0009, Abschnitt 6): links eine 44 px breite, abgesetzte Zelle mit der Priorität, daneben das Muster in einer Zeile mit Auslassung (der volle Wortlaut steht im Tooltip und im Bearbeiten-Dialog), darunter Aktions-Badge, Typ und Geltungsbereich, darunter die Schaltflächen (Priorität erhöhen/senken, Bearbeiten, Löschen; mindestens 44 px hoch). Der Tester „Regeln testen“ steht unter der Liste; die Schaltfläche „Regeln testen“ in der Kopfzeile setzt den Fokus dorthin. Das Formular zum Anlegen und Bearbeiten ist einspaltig. Regelprüfung und -speicherung ändern sich nicht.

## 6. Erweiterungsbereiche

- Inhalte, die eine Edition in Erweiterungsbereichen einsetzt, haben keine feste Breite. Sie passen sich der Fensterbreite an und brechen um oder kürzen, statt die Seite zu verbreitern.
- Auch ihre primären Bedienelemente erfüllen die Mindestgröße aus Abschnitt 2.

## 7. Grenzen

- Ein Mindestmaß für die Fenstergröße gibt es nicht.
