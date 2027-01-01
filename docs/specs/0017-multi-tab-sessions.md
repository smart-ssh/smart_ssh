# Spec 0017 — Mehrere Sitzungen als Tabs

Status: umgesetzt
Zweck: Mehrere Server-Verbindungen gleichzeitig offen halten und per Tab-Leiste wechseln — jede Sitzung mit eigenem Terminal, eigenem Chat und eigener wartender Bestätigung, ohne dass sich Sitzungen gegenseitig stören.
Bezüge: Spec 0005 (Verbindung), Spec 0007 (Sitzung, Bestätigung), Spec 0010 (Notiz-Vorschlag beim Beenden), Spec 0014 (Titelleiste), Spec 0015 (Prompt-Historie), Spec 0032 (Localhost als Sitzung), Spec 0092 (Verschärfung auf Bestätigung), Spec 0104 (MCP-Sitzungen), ADR 0020, ADR 0038, ADR 0109.

## 1. Ziel

Der Nutzer kann mehrere Server zugleich offen halten. Jede Sitzung hat ihren
eigenen Terminal-Inhalt, ihren eigenen Chat-Verlauf, ihren eigenen KI-Kontext
und ihre eigene wartende Bestätigung. Es ist immer erkennbar, in welcher
Sitzung man sich befindet und wo etwas auf eine Entscheidung wartet.

## 2. Sitzungsliste und Status

**2.1 Das Backend führt Buch.** Welche Sitzungen offen sind, weiß das
Backend; die Oberfläche fragt es beim Start und nach einem Neuladen
(Entwicklungsmodus, Hot-Reload) ab und baut die Tab-Leiste daraus wieder auf.
Je Sitzung stehen dort: die Sitzung, der Server samt Name, der Status, ob eine
Bestätigung wartet und — bei einer MCP-Sitzung — der Name des Clients
(Spec 0104).

**2.2 Status.** Eine Sitzung ist

- *verbunden*,
- *getrennt* — wenn die Verbindung abreißt (Terminal-Ende — außer ein Terminal, das sofort
  endet, s. Spec 0057 §10 — oder Server antwortet
  nicht mehr, s. „Verbindungsabriss wird aktiv erkannt“ bei den Grenzen) oder die Sitzung ausdrücklich getrennt wurde; der Tab bleibt dann stehen, bis der Nutzer ihn schließt, oder
- *wartet auf Host-Key* — solange ein Verbindungsaufbau auf die Entscheidung
  zum Host-Key wartet (Spec 0005). Diesen Status sieht man nur in der
  Sitzungsliste, etwa nach einem Neuladen der Oberfläche; er löst kein
  Statusereignis aus.

**2.3 Sitzungen bremsen sich nicht.** Eine langsame KI-Antwort oder ein
laufendes Kommando in einer Sitzung verzögert weder die Eingabe noch die
Antworten in einer anderen Sitzung. Jede Sitzung hat ihre eigene
Synchronisation; die gemeinsame Sitzungsübersicht wird nur kurz und nie über
ein Warten hinweg gehalten.

## 3. Tab-Leiste

- Die Leiste sitzt in der Titelleiste (Spec 0014), rechts neben dem
  App-Namen. Tabs und ihre Schaltflächen sind Klickflächen und ziehen das
  Fenster nicht; die Leerfläche dazwischen tut es weiterhin.
- Eine Kachel „Übersicht“ gibt es nicht. Die Navigationsreiter der Titelleiste
  (Spec 0014, Abschnitt 4) bleiben auch bei geöffneter Sitzung sichtbar;
  „Verbinden“ führt zur Übersicht zurück, ohne offene Sitzungen zu schließen.
  Ganz am Ende der Tab-Leiste steht eine „+“-Schaltfläche („Neue Verbindung“),
  die dieselbe Verbinden-Ansicht öffnet. Sie ist per Tastatur bedienbar.
