# Spec 0010 — Notiz-Vorschlag beim Beenden einer Sitzung

Status: umgesetzt
Zweck: Beim Trennen einer Sitzung fragt die App die KI einmal, ob etwas aus
der Sitzung in die Server-Notiz gehört, und zeigt einen Vorschlag zur
Bestätigung an.
Bezüge: Spec 0003 (Notizen, Bestätigungspflicht), Spec 0017 (Sitzungs-Tabs), Spec 0039 (Fencing), Spec 0104 (MCP-Sitzungen),
Spec 0019 (Änderungs-Vorschau), Spec 0023 (Ziel-Kennzeichnung), Spec 0034
(Sitzungstitel), Spec 0057 (Kontextaufbau, Kürzungs-Vorschlag), Spec 0096
(Schwärzung von Notiz-Vorschlägen), ADR 0017.

## 1. Überblick

Der Vorschlag ist ein optionales Extra beim Trennen. Er verzögert das
Trennen nicht, erscheint nur bei echtem Inhalt und wird nie ohne
Bestätigung übernommen.

## 2. Ablauf

1. Der Nutzer trennt die Sitzung. Die Verbindung wird **sofort** getrennt;
   die App wartet nicht auf die KI.
2. Danach, im Hintergrund, stellt die App der KI **eine** zusätzliche
   Frage auf Basis des bisherigen Sitzungsverlaufs, sinngemäß: „Gibt es aus
   dieser Sitzung Informationen, die für künftige Sitzungen an diesem
   Server als Notiz festgehalten werden sollten? Nur bei echtem Mehrwert,
   keine Wiederholung bestehender Notizinhalte." Diese Frage erscheint
   nirgends im Chat. Vorher läuft im selben Hintergrundschritt die
   Titelvergabe der Sitzung (Spec 0034); beide Anfragen laufen
   nacheinander, nicht parallel.
3. In dieser Anfrage kann die KI **nur** eine Notiz-Aktualisierung
   vorschlagen, keine Befehle, keine Dateizugriffe, keine Dokumente.
4. Schlägt die KI nichts vor, bricht die Anfrage ab, endet sie mit einem
   Fehler oder wird ihre Antwort abgeschnitten, passiert **nichts**: kein
   Hinweis, keine Fehlermeldung. Das ist der Regelfall, wenn in der Sitzung
   nichts Neues passiert ist. Dasselbe gilt, wenn die Schwärzung (Spec 0096)
   vom Vorschlag nichts übrig lässt.
5. Schlägt die KI eine Notiz-Aktualisierung vor, wird sie genauso
   bestätigt und gespeichert wie ein Vorschlag im laufenden Chat: Vorschau
   der Änderung (Spec 0019), Ziel deutlich benannt (Spec 0023), Übernehmen
   oder Ablehnen. Übernommen wird eine neue Revision mit der KI als
   Bearbeiter. Reagiert der Nutzer nicht innerhalb von drei Tagen, gilt der
   Vorschlag als abgelehnt.
   Ist die Notiz seit der Vorschau geändert worden, wird der Vorschlag
   nicht übernommen; der Nutzer sieht einen app-weiten Hinweis (nicht den
   Chat der geschlossenen Sitzung), die Notiz bleibt unverändert. Verglichen
   wird mit dem Notiztext, den die Karte zeigt. Ist die Notiz beim Übernehmen
   nicht lesbar, gilt das ebenfalls als geändert.
