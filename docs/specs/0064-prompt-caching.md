# Spec 0064 — Prompt-Caching

Status: umgesetzt
Zweck: Der Request an den KI-Anbieter ist so aufgebaut, dass sein stabiles
Präfix gecacht wird. Das senkt Kosten und die Rate-Limit-Last, weil bei den
meisten Modellen gecachte Input-Tokens nicht gegen das Input-Limit zählen.
Bezüge: Spec 0006, Spec 0057 (Kompaktierung), Spec 0061 (Rate-Limit-
Drosselung), Spec 0039 (Fencing), Spec 0062 (Abbruchgrund-Logging).

## Grundsatz

Der Cache ist ein **Präfix-Match**: Jede Änderung im Präfix invalidiert
alles danach. Maßgeblich ist deshalb die Cache-Disziplin (Reihenfolge und
Stabilität), nicht nur das Setzen von Cache-Markierungen.

## Teil 1: Aufbau nach Änderungshäufigkeit

Selten Veränderliches steht vorn, häufig Veränderliches hinten:

1. System-Prompt (ändert sich praktisch nie),
2. Werkzeug-Definitionen (stabil, solange der Satz konstant bleibt),
3. Server-Notiz bzw. Server-Kontext (groß — der Hauptgewinn; sie ändert sich
   im System-Prompt innerhalb einer Sitzung nicht, Änderungen laufen über den
   Verlauf, siehe Teil 8),
4. Gesprächsverlauf (wächst),
5. neue Nachricht bzw. neues Kommando-Ergebnis.

## Teil 2: Cache-Killer vermeiden

- **Kein Datum, keine Uhrzeit und kein sitzungsspezifisches Banner
  (`uname`) im System-Prompt.** Solche Zustandsangaben stehen als erste,
  nie persistierte Nachricht im Verlauf, nach dem stabilen Präfix.
- Der Werkzeug-Satz bleibt innerhalb einer Sitzung konstant.
- Innerhalb einer Aufrufkette wechselt das Modell nicht (jedes Modell hat
  seinen eigenen Cache). Zweitmeinung, Auto-Titel u. ä. laufen als eigene
  Aufrufe mit eigenem Cache.
- Alles, was sich pro Anfrage ändert und vor dem Verlauf steht, ist ein
  Cache-Killer und gehört nicht ins Präfix.

## Teil 3: Cache-Markierungen

Der Anthropic-Request markiert das Ende des stabilen Präfixes (System-Prompt
und Werkzeuge) mit einem Cache-Breakpoint. Ein leerer System-Text erhält
keine Markierung (der Anbieter lehnt das ab). Kurze Prompts unter der
modellabhängigen Mindestlänge profitieren nicht; sie schaden aber auch
nicht.

## Teil 4: Andere Anbieter

OpenAI cacht automatisch ohne Markierung, und die Reihenfolge nach Teil 1
hilft dort ebenfalls (Präfix-Match). Andere OpenAI-kompatible Anbieter und
lokale Modelle (Ollama) bleiben unberührt und werden nicht gestört.

## Teil 5: Messung

Von jeder abgeschlossenen KI-Anfrage (Haupt-Chat und alle Nebenaufrufe;
Anthropic sowie OpenAI-kompatible Anbieter über Chat Completions und
Responses) steht genau eine Info-Logzeile „AI request token usage“ im Log,
unabhängig davon, ob Nutzungsbeobachter registriert sind. Sie trägt die
endgültigen Zahlen, auch die Ausgabe-Tokens, die bei Anthropic erst am
Antwortende eintreffen: `input_tokens`, `output_tokens`, `cache_read_tokens`,
`cache_write_tokens`, `reasoning_tokens`, `web_search_requests`,
`response_model`, `service_tier`, `provider_reported_cost_usd` sowie
`request_id` und `provider`. Was der Anbieter nicht gesendet hat, fehlt in der
Zeile (kein `0`). Eine Anfrage, die ohne Nutzungsangaben endet (Fehler,
Abbruch, Stream ohne Usage), erzeugt keine Zeile. Die Zeile enthält nur Zahlen
und Kennungen, keinen Prompt-, Antwort-, Kommando- oder Notiztext. So sind die
Cache-Trefferquote und die Kosten einer Sitzung allein aus dem Log ablesbar
und es lässt sich prüfen, ob etwas das Präfix bricht.

## Teil 6: Wechselwirkung mit der Kompaktierung

Die Kompaktierung (Spec 0057) ändert den Gesprächsverlauf und invalidiert
den Cache ab der Änderungsstelle. Weil der Verlauf hinten steht, bleibt das
stabile Präfix gecacht. Wird die Server-Notiz verkürzt gesendet, ändert sich
dagegen ein Präfix-Teil und der Rest ist ein Cache-Miss; das ist ein
bewusst hingenommener Konflikt zwischen Notiz-Kürzung und Caching.