- Ein Tab zeigt den Servernamen (bei langen Namen gekürzt, der volle Name steht
  im Tooltip), ein quadratisches Statuszeichen (grün verbunden, grau getrennt, gelb wartet
  auf Host-Key oder verbindet neu, bei der lokalen Shell die Farbe des
  lokalen Servers) und eine Schließen-Schaltfläche (12-px-Kreuz). Die
  Tabs sind flach, mit Akzentlinie oben beim aktiven Tab; passen sie nicht
  nebeneinander, werden die Namen bis zu einer Mindestbreite gekürzt; darüber
  hinaus scrollt die Leiste waagerecht. Verdeckte Tabs kündigt ein
  Ausblenden am betreffenden Rand an, und das Mausrad scrollt die Leiste
  waagerecht. Passen alle Tabs, gibt es weder Ausblenden noch Umlenken des
  Mausrads. Pfeiltasten, Pos1 und Ende bewegen
  den Fokus zwischen den Tabs und der „+“-Schaltfläche.
- Ein Tab, dessen Verbindung gerade aufgebaut wird oder gescheitert ist, trägt
  statt des Statuszeichens ein Lade- bzw. Fehlersymbol und den Titel „Verbinde
  mit …“ bzw. „Verbindung zu … fehlgeschlagen“ (Spec 0112, Abschnitt 4). Er
  zählt als der Tab dieses Servers: ein Klick auf den Server wechselt zu ihm.
- Ein Klick auf einen Server in der Serverliste öffnet einen **neuen** Tab. Ist
  für diesen Server schon ein Nutzer-Tab offen, wird stattdessen zu ihm
  gewechselt, bevor irgendeine Verbindung aufgebaut wird; sind mehrere offen,
  zu dem, der zuletzt in Benutzung war. Das gilt auch für einen getrennten
  Tab: er muss erst geschlossen werden, bevor man neu verbinden kann.
- **Weitere Sitzung zum selben Server.** Das Kontextmenü (Rechtsklick) eines
  Servers in der Serverliste und das eines Nutzer-Tabs enthalten den Eintrag
  „Neue Sitzung“. Er öffnet einen zusätzlichen Tab mit eigener Verbindung, auch
  wenn der Server schon einen Tab hat (ohne Auswahl einer gespeicherten
  Konversation; die neue Sitzung beginnt leer). Jede Sitzung ist unabhängig:
  Terminal, Dateibrowser (auch der erhöhte Modus) und Chat teilen nichts mit
  den anderen Sitzungen des Servers.
- **Nummerierung.** Der erste Tab eines Servers heißt „Name“, weitere „Name (2)“,
  „Name (3)“ usw. Eine Nummer wird nicht neu vergeben, solange ein Tab mit
  dieser Nummer offen ist; wird ein Tab geschlossen, ist seine Nummer für die
  nächste neue Sitzung wieder frei (die kleinste freie Nummer wird genommen).
- **Ausnahme MCP (Spec 0104).** Ein externer MCP-Client bekommt je Server und
  Client einen eigenen Tab „Client @ Server" mit MCP-Abzeichen und
  eigener Verbindung, zusätzlich zu einem eventuell offenen Nutzer-Tab
  desselben Servers. Ein Klick auf einen Server wechselt nie zu einem
  MCP-Tab, und ein MCP-Tab wird nie von selbst aktiv, auch nicht nach dem
  Schließen eines anderen.
- **Tastatur.** `Cmd`/`Ctrl+W` schließt den aktiven Tab (nicht die Übersicht-Ansicht).
  `Cmd`/`Ctrl+Tab` wechselt zum nächsten Tab, nach dem letzten wieder zum
  ersten. `Cmd`/`Ctrl+1` bis `9` springt zum n-ten Tab. Unter macOS fängt das
  System `Cmd+Tab` ab; dort bleiben `Cmd+W` und `Cmd+1..9`.
- Nach dem Schließen des aktiven Tabs wird der zuletzt geöffnete verbliebene
  Nutzer-Tab aktiv, sonst die Übersicht.
