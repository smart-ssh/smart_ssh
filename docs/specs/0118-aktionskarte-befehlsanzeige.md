# Spec 0118 — Befehlsanzeige in der Aktionskarte

Status: umgesetzt
Zweck: Ein Befehl, der mehrere unabhängige Befehle verkettet, ist in der Aktionskarte auf einen Blick prüfbar: ein Befehl pro Zeile, mit Umschalter zurück auf die Originalzeile. Das gilt für Vorschläge der KI im Chat und für Befehle externer MCP-Clients.
Bezüge: Spec 0002 (Zerlegung und Anzeigeaufteilung eines Befehls), Spec 0026 (Risiko-Anzeige), Spec 0027 (Abbrechen), Spec 0028 (MCP-Herkunft), Spec 0029 (Positionierung der Badges).

## 1. Anzeige

- Jede Aktionskarte mit einem Shell-Befehl (ausstehend, automatisch ausgeführt, ausgeführt, abgelehnt, abgelaufen, blockiert; Chat und MCP) zeigt den Befehl in einem Block mit vorangestelltem `$ `.
- Lässt sich der Befehl in mehrere unabhängige Befehle aufteilen (getrennt durch `;`, `&&`, `||`, `&` oder einen Zeilenumbruch auf oberster Ebene), steht jeder Befehl in einer eigenen Zeile, gefolgt von seinem Trenner am Zeilenende. Das `$ ` steht nur vor der ersten Zeile. Lange Zeilen umbrechen weiterhin.
- Eine Pipeline bleibt in einer Zeile; sie wird nie getrennt.
- Durchgestrichen und eingefärbt (abgelehnt, abgelaufen, blockiert) ist jede Zeile.
- Die Anzeige ist rein darstellend: Bestätigt und ausgeführt wird immer der Originalbefehl.

## 2. Original-Ansicht

- Liefert die Aufteilung nichts (z. B. bei einem Here-Doc oder einem einzelnen Befehl) oder schlägt sie fehl, zeigt die Karte die Originalzeile ohne Umschalter.
- Ergibt die Aufteilung mehr als eine Zeile, steht neben dem Befehl eine Symbol-Schaltfläche mit dem zugänglichen Namen „Show original“ bzw. „Show formatted“ und `aria-pressed`. Standard ist die formatierte Ansicht.
- Die Wahl gilt für alle Karten gemeinsam und bleibt über Neustarts der App erhalten (gespeichert wie die anderen Oberflächen-Einstellungen).
- Der Editor für „Bearbeiten und bestätigen“ enthält immer den Originaltext.

## 3. Kopieren

- Kopiert der Nutzer eine Markierung, die einen formatierten Befehlsblock berührt, enthält die Zwischenablage von jedem berührten Block genau den markierten Teil, ausgeschnitten aus dem Originalbefehl (mit den ursprünglichen Trennern und Leerzeichen), nie den umgebrochenen Text. Markiert er nur `ls` aus `ls x; rm -rf x`, wird nur `ls` kopiert.
- Beginnt die Markierung vor dem Block, umfasst sie ab der ersten Zeile des Blocks; das `$ ` ist nie Teil des Kopierten.
- Das gilt auch für eine Markierung über mehrere Befehlsblöcke (z. B. über zwei Karten): Die Zwischenablage enthält alles in Dokumentreihenfolge, jeder Befehlsblock als Originalausschnitt.
- Text außerhalb der Befehlsblöcke (Kopfzeile der Karte, Text zwischen den Karten) wird so kopiert, wie er dargestellt ist: mit Zeilenumbrüchen zwischen Blöcken, ohne ausgeblendeten Text (z. B. Erklärungen, die nur in einem Tooltip stehen).
