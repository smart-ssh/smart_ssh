# Spec 0006 — KI-Anbieter-Abstraktion

Status: umgesetzt
Zweck: Einheitliche Schnittstelle, über die die App mit einer frei wählbaren
KI chattet, Kommando- und Notizvorschläge strukturiert entgegennimmt und
Kommando-Ergebnisse für den nächsten Gesprächsschritt zurückgibt.
Bezüge: Spec 0003 (Notizen, Vorschlagsarten), Spec 0005 (Kommando-Ergebnis),
Spec 0002 (Filter-Engine: jeder Kommandovorschlag läuft dort durch).

## 1. Ziel

Die App spricht mit OpenAI, Anthropic, lokalen Modellen (z. B. Ollama) und
beliebigen OpenAI-kompatiblen Endpunkten über dieselbe Abstraktion. Der
Anbieter liefert Chat-Text und strukturierte Vorschläge (Kommando, Notiz-
Änderung); die App spielt Kommando-Ergebnisse für den nächsten Schritt
zurück.

**Abgrenzung:** Die KI schlägt nur vor. Sie führt nichts aus und umgeht nie
die Filter-Engine — jeder Kommandovorschlag durchläuft unverändert die
Präzedenz-Kette aus Spec 0002, unabhängig davon, welcher Anbieter ihn
erzeugt hat.

## 2. Aufteilung

Die Abstraktion (Datentypen, Fehlerarten, Schutzschichten) ist unabhängig
von konkreten Anbietern; Anbieter sind austauschbar und in Tests durch einen
Mock ersetzbar. OpenAI, generische OpenAI-kompatible Endpunkte und Ollama
(OpenAI-kompatibler Modus) teilen sich eine Implementierung, weil sie
dasselbe Anfrage-/Antwortschema nutzen. Anthropic hat wegen des
abweichenden Tool-Formats eine eigene.

## 3. Gesprächsmodell

- Eine Antwort kommt als **Strom** von Ereignissen: Text-Häppchen (erscheinen
  wortweise im Chat), strukturierte Vorschläge, Ende oder Fehler.
  Strukturierte Vorschläge sind eigene Ereignisse und werden nicht aus
  Freitext geparst (außer im Fallback, Abschnitt 4).
- Der Kontext einer Anfrage besteht aus dem System-Kontext (wirksame Notizen
  aus Spec 0003 plus OS-/Distro-Information), dem Verlauf und der Liste der
  erlaubten Vorschlagsarten.
- Verlaufsnachrichten haben eine Rolle (Nutzer, Assistent, Aktionsergebnis).
  Ein Aktionsergebnis trägt Kommando und Kommando-Ergebnis (Spec 0005).
  Ein fehlgeschlagenes Aktionsergebnis ist ein eigener Verlaufseintrag
  („Aktionsfehler“) mit dem Fehlertext, den auch das Modell sieht, sodass ein
  Anbieter mit Fehlermarkierung im Protokoll ihn erkennen kann. Die
  eingebauten Anbieter senden ihn exakt wie einen Text mit der Rolle
  Aktionsergebnis; die Anfrage ans Modell ändert sich nicht.

## 4. Vorschläge: Tool-Calling und Fallback

- **Natives Tool-Calling** (OpenAI, Anthropic, die meisten aktuellen
  Modelle): Die erlaubten Vorschlagsarten werden 1:1 auf das Tool-Format des
  Anbieters abgebildet, zurückgelieferte Tool-Calls werden direkt zu
  Vorschlägen. Das ist der bevorzugte, zuverlässigere Weg.
- **Fallback** für Modelle ohne zuverlässiges Tool-Calling (z. B. manche
  lokalen Modelle): Das Modell wird angewiesen, Vorschläge als klar
  abgegrenzten JSON-Block in die Antwort zu schreiben, der geparst wird.
  **Scheitert das Parsen, gilt der Text als normale Chat-Nachricht, nicht als
  Fehler.** Die KI hat dann schlicht keinen strukturierten Vorschlag
  gemacht; sicherheitsrelevant ist das nicht, weil ohne Filter-Engine nichts
  ausgeführt wird. **Ausnahme unvollständige Antworten:** Endet die Antwort
  mit einem Fehler, an der Längengrenze oder ohne Abschlussereignis, wird ein
  nicht geschlossener Vorschlagsblock (Anfang ohne Ende) samt allem danach
  abgeschnitten und nicht als Chat-Text gezeigt (der Wrapper deckt alle drei
  Fälle ab, die eingebauten Anbieter schneiden nur an der Längengrenze). Ein am Ende abgebrochener Anfangsmarker
  (ein Präfix von `<!--ACTION-->` ab `<!--A`) wird ebenfalls abgeschnitten;
  kürzere Präfixe wie `<!--` bleiben Text. Ein geschlossener, aber
  ungültiger Block bleibt Text. Aus einer unvollständigen Antwort wird nie ein
  Vorschlag.
