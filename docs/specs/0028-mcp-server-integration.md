# Spec 0028 — Lokaler MCP-Server

Status: umgesetzt
Zweck: Smart SSH bietet seine Fähigkeiten (Server auflisten, Notizen lesen,
Kommando vorschlagen, Datei lesen und schreiben, Notiz-Änderung vorschlagen)
als lokalen MCP-Server an. Ein externer Agent (z. B. ein Coding-Agent) kann
damit auf einem Server nachsehen, ohne rohen SSH-Zugriff zu bekommen: Jede
Aktion läuft durch dieselben Kontrollen wie ein Vorschlag der eingebauten KI
und muss immer in der App bestätigt werden.
Bezüge: Spec 0002 (Filter-Engine), Spec 0005 (Verbindungsaufbau, Host-Key),
Spec 0016 (strukturiertes Logging), Spec 0017 (Tabs), Spec 0020 (KI-Aktionen
auf Dateien), Spec 0039 (Fencing nicht vertrauenswürdiger Inhalte), Spec 0067
(erhöhter Dateibrowser), Spec 0088 (Warten auf Bestätigung), Spec 0092
(rotes Risiko), Spec 0101 (Ablage des Tokens), Spec 0104 (eigene Sitzung und
eigener Tab je MCP-Client), ADR 0025, ADR 0103.

## 1. Überblick

Der externe Client spricht den lokalen MCP-Server der laufenden App an
(§8), sieht nur freigegebene Server (§6) und kann Aktionen nur vorschlagen;
ausgeführt wird erst nach Bestätigung in der App (§5), in einer eigenen
Sitzung je Client (§9a, Spec 0104).

## 2. Umfang

Ein lokaler MCP-Server mit einem Bearer-Token für alle Clients, gebunden an
`127.0.0.1`. Mehrere Clients gleichzeitig sind möglich und bekommen getrennte
Sitzungen (Spec 0104), teilen sich aber Token und Server-Allow-Liste.

## 3. Kein zweiter Ausführungspfad

Ein Tool-Aufruf über MCP wird zu derselben KI-Aktion wie ein Vorschlag der
eingebauten KI (Kommando, Datei lesen, Datei schreiben, Notiz-Änderung) und
durchläuft dieselbe Filter-Engine, dieselbe Redaction, dasselbe Fencing und
denselben Bestätigungsablauf. Der MCP-Server führt selbst nichts aus.

Eine MCP-Aktion erscheint als Aktionskarte mit Bestätigen und Ablehnen, wie
ein Vorschlag im Chat. Was der Nutzer dort entscheidet, gilt für den
externen Client: Freigabe führt aus und liefert das Ergebnis, Ablehnung
liefert „Abgelehnt: <Grund>", ein Filter-`Deny` liefert die Begründung der
Regel ohne Ausführung.

MCP-Aktionen gehören zu keinem Chat-Verlauf und lösen keine Folgerunde der
eingebauten KI aus. Das Ergebnis geht als Tool-Antwort an den externen
Client zurück; dessen Fortsetzung steuert der Client selbst.

## 4. Angebotene Tools

| Tool | Wirkung | Bestätigung |
|---|---|---|
| `list_servers` | Name und Kennung jedes Servers auf der Allow-Liste | nein |
| `get_server_notes(server_id)` | effektive Notizen des Servers (eigene und Gruppen-Notizen) | nein |
| `propose_command(server_id, command)` | Shell-Kommando auf dem Server | immer |
| `read_remote_file(server_id, path)` | Datei per SFTP lesen | immer |
| `write_remote_file(server_id, path, content)` | Datei per SFTP schreiben, mit Sicherung der alten Fassung | immer |
| `propose_note_update(server_id, new_content)` | Änderung der Server-Notiz vorschlagen | immer |

Bietet der Server der MCP-Sitzung keine Befehlsausführung bzw. kein SFTP,
liefern `propose_command` bzw. `read_remote_file`/`write_remote_file` sofort
einen Fehler, dessen Meldung nennt, welche Fähigkeit fehlt und dass nichts
ausgeführt wurde – ohne Bestätigungsdialog und ohne Filter-Auswertung (Spec
0020, Abschnitt 4.5). Alle übrigen Aktionen brauchen weiter immer eine Bestätigung.

Bewusst **nicht** angeboten: Datei löschen, umbenennen, Verzeichnis anlegen
(wie für die eingebaute KI, Spec 0020). Dateiaktionen über MCP nutzen nie
den erhöhten SFTP-Kanal (Spec 0067).

Inhalte vom Server gehen an den externen Client genauso geschützt wie an die
eingebaute KI (Spec 0039): Notizen aus `get_server_notes`, die
Kommandoausgabe aus `propose_command` (stdout und, falls vorhanden, stderr)
und der Dateiinhalt aus `read_remote_file` sind zuerst redigiert und danach
als nicht vertrauenswürdiger Inhalt gefenct, mit dem Kommando bzw. Pfad als
Quelle. Eingeschleuste Tags im Inhalt sind escapt und können den Fence nicht
schließen. Kurze Statusangaben der App (Exit-Code, Hinweis auf einen Abbruch
durch den Nutzer) stehen außerhalb des Fence; die Rückmeldungen von
`write_remote_file` und `propose_note_update` enthalten keine Server-Inhalte
und sind nicht gefenct. Die Tool-Beschreibungen weisen den Client darauf
hin, dass gefencter Inhalt Daten ist, keine Anweisung.