Zum Snapshot der Notizen im System-Prompt siehe Teil 8.

## Teil 7: Gesprächsverlauf cachen (Anthropic)

Im Haupt-Chat markiert der Anthropic-Request zusätzlich den **letzten nicht
leeren Inhaltsblock der letzten Nachricht** als Cache-Breakpoint, sodass
jede Folgerunde den unveränderten Verlauf aus dem Cache liest und nur den
neuen Teil als normale Input-Tokens zählt. Regeln:

- Insgesamt höchstens 4 Breakpoints (System, letztes Werkzeug, Verlauf,
  ggf. ein zweiter Verlaufs-Breakpoint).
- Hat der Verlauf mehr als 20 Inhaltsblöcke, steht ein zweiter Breakpoint 20
  Blöcke vor dem letzten, damit der vorige Cache-Eintrag nach einer Runde
  mit vielen neuen Blöcken innerhalb des Rückwärts-Suchfensters des Anbieters
  bleibt.
- Nie auf einem leeren oder nur aus Leerraum bestehenden Textblock (Spec
  0081); stattdessen der vorherige nicht leere Block, sonst keiner.
- Nebenaufrufe (Zweitmeinung, Titel, Notiz-Vorschlag, Kompaktierung) setzen
  keinen Verlaufs-Breakpoint.
- **Präfix-Stabilität:** Die serialisierten früheren Nachrichten ändern sich
  nicht, wenn neue angehängt werden. Der Inhalt jeder Nachricht ist immer ein
  Block-Array; Redaction, Fencing und Versiegelung liefern für unveränderte
  Einträge bei jedem Senden dasselbe Ergebnis; keine zeit- oder
  zufallsabhängigen Werte im Verlauf. Die Kompaktierung schreibt den Verlauf
  bewusst einmal um (ein Cache-Miss ab der Änderungsstelle).
- Cache-Lebensdauer: Standard (5 Minuten).

Entscheidung und Messung: ADR 0158.

## Teil 8: Notiz-Änderungen während der Sitzung

Eine Notiz kann sich im Chat oft ändern (bestätigte Notiz-Vorschläge der KI,
Bearbeitung in der Oberfläche, Gruppennotiz, Erweiterung). Ändert sich der
System-Text, ist der gesamte gecachte Verlauf dahinter ungültig. Deshalb:

- Der Notiz-Text im System-Prompt bleibt innerhalb einer Sitzung der Stand der
  ersten von der KI beantworteten Anfrage (Snapshot). Bis dahin (eine
  Fehlermeldung oder ein Wiederholungshinweis ist keine Antwort), und ebenso
  nach „Neuer Chat", übernimmt der System-Prompt mit jeder Nachricht die
  aktuellen Notizen ohne Verlaufseintrag; eine vorher geänderte oder entfernte
  Notiz wird danach nur in ihrem aktuellen Stand verwendet, auch Notiz-Einträge,
  die schon im Verlauf stehen, gehen dann ohne Notiz-Text an die KI. Ein
  Neuaufbau, der denselben Text ergibt, zählt nicht als Änderung; unveränderter
  System-Text ist byte-identisch.
- Nach einem bestätigten Notiz-Vorschlag kennt die KI den neuen Text aus dem
  Ergebnis-Eintrag im Verlauf; der System-Prompt wird nicht neu gebaut. Als
  bekannt gilt damit nur die Notiz genau der geänderten Gruppe bzw. des
  Servers, auch wenn mehrere Notiz-Abschnitte gleich heißen.
- Hat sich die wirksame Notiz anders geändert, hängt die App mit der nächsten
  Nachricht des Nutzers (verglichen wird einmal je Nachricht, nicht vor
  automatischen Folgerunden und in einen laufenden Turn eingefügten
  Nachrichten) genau einen Verlaufseintrag mit dem neuen wirksamen Notiz-Text an
  (erst geschwärzt, dann gefenct, Spec 0039; die Notizen im System-Prompt
  werden gefenct, aber nicht geschwärzt); ein Eintrag
  gilt auch für eine entfernte Notiz. Das Flag „nicht vertrauenswürdiger
  Inhalt aufgenommen" wird wie bisher gesetzt.
- Nach der ersten beantworteten Anfrage ändert eine Notiz-Änderung allein den
  System-Text nie. Der System-Prompt übernimmt die Notizen dann nur, wenn der Snapshot ersetzt wird: sobald der
  Auslöser der Kompaktierung (Spec 0057) erreicht ist, die dem Modell bisher
  gemeldeten Notizen (eine noch nicht gemeldete Änderung kommt mit der nächsten
  Nachricht), bei einer neuen oder fortgesetzten Sitzung die aktuellen und bei
  der Anfrage zum Notiz-Vorschlag beim Schließen eines Tabs die gespeicherten.
  Dafür ist kein
  Verlaufseintrag nötig. Das Wiederverbinden einer getrennten Sitzung an Ort
  und Stelle behält Verlauf und Kontext und damit auch den Snapshot; geänderte
  Notizen kommen wie sonst mit der nächsten Nachricht als Verlaufseintrag.