6. Der Vorschlag erscheint als **app-weite, nicht blockierende
   Benachrichtigung**, auch wenn der Nutzer inzwischen einen anderen
   Bildschirm oder Tab geöffnet hat. Sie ist zunächst kompakt (Ziel und
   „Anzeigen"); „Anzeigen" klappt die Vorschau auf.
   Die Benachrichtigung hat im kompakten wie im aufgeklappten Zustand ein
   Schließen-Symbol (Icon). Bei einem offenen Vorschlag zählt es als Ablehnen; bei einem
   abgelaufenen blendet es die Benachrichtigung nur aus.
7. Läuft die Stunde ab (auch bei der Notiz-Kürzung, Spec 0057), zeigt die
   Benachrichtigung „Abgelaufen — nicht angewendet" und nur noch das Schließen-Symbol;
   Übernehmen und Ablehnen entfallen. Dieselbe Anzeige erscheint, wenn eine
   Antwort auf einen Vorschlag ergibt, dass nichts mehr auf sie wartet,
   ohne Fehlermeldung. Die Notiz bleibt unverändert.

## 3. Abgrenzung

- Der Vorschlag betrifft **nur die Notiz des Servers selbst**, nicht die
  Notiz seiner Gruppe. Gruppen-Notizen ändern sich nur von Hand oder über
  einen ausdrücklichen Vorschlag im laufenden Chat.
- Die Anfrage wird nur gestellt, wenn seit dem Start der Sitzung oder seit
  der letzten in dieser Sitzung übernommenen Notiz-Aktualisierung (je
  nachdem, was später war) **mindestens ein Befehl ausgeführt wurde**. Der
  Exit-Code spielt keine Rolle; ein gestarteter und vom Nutzer gestoppter
  Befehl zählt. Abgelehnte, blockierte und nie gestartete Befehle zählen
  nicht. Eine abgelehnte Notiz-Aktualisierung setzt die Bedingung nicht
  zurück. „Neuer Chat" setzt sie gemeinsam mit dem Verlauf zurück.
- Schließt der Nutzer einen MCP-Tab (Spec 0104), wird keine Anfrage
  gestellt und weder dieser Vorschlag noch der Kürzungs-Hinweis (Spec 0057,
  §4.2) gezeigt: Der MCP-Client kann Notiz-Änderungen selbst vorschlagen,
  und sein Verlauf geht nicht an den eingebauten KI-Anbieter.
- Vor der Anfrage wird die gespeicherte Notiz neu geladen, damit die KI den
  aktuellen Text sieht (als nicht vertrauenswürdiger Inhalt gekennzeichnet,
  Spec 0039, genau wie in jedem Chat-Zug). Das gilt auch für den lokalen
  Pseudo-Server (Spec 0032), dessen Notiz aus den App-Einstellungen kommt.
  Lässt sie sich nicht laden, wird keine Anfrage gestellt; das Schließen funktioniert wie sonst.
- Ein Vorschlag, dessen Text der gespeicherten Notiz entspricht, wird nicht
  gezeigt, auch wenn er nur die geschwärzte Fassung der gespeicherten Notiz
  wiedergibt; er zählt wie „kein Vorschlag".
- Müsste die App den Kontext für diese Anfrage so stark kürzen, dass die
  KI die gespeicherte Notiz nur gekürzt sähe, entfällt der Vorschlag: ein
  Vorschlag auf dieser Grundlage könnte Notizinhalt verlieren.
- Der Vorschlagstext wird vor der Anzeige geschwärzt (Spec 0096); angezeigt
  und gespeichert wird dieselbe geschwärzte Fassung.
- Hat dieser Schritt einen Vorschlag angezeigt, erscheint am selben
  Verbindungsende kein Kürzungs-Vorschlag für eine große Notiz (Spec 0057,
  Spec 0079). Es gibt nie zwei konkurrierende Notiz-Dialoge zu einem
  Verbindungsende.

## 4. Grenzen

- Die Einstellung „Notiz-Änderungen vorschlagen, wenn ein Tab geschlossen
  wird" (Einstellungen, „Sitzungen und Daten") schaltet diese Nachfrage
  app-weit ab. Sie ist standardmäßig an; ein fehlender Wert gilt als an. Sie
  wirkt ab dem nächsten Schließen, ohne Neustart. Sie betrifft nur diese
  Anfrage: Vorschläge im laufenden Chat, Notiz-Vorschläge von MCP-Clients
  und der Kürzungs-Hinweis für Nicht-MCP-Sitzungen bleiben unverändert.
- Keine dieser Prüfungen verzögert das Schließen.
