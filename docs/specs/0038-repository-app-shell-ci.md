# Spec 0038 — Repository-Trennung, Anwendungs-Hülle und Erweiterungspunkte

Status: umgesetzt
Zweck: Die Anwendungs-Hülle ist eine Bibliothek, die ein kleines Binary mit einer Verdrahtung startet; Erweiterungspunkte im Backend und im Frontend erlauben einer anderen Edition, Funktionen hinzuzufügen, ohne dass das öffentliche Repo von ihr abhängt.
Bezüge: Spec 0037 (Entitlements), Spec 0090 (CI), Spec 0084 (Anwendungslogik und Hülle), ADR 0035, ADR 0046.

## 1. Ziel

Das öffentliche Repo ist die Grundlage; eine andere Edition hängt von ihm ab,
nie umgekehrt. Dafür ist die Hülle eine Bibliothek, und die Binaries
unterscheiden sich nur in der übergebenen Verdrahtung. Das öffentliche Repo
baut und testet eigenständig, ohne Zugang zu irgendetwas außerhalb davon.
Verhalten ändert sich durch die Aufteilung nicht.

## 2. Hülle und Verdrahtung

Die Hülle bietet einen Startpunkt, der eine **Verdrahtung** (`Wiring`)
erhält. Sie legt fest:

- den Anbieter der Berechtigungen (Spec 0037),
- Listen für KI-Anbieter, Regelquellen und Synchronisations-Umsetzungen,
- zusätzliche Tauri-Plugins (ein Hook auf dem Builder, vor dem Start),
- die Edition (`Community` oder `Official`), die nur für Anzeige und
  Aktualisierung zählt,
- zusätzliche Datenpfade, die die Einstellungen neben den eingebauten
  anzeigen.

Die Verdrahtung der Community Edition hat einen festen Berechtigungs-Satz
ohne freigeschaltete gesperrte Funktion (Spec 0037) und keine Plugins,
Synchronisations-Umsetzungen oder Zusatzpfade. Die Listen für KI-Anbieter
und Regelquellen bleiben dort leer: KI-Anbieter werden je Server-Verbindung
aus dem hinterlegten Schlüssel gebaut, der lokale Regelspeicher erst nach dem
Öffnen der Datenbank angebunden (ADR 0035).

Die Edition darf in Filter, Risiko-Einstufung und Bestätigung nie eine
eigene Verzweigung auslösen.

### Sitzungs-Erweiterung

Die Verdrahtung kann **beliebig viele** Sitzungs-Erweiterungen enthalten; die
Community Edition hat keine. Der Kern kombiniert sie in Registrierungs-
reihenfolge: Die Kontext-Abschnitte aller Erweiterungen werden nacheinander
erfragt, leere oder nur aus Leerraum bestehende Antworten entfallen, der Rest
wird durch eine Leerzeile getrennt zu **einem** Abschnitt (eine Überschrift,
ein Fence); bleibt nichts übrig, gibt es keinen Abschnitt. Die bekannten
Secrets sind die Vereinigung aller Erweiterungen (Reihenfolge erhalten,
identische Werte nur einmal). Die Meldungen über gelöschte Server und Gruppen
erhalten alle Erweiterungen, in Registrierungsreihenfolge. Das ältere Einzelfeld
`session_extension` gilt weiter und zählt als erster Eintrag der Liste. Mit
genau einer Erweiterung verhält sich alles wie zuvor. Sie liefert dem Kern je Server (Server-Kennung inklusive
des lokalen Pseudo-Servers, Gruppenkette von der Wurzel her, Tags):

- **Kontext-Abschnitt:** Text, den der Kern dem KI-Kontext der Sitzung nach
  den eigenen Absätzen anhängt, unter einer eigenen Überschrift (Deutsch und
  Englisch) und in einem eigenen Fence (Spec 0039). Der Text gilt wie eine
  Notiz als nicht vertrauenswürdig: er wird erst redigiert, dann gefenct,
  und setzt wie Notizen das Merkmal „nicht vertrauenswürdiger Inhalt
  eingelesen“. Der Abschnitt wird bei jeder Nutzernachricht neu erfragt. Die Erweiterung
  erhält dabei die Prompt-Sprache der Sitzung (dieselbe, die die Überschrift
  bestimmt) und darf asynchron antworten, etwa nach dem Lesen aus ihrem
  eigenen Datenspeicher.
  Liefert die Erweiterung nichts (oder nur Leerraum) oder gibt es keine
  Erweiterung, ist der Kontext unverändert, ohne leeren Abschnitt.
- **Bekannte Secrets:** Zeichenfolgen, die der Redactor dieses Servers
  zusätzlich zum Sudo-Passwort maskiert: in der Sitzung (Live-Ausgabe,
  gespeicherter Chat, KI-Kontext), beim Wiederverbinden, in Notizen-
  Vorschlägen und im MCP-Notizen-Abruf. Sie gelten nur für den Server, für
  den die Erweiterung sie liefert. Sie werden wörtlich verglichen, nie als
  Regex; leere Werte maskieren nichts. Die Erweiterung kann den Redactor
  offener Sitzungen eines Servers neu aufbauen lassen (etwa nach geänderten
  Werten); schon gesendeter Verlauf wird beim nächsten Senden erneut
  redigiert. Redaction wird dadurch nur erweitert, nie abgeschwächt.
  **Lässt sich der Bereich eines Servers nicht vollständig bestimmen** (der
  Profilspeicher schlägt beim Lesen des Servers oder seiner Gruppenkette
  fehl), maskiert die Sitzung mindestens die Secrets auf Server-Ebene; beim
  Neuaufbau bleiben die bereits bekannten Secrets zusätzlich maskiert, statt
  ersetzt zu werden. Dasselbe gilt, wenn das gespeicherte Sudo-Passwort nicht
  gelesen oder ein Wert nicht als Muster übersetzt werden kann. Ebenso, wenn
  die Erweiterung selbst meldet, dass ihre bekannten Secrets für diesen Server
  unvollständig sind (beim Verbinden, beim Wiederverbinden, beim Neuaufbau und
  bei der Notiz-Zusammenfassung ohne Sitzung): Die gelieferten Secrets bleiben
  maskiert, der Neuaufbau erweitert nur, und die Sitzung zeigt den Hinweis. In allen
  diesen Fällen zeigt die Sitzung einmalig den Chat-Hinweis
  `REDACTION_INCOMPLETE` („Einige geheime Werte dieses Servers konnten nicht
  geladen werden; sie werden in dem, was an die KI geht, möglicherweise nicht
  maskiert.“). „Server nicht gespeichert“ (etwa der lokale Pseudo-Server) ist
  kein Fehler und löst den Hinweis nicht aus. Dieselbe Regel gilt für die
  Notiz-Zusammenfassung („Jetzt zusammenfassen“), die ohne Sitzung läuft:
  Ist der Bereich oder das Sudo-Passwort nicht lesbar, bleiben die
  Server-Secrets maskiert, und der Nutzer sieht einmalig dieselbe Meldung
  als Hinweis im Notiz-Kürzungs-Toast (der Ablauf läuft weiter).