- Welche Kategorie gilt, stellt der Nutzer je Anbieter-Konfiguration ein
  (Schalter „unterstützt natives Tool-Calling"); sie wird nicht automatisch
  erkannt, weil eine Erkennung still das falsche Verhalten wählen könnte.
- **Ungültige Tool-Calls sind kein Fehler der Antwort.** Ruft das Modell ein
  Werkzeug auf, das nicht angeboten wurde, liefert es keine gültigen
  JSON-Argumente oder fehlt einem bekannten Werkzeug ein Pflichtfeld (bzw. hat
  es einen unzulässigen Wert), wird dieser eine Aufruf verworfen, geloggt und
  nie ausgeführt oder „repariert" — er erreicht weder Filter-Engine noch
  Server. Die übrigen, gültigen Aufrufe derselben Antwort laufen unverändert
  weiter, der Chat zeigt keinen Fehler. Die KI erfährt in der nächsten Anfrage
  desselben Zuges knapp, was falsch war (festes Vokabular, Werkzeugname,
  Grund, die angebotenen Werkzeuge — nie die Argumente). Besteht eine Antwort
  nur aus ungültigen Aufrufen, geht genau eine weitere Anfrage mit dieser
  Rückmeldung raus, damit sich die KI korrigieren kann. Folgen zwei Antworten
  desselben Zuges hintereinander, die nur ungültige Aufrufe enthalten, endet
  der Zug mit dem Fehlercode `AI_INVALID_TOOL_CALL` („Die KI hat wiederholt ein
  nicht vorhandenes Werkzeug aufgerufen …"); eine Antwort mit gültigem Aufruf
  setzt die Zählung zurück. `AI_INVALID_RESPONSE` bleibt Protokollfehlern
  (kaputte Stream-Frames) vorbehalten.

## 5. Redaction vor dem Versand

Jedes Kommando-Ergebnis läuft durch die Redaction, **bevor** es in den
Kontext der nächsten Anfrage aufgenommen wird. Die Standard-Redaction
erkennt gängige Muster (Private-Key-Blöcke, `password=`/`token=`/
`api_key=`-artige Zeilen, AWS-Schlüssel u. ä.) und ersetzt sie durch
`[REDACTED]`. Nutzer können eigene Muster ergänzen.

Redaction läuft **immer**, unabhängig vom Anbieter und auch bei lokalen
Modellen: Konsistenz ist wichtiger als die Annahme, ein lokales Modell sei
„sicherer". Die Details der Redaction beschreiben Spec 0016 und Spec 0039.

## 5a. Zweck und Chat-Sitzung einer Anfrage

Jede Anfrage an einen Anbieter trägt neben dem Inhalt zwei reine
Metadaten, damit ein Anbieter mit Zustand zwischen den Anfragen Chat-Runden
zusammenhalten und Nebenaufrufe getrennt beantworten kann:

- **Zweck:** Chat-Runde (mit Marke: erste Runde einer Nutzernachricht oder
  automatische Folgerunde nach einem Aktionsergebnis), Zusammenfassung
  älterer Runden, Chat-Titel, Notiz-Vorschlag, Risiko-Zweitmeinung,
  Injection-Prüfung oder „sonstiges" (z. B. Notiz kürzen, Verbindungstest).
- **Gespeicherte Chat-Sitzung:** deren Kennung, solange es eine gibt. Sie
  wechselt mit „Neuer Chat", der Anbieter bleibt derselbe. Ohne
  gespeicherten Chat (Persistenz aus, lokaler Tab) und bei Aufrufen ohne
  Sitzung (Zweitmeinung, Injection-Prüfung, Notiz kürzen, Verbindungstest)
  fehlt sie.

Die Metadaten enthalten nie Inhalt und ändern die Redaction nicht. Die
mitgelieferten Anbieter ignorieren sie; ihre Anfragen bleiben unverändert.
Der Zweck der Nutzungsmeldungen (Abschnitt 6a) wird aus demselben Wert
abgeleitet; die Zusammenfassung älterer Runden wird dort weiterhin als
„sonstiges" gemeldet.

## 5b. Hinweise und Rückfragen eines Anbieters

Ein Anbieter kann während seiner Antwort zwei Dinge melden, die nur
angezeigt bzw. beantwortet werden und nie etwas ausführen:

- **Aktivitätshinweis** („Datei X wird gelesen", „Plan aktualisiert"):
  Kennung, Art (Werkzeug, Plan, Gedanke, Hinweis), Titel, optionaler Detailtext
  und Status (wartet, läuft, fertig, fehlgeschlagen). Ein späterer Hinweis mit
  derselben Kennung ersetzt den früheren an dessen Stelle im Chat.
- **Rückfrage** (z. B. „Dieses Werkzeug darf X tun – erlauben?"): Titel,
  optionaler Detailtext und eine bis acht Antworten (einmal erlauben, für
  diesen Chat erlauben, ablehnen). Die Antwort des Nutzers geht an den
  Anbieter zurück. Eine Rückfrage ist kein Aktionsvorschlag: sie läuft nicht
  durch die Filter-Engine und führt nichts auf einem Server aus.

Regeln:

- Alle Texte sind unvertraute Anzeige (Spec 0039): Steuerzeichen werden
  entfernt, Texte gekürzt und **vor** Anzeige und Speicherung redigiert; sie
  werden ausschließlich als Klartext dargestellt.
- Anbieter-Texte (Titel, Detail, Antworten, die gewählte Antwort) werden
  gegen den umgebenden Satz isoliert, sodass Zeichen zur Richtungssteuerung die
  Reihenfolge der App-Texte nicht ändern. Zusätzlich werden diese Zeichen
  (U+202A–U+202E, U+2066–U+2069, U+200E, U+200F, U+061C) aus Titel, Detail und
  Antworten entfernt; U+2028/U+2029 werden im Detail zu einem Zeilenumbruch, in
  Titeln und Antworten zu einem Leerzeichen. Redigiert wird zuerst der Text ohne
  Steuerzeichen und danach noch einmal das Ergebnis ohne diese Zeichen, sodass
  das Entfernen keine Maskierung aufhebt. Aus Steuersequenzen (z. B. Farbcodes)
  werden nur die Steuerzeichen entfernt, ihr druckbarer Rest bleibt sichtbar;
  Geheimnisse, die eine erkannte Steuersequenz (CSI, Zeichenketten-Sequenzen
  wie OSC, sonstige ESC-Folgen) oder ein Steuerzeichen unterbricht, werden
  zusätzlich maskiert, soweit die Muster oder die bekannten Geheimniswerte sie
  ohne diese Zeichen erkennen. Für nicht erkannte Folgen gilt das nicht. Ein Text nur aus solchen Zeichen
  bleibt ein gültiger, ggf. leerer Hinweis bzw. eine gültige Rückfrage. Ein
  gekürzter Text wird nach Unicode-Zeichen (Codepoints) gekürzt, nie mitten in
  einem Ersatzpaar; zusammengesetzte Emoji (z. B. mit Hautton oder Flaggen)
  können dabei getrennt werden; Grenze bleibt 240 Zeichen.
- Solange eine Rückfrage offen ist, steht der Hinweis, dass die Antwort nichts
  auf dem Server ausführt, in normaler Textfarbe direkt unter der Überschrift
  und vor dem Titel; nach der Antwort entfällt er.
- Aktivitätshinweise werden mit dem Chat gespeichert und beim Fortsetzen
  wieder geladen, gehen aber **nie** als Eingabe an ein Modell zurück.
- Unbeantwortet heißt abgelehnt: Bricht der Nutzer die Runde ab, endet der
  Strom, wird der Chat oder die Verbindung geschlossen oder ein anderer Anbieter
  gewählt, gilt jede offene Rückfrage als abgebrochen; ihre Anzeige wird
  geschlossen.
- Kennungen bleiben unverändert (nie gekürzt oder umgeschrieben). Ein
  Aktivitätshinweis mit leerer, zu langer, ein Steuerzeichen enthaltender oder
  von der Redaktion veränderter Kennung wird verworfen.
- Für die Kennung einer Rückfrage und die ihrer Antworten gilt dieselbe Regel
  wie für die eines Aktivitätshinweises: leer, zu lang, mit Steuerzeichen oder
  von der Redaktion verändert (z. B. ein enthaltenes Geheimnis) macht sie
  unbrauchbar.
- Eine unbrauchbare Rückfrage (unbrauchbare oder doppelte Kennungen, keine oder
  mehr als acht Antworten) wird nicht angezeigt und als abgebrochen beantwortet.
  Verwendet eine Rückfrage die Kennung einer noch offenen erneut, wird sie
  ignoriert: die offene Rückfrage bekommt genau ein Ergebnis.
- Jede angezeigte Rückfrage bekommt einen eigenen Schlüssel, den die App
  vergibt und der in einer Sitzung nie ein zweites Mal vorkommt. Karte,
  Antwort und „erledigt“-Meldung gehören über diesen Schlüssel zusammen, nicht
  über die Kennung des Anbieters (die nirgends zusätzlich angezeigt wird).
  Verwendet der Anbieter eine Kennung nach der Erledigung erneut, ist das eine
  neue Rückfrage mit neuem Schlüssel: eine Antwort oder Meldung zur früheren
  Rückfrage kann sie weder beantworten noch ändern. Eine Antwort oder Meldung
  mit unbekanntem Schlüssel wird ignoriert. Kommt die App aus dem Hintergrund
  zurück, werden Karten, deren Schlüssel nicht mehr offen ist, geschlossen und
  offene Rückfragen ohne Karte angezeigt.
- Nebenaufrufe (Titel, Zusammenfassung, Notiz-Vorschlag, Zweitmeinung) zeigen
  keine Rückfragen; sie gelten als abgebrochen. Fragt ein Nebenaufruf mit einer
  Kennung, die im Chat noch offen ist, bekommt der Anbieter dafür kein
  Ergebnis: die offene Rückfrage behält genau ein Ergebnis, die Antwort des
  Nutzers.
- **Anzeige im Chat:**
  - Ein Aktivitätshinweis ist eine kompakte Zeile mit einem Symbol je Art
    (Werkzeug, Plan, Gedanke, Hinweis), dem Titel und dem Status; der
    Detailtext ist eingeklappt und lässt sich aufklappen. Ein späterer Hinweis
    mit derselben Kennung ändert die Zeile an Ort und Stelle. Nach dem
    Neuladen eines gespeicherten Chats sind die Zeilen wieder da.
  - Eine Rückfrage erscheint als eigene Karte im Chat (Überschrift „Frage des
    KI-Anbieters“, ausdrücklich nicht die Bestätigung eines Befehls) mit Titel,
    Detailtext und einer Schaltfläche je Antwort; die Ablehnen-Antwort bekommt
    den Anfangsfokus, außer ein Textfeld (z. B. die Eingabe) hat gerade den
    Fokus – dann bleibt er dort; dieselbe Regel gilt, wenn die Karte nach einem
    fehlgeschlagenen Senden wieder bedienbar wird. Nach einer Antwort (oder wenn der Anbieter die Rückfrage abbricht) geht der
    Fokus in die Eingabe (oder, wenn sie nicht erreichbar ist, auf die Karte),
    sofern er auf der Karte oder nirgends war. Wurde die Antwort mit einem
    Touch-Zeiger gegeben, geht der Fokus stattdessen auf die Karte, damit sich
    die Bildschirmtastatur nicht öffnet; Tastatur, Maus und Stift bleiben bei der
    Eingabe, und ein Abbruch durch den Anbieter verhält sich wie zuvor.
    Alle Schaltflächen sind per Tab
    erreichbar. Ein Klick sendet
    die Antwort an den Anbieter; danach zeigt die Karte die Wahl und ist nicht
    mehr bedienbar. Eine abgebrochene Rückfrage zeigt „Abgebrochen“ ohne
    Schaltflächen. Schlägt das Senden fehl, erscheint eine Fehlermeldung und die
    Karte bleibt bedienbar.
  - Solange eine Rückfrage offen ist, verhält sich die Eingabe wie bei einer
    offenen Befehlsbestätigung („Neuer Chat“ ist gesperrt).
  - Alle Texte erscheinen nur als Klartext (keine Markdown-Links, kein HTML);
    lange Texte sind eingeklappt.
- Die mitgelieferten Anbieter melden keines von beidem; ihr Verhalten bleibt
  unverändert.

## 6. Fehlerarten

Anbieterfehler werden auf feste Arten abgebildet und nie still verschluckt:
Authentifizierung fehlgeschlagen, Rate-Limit, Netzwerkfehler, ungültige
Antwort, Kontext zu groß, Anbieter nicht erreichbar, Anbieter überlastet,
Guthaben/Abrechnung erschöpft, Nutzungslimit erreicht, Anfrage vom Anbieter abgelehnt. Ein ungültiger
API-Key erscheint als Authentifizierungsfehler, nicht als leere Antwort.

- **Überlastet:** Anbieter meldet Überlastung oder Wartung (z. B. HTTP 529
  oder 503, ein Überlastungsfehler mitten im Stream). Wird vor der ersten
  Ausgabe automatisch wiederholt (Spec 0051); bleibt es dabei, erscheint eine
  eigene Meldung.
- **Guthaben/Abrechnung:** Guthaben aufgebraucht oder Kontingent erschöpft
  (z. B. „credit balance is too low", `insufficient_quota`, HTTP 402). Wird nie
  wiederholt; die Meldung verweist auf die Abrechnung beim Anbieter.
- **Nutzungslimit erreicht:** Ein beim Anbieter eingestelltes Ausgaben- bzw.
  Nutzungslimit ist erreicht (z. B. Anthropic, HTTP 400 `invalid_request_error`
  „… workspace API usage limits …", oder jede 400/429-Antwort, deren Text
  „regain access on …" enthält). Wird nie wiederholt. Nennt der Anbieter, wann
  der Zugriff zurückkehrt, zeigt die Meldung dieses Datum („Nutzungslimit beim
  Anbieter erreicht. Zugriff wieder möglich am …"), sonst ohne Datum; beide
  verweisen darauf, das Limit in der Konsole des Anbieters zu erhöhen oder
  einen anderen Anbieter zu wählen. Jede andere `invalid_request_error`-Antwort
  gilt weiter als „Anfrage abgelehnt".
- **Anfrage abgelehnt:** Der Anbieter lehnt die Anfrage selbst als ungültig ab
  (HTTP 400 `invalid_request_error`, soweit nicht Guthaben oder Kontextgröße).
  Wird nie wiederholt und nicht als „Wartung oder Überlastung" dargestellt.

- **Zeitüberschreitung:** Kommt **120 Sekunden** lang kein Antwortinhalt
  (weder Antwortkopf noch Text, Denk- oder Werkzeug-Daten), wird die Anfrage
  abgebrochen. Keep-Alive-Zeilen, Kommentar- und Ping-Frames des Anbieters
  zählen nicht als Inhalt und verlängern die Frist nicht. Die Meldung nennt den
  Anbieter und die Wartezeit und bietet „Erneut versuchen" an.
- **Gesamtfrist:** Eine einzelne KI-Anfrage läuft höchstens **10 Minuten**,
  auch wenn laufend Inhalt eintrifft. Danach wird sie abgebrochen; bereits
  empfangener Text bleibt erhalten, die Meldung nennt den Anbieter und bietet
  „Erneut versuchen" an.
- **Wartezeit auf den Nutzer:** Die Zeit, in der die Anfrage bei einem
  Vorschlag auf die Entscheidung des Nutzers wartet (samt Zweitmeinung und
  Ausführung des Vorschlags), zählt nicht zur Gesamtfrist.
- **Stream während der Wartezeit geschlossen:** Dauerte die Wartezeit auf die
  Bestätigung mindestens eine Minute und hat der Nutzer den Vorschlag
  bestätigt, erscheint bei einem Verbindungsfehler oder einer
  Zeitüberschreitung als nächstem Ereignis keine Fehlerkarte; die Runde endet
  normal. Andere Fehler, Fehler nach einer Ablehnung, einer automatischen
  Ausführung oder kurzer Wartezeit sowie spätere Ereignisse werden wie
  gewohnt gezeigt.

Fehler, die der Anbieter mitten im Stream meldet, werden genauso eingeordnet
wie HTTP-Fehler.

Kann das Modell ein angehängtes Bild oder PDF nicht lesen (Abschnitt 8),
ist das eine eigene Fehlerart; sie tritt vor jeder Anfrage auf.

Bei „Kontext zu groß" kürzt die aufrufende Seite ältere Verlaufseinträge,
bevor erneut gesendet wird (Spec 0057, Spec 0087).

## 6a. Token-Verbrauch (Usage)

Jeder Anbieter meldet den Verbrauch einer abgeschlossenen Anfrage in einer
gemeinsamen, typisierten Form (`AiUsage`) und liefert ihn genau einmal als
eigenes Ereignis unmittelbar vor dem Abschlussereignis (`Done` bzw.
`TextTruncated`). Eine Anfrage, die ohne Abschlussereignis endet (Fehler,
Abbruch), meldet keinen Verbrauch. Das Ereignis ändert das Chat-Verhalten
nicht; es wird nirgends angezeigt oder gespeichert. Es ist unabhängig vom
frühen Eingabegrößen-Signal für die Kompaktierung.

Felder (alle optional; was der Endpunkt nicht sendet, bleibt leer, nichts
wird geschätzt): Eingabe-, Ausgabe-, Cache-Lese-, Cache-Schreib- und
Reasoning-Token, Anzahl Websuchen, Service-Tier, tatsächlich antwortendes
Modell und vom Endpunkt gemeldete Kosten in USD. Bei Anthropic zählt die
Eingabe ohne Cache-Anteile; bei OpenAI-artigen APIs enthält sie die
gecachten Token.

| Feld | Anthropic | Chat Completions (OpenAI, OpenRouter, Ollama, generisch) | Responses |
|---|---|---|---|
| Eingabe | `input_tokens` | `prompt_tokens` | `input_tokens` |
| Ausgabe | `output_tokens` (letztes `message_delta`) | `completion_tokens` | `output_tokens` |
| Cache gelesen | `cache_read_input_tokens` | `prompt_tokens_details.cached_tokens` | `input_tokens_details.cached_tokens` |
| Cache geschrieben | Summe von `cache_creation` je TTL, sonst `cache_creation_input_tokens` | `prompt_tokens_details.cache_write_tokens` | – |
| Reasoning | – | `completion_tokens_details.reasoning_tokens` | `output_tokens_details.reasoning_tokens` |
| Websuchen | `server_tool_use.web_search_requests` | – | – |
| Service-Tier | `service_tier` | `service_tier` | `service_tier` |
| Modell | `model` | `model` | `model` |
| Kosten | – | `usage.cost` (OpenRouter) | – |

Chat-Completions-Anfragen senden `stream_options.include_usage = true`.
Antwortet ein Endpunkt darauf mit 400, wird die Anfrage einmal ohne diese
Option wiederholt (sonst unverändert); der Endpunkt bleibt für den Rest des
App-Laufs ohne die Option, und es gibt dann keinen Verbrauch, aber keinen
Fehler. Ein 400 wegen zu großen Kontexts löst diese Wiederholung nicht aus.
Im Log stehen nur Zahlen, nie Nachrichteninhalt.

## 7. Akzeptanzfälle

- Tool-Call-Antwort eines nativen Anbieters wird korrekt zu einem
  Vorschlag.
- Unbekanntes Werkzeug neben einem gültigen Vorschlag: der Vorschlag läuft
  durch die Filter-Engine, kein Fehler im Chat, die KI bekommt die Rückmeldung.
- Zwei Antworten in Folge nur mit ungültigen Aufrufen beenden den Zug mit
  `AI_INVALID_TOOL_CALL`; es geht keine dritte Anfrage raus.
- Wohlgeformter Fallback-JSON-Block wird korrekt geparst.
- Fehlerhafter Fallback-JSON-Block wird zu Text statt zu einem Absturz.
- Endet eine Fallback-Antwort unvollständig (Fehler, Längengrenze, kein
  Abschlussereignis) mitten in einem Vorschlagsblock, zeigt der Chat nur den
  Text davor; der halbe Block erscheint nicht. Das gilt
  für den Wrapper in allen drei Fällen, für die eingebauten Anbieter an der
  Längengrenze.
- Endet eine unvollständige Fallback-Antwort mit einem abgebrochenen
  Anfangsmarker (`Sure.<!--ACTI`), zeigt der Chat `Sure.`; ein Text wie
  `a <!-- note` bleibt unverändert.
- Redaction maskiert bekannte Secret-Muster in Kommando-Ergebnissen und
  lässt den übrigen Output unverändert.
- Ein ungültiger API-Key wird als Authentifizierungsfehler durchgereicht.
- Eine abgeschlossene Anfrage meldet ihren Verbrauch genau einmal; fehlende
  Angaben bleiben leer.

## 8. Konfiguration und Grenzen

- Die Anbieter-Konfiguration (aktiver Anbieter, Modell, Basis-URL für
  generische Endpunkte) wird gespeichert; der API-Key selbst liegt nie in
  der Datenbank, sondern im Credential-Speicher (Spec 0003, Spec 0101).
- Eine Einbettung der App kann zusätzliche Anbieter-Arten beisteuern
  (Spec 0038, Abschnitt 2). Eine solche Konfiguration hat den Typ „Erweiterung“,
  nennt die Art über eine Kennung und trägt deren Einstellungen als JSON. Die
  Einstellungen sind kein Geheimnisspeicher: sie liegen im Klartext in der
  Datenbank, sind Teil von Sicherungen und gehen an die Oberfläche; ein
  Geheimnis gehört in den Zugangsdaten-Eintrag. Eine Erweiterungs-Konfiguration
  hat keinen eigenen Endpunkt: Basis-URL, Attestierungs-URL und zusätzliche
  Header werden beim Anlegen und Bearbeiten abgelehnt, und eine Sicherung mit
  einer solchen Zeile wird als Ganzes abgelehnt (Spec 0109, Abschnitt 8). Eine bestehende
  Konfiguration mit unbekannter Art (etwa nach einem Wechsel der Ausgabe)
  bleibt erhalten, wird als nicht verfügbar angezeigt und lässt sich löschen,
  aber weder neu anlegen, bearbeiten, verbinden, testen noch nutzen; sie
  meldet einen eigenen Fehler. Eine solche Anbieter-Art
  bekommt wie jeder Anbieter nur geschwärzten Kontext, schlägt nur Aktionen
  vor und umgeht weder Filter-Engine noch Bestätigung. Community
  registriert keine Art; dann ändert sich nichts.
- Es ist ein Anbieter je Sitzung aktiv; ein Wechsel pro Nachricht ist nicht
  vorgesehen.
- Die Kontext-Kürzung arbeitet mit einer Näherung, nicht
  mit einem anbieterspezifischen Tokenizer; Aufbau und Kürzung des Kontexts beschreibt Spec 0057.

### Anhänge als Inhaltsblöcke

Binärinhalte einer Nachricht (Bild- und PDF-Anhänge, Spec 0110) gehen als
echte Inhaltsblöcke an den Anbieter, nicht als Text. Der Block richtet sich
nach dem Medientyp der Bytes (Bild oder PDF), nicht danach, woher sie
stammen: bei Anthropic als Bild- bzw. Dokumentblock (Base64),
bei OpenAI Responses als Bild- bzw. Dateieingabe, bei OpenAI-kompatiblen
Chat-Completions als Bild-URL (Data-URL) bzw. Dateiteil. Die Bytes gehen
unverändert; jeder Text derselben Nachricht wird weiter redigiert und
gefencet.

Ob ein Modell Bilder oder PDFs lesen kann (Medienklasse), sagt eine feste
Tabelle je Anbieter:

- Anthropic: alle Modelle lesen beides, auch unbekannte.
- OpenAI (offizieller Endpunkt, Responses wie Chat-Completions): beides, außer
  bei bekannten reinen Textmodellen; unbekannte Modelle sind erlaubt.
- OpenAI-Responses an einem anderen Endpunkt: nicht unterstützt.
- Andere OpenAI-kompatible Endpunkte (lokal, Proxys): Bilder nur bei Modellen,
  deren Name sie als Bildmodell ausweist (z. B. `llava`, `gpt-4o`); PDFs nie.

Nicht unterstützte Anhänge lehnt die Nachricht vor jeder Anfrage mit einem
eigenen Fehler ab; Text wird nie abgelehnt.