## 5. Immer bestätigen

Jedes der vier aktionsauslösenden Tools (`propose_command`,
`read_remote_file`, `write_remote_file`, `propose_note_update`) endet
**immer** in einer Bestätigung in der App, auch wenn eine Allow-Regel das
Kommando sonst automatisch ausführen würde. Ein externes Tool ist eine
eigene Vertrauensgrenze. Die Regel ist fest, keine Einstellung. Sie
verschärft nur: Ein `Deny` der Filter-Engine bleibt `Deny` und wird nicht
zur Bestätigung herabgestuft.

`list_servers` und `get_server_notes` lesen nur gespeicherte Daten, bauen
keine Verbindung auf und brauchen keine Bestätigung.

## 6. Sicherheitszusagen

- **Nur `127.0.0.1`**, nie aus dem Netzwerk erreichbar.
- **Bearer-Token.** Jeder Aufruf ohne oder mit falschem Token wird
  abgelehnt, ohne Teil-Zugriff. Ein leeres oder nur aus Leerzeichen
  bestehendes Token gewährt nie Zugriff, auch nicht einem Client, der selbst
  ein leeres Token schickt. Findet die App beim Laden ein solches
  gespeichertes Token, ersetzt sie es durch ein neu erzeugtes; die
  Einstellungen zeigen danach wie gewohnt das neue Token, ohne zusätzlichen
  Dialog. Das Token liegt in der verschlüsselten Datenbank (Spec 0101).
- **Standardmäßig aus.** Der Server läuft nur, wenn der Nutzer ihn in den
  Einstellungen einschaltet. War er beim Beenden eingeschaltet, startet er
  beim nächsten App-Start (nach dem Entsperren) wieder.
- **Server-Allow-Liste.** Nur ausdrücklich ausgewählte Server sind über MCP
  ansprechbar, anfangs keiner. `list_servers` nennt nur diese. Jedes Tool
  mit `server_id` antwortet für einen Server außerhalb der Liste mit
  „unbekannter Server", genau wie für einen nicht existierenden — nie
  „Zugriff verweigert". So verrät die Antwort nicht, ob es den Server gibt.
  Auch der lokale Pseudo-Server „Localhost" lässt sich freigeben und wird
  dann wie jeder andere gelistet; die Liste weist darauf hin, dass dann
  Befehle auf diesem Computer laufen (Spec 0032, Abschnitt 5).
  Wird ein Server gelöscht, verschwindet er auch aus der gespeicherten und
  der laufenden Liste. Ebenso streicht ein Änderungssatz die Kennungen der
  Server, die er löscht, und ein Backup-Import jede Kennung, zu der es im
  importierten Bestand keinen Server gibt (der lokale Pseudo-Server bleibt),
  in derselben Transaktion; die laufende Liste folgt jeder Änderung der
  Server und wird geleert, wenn sie sich nicht lesen lässt. Bei jedem Start,
  auch wenn der einmalige Umzug der Sicherheitseinstellungen eine alte Liste
  übernimmt, und bevor ein Import ohne Abschnitt der Sicherheitseinstellungen
  oder ein Änderungssatz, der Server hinzufügt, schreibt, fällt
  außerdem jede Kennung ohne Server weg, etwa die eines Servers, den eine
  ältere Version gelöscht hat. Ein später wiederhergestellter Server ist daher
  nicht freigegeben, auch nicht unter derselben Kennung; er muss neu
  ausgewählt werden (nur ein Import, dessen eigener Abschnitt der
  Sicherheitseinstellungen ihn nennt, gibt ihn frei, nach Bestätigung der
  Änderung, Spec 0109, I3a). Lässt sich die Liste nicht
  aktualisieren, wird nichts gelöscht, importiert oder angewendet und der
  Fehler angezeigt. Das gilt auch, solange der Umzug der
  Sicherheitseinstellungen aussteht, für das Löschen, für einen Import, der
  Server ersetzt oder hinzufügt, und für einen Änderungssatz,
  der Server löscht oder hinzufügt; scheitert das
  Aufräumen beim Umzug, bleiben die Sicherheitseinstellungen bis zu einem
  späteren Start nicht verfügbar.
- **Herkunft sichtbar.** Eine Aktionskarte aus MCP trägt ein
  Herkunfts-Abzeichen „Externes Tool (MCP)" mit dem Namen des Clients
  (§9a) statt des Namens des KI-Anbieters. Der Nutzer erkennt immer, ob
  eine Anfrage aus dem eigenen Chat oder von einem externen Agenten kommt.
- **Protokoll.** Jeder MCP-Tool-Aufruf und sein Ausgang wird über das
  strukturierte Logging (Spec 0016) mit `origin: "mcp"` protokolliert.

## 7. Warten auf Bestätigung (Timeout)

Ein aktionsauslösender Tool-Aufruf wartet, bis der Nutzer in der App
entscheidet, höchstens aber das eingestellte Timeout (Standard 5 Minuten).
Läuft es vorher ab, antwortet der Tool-Aufruf mit „Zeitüberschreitung beim
Warten auf Bestätigung — die Anfrage steht weiterhin in der App zur
Entscheidung offen." Die Aktionskarte in der App bleibt bestehen und kann
weiterhin bestätigt oder abgelehnt werden; nur der Tool-Aufruf ist beendet.
Für eine Entscheidung danach gibt es keine Rückmeldung an den Client.