- **Entfernen:** Nach dem Löschen eines Servers (auch eines nicht nutzbaren)
  und nach dem Löschen einer Gruppe, einschließlich jeder mitgelöschten
  Untergruppe, wird die Erweiterung benachrichtigt, damit sie ihre eigenen
  Daten aufräumen kann.

Die Erweiterung hat keinen Zugriff auf den Profilspeicher, nur auf die
übergebenen Angaben. Filter, Risiko-Einstufung und Bestätigung kennen sie
nicht.

### Umwandlung ausgehender Texte

Die Verdrahtung kann eine **Umwandlung ausgehender Texte** enthalten. Sie
ist vertrauenswürdiger Code der Edition und wird mit dem Ziel-Server
(Server-Kennung inklusive des lokalen Pseudo-Servers, Gruppenkette von der
Wurzel her, Tags; dieselben Angaben und dieselbe Bedeutung wie bei der
Sitzungs-Erweiterung: die Kette ist leer für einen Server ohne Gruppe und für
den lokalen Pseudo-Server), der Art des Textes (Kommando oder Dateiinhalt) und dem
Text selbst gefragt. Sie liefert entweder den zu sendenden Text samt der
Liste der Geheimnisse, die sie eingesetzt hat, oder eine Ablehnung mit einer
Meldung. Die Gruppenkette wird beim Senden ermittelt, nicht beim Start der Sitzung;
ein inzwischen verschobener Server liefert also seine aktuelle Kette. Schlägt
die Ermittlung fehl, ist die Kette leer (mit Warnung im Log), und der Text
wird trotzdem vorbereitet. Ohne registrierte Umwandlung (Community) wird der
Text unverändert gesendet, ohne dass die Gruppenkette ermittelt wird.

**Mehrere Umwandlungen.** Die Verdrahtung kann eine **Liste** von
Umwandlungen enthalten. Der Kern führt sie in der Reihenfolge der Registrierung
aus; die ältere Einzel-Umwandlung (überholt, wird in einem späteren Release
entfernt) läuft, wenn gesetzt, zuerst. Jede Umwandlung erhält den Text, den die
vorige geliefert hat (gleicher Server, gleiche Art). Die eingesetzten Geheimnisse
aller Umwandlungen werden zusammengeführt (Reihenfolge bleibt). Die erste
Ablehnung beendet die Kette: nichts vom Zwischenergebnis wird zurückgegeben
oder protokolliert, die späteren Umwandlungen werden nicht aufgerufen. Die
Rückfrage vor der Bestätigung ist „ja“, sobald **irgendeine** Umwandlung „ja“
antwortet (im Zweifel fragen). Struktur-Prüfung, Hard-Blacklist-Prüfung,
Aufnahme der Geheimnisse in den Redactor und Maskierung der Ablehnungsmeldung
gelten genau einmal, für den **endgültigen** Text der Kette. Ohne Umwandlung
bleibt es beim unveränderten Text; mit genau einer wird sie unverändert
verwendet.

**Wann sie läuft.** Genau auf diesen Wegen: von der KI vorgeschlagene
Kommandos, von der KI vorgeschlagener Inhalt einer `WriteRemoteFile`-Aktion
und über MCP vorgeschlagene Kommandos. Nie bei Eingaben im Terminal. Sie läuft
**nach** Filter, Risiko-Einstufung, Zweitmeinung und Bestätigung, auf dem
endgültig freigegebenen Text (bei „Bearbeiten und freigeben“ also auf dem
bearbeiteten Text), und unmittelbar vor dem Senden. Die Einsetzung des
gespeicherten Sudo-Passworts (Spec 0018) kommt danach: Sie wirkt auf das
umgewandelte Kommando.

**Rückfrage vor der Bestätigung.** Die Umwandlung kann zusätzlich gefragt
werden, ob sie einen Text ändern wird (reine Abfrage mit Server-Angaben, Art und
ursprünglichem Text; ohne Nebenwirkung, sie sieht und liefert keine Geheimnisse).
Standardantwort: nein. Antwortet sie ja, wird aus einem `AutoExec` für diese
Aktion (Kommando oder `WriteRemoteFile`-Inhalt) ein `Confirm` mit dem Code
`FILTER_INSERTED_SECRET_REQUIRES_CONFIRM` – wie beim gespeicherten
Sudo-Passwort (Spec 0018), auch bei MCP-Herkunft. Der Schritt eskaliert nur: ein
`Confirm` oder `Deny` bleibt unverändert. Er steht in der Eskalationskette
unmittelbar nach dem Sudo-Passwort-Schritt; die Erklärung zur Bestätigung
(Regelvorschlag) nennt denselben Code. Ohne registrierte Umwandlung ändert sich
nichts.

**Vorschau für den Filter.** Die Umwandlung kann zu einem Befehl zusätzlich eine
**Vorschau** nennen: den Text, den sie senden wird, mit allen Ersetzungen, deren
Wert angezeigt werden darf (z. B. ein Pfad). Geheimnisse bleiben in der Vorschau
unersetzt; sie enthält nie einen geheimen Wert (reine Abfrage ohne
Nebenwirkung, Standardantwort: keine Vorschau). Bei mehreren Umwandlungen wirken
die Vorschauen in der Reihenfolge der Registrierung hintereinander. Weicht die
Vorschau vom Original ab, wertet der Kern beide mit Filter und Eskalationskette
aus (Spec 0002, Abschnitt 7); die strengere Entscheidung gilt, auch für einen
bearbeiteten Befehl (dort blockiert ein Deny von Original oder Vorschau). Die
Bestätigungskarte und die Karte eines automatisch ausgeführten Befehls zeigen
die Vorschau zusätzlich zum Original („Wird ausgeführt als:“), damit der Nutzer
den ersetzten Pfad sieht. Überall, wo ein Befehl bewertet oder erklärt wird,
gilt das Strengere aus Original und Vorschau, nie das Mildere: das Risiko-Badge
der Karte (je Achse die höhere Stufe), der Regelvorschlag-Hinweis und die
Erklärung der Bestätigung (Eskalationsgründe wie Geheimnis-Pfad oder rotes
Risiko, auch wenn nur die Vorschau sie auslöst). Ändert der Nutzer den Befehl im
Bearbeitungsfeld, verschwindet die Zeile des vorgeschlagenen Textes, solange das
Feld davon abweicht; stattdessen zeigt die Karte die Vorschau des bearbeiteten
Textes (nichts, wenn es keine abweichende gibt). „Ausführen“ ist für einen
bearbeiteten Befehl gesperrt, bis diese Vorschau berechnet ist (bei einem
Fehler der Berechnung bleibt es gesperrt, und die Karte nennt den nächsten
Schritt: den Befehl erneut bearbeiten oder ablehnen); eine leere Vorschau wird
ausdrücklich als „(leerer Text)“ gezeigt; die Bestätigung gilt genau für die
gezeigte Vorschau, auch hinter maskierten Werten: Weicht die beim Ausführen neu berechnete Vorschau davon ab,
wird der Befehl abgelehnt und nicht ausgeführt. Die Karte eines wegen der
Vorschau blockierten bearbeiteten Befehls zeigt die Vorschau und die strengere
Bewertung. Die Vorschau geht nie an den KI-Anbieter oder in einen Prompt und läuft vor Anzeige durch den
Redactor der Sitzung. Für `WriteRemoteFile`-Inhalt gibt es keine Vorschau. Ohne
Umwandlung oder ohne Vorschau gibt es keine zweite Auswertung; Entscheidungen und
Karte bleiben unverändert.

