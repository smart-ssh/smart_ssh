# Spec 0119 — Benachrichtigung bei wartenden Anfragen

Status: umgesetzt
Zweck: Wartet etwas auf den Nutzer, während das App-Fenster nicht im Vordergrund ist, weist die App darauf hin: mit einer System-Benachrichtigung und einer Aufmerksamkeitsanforderung des Betriebssystems. Die Hinweise informieren nur; entscheiden kann der Nutzer ausschließlich in der App.
Bezüge: Spec 0028 (MCP-Aktionen), Spec 0005 (Host-Key), Spec 0094 (keine Inhalte in Logs), Spec 0017 (Tabs).

## 1. Was als „wartend“ gilt

Eine Anfrage wartet, solange der Nutzer sie nicht beantwortet hat und die App ohne ihn nicht weitermachen kann:

- eine Aktion, die bestätigt werden muss (Befehl, Datei lesen/schreiben, Notiz ändern, Dokument), aus dem Chat oder von einem MCP-Client, ebenso eine Bestätigung, die der KI-Anbieter selbst verlangt;
- eine Aktion, die erst eine spätere Prüfung (Zweitmeinung) zur Bestätigung gemacht hat;
- eine Frage der KI;
- ein Vorschlag, die Server-Notiz zu ändern oder zu kürzen;
- ein unbekannter oder geänderter Host-Key;
- eine Passwort- oder Einmalcode-Abfrage beim Anmelden.

Sie endet mit jeder Art von Abschluss (bestätigt, abgelehnt, abgelaufen, abgebrochen, Sitzung beendet).

## 2. Wann die App sich meldet

- Nur wenn das Fenster nicht im Vordergrund ist (nicht fokussiert, nicht sichtbar oder minimiert). Im Vordergrund erscheint nichts zusätzlich.
- Je wartender Anfrage eine Benachrichtigung mit dem Titel „Smart SSH“. Sie nennt nur Art der Anfrage, Servernamen und bei MCP den Client-Namen, nie Befehl, Pfad, Dateiinhalt, Notiz-, Frage- oder Abfragetext. Namen sind auf 64 Zeichen gekürzt, Steuerzeichen entfallen. Der Text ist deutsch oder englisch; jede andere Sprache bekommt Englisch.
- Zusätzlich fordert die App Aufmerksamkeit an (Dock-Symbol springt, Taskleisten-Schaltfläche blinkt oder Dringlichkeits-Hinweis des Fensters). Das endet, sobald das Fenster in den Vordergrund kommt oder keine Anfrage mehr wartet.
- Ist die Anfrage vorbei, wird ihre Benachrichtigung, wo das System es erlaubt, entfernt.
- Kann eine Benachrichtigung nicht gezeigt werden (z. B. keine Berechtigung), läuft alles unverändert weiter; es entsteht kein Fehler für den Nutzer oder einen MCP-Client.
- Auf Android gibt es keine dieser Hinweise.

## 3. Klick auf die Benachrichtigung

Ein Klick holt das Fenster in den Vordergrund und zeigt den Tab, zu dem die Anfrage gehört. Gehört sie zu keinem Tab (z. B. Host-Key beim Verbindungsaufbau) oder ist sie schon vorbei, wird nur das Fenster gezeigt. Eine Benachrichtigung bestätigt oder lehnt nie etwas ab.

## 4. Einstellungen

In den Einstellungen unter „Sitzungen & Daten“ gibt es zwei Schalter, beide standardmäßig an: „Benachrichtigung zeigen“ und „Aufmerksamkeit anfordern“ (auf Android ohne den zweiten). Eine Änderung gilt für die nächste wartende Anfrage; bei Fehler beim Speichern springt der Schalter zurück und die Meldung steht daneben.