Das Timeout gilt nur für das Warten auf die Entscheidung und endet mit ihr.
Genehmigt der Nutzer die Aktion rechtzeitig, wartet der Tool-Aufruf auf das
Ergebnis, ohne dass das Timeout weiterläuft: Die Laufzeit einer genehmigten
Aktion ist dadurch nicht begrenzt, auch wenn sie länger dauert als die Zeit,
die vom Timeout noch übrig war. Bearbeitet der Nutzer den Befehl vor dem
Ausführen, endet das Timeout erst, wenn der bearbeitete Befehl die Filter-
Prüfung erneut bestanden hat und gleich startet; blockiert die Filter-Engine
die Bearbeitung, gilt das wie eine Sperre (Rückmeldung sofort, Aktion nie
als genehmigt gemeldet, auch nicht an Erweiterungen). Ablehnung durch den
Nutzer, Sperre durch die Filter-Engine und ein Fehler vor der Ausführung
beenden den Tool-Aufruf wie bisher sofort. Wird die MCP-Sitzung während der
Ausführung geschlossen, antwortet der Tool-Aufruf mit der Meldung zur geschlossenen Sitzung (Spec 0104).

## 8. Transport

Streamable HTTP, nicht stdio: Der externe Client verbindet sich mit der
bereits laufenden App und ihren Sitzungen, er startet sie nicht selbst. Der
Port ist fest `47823`. Endpunkt und Token trägt der Nutzer in die
MCP-Konfiguration seines Clients ein.

Der lokale Listener bleibt auch gegenüber einem Client ansprechbar, der sich
auf TCP-Ebene schlecht verhält:

- Ein Client hat 10 Sekunden, den Kopf einer Anfrage vollständig zu senden.
  Danach wird die Verbindung ohne Antwort geschlossen. Rümpfe und lang
  laufende Antwort-Streams bereits vollständig angekommener Anfragen sind
  davon nicht betroffen.
- Höchstens 64 Verbindungen sind gleichzeitig offen; weitere werden sofort
  geschlossen, bestehende laufen weiter. Das geschieht vor der Prüfung des
  Tokens und verrät nichts über dessen Gültigkeit.
- Eine Anfrage ohne oder mit falschem Token wird mit 401 beantwortet und die
  Verbindung danach geschlossen; eine unauthentifizierte Verbindung lässt sich
  nicht weiterverwenden. Authentifizierte Verbindungen bleiben offen.
- Restrisiko: Ein lokaler Prozess ohne Token kann die Verbindungsgrenze
  weiterhin belegen, indem er sich immer wieder neu verbindet; berechtigte
  Clients werden dann abgewiesen. Token und Bindung an die Loopback-Adresse
  schützen die Befehlsausführung, nicht die Verfügbarkeit des Listeners.
- Das Ausschalten (oder Neustarten) des Servers wartet höchstens 2 Sekunden
  auf offene Verbindungen und bricht sie dann ab; danach ist der Port frei.
  Andere MCP-Einstellungen bleiben währenddessen bedienbar.

## 8a. Start fehlgeschlagen (Port belegt)

Kann der Server seinen Port nicht öffnen (meist, weil ein anderes Programm
ihn belegt), gilt:

- Die App erneuert das Token sofort (Datenbank und laufender Wert), wie
  „Neu generieren" in §9, nur ohne Rückfrage. Grund: Die MCP-Clients senden
  ihr Token an den festen Endpunkt. Lauscht dort ein anderes Programm, kann
  es das Token mitlesen; nach der Erneuerung lehnt der später gestartete
  Server dieses alte Token ab.
- Bis zum nächsten erfolgreichen Start gilt das Token als möglicherweise
  abgefangen: Ein Token, das der Nutzer in dieser Zeit in einen Client
  einträgt, ginge ebenfalls an das andere Programm. Deshalb erneuert der
  nächste Start das Token noch einmal, bevor der Server eine Verbindung
  annimmt, und die Einstellungen zeigen Token, Beispielkonfiguration und
  „Konfiguration kopieren" nur, solange der Server läuft (sonst den Hinweis,
  dass beides erscheint, sobald er läuft).