**Bindung des Sendens.** Das Senden eines Befehls oder Dateiinhalts ist an das
gebunden, was die Entscheidung ausgewertet hat: den Geltungsbereich des Servers
(Gruppenkette, Tags) und bei einem Befehl die Vorschau. Ist der Server seitdem in
eine andere Gruppe verschoben, gelöscht oder in seinen Tags geändert worden,
sendet die App nichts und meldet das der KI und dem Nutzer; der Vorschlag muss
neu gestellt werden. Das gilt für eine offene Bestätigungskarte ebenso wie für
einen automatischen Lauf.
Ebenso sendet die App nichts, wenn die Umwandlung beim Senden ein gespeichertes
Geheimnis einfügt, die Entscheidung aber keine Bestätigung für ein eingefügtes
Geheimnis verlangt hat (etwa weil der Nutzer das Geheimnis erst bei offener Karte
oder während der Wartezeit vor einem automatischen Lauf gespeichert hat); die
Meldung nennt keinen Text. Der Vorschlag muss neu gestellt werden.
Eine Änderung des Befehls im Bestätigungsdialog gilt nie als Bestätigung für ein
eingefügtes Geheimnis: nur eine Bestätigung, die schon die ursprüngliche
Entscheidung verlangt hat, gilt auch für den geänderten Text, und nur wenn dieser
(oder seine Vorschau) ebenfalls ein Geheimnis einfügt. Die Meldung bei einer
abgelehnten Aktion ist für Befehl und Dateischreibung dieselbe.

**Struktur-Prüfung.** Ein umgewandeltes Kommando muss, wenn es vom
freigegebenen abweicht, in dieselbe Anzahl Top-Level-Teilkommandos zerfallen
(`|`, `&&`, `||`, `;`, mit dem Parser der Filter-Engine, ohne Zählung von
Command-Substitutionen). Eine andere Anzahl, oder ein umgewandelter Text, den der
Parser nicht zerlegen kann, während der Originaltext zerlegbar war, lehnt ab: es
wird nichts gesendet, die KI erhält eine allgemeine Meldung ohne den
umgewandelten Text. Lässt sich schon das Original nicht zerlegen, wird der
umgewandelte Text nur gesendet, wenn er dem Original gleicht.

**Wer was sieht.** Filter, Risiko-Einstufung, Zweitmeinung, Bestätigungsdialog,
Aktivitäts-Ereignisse, Ergebnis-Ereignis, Verlauf und Logs sehen ausschließlich den
ursprünglichen Text. Der umgewandelte Text existiert nur im Aufruf an den
Transport und steht in keiner Anzeige, keinem Verlauf, keinem Aktivitäts-Ereignis und
keiner Log-Zeile; auch die Debug-Ausgabe des Ergebnisses der Umwandlung zeigt
ihn nicht.

**Geheimnisse.** Die gemeldeten eingesetzten Werte werden dem Redactor der
Sitzung hinzugefügt, bevor das Kommando startet. Bereits die Ausgabe genau
dieses Kommandos ist damit maskiert (Live-Ausgabe, Ergebnis, Aktivitäts-Ereignis, Verlauf,
Logs).

**Ablehnung.** Lehnt die Umwandlung ab, wird nichts gesendet und nichts
ausgeführt. Die KI bekommt die Meldung als Ergebnis der Aktion; die Meldung
läuft zuvor durch den Redactor.

**Hard-Blacklist als zweite Absicherung.** Der Kern prüft einen
umgewandelten Befehl noch einmal **nur gegen die Hard-Blacklist** (Spec 0002,
Abschnitt 3; mit denselben Normalisierungen wie dort, ohne Nutzerregeln und
ohne Längenlimit). Trifft sie, wird abgelehnt: Nichts wird gesendet, die KI
bekommt eine allgemeine Meldung, die den umgewandelten Text nicht zitiert.
Das gilt nur, wenn der freigegebene Originaltext die Hard-Blacklist **nicht**
getroffen hat. Hat er sie getroffen, hat die Nutzerin oder der Nutzer ihn
ausdrücklich bestätigt (die Hard-Blacklist führt zu „Bestätigen“); dann wird
der umgewandelte Text gesendet, auch wenn er einen anderen Blacklist-Eintrag
trifft – die Umwandlung ist vertrauenswürdiger Code der Edition.
Darüber hinaus wertet der Kern den umgewandelten Text nicht erneut aus; der
ausgewertete und freigegebene Text bleibt die Grundlage jeder Entscheidung.
Die Umwandlung kann keine Prüfung umgehen oder abschwächen. Für Dateiinhalt
gibt es keine Hard-Blacklist-Prüfung, weil die Blacklist Kommandos beschreibt.