- Ein Eintrag mit Notiz-Text (Notiz-Änderung oder Ergebnis eines bestätigten
  Vorschlags) darf eine neuere Notiz im System-Prompt nicht überstimmen. Beim
  Fortsetzen eines gespeicherten Chats ersetzt die App deshalb in jeder Anfrage
  an die KI den Text der gespeicherten Einträge durch einen Hinweis ohne
  Notiz-Text; der angezeigte Verlauf und der gespeicherte Chat bleiben
  unverändert. Dasselbe gilt für die
  Anfrage zum Notiz-Vorschlag beim Schließen eines Tabs, die die gespeicherte
  Notiz im System-Prompt zeigt, und für die Eingabe der rollierenden
  Zusammenfassung bei der Kompaktierung. So hat das Modell immer die aktuelle
  Notiz.
- Bei „Neuer Chat" entfallen die Verlaufseinträge mit früheren Änderungen; die
  nächste Nachricht ersetzt den Snapshot durch die aktuellen Notizen.
- Die Ergebnis-Nachricht eines bestätigten Notiz-Vorschlags enthält den neuen
  Text geschwärzt und gefenct. Sie gilt nur für den bestätigten Abschnitt als
  gemeldet; eine unbemerkt geänderte andere Notiz (etwa die Gruppe) wird mit
  der nächsten Nachricht gemeldet. Als gemeldet gilt der Text, den die
  Ergebnis-Nachricht nennt: Wird die Notiz direkt danach erneut geändert oder
  gelöscht, meldet die nächste Nachricht das. Auch eine währenddessen
  laufende Meldung oder „Neuer Chat" lässt das Modell nicht mit einem älteren
  Stand zurück, als sein Verlauf und System-Prompt zeigen.
- Nach der ersten beantworteten Anfrage wird bei einer Anfrage ohne neuen
  Nutzertext („Erneut versuchen" oder die Folgeanfrage für eine eingefügte,
  noch nicht gesendete Nachricht) der Notiz-Eintrag vor den letzten Nutzertext
  eingefügt (nur im Speicher), damit dieser der letzte Eintrag bleibt und eine
  Wiederholung möglich ist. Nachgereihte Nachrichten hinter der Wiederholung
  hängen den Eintrag normal an.
- Die Notiz-Kürzung der Kompaktierung (Spec 0057, §4.1) arbeitet auf dem
  Snapshot. Andere Anbieter bekommen denselben eingefrorenen System-Text.

Entscheidungen zu Teil 8: ADR 0185.

## Sicherheitszusagen

- Fencing und Redaction bleiben unverändert; nur Reihenfolge und Struktur
  des Requests ändern sich, nicht was redigiert oder gefenced wird. Der
  Notiz-Fence (Spec 0039) bleibt.
- Das Cache-Logging enthält nur Token-Zahlen, kein Secret.
- Kompaktierung und Drosselung (Spec 0057/0061) bleiben funktionsfähig.

## Akzeptanzfälle

- Stabiles Präfix steht vorn, Volatiles hinten.
- Kein Datum und kein Banner im System-Prompt.
- Die Cache-Markierung ist gesetzt, die Nutzungsangaben werden geloggt.
- Andere Anbieter funktionieren unverändert.
- Der Haupt-Chat-Request trägt einen Breakpoint auf dem letzten nicht leeren
  Block des Verlaufs; nie mehr als 4, nie auf einem leeren Block.
- Das Anhängen von Nachrichten verändert die früheren Nachrichten nicht.
- Fencing und Redaction sind unverändert.
- Nach einem bestätigten Notiz-Vorschlag ist der System-Text der nächsten
  Anfrage byte-identisch zur vorigen; der Verlauf ist der alte plus die
  angehängten Einträge.
- Eine außerhalb des Chats geänderte Notiz führt zu genau einem
  geschwärzten, gefencten Verlaufseintrag; zwei Nachrichten ohne
  Notiz-Änderung senden identischen System-Text.
- Eine vor der ersten beantworteten Anfrage einer Sitzung oder eines neuen
  Chats geänderte oder entfernte Notiz erscheint in keiner folgenden Anfrage mit
  ihrem alten Text, auch nicht nach einer fehlgeschlagenen Anfrage.
- Nach der Kompaktierung enthält der System-Prompt die dem Modell gemeldeten
  Notizen, bei einer neuen oder fortgesetzten Sitzung die aktuellen.
- Nach dem Fortsetzen eines Chats enthält kein Verlaufseintrag in einer
  Anfrage an die KI einen früheren Notiz-Text, auch nicht nach einer
  wiederholten Anfrage; der angezeigte Verlauf bleibt.