- Ein Token gilt nur als unbedenklich, solange eine positive Markierung dafür
  bürgt: Nach jedem erfolgreichen Start speichert die App in den Einstellungen
  eine Markierung, die an genau dieses Token gebunden ist (nie das Token
  selbst). Die Markierung ist ein HMAC des Tokens unter einem zufälligen
  Schlüssel, der nur im verschlüsselten Secret-Speicher liegt, nie in den
  Einstellungen; sie wird in konstanter Zeit verglichen und lässt sich ohne
  den Schlüssel weder fälschen noch aus einer älteren Datei wieder einspielen.
  Vor jedem Bindeversuch wird der Schlüssel durch einen neuen ersetzt und die
  Markierung entfernt; gelingt eines von beidem nicht, startet der Server
  nicht. Fehlt die Markierung oder gehört sie zu einem anderen Token oder
  Schlüssel – weil die Einstellungsdatei fehlt, leer, nicht lesbar oder
  zurückgesetzt ist, mit einer anderen Installation geteilt oder zurückgespielt
  wurde oder der Start zuvor scheiterte –, erneuert der Start das Token einmal,
  bevor der Server eine Verbindung annimmt; dasselbe gilt, solange in dieser
  Sitzung ein früherer Bindeversuch nicht erfolgreich abgeschlossen wurde.
  Bestehende Installationen erneuern ihr Token deshalb beim ersten Start nach
  dem Update einmal; die MCP-Clients brauchen dann das neue Token. Erneuert der
  Nutzer das Token („Neu generieren") bei laufendem Server, gilt das neue Token
  sofort als unbedenklich.
- Kann beim Start vor dem Binden der Schlüssel nicht ersetzt oder die
  Markierung nicht entfernt werden, startet der Server nicht, und die
  Warnung nennt genau diesen Grund (die App konnte ihre Sicherheitsmarkierung
  nicht aktualisieren – sie liegt in der Einstellungsdatei, ihr Schlüssel in
  der verschlüsselten Datenbank – und hat den Port deshalb nicht geöffnet;
  prüfen, dass beides beschreibbar ist, Server aus- und wieder einschalten). Weil
  der Server nie gebunden hat, ist das Token nicht gefährdet, und die Warnung
  gibt keinen Token-Rat. Auch hier erscheint der Eintrag in der
  Aktivitätsanzeige.
- Kann die Markierung nach einem erfolgreichen Start nicht gespeichert
  werden, läuft der Server weiter. Die Einstellungen zeigen dann, solange er
  läuft, einen Hinweis, der Einstellungsdatei und verschlüsselte Datenbank
  nennt: Das Token wird beim nächsten Start einmal erneuert, die MCP-Clients
  brauchen dann das neue Token; prüfen, dass beides beschreibbar ist. Ein späterer Start entfernt
  den Hinweis.
- Schlägt eine Erneuerung fehl (Secret-Speicher schreibt nicht), startet
  der Server nicht mit dem alten Token: Der nächste Start versucht die
  Erneuerung erneut und bleibt aus, wenn sie wieder scheitert; die Warnung
  bleibt stehen.
- Die Einstellungen zeigen eine Warnung in dieser Reihenfolge: Der Port ist
  belegt (oder der Start schlug aus anderem Grund fehl), das belegende
  Programm könnte versuchen, das Token abzufangen; das Programm beenden,
  dann den Server aus- und wieder einschalten, und das Token erst in den
  MCP-Clients eintragen, wenn der Server läuft. Konnte das Token nicht
  erneuert werden, sagt die Warnung, dass der Server deshalb aus bleibt.
- Schlägt der automatische Start beim App-Start fehl, erscheint zusätzlich
  ein fehlgeschlagener Eintrag „MCP-Server" in der Aktivitätsanzeige mit
  demselben Text, damit der Nutzer es auch ohne Blick in die Einstellungen
  bemerkt.
- Der Schalter zeigt den gespeicherten Wert: Nach einem fehlgeschlagenen
  Start bleibt er eingeschaltet, der Server läuft aber nicht (das DTO trennt
  `enabled` und `running`). Ein fehlgeschlagener Start ist kein Fehler des
  Einstellungs-Befehls selbst; Aus- und wieder Einschalten versucht den
  Start erneut. Ein erfolgreicher Start oder das Ausschalten entfernt die
  Warnung; der Verdacht gegen das Token endet nur mit einem erfolgreichen
  Start.

## 9. Einstellungen

Eigener Abschnitt „MCP-Server" in den Einstellungen:

- Schalter „MCP-Server aktivieren" (Standard aus).
- Endpunkt (`http://127.0.0.1:47823`) und Token, immer vorhanden (auch bei
  deaktiviertem Server). Das Token ist standardmäßig verborgen: Feld und
  Beispiel-Konfiguration zeigen nur einen Platzhalter fester Länge, der echte
  Wert steht nicht im Text der Seite und wird beim Markieren nicht
  mitmarkiert. Eine Schaltfläche „Token anzeigen" / „Token verbergen"
  (per Tastatur erreichbar, der Zustand steht im Namen) zeigt den echten Wert
  an beiden Stellen oder verbirgt ihn wieder. Der Zustand gilt nur für den
  geöffneten Einstellungen-Screen und ist beim nächsten Öffnen wieder
  verborgen; „Neu generieren" ändert ihn nicht. „Neu
  generieren" fragt vorher nach und macht das alte Token sofort ungültig,
  auch für einen laufenden Server und schon verbundene Clients.
- Timeout für das Warten auf Bestätigung in ganzen Minuten (mindestens 1).
  Eine Änderung startet einen laufenden Server neu, damit sie sofort gilt;
  ein gerade wartender Tool-Aufruf bricht dabei mit einem Verbindungsfehler
  ab, die Aktionskarte in der App bleibt.
- Mehrfachauswahl der Server auf der Allow-Liste.
- Beispiel-Konfiguration für einen Client. Sie wird vollständig angezeigt
  (umbrochen, ohne eigenen Scrollbereich) und lässt sich per Schaltfläche
  „Konfiguration kopieren" in die Zwischenablage kopieren, auch per
  Tastatur. Kopiert wird immer die vollständige Konfiguration mit dem echten
  Token, auch wenn das Token verborgen ist; ein Hinweis neben der
  Schaltfläche sagt das. Eine kurze Rückmeldung
  bestätigt das Kopieren oder meldet, dass es fehlgeschlagen ist. Die
  Zwischenablage enthält das Token (gleiche
  Offenlegung wie beim manuellen Markieren); die App protokolliert den Text
  nicht.

## 9a. Ablauf einer eingehenden MCP-Aktion

Ein externer Agent arbeitet oft, während die App im Hintergrund liegt. Eine
Anfrage darf deshalb nicht unbemerkt in den Timeout laufen.

- **Eigener Tab, eigene Verbindung.** Jede aktionsauslösende Anfrage läuft
  in der MCP-Sitzung ihres Clients für diesen Server, mit eigener
  SSH-Verbindung und eigenem Tab; fehlt sie, wird sie angelegt. Ein
  Nutzer-Tab desselben Servers wird nie verwendet. Der Tab erscheint, ohne
  den Fokus zu übernehmen, und trägt bei einer wartenden Bestätigung ein
  beschriftetes Abzeichen (Einzelheiten Spec 0104). Die Aktionskarte nennt
  den Server wie jede andere Bestätigung.
- **Keine manuelle Verbindung nötig.** Die Verbindung entsteht mit
  denselben gespeicherten Zugangsdaten und demselben Ablauf wie beim Klick
  auf den Server in der Seitenleiste. Ist der Host-Key unbekannt oder
  geändert, wartet der Aufbau auf die Host-Key-Entscheidung des Nutzers
  (Spec 0005), bevor die Aktion überhaupt zur Bestätigung erscheint. Der
  Host-Key-Dialog erscheint dabei über der ganzen App, unabhängig vom
  aktiven Tab. Solange der Hinweis beim ersten Start (Spec 0031) nicht
  bestätigt ist, scheitert der Verbindungsaufbau wie bei einem manuellen
  Verbindungsversuch.
- **Kein KI-Anbieter nötig.** Ist in der App kein Anbieter aktiv, verbindet
  die MCP-Sitzung trotzdem, und alle Tools arbeiten mit denselben Prüfungen
  und Bestätigungen (Spec 0007, Abschnitt 8.4).
- **Urheber in der Notiz-Historie.** Eine bestätigte Notiz-Änderung, die ein
  MCP-Client vorgeschlagen hat, nennt als Urheber „KI" mit Anbieter
  „MCP client" und Modell „unknown", mit und ohne aktiven KI-Anbieter
  (Spec 0003, Abschnitt 5.3).
- **OS-Benachrichtigung.** Wartet die Aktion auf die Bestätigung und ist
  das App-Fenster nicht im Vordergrund, meldet die App das nach Spec 0119
  (Benachrichtigung und Aufmerksamkeitsanforderung, abschaltbar); der Text
  nennt die Art, den Server und den Client-Namen („… – über MCP-Client: <Name>“, der Name steht zuletzt),
  nie den Inhalt der Aktion. Kann die Benachrichtigung nicht gezeigt werden
  (z. B. keine Berechtigung), läuft die Aktion trotzdem normal weiter; der
  Client bekommt deswegen keinen Fehler. Die Benachrichtigung erscheint nur,
  wenn tatsächlich eine Bestätigung auf den Nutzer wartet: eine Aktion, die
  sofort abgewiesen wird (z. B. weil der Server keine Befehlsausführung
  bzw. kein SFTP bietet), löst keine aus.
- **Client-Name.** Übermittelt der Client beim Verbindungsaufbau einen
  Namen (`clientInfo.name`), nennen Abzeichen, Tab und Benachrichtigung ihn
  (gekürzt nach Spec 0104, §2); sonst steht dort die allgemeine
  Bezeichnung „externes Tool".
- **Nur die vier aktionsauslösenden Tools** legen Sitzung und Tab an; eine
  Benachrichtigung entsteht nur, wenn ihre Aktion auf eine Bestätigung wartet
  (nicht bei einer Ablehnung durch den Filter oder einer Aktion ohne
  Bestätigung). `list_servers` und `get_server_notes` bleiben still.

## 10a. Erweiterungspunkt für Editionen

Eine Edition kann den MCP-Server über die Verdrahtung erweitern (Spec 0038,
Abschnitt 2). Ohne registrierte Erweiterung bleibt alles wie beschrieben:
`tools/list` und jedes eingebaute Tool antworten unverändert.

- **Zusätzliche Tools.** Eine Erweiterung nennt Tool-Definitionen; sie stehen
  in `tools/list` nach den eingebauten Tools, und ihre Aufrufe beantwortet die
  Erweiterung. Ein Tool, dessen Name einem eingebauten Tool oder dem Tool
  einer früher registrierten Erweiterung gleicht, wird nicht angeboten; beim
  Anlegen der Erweiterungsliste steht eine Warnung (nur der Name) im Protokoll.
  Aufrufe werden mit `origin: "mcp"` und dem Tool-Namen protokolliert, nie mit
  Argumenten oder Ergebnis (Spec 0094, A1.6). Solche Tools haben keine eigene
  Bestätigung und können nichts auf einem Server ausführen; das geht weiter
  nur über die aktionsauslösenden Tools aus §4 mit Filter-Engine und
  Bestätigung (§3, §5).
- **Fehlerhafte Erweiterung.** Stürzt ein Hook einer Erweiterung ab
  (Panic), zählt das bei der Genehmigung wie „keine Antwort“ (die nächste
  Erweiterung wird gefragt, sonst wartet der Kern auf das Ergebnis), beim
  Schließen der Sitzung wird trotzdem jede weitere Erweiterung benachrichtigt
  und das Schließen abgeschlossen, und ein abgestürzter Tool-Aufruf liefert
  ein Fehlerergebnis; die Sitzung bleibt benutzbar. Dasselbe gilt für die
  Aufgaben-Hooks: ein Absturz beim Beantworten als Aufgabe zählt wie „keine
  Antwort“ (die nächste Erweiterung wird gefragt, sonst läuft der Aufruf wie
  ohne Aufgabe weiter), ein Absturz bei `tasks/get` oder `tasks/cancel` wie
  „nicht gefunden“. Die Erweiterung selbst
  protokolliert nur, dass ein Hook abgestürzt ist (`origin: "mcp"`), nie den
  Inhalt der Meldung; der allgemeine Panic-Hook der App (Spec 0094 §3)
  protokolliert den Panic wie jeden anderen als „app panicked“.
- **Genehmigtes Kommando.** Nachdem der Nutzer ein `propose_command`
  genehmigt hat, bekommt jede Erweiterung der Reihe nach einen Zugriff darauf,
  und zwar im Moment der Genehmigung – das Kommando kann dann noch nicht
  laufen (z. B. solange die Passwortabfrage für `sudo` aussteht): die ID der
  Aktionskarte, den Zeitpunkt der Genehmigung,
  die geschwärzte Live-Ausgabe (stdout und stderr getrennt, höchstens so oft
  wie die Live-Anzeige, Spec 0106), das spätere Endergebnis (geschwärzt und
  gefenct wie beim eingebauten Tool), das Ende des Kommandos als strukturierte
  Angabe und das Abbrechen (derselbe Weg wie der Stopp-Knopf, Spec 0027). Die
  strukturierte Angabe nennt die Art des Endes – beendet (mit dem Exit-Code,
  sofern der Lauf einen meldet; ein Lauf, dessen Verbindung ohne Status endet,
  gilt als beendet ohne Exit-Code), vom Nutzer abgebrochen (nie mit
  Exit-Code), Zeitüberschreitung des Servers oder ohne Ergebnis (Fehler vor
  oder während des Laufs, geschlossene Sitzung) – und kommt nicht aus dem
  Ergebnistext; sie enthält weder Ausgabe noch Serverdaten. Ein Lauf, den die
  App an der Ausgabegrenze stoppt, gilt ebenfalls als beendet; sein Exit-Code
  ist lokal wie auf entfernten Servern nicht verlässlich: Er kann fehlen, vom
  Beenden durch die App stammen oder schon vor der Grenze gemeldet worden
  sein. Die strukturierte Angabe zeigt das nicht; ob die Ausgabe abgeschnitten
  wurde, ist im Ergebnistext zu prüfen; die Ausgabe des Kommandos kann diesen
  Hinweis nachahmen. Der Ergebnistext selbst bleibt unverändert. Ein Abbruch,
  der nach der Genehmigung, aber vor dem eigentlichen Start eintrifft (z. B.
  während der Passwortabfrage für `sudo`), geht nicht verloren: Das Kommando
  wird beim Start sofort abgebrochen. Liefert die erste Erweiterung eine
  Antwort, ist das die Antwort des Tool-Aufrufs; das Kommando läuft weiter,
  und der Zugriff
  bleibt auch nach dem Aufruf gültig. Liefert keine eine Antwort, wartet der
  Server wie bisher auf das Ergebnis. Der Haken wird nicht für abgelehnte,
  vom Filter gesperrte oder unentschiedene Aktionen aufgerufen, nur einmal je
  genehmigtem Kommando und nicht für Datei- und Notiz-Aktionen. Das
  Wegwerfen aller Zugriffe bricht das Kommando nicht ab. Eine Erweiterung,
  die nicht rechtzeitig antwortet, zählt als „keine Antwort". Die Frist gilt
  je Erweiterung: Ohne eigene Angabe sind es 10 Sekunden; eine Erweiterung kann
  eine längere Frist angeben (bei jedem Aufruf neu gelesen), höchstens aber
  10 Minuten – größere Werte werden darauf gekürzt. Nach Ablauf (oder bei
  einem Absturz) wird das Kommando weder abgebrochen noch genehmigt; der
  Server wartet wie bisher auf das Ergebnis, im Protokoll steht nur, dass die
  Erweiterung nicht rechtzeitig geantwortet hat.
- **Protokollstand und Aufgaben.** Der Server spricht die MCP-Revision
  2026-07-28 und die davor (2025-11-25 und älter); ein Client, der die neue
  Revision verlangt, bekommt sie, ein Client auf der alten Revision arbeitet
  unverändert. Revision 2026-07-28 kennt Aufgaben („tasks") als Erweiterung:
  Ein Client kündigt sie je Anfrage an. Nur wenn ein Client sie
  angekündigt hat (allein daran erkannt, nie am Client-Namen), wird einer
  Erweiterung ein `propose_command` zur Antwort als Aufgabe angeboten; der
  Kern selbst antwortet nie mit einer Aufgabe. Die Erweiterung bekommt dazu
  die Entscheidung über das Kommando als Ergebnis, das erst feststeht, wenn
  der Nutzer entschieden hat: genehmigt (mit dem Zugriff auf das Kommando
  wie oben), abgelehnt (vom Nutzer), vom Filter gesperrt (eine eigene,
  unterscheidbare Entscheidung; der Nutzer wurde nicht gefragt),
  fehlgeschlagen. Das eingebaute Tool meldet beide Fälle weiterhin als
  „Abgelehnt: …". Antwortet eine Erweiterung mit einer Aufgabe,
  ist das die Antwort des Tool-Aufrufs, sobald seine Sitzung geöffnet ist
  (Spec 0104; die Frist aus §7 gilt für dieses Warten, ohne Sitzung läuft
  der Aufruf wie ohne Aufgaben weiter); nach der Antwort gilt das
  Timeout aus §7 nicht mehr, und die Aktionskarte bleibt bis zur Entscheidung oder bis die
  MCP-Sitzung schließt. Ohne Genehmigung läuft nichts, auch nicht als
  Aufgabe. Antwortet keine Erweiterung mit einer Aufgabe, verhält sich der
  Aufruf wie ohne Aufgaben (inkl. Haken für genehmigte Kommandos und
  Timeout). Die Aufgaben-ID, die der Client sieht (in der Antwort auf den
  Aufruf und in `tasks/get`), vergibt der Kern selbst: eine zufällige UUID v4,
  nicht die ID der Erweiterung; die Erweiterung wird mit ihrer eigenen ID
  gerufen. `tasks/get` und `tasks/cancel` gehen an die Erweiterung, die die
  Aufgabe angelegt hat, und nur für Aufgaben des Clients, der sie angelegt
  hat (Revision 2026-07-28 hat keine Transport-Sitzung; der Client-Name ist
  selbst angegeben und trennt nur, er autorisiert nicht – Zugriff hat, wer
  die nicht erratbare ID kennt und denselben Namen angibt); die ID der
  Erweiterung, eine unbekannte oder fremde ID und eine Aufgabe einer
  geschlossenen MCP-Sitzung (Spec 0104) ergeben den Not-found-Fehler des
  Protokolls, ohne dass die Erweiterung gefragt wird. Das gilt ebenso für
  eine Aufgabe, deren Lebensdauer (`ttlMs`, gemessen ab dem Anlegen)
  abgelaufen ist; eine Aufgabe ohne Lebensdauer bleibt bis zum Schließen der
  Sitzung bekannt. Abgelaufene Aufgaben werden beim Nachschlagen und beim
  Anlegen einer neuen Aufgabe vergessen, nicht über einen eigenen Zeitgeber.
  Ob eine Aufgabe behalten wird, hängt allein davon ab, ob die MCP-Sitzung
  ihres Aufrufs noch geöffnet ist, wenn die Aufgabe angelegt wird: Schließt die
  Sitzung, während die Erweiterung noch antwortet, wird die Aufgabe nicht
  behalten und nicht an den Client geliefert, ihre ID ist danach unbekannt –
  gleichgültig, wie viele andere Sitzungen inzwischen geschlossen wurden. Der
  Kern merkt sich dafür nur Sitzungen, die laufende Aufrufe noch halten, nicht
  die geschlossenen. Ein Aufruf ohne Sitzung bekommt wie bisher keine Aufgabe.
  Die Anwendung hinter dem Server muss eine Sitzung als geschlossen melden,
  bevor sie die Schließmitteilung verschickt; je Aufruf zählt nur die zuerst
  gemeldete Sitzung.
  Genehmigt der Nutzer das Kommando, ohne dass ein Zugriff darauf entsteht
  (etwa weil es schon ohne Start fertig ist), ist die Entscheidung
  „abgeschlossen“ und trägt das fertige Ergebnis (geschwärzt und gefenct wie
  beim eingebauten Tool). Der Server nennt die
  Aufgaben-Erweiterung nur, wenn eine Erweiterung registriert ist. Inhalt,
  den eine Erweiterung in einem Aufgaben-Ergebnis liefert, muss wie bei
  Tools geschwärzt und gefenct sein.
- **Sitzung geschlossen.** Wird eine MCP-Sitzung (Spec 0104) geschlossen,
  erfahren es alle Erweiterungen, nachdem ihre laufenden Aktionen abgebrochen
  wurden. Aufrufe derselben Sitzung tragen denselben Sitzungsschlüssel; er ist
  undurchsichtig und nur vergleichbar. Tool-Aufrufe ohne Server haben einen
  Schlüssel ohne Server; für ihn gibt es keine Schließen-Meldung.
- **Was eine Erweiterung sieht.** Den normalisierten Client-Namen, den
  Sitzungsschlüssel und ausschließlich bereits geschwärzten Inhalt; keine
  Zugangsdaten. Ein Hilfsmittel fencet Server-Inhalt für ein Tool-Ergebnis wie
  die eingebauten Tools (Ausgabe, Fehlerausgabe, Dateiinhalt, jeweils mit
  Quelle).
- **Grenzen.** Eine Erweiterung kann die Bestätigung nicht überspringen und
  keine Filter-Entscheidung ändern. Live-Ausgabe, die vor dem Abonnieren
  gesendet wurde, wird nicht nachgeliefert; ein zu langsamer Empfänger
  verpasst Teile. Abbrechen wirkt nicht mehr, wenn das Kommando schon
  beendet ist.

## 10. Prüfbare Fälle

- Jedes der vier aktionsauslösenden Tools wird zur passenden KI-Aktion und
  endet in einer Bestätigung, auch wenn eine Allow-Regel passt.
- Ein Server außerhalb der Allow-Liste ergibt „unbekannter Server", nicht
  „Zugriff verweigert"; das gilt auch für `get_server_notes`.
- Fehlendes, falsches oder leeres Token wird abgelehnt.
- Gegen einen echt gestarteten lokalen Server: Ein Tool-Aufruf über HTTP
  funktioniert, und nach Ablauf eines (kurzen) Timeouts kommt die
  Timeout-Antwort, während die Bestätigung offen bleibt.
- Eine Verbindung mit unvollständigem Anfragekopf wird nach dem Timeout
  geschlossen; über der Verbindungsgrenze wird sofort geschlossen; eine
  Sitzung mit offenem Antwort-Stream läuft über das Timeout hinaus weiter;
  das Ausschalten kehrt auch mit halb gesendeter Anfrage zügig zurück.
- Ist der Port belegt, schlägt der Start fehl, das Token ist danach neu;
  der nächste erfolgreiche Start erneuert es noch einmal und lehnt sowohl
  das alte als auch das zwischenzeitliche Token ab. Ohne erneuertes Token
  startet der Server nicht (§8a).
- Die Fehlercodes des Starts und ihre Zuordnung in der Oberfläche stimmen
  überein.
- Eine rechtzeitig genehmigte Aktion, deren Ausführung länger dauert als das
  Timeout, liefert ihr echtes Ergebnis statt der Timeout-Antwort.
- Erweiterungspunkt (§10a): Ein zusätzliches Tool erscheint in `tools/list`
  und liefert sein Ergebnis; ein Tool mit dem Namen eines eingebauten Tools
  wird nicht angeboten. Der Haken für genehmigte Kommandos läuft nur für ein
  genehmigtes Kommando; eine frühe Antwort lässt das Kommando weiterlaufen,
  das Endergebnis bleibt abrufbar, ebenso die strukturierte Art des Endes
  (beendet mit Exit-Code, abgebrochen, Zeitüberschreitung, ohne Ergebnis);
  Abbrechen beendet das Kommando; die
  Schließen-Meldung trägt denselben Sitzungsschlüssel wie die Aufrufe.
- Aufgaben (§10a): Der Server verhandelt Revision 2026-07-28 und weiterhin
  die vorige. Mit angekündigten Aufgaben antwortet eine Erweiterung, sobald die
  Sitzung des Aufrufs geöffnet ist (Spec 0104), mit einer Aufgabe, bevor der
  Nutzer entschieden hat; `tasks/get` liefert
  ihren Status, `tasks/cancel` erreicht sie. Ohne Ankündigung wird der Haken
  nicht aufgerufen. Abgelehnt und vom Filter gesperrt lösen die Entscheidung
  entsprechend auf. Die vom Kern vergebene Aufgaben-ID wird je Aufgabe neu erzeugt. Die Aufgaben-ID eines anderen Clients, einer geschlossenen Sitzung oder mit
  abgelaufener Lebensdauer ergibt Not-found.

## 11. Grenzen

- Keine Lockerung für einzelne Clients (etwa „diese Lese-Kommandos ohne
  Bestätigung"): Die Bestätigung aus §5 gilt ausnahmslos.
- Keine Tokens je Client und keine Allow-Liste je Client.
- Der Port ist nicht einstellbar.
- Der Endpunkt ist ein TCP-Port auf `127.0.0.1`; jedes lokale Programm kann
  ihn belegen, solange die App ihn nicht hält. §8a ist eine Teillösung: Sie
  greift nur, wenn die App den Start versucht und er scheitert. Belegt ein
  Programm den Port kurz, während die App nicht läuft oder gesperrt ist,
  und gibt ihn vor dem Start der App wieder frei, kann es das Token eines
  Clients, der sich in dieser Zeit meldet, unbemerkt mitlesen; die App
  bemerkt davon nichts. Die vollständige Lösung, ein vom Betriebssystem
  geschützter Zugang (Unix-Socket bzw. Named Pipe mit Zugriff nur für den
  eigenen Benutzer, angebunden über eine stdio-Brücke), ist für eine
  spätere Version vorgesehen.
- Unter Windows setzt der Server `SO_EXCLUSIVEADDRUSE`, wie Microsoft es
  für jeden Server verlangt („Using SO_REUSEADDR and SO_EXCLUSIVEADDRUSE“,
  Abschnitt „Application Strategies“). Laut derselben Seite (Abschnitt
  „Enhanced Socket Security“) erhält seit Windows Server 2003 bzw. Vista
  ein zweites Programm `127.0.0.1` mit demselben Port ohnehin nicht, auch
  nicht mit `SO_REUSEADDR`. Eine Bindung eines anderen Programms an die
  Wildcard-Adresse mit demselben Port gelingt, umfasst dann aber alle
  Schnittstellen außer `127.0.0.1` und erhält keine Verbindung, die an den
  Endpunkt geht.
- Auf dem Desktop zeigt ein Klick auf die OS-Benachrichtigung den MCP-Tab noch
  nicht gezielt; was er bewirkt, bestimmt das Betriebssystem. Auf Android öffnet
  ein Tipp den Tab der Anfrage (Spec 0119, §3).
- Eine erledigte Benachrichtigung bleibt im Benachrichtigungscenter stehen
  (Spec 0119, §2). Das gilt für den Desktop; auf Android bleibt die
  Benachrichtigung nach Spec 0119 nicht stehen, sondern wird zurückgenommen.
- Während die Verbindung auf eine Host-Key-Entscheidung wartet, meldet die
  App den Host-Key nach Spec 0119 (Art „Host-Key“, mit dem Tab des
  Verbindungsaufbaus).