**Master-Passwort-Modus** (Spec 0101): Plugins dürfen Befehle erst **nach
dem Entsperren** registrieren, sonst wären sie vorher aufrufbar. Dafür gibt
es in der Verdrahtung eine eigene Liste, `plugins_after_unlock` (Community:
leer; Issue #894): Ihre Plugins werden im Passwort-Modus erst nach dem
Entsperren registriert (nach den eigenen Plugins des Kerns, in der Reihenfolge
der Liste), im Schlüsselbund-Modus beim Start. Jedes höchstens einmal je
Prozess; ein Plugin, dessen Registrierung scheitert, steht im Log und hält
weder die übrigen noch das Entsperren auf. Die Hooks in `plugins` laufen vor
dem Entsperren — Plugins mit Befehlen, die eine entsperrte App brauchen,
gehören in `plugins_after_unlock`. Die Liste nimmt jedes Tauri-Plugin
aus, auch eines mit eigenem Konfigurationstyp; seine Konfiguration aus
`tauri.conf.json` (`plugins.<name>`) wird wie bei einem Plugin am Builder
angewendet (Issue #1049).

### 2a. Erweiterungseigene Datenbanktabellen

Eine Erweiterung kann über die Verdrahtung eigene Tabellen in der
verschlüsselten Anwendungsdatenbank ablegen, ohne dass der Kern ihr
Datenmodell kennt und ohne eigene Schlüsselverwaltung. Sie meldet:

- ein **eindeutiges Präfix** der Form `ext_<name>_` (`<name>`: Kleinbuchstaben
  und Ziffern), und
- eine **geordnete Liste eigener Migrationen** (aufsteigende, positive
  Versionsnummern).

Regeln:

- Die Migrationen laufen **nach** den Migrationen des Kerns und **nur nach dem
  Entsperren**: Im Master-Passwort-Modus (Spec 0101) läuft keine
  Erweiterungsmigration, und es wird kein Zugriff herausgegeben, solange die
  App gesperrt ist.
- Jede Erweiterung führt einen **eigenen Migrationsverlauf** (eine Tabelle mit
  ihrem Präfix); Versionen von Kern und Erweiterungen kollidieren nie. Eine
  bereits angewendete Migration läuft nicht erneut; ändert sich eine
  angewendete Migration nachträglich oder fehlt sie in der Liste, startet die
  Erweiterung nicht.
- Eine Migration darf nur Tabellen und Indizes **anlegen, ändern, löschen und
  beschreiben**, deren Name mit dem Präfix beginnt (Indizes nur auf eigenen
  Tabellen). Alles andere schlägt die Migration fehl: Zugriff auf Tabellen
  außerhalb des Präfixes (auch lesend), Sichten, Trigger, virtuelle Tabellen,
  `PRAGMA`, `ATTACH`/`DETACH`, Transaktionssteuerung sowie Fremdschlüssel auf
  Tabellen außerhalb des Präfixes.
- Scheitert eine Migration (abgewiesen oder Datenbankfehler), wird sie
  vollständig zurückgerollt, die Erweiterung **startet nicht**, und der Kern
  startet ohne sie; Kerndaten bleiben unverändert. Das Protokoll nennt nur
  Präfix und Fehlerkategorie, nie SQL-Text oder Werte.
- Nach erfolgreicher Migration erhält die Erweiterung ein Datenbankhandle für
  ihre Tabellen. Es ist kein Sandkasten: Erweiterungscode ist Teil des
  Binaries und wird wie jede andere Verdrahtung vertraut. Erweiterungen
  protokollieren nie Geheimnisse (Spec 0094).
- Der Kern liefert weder eine Erweiterungstabelle noch ein Datenmodell. Ohne
  registrierte Erweiterung ist die Datenbank identisch zu vorher.
- Erweiterungstabellen sind **nicht Teil des Voll-Backups** (Spec 0109, C2).

### Verbindungsprüfung durch Erweiterungen

Eine registrierte Sitzungs-Erweiterung kann einen Verbindungsaufbau zu einem
Server ablehnen (Issue #1281). Regeln:

- Die Prüfung läuft genau einmal je Verbindungsversuch, nachdem der Server
  geladen ist und bevor Transport, Host-Key-Abfrage oder Zugangsdaten-Zugriff
  stattfinden. Sie gilt für jeden Aufrufer, auch den automatischen
  Verbindungsaufbau für MCP.
- Die Prüfung gilt ebenso für das erneute Verbinden einer bestehenden Sitzung
  (manuell und automatisch), vor Transport, Host-Key-Abfrage oder
  Zugangsdaten-Zugriff. Eine Ablehnung endet mit `CONNECT_REFUSED`, die
  Sitzung bleibt getrennt (ein späteres erneutes Verbinden ist möglich), und
  der automatische Wiederverbindungsversuch wiederholt sie nicht.
- Mehrere Erweiterungen werden in Registrierungsreihenfolge gefragt; die erste
  Ablehnung gilt, die übrigen werden nicht mehr gefragt. Die Verbindung scheitert
  mit der Meldung der Erweiterung und dem Fehlercode `CONNECT_REFUSED`.
- Fail-closed: Lässt sich der Geltungsbereich des Servers nicht (vollständig)
  bestimmen, wird die Verbindung abgelehnt.
- Die Prüfung kann nur einschränken; sie ändert kein Filter-, Risiko- oder
  Bestätigungsergebnis. Ohne Erweiterung oder mit der Standardimplementierung
  bleibt der Verbindungsaufbau unverändert.

### Chat-Inhalte von Erweiterungen

Eine Erweiterung kann sich über die Verdrahtung als Quelle für Inhalte
registrieren, die an eine Nutzer-Nachricht gehängt werden (Spec 0110,
Abschnitt 5). Regeln:

- Der Name besteht aus Kleinbuchstaben und Ziffern und ist eindeutig. Eine
  Registrierung mit ungültigem oder doppeltem Namen wird übersprungen und
  ohne Werte protokolliert. Community registriert keine; dann bleiben
  Datenbank, Prompt und Verlauf unverändert.
- Die Erweiterung wählt ihre Quelle aus einer geschlossenen Liste des Kerns
  (zunächst: lokale Datei); eigene Fence-Marker oder ungefencten Text kann
  sie nicht liefern.
- Weil Fremdschlüssel in Kerntabellen verboten sind, meldet der Kern jede
  gelöschte Chat-Sitzung: beim einzelnen Löschen, bei der Aufbewahrungsfrist
  und beim Löschen eines Servers. Der Aufruf kommt erst, nachdem das Löschen
  gelungen ist, genau einmal je entfernter Sitzung.
- Nach den Erweiterungsmigrationen übergibt der Kern jeder Erweiterung einmal
  je Start die Menge der vorhandenen Chat-Sitzungen, damit Reste nach einem
  Absturz zwischen Löschen und Aufruf verschwinden.

### Beobachter der KI-Nutzung

Eine Edition kann über die Verdrahtung beliebig viele Beobachter für die
Nutzung der KI registrieren (Spec 0006, Nutzungsangabe je Anfrage). Regeln:

- Jede abgeschlossene KI-Anfrage einer Sitzung, die eine Nutzungsangabe
  liefert, wird jedem Beobachter genau einmal gemeldet. Das gilt für den
  Haupt-Chat (auch für automatische Folgerunden und Fortsetzungen) und für die
  Nebenaufrufe: Risiko-Zweitmeinung, Einschleusungs-Prüfung, automatischer
  Titel, Notiz-Vorschlag und Zusammenfassung alter Gesprächsrunden. Anfragen
  ohne Sitzung (Modell-Abfrage, Prüfung eines Zugangs) werden nicht gemeldet.
- Die Meldung nennt: gespeicherte Chat-Sitzung und Server (beide leer beim
  lokalen Pseudo-Server; die Chat-Sitzung auch ohne Speicherung), laufende
  Sitzung, Anbieter-Konfiguration, Anbieter-Typ, eingestelltes Modell, Zweck
  der Anfrage, die Nutzungsangabe und den Zeitpunkt. Sie enthält keinen
  Prompt, keine Antwort und kein Kommando.
- Die Beobachter sind rein passiv: Sie geben nichts zurück und beeinflussen
  weder Filter noch Bestätigung noch Ausführung. Sie werden erst nach dem
  Ende der Anfrage und außerhalb des Streamings aufgerufen. Ein langsamer
  oder abstürzender Beobachter verzögert oder stört den Chat nicht; ein
  Absturz wird einmal ohne Inhalt protokolliert und die übrigen Beobachter
  werden trotzdem benachrichtigt.
- Trifft die Nutzungsangabe erst ein, nachdem die Auswertung des Antwort-
  Stroms beendet war, entsteht keine Meldung; der Kern wartet nie darauf.
- Der Kern speichert nichts davon. Community registriert keinen Beobachter;
  dann ändert sich nichts.

### Beobachter der Aktivität

Eine Edition kann über die Verdrahtung beliebig viele Beobachter für die
Aktivität einer Sitzung registrieren (Befehlsvorschläge, Entscheidungen,
Ausführungen). Regeln:

- Jedes Ereignis wird jedem Beobachter gemeldet. Der Text darin stammt aus
  demselben zentralen Schwärzungsschritt wie Protokoll und Ereignis; ein
  Beobachter sieht nur geschwärzten Text.
- Die Beobachter sind rein passiv: Sie geben nichts zurück und beeinflussen
  weder Filter noch Bestätigung noch Ausführung. Die Zustellung läuft über
  eine begrenzte Warteschlange außerhalb des Sitzungspfads. Ist sie voll,
  wird das Ereignis verworfen und gezählt (`dropped_activity_events`); ein
  langsamer oder abstürzender Beobachter stört den Ablauf nicht.
- Der Kern führt keine eigene Aktivitätsaufzeichnung. Ohne registrierten
  Beobachter wird kein Ereignis gebaut. Community registriert keinen
  Beobachter; dann ändert sich nichts.

### Umhüllung der KI-Anbieter

Eine Edition kann über die Verdrahtung beliebig viele Umhüller für KI-Anbieter
registrieren. Regeln:

- Jeder KI-Anbieter, den die App baut, läuft durch alle registrierten
  Umhüller in der Reihenfolge der Registrierung: beim Verbinden einer
  Chat-Sitzung, bei der Notiz-Kürzung, bei der Risiko-Zweitmeinung und beim
  Test der Zugangsdaten. Die Budget-Verwaltung des Anbieters bleibt unverändert.
- Ein Umhüller bekommt Anbieter-Typ, die wirksame Endpunkt-Adresse und das
  Modell. Er bekommt nie den API-Key und nie die zusätzlichen Header
  (Spec 0022, Abschnitt 3).
- Eine Anfrage erreicht den Umhüller nur als bereits geschwärzter Kontext; es
  kommt kein ungeschwärzter Inhalt dazu. Ein Umhüller muss das Abschalten der
  Web-Recherche und die Anfrage-Kennung an den umhüllten Anbieter
  weiterreichen, sonst greifen beide nicht mehr.
- Ein Anbieter schlägt weiterhin nur Aktionen vor; jeder Vorschlag durchläuft
  unverändert die Filter-Engine. Community registriert keinen Umhüller; dann
  ändert sich nichts.

### Anbieter-Arten für die KI

Eine Edition kann über die Verdrahtung beliebig viele KI-Anbieter-Arten
registrieren (Spec 0006, Abschnitt 8). Regeln:

- Jede Art hat eine Kennung (`[a-z][a-z0-9_]{0,63}`), prüft ihre Einstellungen
  und baut daraus den Anbieter; sie sagt, ob sie Zugangsdaten braucht. Eine
  ungültige oder doppelte Kennung bricht den Start ab.
- Die Konfiguration einer Art trägt keine Basis-URL, keine Attestierungs-URL
  und keine zusätzlichen Header. Eine Modell-Abfrage gibt es für sie nicht.
- Der Anbieter einer Art läuft wie jeder andere durch die Umhüller und die
  Budget-Verwaltung; die Budget-Identität bildet sich aus der Kennung und
  einem Hash von Zugangsdaten und Einstellungen.
- Eine Art sieht nur den geschwärzten Kontext, führt nichts aus und ändert
  keine Filter-Entscheidung. Community registriert keine Art; dann ändert
  sich nichts.

### Erweiterungen des MCP-Servers

Eine Edition kann über die Verdrahtung beliebig viele Erweiterungen des
lokalen MCP-Servers registrieren (Spec 0028, Abschnitt 10a). Regeln:

- Eine Erweiterung kann zusätzliche Tools anbieten, die Antwort auf ein
  genehmigtes `propose_command` übernehmen (mit Zugriff auf geschwärzte
  Live-Ausgabe, Endergebnis und Abbrechen) und erfährt, wenn eine MCP-Sitzung
  schließt. Alle Methoden haben eine leere Standardimplementierung.
- Eine Erweiterung führt nichts auf einem Server aus, überspringt keine
  Bestätigung und ändert keine Filter-Entscheidung; sie sieht nur
  geschwärzten Inhalt und keine Zugangsdaten.
- Der Tool-Name einer Erweiterung, der einem eingebauten oder einem früher
  registrierten Tool gleicht, wird nicht angeboten (Warnung im Protokoll).
- Die Typen stehen über die Erweiterungs-Schnittstelle der Hülle zur
  Verfügung. Community registriert keine Erweiterung; dann ändert sich nichts.

### Erweiterungs-API (`app_logic::ext`)

Erweiterungs-Crates, die über `Wiring` einhängen, nutzen genau ein Modul von
`app-logic`: `app_logic::ext`. Es ist die unterstützte Oberfläche; Einträge
darin ändern sich nur zusammen mit einem Changelog-Eintrag und dieser Spec.
Alles außerhalb (die übrigen Module von `app-logic`, die öffentlichen Felder
von `AppState`) darf sich ohne Ankündigung ändern. Das Modul führt bestehende
Einträge nur wieder aus (Re-Exports); kein bisheriger Pfad entfällt.

Nach Themen:

- **Zustand:** `AppState` als Typ (für `app.try_state::<AppState>()`); seine
  Felder gehören nicht zur Oberfläche.
- **Sitzungs-Erweiterung:** `SessionExtension`, `ConnectRefusal`, `ServerScope`, `scope_for_id`,
  `PromptLanguage`, `rebuild_server_redactors`, `rebuild_redactors_for_sessions`.
- **Chat-Inhalte:** `ChatContentExtension`, `PendingContent`, `ResolvedBlock`,
  `RedactedBlock`, `ChatContentError`, `ChatContentRegistry`,
  `seal_extension_parts`, `accept_extension_content`.
- **KI-Anbieterarten:** `AiProviderKind`, `AiProviderBuildInput`,
  `AiProviderBuildPurpose`, `AiProviderKindTestOutcome`,
  `AiProviderKindTestFuture`, `AiProviderKindRegistry`.
- **Geheimnisse:** `SecretString`, `ExposeSecret` (Re-Export von `secrecy`; der
  Typ von `AiProviderBuildInput::credential`).
- **KI-Nutzung:** `AiUsageObserver`, `AiUsagePurpose`, `AiUsageRecord`.
- **Aktivität:** `ActivityObserver`, `ActivityEvent`, `ActivityEventKind`,
  `ActivityDecisionOutcome`, `ActivitySessionKind`, `ActivitySource`,
  `ConnectionChange`, `DisconnectReason`, `ConnectFailureStep`,
  `RuleSnapshot`, `ServerSnapshot`, `SessionEndReason`, `SessionRef`,
  `dropped_activity_events`.
- **Regelpakete (Spec 0117 §9, mit dessen Umsetzungsschritt 4):** Vorschau,
  Anwenden und die lesende Abfrage `stored_pack_version(pack_id)` (gespeicherter
  Name, Version und Importzeitpunkt eines importierten Pakets, sonst `None`;
  ohne Seiteneffekt, ohne Regeln, außerhalb der Regelauswertung).
- **Sicherung:** `Snapshot`, `ChangeSet`, `Change`, `HostKeyRow`,
  `KNOWN_SECTIONS`, `apply_changes`, `start_import_snapshot`,
  `BackupOpError`, `OpenSessions`, `NoSessions`, `BackupKey`, `ImportContext`,
  `ImportPreview`, `ImportStart`, `ImportSummary`, `PendingImport`,
  `SnapshotCounts`, `open_backup`, `FileHostKeyStore`.
- **Identität eines Host-Keys:** `algorithm_key(raw_key)` liefert den
  SSH-Algorithmusnamen vom Anfang des Key-Blobs, bei einem nicht lesbaren Blob
  einen festen Platzhalter. Er ist die Identität eines vertrauten Keys („ein
  Key je Host, Port und Algorithmus“), wie sie der Kern beim Speichern und beim
  Zusammenführen einer Sicherung nutzt; kein Anzeigetext und keine
  Vertrauensentscheidung (die bleibt im Host-Key-Speicher).
- **Backups eines Chats (Issue #1953, Spec 0020 §4.2):** Auflisten und Entfernen
  der Backups, die ein Chat auf dem Server angelegt hat. `ext::list_chat_file_backups(state,
  chat_session_id)` liefert die Einträge (`ChatFileBackup`: Id, Original-Pfad,
  Backup-Pfad, Zeitpunkt, Sudo-Kennzeichen), neueste zuerst; eine unbekannte
  Chat-Sitzung ergibt eine leere Liste. `app_shell::chat_backups::remove_file_backup(app,
  session_id, entry_id, elevated)` entfernt einen Eintrag über eine offene
  Sitzung: nur Einträge des aktuellen gespeicherten Chats dieser Sitzung
  (sonst Fehlercode `CHAT_BACKUP_NOT_FOUND`, auf dem Server wird nichts
  angefasst), der Pfad stammt aus dem Eintrag, nie vom Aufrufer. Die Funktion prüft den Eintrag mit
  `lstat` (ohne Symlinks zu folgen) und entfernt ihn mit genau einem
  SFTP-`REMOVE`, nie rekursiv und nie ein Verzeichnis. Ergebnis: `Removed`,
  `AlreadyGone`, `NotARegularFile` (Symlink, Verzeichnis oder anderer Typ,
  nichts entfernt), `PermissionDenied` oder `ElevationNotActive`
  (`elevated = true` ohne aktiven erhöhten Kanal, Spec 0067; er wird nie
  eingeschaltet, das Sudo-Passwort nie verwendet). Bei `Removed`, `AlreadyGone` und `NotARegularFile` wird der
  Eintrag gelöscht, sonst bleibt er. Mit `elevated = true` läuft das Entfernen
  über den erhöhten Dateibrowser-Kanal samt Audit-Zeile. Es ist kein Tauri-Befehl, keine KI-Aktion und nicht über MCP
  erreichbar; die Bestätigung liegt wie beim manuellen Löschen (Spec 0054) beim
  Aufrufer. Jede Änderung der Liste meldet das Ereignis `chat-backups-changed` (Sitzungs-Id,
  Chat-Sitzungs-Id, Anzahl; keine Pfade).
- **Hintergrundaufgaben:** `TaskSupervisor`, `TaskScope`, `ScopeKey`,
  `ShutdownReport`. Eine Erweiterung holt den App-Scope mit
  `app_shell::app_scope(&AppHandle)` und startet ihre Aufgaben dort; sie
  werden beim Beenden der App abgebrochen und abgewartet, wie die der Hülle.
- **Ereignisse:** `EventEmitter`, `ConnectionStatus`,
  `emit_connection_status_changed`.
- **Fehler und Helfer:** `CommandError`, `is_local`, `DocumentFormat`. Der Command-Fehlertyp `CommandError` (`{ message, code, feature_locked, connect_log }`) liegt in `ssh_manager_core::ipc_error` und ist der Typ, den Erweiterungs-Plugins zurückgeben; seine JSON-Form ist durch eine gemeinsame Fixture für Rust und Frontend festgelegt.
- **Zugriffsfunktionen** (statt Feldzugriff auf `AppState`): `profile_store`,
  `backup_store`, `file_host_keys`, `open_session_server_ids` (jeder Server
  mit offener Sitzung oder mit einer Verbindung, die auf eine
  Host-Key-Entscheidung wartet, einmal, sortiert) und
  `rebuild_redactors_for_open_sessions` (baut den Redactor jedes dieser
  Server neu, keines anderen; bekannte Geheimnisse erweitern den
  Redactor nur). **Reihenfolge:** Überlappen sich zwei Neuaufbauten desselben
  Servers, setzt sich der später gestartete durch: ein Neuaufbau, der seine
  Geheimnisse vor dem eines schon angewendeten gelesen hat, wird verworfen,
  auch wenn er zuletzt fertig wird. Ein verworfener Neuaufbau übernimmt sein
  Ergebnis nicht und lässt „Redaction unvollständig“ unverändert; seine
  Geheimnisse und das Sudo-Passwort, das er selbst gelesen hat, erweitern die
  bekannte Menge aber trotzdem: der Redactor wird aus dem Sudo-Passwort, aus
  dem das bisherige Muster gebaut war, und der Vereinigung der bisherigen und
  dieser Geheimnisse neu gebaut, es wird also nie weniger maskiert. War sein
  Lesen des Sudo-Passworts gescheitert, kommt stattdessen das gespeicherte
  Passwort der Sitzung hinzu. Bekannte Geheimnisse, das Sudo-Passwort und die
  Muster werden auf demselben ursprünglichen Text gesucht (auch ohne
  Terminal-Steuerfolgen); alle Fundstellen, auch überlappende, werden
  gemeinsam maskiert. Zusätzlich werden die Geheimnisse, die eine ausgehende
  Umwandlung, das Verbinden, ein Neuaufbau oder ein unvollständiges
  Wiederverbinden bekannt gemacht hat, vor den
  Mustern ersetzt und die Muster auf diesen Text angewendet; maskiert ist die
  Vereinigung beider Ergebnisse. So liest ein Muster seinen Zusammenhang auch
  über den Platzhalter hinweg, und kein bekanntes Geheimnis zerschneidet ein
  anderes oder verdeckt den Mustern einen Schlüsselnamen. Das Sudo-Passwort
  und nur aufbewahrte Werte (vollständiges Wiederverbinden, erneutes Lesen nach
  der Registrierung, zurückbehaltene Sudo-Passwörter) werden nicht vorab
  ersetzt. Das Muster und das Sudo-Passwort, aus dem es gebaut wurde, werden
  immer gemeinsam ausgetauscht. Scheitert bei einem Wiederverbinden oder
  Neuaufbau das Lesen des Sudo-Passworts, behält das Muster das, aus dem das
  zum Zeitpunkt des Austauschs installierte gebaut war (auch wenn ein anderer
  Neuaufbau es erst während des Lesens installiert hat), und enthält
  zusätzlich die bisher bekannten Geheimnisse und das gespeicherte Passwort
  der Sitzung, auch nach mehreren gescheiterten Versuchen nacheinander. Eine
  Sitzung, die gerade erst registriert wurde, liest die bekannten Geheimnisse
  der Erweiterung direkt danach noch einmal (Bereich wie bei einem Neuaufbau)
  und erweitert ihren Redactor um sie (ohne sie vorab zu ersetzen), nie mit weniger
  als vorher; bei unvollständigem Lesen oder einem Geheimnis, das sich nicht
  übersetzen lässt, wird „Redaction unvollständig“ gesetzt. Ein Geheimnis, das
  zwischen dem Lesen beim Verbinden und der Registrierung dazukam, wird also
  maskiert.
- **Testhilfen:** `ext::test_support` (nur mit `test-support`); sie nennt auch
  `SessionManager` und `Session`, damit Tests einer Erweiterung die Menge
  offener Sitzungen aufbauen können. Außerdem enthält sie einen Einstieg, der
  einen vollständigen Chat-Turn ausführt (`run_chat_turn_with`): mit dem
  `AiProvider` der Erweiterung, einer Nutzernachricht, den Antworten des
  Test-Transports je Kommando, Filterregeln und der Entscheidung des Nutzers
  je Bestätigung (genehmigen, ablehnen, Chat stoppen). Er ruft den echten
  Chat-Turn auf; Filter, Risikoprüfung, Bestätigung und Schwärzung werden weder
  ersetzt noch umgangen. Zurück kommen Verlauf, gesendete Ereignisse und die
  Kommandos, die den Transport erreicht haben. Die Entscheidung „Chat stoppen“ des
  Harness fordert den Stopp an und lehnt die offene Bestätigung ab; der Turn
  endet ohne weitere Runde.

Sitzungen schließt eine Erweiterung ausschließlich über den öffentlichen
Schließweg von `app-shell` (Issue #816), nicht über `ext`.

## 3. Ein Binary je Edition

Das Community-Binary ist ein dünnes Programm, das nur die Verdrahtung der
Community Edition an den Startpunkt der Hülle übergibt. Ein weiteres Binary
für eine andere Edition gehört nicht zu diesem Repo.

## 4. Frontend-Erweiterungspunkte

Das Frontend hat ein kleines Verzeichnis für Beiträge, die eine Edition
registrieren kann. Jeder Typ hat einen tatsächlichen Renderer:

- **Einstellungs-Abschnitte** (in den Einstellungen gerendert),
- **Dokument-Aktionen** (an der Dokument-Karte im Chat, Spec 0045),
- **Aktionen im Chat-Eingabefeld** (Spec 0110 §10): Symbol-Schaltflächen
  neben „Senden“ in Registrierungsreihenfolge, per Tastatur erreichbar und
  mit zugänglicher Beschriftung; eine Aktion kann gesperrt sein (mit
  Begründung als Tooltip). Eine Aktion fügt dem Eingabefeld ausstehende
  Anhänge hinzu oder entfernt sie. Dazu kann eine Edition einen
  **Ablege-Handler** registrieren, der Dateien bekommt, die auf den Chat
  gezogen werden,
- **Erweiterungen der Erststart-Seite** (Spec 0031 §6),
- **Abschnitte im Server-Formular**: am Ende eines Reiters (Allgemein,
  Verbindung, Sicherheit oder Notizen) im Formular eines bestehenden
  Servers, auch beim lokalen Pseudo-Server (dort nur Allgemein und
  Notizen). Der Registrierende wählt den Reiter; ohne Angabe ist es
  Allgemein. Der Abschnitt erfährt die Server-ID und ob das Formular
  ungespeicherte Änderungen hat. Bei einem neuen, noch nicht gespeicherten
  Server erscheint kein Abschnitt,
- **Reiter in den Server-Einstellungen**: ein eigener Reiter mit
  Beschriftung (Text oder Übersetzungsschlüssel) hinter den eingebauten
  Reitern, sortiert nach einer optionalen Reihenfolge und dann nach
  Registrierungsreihenfolge. Er erscheint nur bei gespeicherten Servern
  (auch beim lokalen Pseudo-Server) und bekommt nur die Server-ID – weder
  den Entwurf des Formulars noch Zugangsdaten. Er wird beim ersten Öffnen
  eingebunden und bleibt eingebunden, solange derselbe Server gewählt ist.
  Wird der aktive Reiter abgemeldet, zeigt die Ansicht wieder Allgemein.
  Eine erneute Registrierung mit derselben Kennung ersetzt den Reiter,
- **Einträge im Sitzungs-Kopf**: ein kleines Element in der Kopfzeile einer
  verbundenen Sitzung, zwischen Status und den Schaltflächen für erneutes
  Verbinden und Trennen, sortiert nach einer optionalen Reihenfolge und dann
  nach Registrierungsreihenfolge. Es erscheint nicht in MCP-Sitzungen. Es
  bekommt nur Kennungen: die ID der laufenden Sitzung, die Server-ID und die
  ID des aktuellen gespeicherten Chats (leer beim lokalen Pseudo-Server und
  bei Sitzungen ohne gespeicherten Chat; sie ändert sich nach „Neuer Chat“),
  weder Zugangsdaten noch Nachrichten. Ein Eintrag lässt sich wieder
  abmelden,
- **Anfrage, einen Chat fortzusetzen**: eine Edition kann die App bitten, einen
  gespeicherten Chat eines Servers fortzusetzen. Das verhält sich genau wie
  die Wahl dieses Chats in der Chat-Auswahl: Hat der Server schon einen
  offenen Tab, wird zu ihm gewechselt und nichts fortgesetzt (Spec 0017 §3);
  sonst gelten der Erststart-Hinweis (Spec 0031), der Verbindungs-Tab mit
  Fortschritt, die Host-Key-Abfrage und „Erneut versuchen“ wie beim
  Fortsetzen aus der Auswahl. Die Anfrage umgeht keine dieser Prüfungen,
- **Abschnitte im Gruppen-Formular**: wie beim Server, nur für bestehende
  Gruppen,
- **Ansichten im Verwalten-Tab**: ein Eintrag mit Beschriftung und Symbol
  als zusätzliche Zeile unter dem Server-Baum der Seitenleiste; ausgewählt
  zeigt er seine Komponente im Hauptbereich. Der Eintrag ist wie die
  Baumzeilen per Tastatur erreichbar.

Ob ein Beitrag gesperrt ist, entscheidet der Registrierende anhand der
Berechtigungen; die Registry kennt sie nicht. Eine einzige Anmeldung
(`subscribeRegistry`) deckt Server-Formular-Abschnitte, Server-Einstellungs-
Reiter, Gruppen-Formular-Abschnitte, Sitzungs-Kopf-Einträge, Verwalten-Ansichten
und KI-Anbieter-Arten ab und wird bei jedem Registrieren, Ersetzen und Entfernen
aufgerufen; die übrigen Typen haben eigene Anmeldungen. Ohne Registrierungen sehen
Formulare, Seitenleiste und Chat-Eingabefeld aus und verhalten sich wie
zuvor.

**Startpunkt für einbettende Apps:** Die Startfolge des Frontends (Plattform-
Attribut, Darstellung, Startzustand, Sprache, Unterdrückung des
WebView-Menüs im Release-Build, Wurzel-Fehlergrenze, Startschutz) steckt in
einer exportierten Funktion `bootstrap()`. Eine App mit eigenem
Einstiegspunkt ruft sie auf, statt die Schritte zu kopieren; spätere
Startschritte kommen so automatisch dazu. Optionen: `beforeRender` (läuft
nach der Sprachwahl und vor dem ersten Rendern, darf asynchron sein; ein
Fehler wird protokolliert und die App startet trotzdem), `extensions`
(Komponenten ohne eigene Oberfläche, die einmal neben der App innerhalb des
Startschutzes gerendert werden – also erst nach dem Entsperren –, jede in
einer eigenen Fehlergrenze; eine fehlerhafte beeinträchtigt die App nicht)
und `wrap` (Hülle um die App innerhalb des Startschutzes). Der Startschutz
entscheidet weiterhin allein, wann die App eingehängt wird.

Die Beiträge werden registriert, bevor die erste Komponente rendert; eine
spätere Registrierung (nach einer asynchronen Prüfung) ist zulässig. Bei
Einstellungs-Abschnitten, Formular-Abschnitten, Server-Reitern, Sitzungs-Kopf-Einträgen, Verwalten-Ansichten und
Chat-Aktionen erscheint sie in einer bereits geöffneten Ansicht ohne Neuladen.

**Berechtigungen im Frontend:** Ein Hook liest den Stand der
Berechtigungen per Befehl und abonniert das Ereignis `entitlements:changed`,
das ausgelöst wird, wenn der Anbieter einen neuen Stand meldet (in der
Community Edition nie, die Infrastruktur steht trotzdem).

**Gesperrte Funktionen:** Ein `FeatureLocked`-Fehler (Spec 0037) wird
zentral abgefangen und als Hinweis-Dialog gezeigt. Der Dialog ist über allen
Ansichten sichtbar, auch bei aktivem Sitzungs-Tab. Ein vollständiger
Upgrade-Ablauf gehört nicht zu diesem Stand.

**Einziger unterstützter Einstiegspunkt:** Erweiterungen und einbettende
Apps importieren ausschließlich über `smart-ssh/public-api` (und in Tests
über `smart-ssh/test-support`); beide Pfade löst die `exports`-Tabelle des
Frontend-Pakets auf. Alles, was eine Erweiterung nutzen darf, ist dort
exportiert: die Registrierungsfunktionen und Typen, Berechtigungs-Typen,
`bootstrap`, die UI-Bausteine samt `ErrorBoundary`, der zentrale
Aufruf-Wrapper `invokeCommand` (meldet `FeatureLocked` an den Hinweis-Dialog),
die Fehler-Helfer, `listServers`, `listGroups`, `listAiProviders`,
`listChatSessions`, `getStartupState`, einige Hilfen
(`TECHNICAL_INPUT_PROPS`, `useIsNarrow`, `resolveSectionLabel`,
`pickAndReadTextFile`, `confirmAction` (native Bestätigungsdialog mit eigenen, bereits übersetzten Texten; liefert nur bei „OK“ `true`), `SUPPORTED_LANGUAGES`, `settingsStore`, `initI18n`, `setUiPreference`), `showToast` (zeigt die regulären Erfolgs-, Fehler- und Info-Hinweise) und
DTO-Typen (u. a. `GroupDto`) sowie die Typen `ComposerContext` und
`ComposerAction` sowie `ToastInput` und `ConfirmTexts`. `smart-ssh/test-support` bietet die Medienabfrage-Hilfen
(`installMatchMediaMock`, `setWide`, `setNarrow`) und die Hilfen der
Composer-Registrierung (`listComposerActions`, `listComposerDropHandlers`,
`resetComposerRegistryForTests`), `resetTiersForTests` und `ToastHost` (nur für Tests, um erzeugte Hinweise zu prüfen). Relative Importe interner Dateien sind nicht unterstützt und
können bei jeder Umbenennung brechen. Exporte ändern sich nur zusammen mit
einem Changelog-Eintrag und einer Anpassung dieser Spec; ein Test hält die
Liste fest.

## 5. Abhängigkeitsprüfung

Die Lizenzprüfung der Rust-Abhängigkeiten (Spec 0090) ist ein Pflichtschritt
der CI.

## 6. CI aus einem frischen Klon

Die CI baut das öffentliche Repo aus einem frischen Klon ohne Geheimnisse:
Bauen, Tests, Clippy ohne Warnungen, Formatprüfung, Lizenzprüfung und
Frontend-Build auf Linux, macOS und Windows (Spec 0090). Schlägt ein
Schritt fehl, weil etwas von außerhalb des öffentlichen Repos fehlt, ist das
ein Fehler in der Trennung.

## 7. Sicherheitszusagen

Die Aufteilung ändert keine Funktion: Jeder Test, der vorher grün war, ist
es danach unverändert.

## 8. Nachweis

Der gesamte Testlauf bleibt unverändert grün; die CI läuft aus einem frischen
Klon durch.

## 9. Grenzen

- Das Frontend-Verzeichnis für Beiträge ist ein gewöhnliches Modul der
  Community-App, kein eigenes Paket (ADR 0046).
- Eine SBOM-Erzeugung und ein vollständiger Upgrade-Dialog gehören nicht zu
  diesem Stand.