- Localhost (Spec 0032) ist ein Tab wie jeder andere.
- **Alle Tabs (Dropdown).** Am rechten Ende der Tab-Leiste steht im breiten
  Layout eine Schaltfläche mit Pfeil nach unten („Alle Tabs"). Sie ist immer
  sichtbar, auch ohne offene Sitzung und auch wenn alle Tabs in die Leiste
  passen. Sie öffnet ein Menü mit „Verbinden", „Verwalten", „Filterregeln" und
  „Einstellungen", einem Trenner und dann jeder offenen Sitzung in
  Tab-Reihenfolge, mit Zustandsmarke, Name und – wie im Tab – dem Hinweis auf
  eine wartende Bestätigung. Das gerade angezeigte Ziel ist markiert. Die
  Auswahl zeigt die Ansicht oder Sitzung wie ein Klick auf den Tab und
  schließt das Menü; eine aus der Leiste herausgescrollte Sitzung wird dabei
  in den sichtbaren Bereich gescrollt. Das Menü bietet kein Schließen und keine
  neue Sitzung. Pfeiltasten wechseln zwischen den Einträgen, Enter und
  Leertaste wählen, Escape und ein Klick außerhalb schließen; nach Escape
  steht der Fokus wieder auf der Schaltfläche. Im schmalen Layout gibt es
  die Schaltfläche nicht, dort deckt das Burger-Menü dasselbe ab.

Im schmalen Layout (Spec 0113) erscheint die Tab-Leiste nicht in der Titelleiste. Stattdessen listet das Burger-Menü dieselben Sitzungen mit Name, Zustand und Schließen-Schaltfläche; Auswählen und Schließen verhalten sich wie bei den Reitern.

## 4. Zustand je Sitzung

Jede Sitzung behält, auch im Hintergrund und über einen Tab-Wechsel hinweg:

- ihren Chat-Verlauf samt laufender Antwort-Streams,
- ihr Terminal samt Scrollback,
- ihren wartenden Bestätigungsdialog,
- ihren Entwurf und die Navigation durch die Prompt-Historie (Spec 0015), damit
  ein Tab-Wechsel keinen halbfertigen Entwurf verwirft,
- ihren Dateibrowser-Zustand (ADR 0020).

Hintergrund-Sitzungen laufen weiter: Terminal-Ausgabe wird empfangen und
aufgenommen, KI-Antworten laufen zu Ende, Bestätigungen bleiben erhalten.

**Zuordnung.** Jedes Ereignis des Backends trägt die Kennung seiner Sitzung
und wird strikt dieser Sitzung zugeordnet — nie dem gerade sichtbaren Tab.
Ausgabe einer Hintergrund-Sitzung landet also nie im Terminal oder Chat einer
anderen.

## 4a. Kopfzeile der Sitzung

Jede Sitzung hat über Chat und Terminal/Dateien eine feste Kopfzeile in einer Zeile:

- eine quadratische Statusmarkierung (verbunden, verbindet neu, verloren; für den lokalen Pseudo-Server eine eigene Farbe),
- den Servernamen, auf breiten Fenstern dahinter `user@host:port` (beim lokalen Pseudo-Server `<Benutzer> · dieses Gerät`) und, falls vorhanden, die Gruppe als Badge. Lange Namen werden abgeschnitten (mit Tooltip mit dem vollen Text); die Zeile umbricht nie. Lässt sich der Server nicht laden, entfallen Zeile und Gruppen-Badge. Alle Statushinweise (Verbindung getrennt mit Grund, „Verbinde neu …“, automatischer Versuch mit „Stopp“, „Verbindung konnte nicht wiederhergestellt werden.“) und ein Fehler beim Neuverbinden stehen vollständig lesbar in einem Streifen unter der Kopfzeile, nicht in ihr; die Kopfzeile hält ihre feste Höhe.
- rechts auf breiten Fenstern den Umschalter KI / Terminal / Dateien (ohne KI, Spec 0007 Abschnitt 8.4, nur Terminal / Dateien; er erscheint, sobald feststeht, ob die Sitzung eine KI hat), die Schaltfläche „Trennen“ und die Schaltfläche „Weitere Aktionen“.
- Das Menü „Weitere Aktionen“ enthält immer „Trennen“ und, solange die Sitzung nicht verbunden ist und kein automatisches Neuverbinden läuft, „Neu verbinden“ (Spec 0107). Im schmalen Layout (Spec 0113) ist „Trennen“ nur im Menü.

## 5. Wartende Bestätigungen in Hintergrund-Tabs

Legt eine Hintergrund-Sitzung ein Kommando zur Bestätigung vor, erscheint
**kein** Dialog im gerade sichtbaren Tab: der Nutzer könnte sonst eine
Bestätigung geben, ohne zu sehen, auf welchem Server sie wirkt.

- Der betroffene Tab trägt einen auffälligen Hinweis: ein gelbes Abzeichen
  „Ausstehend“ neben dem Namen (Tooltip „Wartet auf Bestätigung"); bei einem
  MCP-Tab steht statt dessen das beschriftete Abzeichen „Bestätigung nötig".
- Der Dialog erscheint erst, wenn der Nutzer zu diesem Tab wechselt, also im
  Kontext des Servers, auf dem er wirkt.
- Der Hinweis erscheint auch dann, wenn eine zunächst automatisch erlaubte
  Aktion nachträglich auf Bestätigung verschärft wird (Spec 0092).
- Der Hinweis verschwindet, sobald die Aktion entschieden oder beendet ist.
- **Schließen lehnt ab.** Wird ein Tab mit wartender Bestätigung geschlossen,
  fragt die Oberfläche zuvor nach („Für „<Name>" wartet noch eine Bestätigung.
  Tab wirklich schließen? Die wartende Aktion gilt dann als abgelehnt."). Nach
  Zustimmung gilt die Aktion als **abgelehnt**, nie als genehmigt. Das
  Ablehnen geschieht im Backend beim Trennen jeder Sitzung selbst, bevor die
  Verbindung getrennt wird; es hängt nicht an der Oberfläche und funktioniert
  deshalb auch nach einem Neuladen, bei dem die Oberfläche die Aktion nicht
  mehr kennt.
- In einer MCP-Sitzung wartet höchstens eine Bestätigung zugleich
  (Spec 0104); der Hinweis gehört immer zu dieser einen Aktion, und das
  Schließen lehnt genau sie ab. Der MCP-Client erfährt „Sitzung geschlossen",
  nicht „vom Nutzer abgelehnt".

Ein Bestätigungsdialog läuft nach spätestens drei Tagen ohne Entscheidung
ab und gilt dann als abgelehnt (Spec 0007, ADR 0038).

## 6. Schließen und Verbindungsabbau

Schließen-Schaltfläche und `Cmd`/`Ctrl+W` trennen die Sitzung. Dabei:

- wird eine wartende Bestätigung abgelehnt (Abschnitt 5),
- wird die Verbindung getrennt; ein Fehler dabei hindert das Schließen nicht,
- wird der Tab entfernt und die Sitzung aus der Sitzungsliste genommen,
- läuft im Hintergrund der Notiz-Vorschlag beim Beenden (Spec 0010), der
  unabhängig vom Tab als Benachrichtigung erscheint und nicht an den
  geschlossenen Tab gebunden ist.

## 7. Sicherheitszusagen

- Eine Bestätigung wird nur in dem Tab gezeigt und entschieden, zu dem sie
  gehört; eine Bestätigung im falschen Server-Kontext ist nicht möglich.
- Schließen, Ablaufen und Trennen lehnen eine wartende Aktion ab und genehmigen
  nie.
- Ereignisse werden nur über die Sitzungskennung zugeordnet.

## 8. Grenzen

- **Mehrere Nutzer-Tabs je Server nur über „Neue Sitzung“.** Ein normaler Klick
  auf den Server öffnet nie einen zweiten Tab. Zusätzlich bekommen MCP-Clients
  einen Tab je Server (Spec 0104).
- **Keine Wiederherstellung nach App-Neustart.** Offene Tabs überstehen einen
  Neustart nicht (die Verbindungen enden mit der App); es gibt keinen
  automatischen Wiederaufbau mehrerer Server beim Start.
- **Verbindungsabriss wird aktiv erkannt.** Jede SSH-Verbindung, auch jeder
  Sprung-Host, sendet alle 15 Sekunden einen Keepalive. Antwortet der Server auf
  drei Keepalives nacheinander nicht, gilt die Verbindung als verloren (nach
  etwa einer Minute Stille), auch wenn das Netz still ausfällt und ein Terminal
  nie geöffnet wurde. Die Sitzung wechselt dann auf „getrennt" und das Ereignis
  `connection-status-changed` nennt als Grund, dass der Server nicht mehr
  antwortet. Das Ereignis kommt genau einmal je Sitzung, egal ob Keepalive,
  Terminal-Ende oder ein gescheitertes Kommando den Abriss zuerst bemerkt. Die
  Sitzung wird dabei nicht stärker verändert als bei einem Terminal-Ende. Die
  Keepalive-Werte sind nicht einstellbar; `ServerAliveInterval` aus der
  ssh_config wird weiter nicht importiert.
- **Kein Zuordnungs-Hinweis nach Reload.** Nach einem Neuladen kennt die
  Oberfläche die konkrete wartende Aktion nicht mehr, zeigt aber den Hinweis
  und die Rückfrage weiterhin an; das Ablehnen übernimmt das Backend.
