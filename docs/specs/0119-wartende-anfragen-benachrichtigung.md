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
- Je wartender Anfrage eine Benachrichtigung mit dem Titel „Smart SSH“. Sie nennt nur Art der Anfrage, Servernamen und bei MCP den Client-Namen, nie Befehl, Pfad, Dateiinhalt, Notiz-, Frage- oder Abfragetext. Namen sind auf 64 Zeichen gekürzt; es bleiben nur Buchstaben und Ziffern jeder Schrift, das normale Leerzeichen (mehrere hintereinander werden zu einem) und wenige ASCII-Zeichen (`-_.:@#+,/`) – alles andere (Steuer-, Format-, Bidi- und unsichtbare Zeichen, andere Leerzeichen, Anführungszeichen, Klammern, kombinierende Zeichen) entfällt (der Client-Name ist Eingabe von außen). Ähnlich aussehende Buchstaben können durchkommen; deshalb steht der MCP-Client-Name immer ganz am Ende des Textes (z. B. „… – über MCP-Client: <Name>“), ohne schließendes Zeichen und ohne Text der App dahinter, sodass er weder Text der App fortsetzen noch abschließen kann. Ein Name kann trotzdem wie ein kurzer Satz für sich lesen (Punkt, Komma und Doppelpunkt bleiben erhalten); das ist ein hingenommenes Restrisiko, denn eine Benachrichtigung kann nie etwas bestätigen – die Anfrage wartet weiter in der App. Der Text steht in der Sprache der App-Oberfläche (alle ihre Sprachen); ist eine Sprache unbekannt, wird Englisch verwendet. Auf Linux werden Markup-Zeichen im Text maskiert, damit ein Name nichts formatieren kann.
- Zusätzlich fordert die App Aufmerksamkeit an (Dock-Symbol springt, Taskleisten-Schaltfläche blinkt oder Dringlichkeits-Hinweis des Fensters). Das endet, sobald das Fenster in den Vordergrund kommt oder keine Anfrage mehr wartet.
- Auf Linux, macOS und Windows verschwindet die Benachrichtigung einer Anfrage, sobald diese vorbei ist (bestätigt, abgelehnt, abgelaufen, Tab geschlossen), und alle Benachrichtigungen verschwinden, sobald das Hauptfenster in den Vordergrund kommt. Auf Linux wird sie beim Benachrichtigungsdienst geschlossen, auf Windows aus dem Info-Center und auf macOS aus dem Benachrichtigungscenter entfernt. Die Aufmerksamkeitsanforderung endet wie oben beschrieben.
- Auf macOS zeigt die App die Benachrichtigung über das Benachrichtigungscenter des Systems und fragt die Berechtigung dafür beim ersten Mal, wenn eine Anfrage im Hintergrund wartet. Wird sie verweigert, bleibt die Benachrichtigung aus, die App schreibt das einmal ohne Inhalt ins Log, die Aufmerksamkeitsanforderung (Dock-Symbol) und der Ablauf der Anfrage bleiben unverändert. Lässt sich eine Benachrichtigung auf macOS nicht zeigen, bleibt sie aus und die App schreibt eine Logzeile ohne Inhalt. Im Vordergrund zeigt das System keine Benachrichtigung der App.
- Ist auf Linux kein Benachrichtigungsdienst erreichbar oder hat die App unter Windows oder macOS keine eigene Kennung (Entwicklungsbuild ohne App-Paket) oder lässt sich die Benachrichtigung auf Linux oder Windows nicht zeigen, zeigt die App die Benachrichtigung über die allgemeine Benachrichtigungskomponente (ohne Entfernen und ohne Klick, siehe Abschnitt 3) und schreibt das einmal ohne Inhalt ins Log.
- Kann eine Benachrichtigung nicht gezeigt werden (z. B. keine Berechtigung), läuft alles unverändert weiter; es entsteht kein Fehler für den Nutzer oder einen MCP-Client.
- Auf Android gibt es nur die Benachrichtigung, keine Aufmerksamkeitsanforderung. „Im Hintergrund“ heißt dort: die Haupt-Aktivität ist nicht im Vordergrund (nicht „resumed“). Die Benachrichtigung hat einen eigenen Kanal mit hoher Wichtigkeit (sie erscheint als Hinweis oben auf dem Bildschirm), getrennt vom Kanal der laufenden Sitzungen; dessen Benachrichtigung bleibt unverändert. Der Kanalname steht in der Sprache der App-Oberfläche. Auf dem Sperrbildschirm gilt die Systemeinstellung des Nutzers: Mit der Standardeinstellung zeigt Android Art der Anfrage, Servernamen und Quelle; hat der Nutzer „vertrauliche Inhalte ausblenden“ gewählt, steht dort nur der Kanalname. Die Benachrichtigung hat keine Aktionen (kein Freigeben/Ablehnen).
- Auf Android verschwindet die Benachrichtigung einer Anfrage, sobald die Anfrage vorbei ist (bestätigt, abgelehnt, abgelaufen, Tab geschlossen), und alle Benachrichtigungen wartender Anfragen verschwinden, sobald die App in den Vordergrund kommt.
- Auf Android fragt die App beim ersten wartenden Anfragehinweis im Hintergrund einmal nach der Berechtigung für Benachrichtigungen, falls sie fehlt. Wird sie verweigert, wird das einmal protokolliert (ohne Inhalt); sonst ändert sich nichts, und die Anfrage läuft unverändert weiter.

## 3. Klick auf die Benachrichtigung

Die App kann das Fenster in den Vordergrund holen und den Tab zeigen, zu dem die Anfrage gehört (Host-Key und Anmeldeabfrage gehören zum Tab des Verbindungsaufbaus; ein Notiz-Vorschlag nach dem Trennen gehört zu keinem Tab, dann wird nur das Fenster gezeigt, ebenso wenn die Anfrage schon vorbei ist). Auf Linux, macOS und Windows löst ein Klick auf die Benachrichtigung diesen Weg aus; auf Android ein Tipp darauf (die App öffnet sich und zeigt den Tab der Anfrage; gehört die Anfrage zu keinem Tab oder ist sie schon vorbei, öffnet sich nur die App). Wo die allgemeine Benachrichtigungskomponente die Benachrichtigung zeigt (Rückfall nach Abschnitt 2), meldet sie Klicks nicht an die App; was ein Klick bewirkt, bestimmt dort das Betriebssystem. Eine Benachrichtigung bietet keine Aktionen an, sie bestätigt oder lehnt nie etwas ab.

## 4. Einstellungen

In den Einstellungen unter „Sitzungen & Daten“ gibt es zwei Schalter, beide standardmäßig an: „Bei wartenden Anfragen benachrichtigen“ und „App-Symbol bei wartenden Anfragen springen/blinken lassen“ (auf Android ohne den zweiten, der dort nicht angezeigt wird). Eine Änderung gilt für die nächste wartende Anfrage; bei Fehler beim Speichern springt der Schalter zurück und die Meldung steht daneben.
