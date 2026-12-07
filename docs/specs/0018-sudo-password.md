# Spec 0018 — Sudo-Passwort für privilegierte Kommandos

Status: umgesetzt
Zweck: Ein optionales, pro Server hinterlegtes Sudo-Passwort ermöglicht es, dass ein von der KI vorgeschlagenes und freigegebenes `sudo`-/`doas`-Kommando ohne Terminal ausgeführt wird — flüchtig, sichtbar und ohne Secret im Kommandotext.
Bezüge: Spec 0003 (Credentials), Spec 0005 (SSH), Spec 0016 (Redaction/Log), Spec 0020 (Datei schreiben mit Sudo-Fallback), Spec 0068 Teil 3 (Ankündigung des Fallbacks), Spec 0096 und 0101 (Ablage der Secrets).

## 1. Problem

KI-Kommandos laufen über einen nicht-interaktiven Kanal ohne Terminal. Ein
`sudo`, das ein Passwort abfragt, scheitert dort. Das interaktive Terminal hat
dagegen ein echtes Terminal, teilt aber weder Kanal noch Sudo-Zeitstempel mit
den KI-Kommandos.

## 2. Ziel

Ein optionales Sudo-Passwort pro Server, getrennt vom Login-Passwort abgelegt.
Ist ein freigegebenes Kommando genau ein einfacher `sudo`-Aufruf, wird das
Passwort **einmalig und flüchtig** an die Passwortabfrage dieses einen
Aufrufs übergeben (`sudo -S`) — nie als Umgebungsvariable, nie in einer Datei,
nie auf dem Zielserver abgelegt.

## 3. Abgrenzung

- Das Passwort gilt nur für ein Kommando, das **genau ein einfacher
  `sudo`-Aufruf** ist (führender Leerraum ist erlaubt), beurteilt mit dem
  Parser der Filter-Engine: keine Verkettung, keine Pipe, kein
  Hintergrund-`&`, kein Zeilenumbruch, keine Kommando-Substitution, keine
  Umleitung, keine Subshell oder Gruppe, kein Kommentar. Jedes andere
  Kommando — auch eines, das mit `sudo` beginnt und dann weitergeht
  (`sudo foo; bar`), oder ein `sudo` mitten in einer Kette (`foo && sudo
  bar`) — läuft wie ohne Passwort, scheitert also, wenn `sudo` ein Passwort
  verlangt.
- `doas` kennt keine Passwortübergabe über die Standardeingabe; ein
  `doas`-Kommando läuft immer ohne das hinterlegte Passwort.
- KI-Kanal und interaktives Terminal werden nicht zusammengelegt. Im Terminal
  gibt der Nutzer das Passwort weiterhin selbst ein; es wird dort nie
  automatisch eingespeist.
- Das gespeicherte Sudo-Passwort dient zusätzlich dem Dateibrowser mit
  erhöhten Rechten (Spec 0067, A1): nur wenn sudo für `sftp-server` ein
  Passwort verlangt, nur nach einem Prompt-Marker und ohne Passwort-Dialog.
- Der lokale Pseudo-Server unterstützt die Übergabe über die Standardeingabe nicht.

## 4. Speicherung

- Das Sudo-Passwort hat einen eigenen Platz je Server, getrennt vom
  Login-Passwort und von Passphrasen.
- Server-Formular: Ein neu eingegebener Wert wird gesetzt oder überschreibt den
  alten; ein **leeres** Feld lässt einen vorhandenen Wert **unverändert**.
- Zum Entfernen gibt es eine eigene Aktion; „leer lassen" kann das nicht, weil
  es „unverändert" bedeutet.
- Beim Löschen des Servers wird das Sudo-Passwort mitgelöscht.
- Ob ein Sudo-Passwort hinterlegt ist, kann die Oberfläche erfahren; der Wert
  selbst wird nie an die Oberfläche geliefert.

## 5. Ausführung

Nach Filter-Engine und Bestätigung gilt für das freigegebene Kommando:

1. Ist es genau ein einfacher `sudo`-Aufruf (Abschnitt 3) **und** ist für die
   Sitzung ein Sudo-Passwort hinterlegt, werden direkt hinter `sudo` die
   Optionen `-S -k -p '<Marker>'` eingefügt; der Marker ist zufällig und für
   jede Ausführung neu. `-k` lässt `sudo` auch bei gültigem Zeitstempel nach
   dem Passwort fragen.
2. Das Passwort wird mit abschließendem Zeilenumbruch genau einmal über die
   Standardeingabe gesendet, und nur, wenn der Marker auf der
   Fehlerausgabe erscheint, bevor das Kommando etwas auf die Standardausgabe
   schreibt. Direkt danach wird die Standardeingabe geschlossen. Fragt
   `sudo` nicht (z. B. `NOPASSWD`), endet das Kommando oder erscheint der
   Marker nicht innerhalb weniger Sekunden, wird die Standardeingabe ohne
   ein einziges Passwort-Byte geschlossen.
3. Setzt der `sudo`-Aufruf selbst schon `-S`, `-A`, `-p` oder `-n` (auch als
   Langform oder in einer Optionsgruppe wie `-kS`), bleibt das Kommando
   unverändert und ohne Passwortübergabe. Es zählen nur die Optionen von
   `sudo` selbst, nicht die des Kommandos, das `sudo` startet (`sudo sort -S
   1M` erhält das Passwort).
4. Sonst läuft das Kommando unverändert wie ohne Sudo-Passwort.
5. Kann der Transport die Abfrage nicht abwarten, wird das Passwort nicht
   übergeben; die Standardeingabe wird sofort geschlossen.

- Das Passwort wird beim Verbinden einmal gelesen. Fehlt es, ist das der
  Normalfall und kein Verbindungsfehler. Schlägt das Lesen aus einem anderen
  Grund fehl (z. B. verweigert der Schlüsselbund den Zugriff), läuft die
  Sitzung ohne Sudo-Passwort weiter und der Vorfall wird ohne Fehlertext
  protokolliert.
- Das angezeigte und protokollierte Kommando ist das tatsächlich ausgeführte
  (mit `-S -k -p '<Marker>'`), nie das Passwort, weil dieses nie Teil des
  Kommandotexts ist.
- Für das Schreiben von Dateien mit Sudo-Fallback (Spec 0020) gilt dasselbe
  Passwort und dieselbe Ankündigung (Abschnitt 7, Spec 0068 Teil 3).

## 6. Sitzungszustand

- Das Passwort gehört zur Sitzung und wird in ihr nur als geschützter Wert
  gehalten, der nicht in Logs oder Debug-Ausgaben erscheint.
- Es wird nicht mit anderen Sitzungen geteilt.

## 7. Transparenz im Bestätigungsdialog

- Der Bestätigungsdialog zeigt weiterhin genau das vorgeschlagene Kommando
  (ohne `-S`) und ergänzt einen deutlichen Hinweis, wenn Abschnitt 5, Punkt 1
  zutrifft („wird mit hinterlegtem Sudo-Passwort ausgeführt"); bei einem
  anderen Kommando fehlt der Hinweis.
- Ob das hinterlegte Passwort verwendet wird, entscheidet das Backend und teilt
  es der Oberfläche mit; die Oberfläche rät nicht.
- Ein Kommando, das das hinterlegte Passwort verwendet, wird **nie automatisch**
  ausgeführt: Eine automatische Ausführung (`AutoExec`) wird auf Bestätigung
  eskaliert, auch wenn eine Erlauben-Regel greift. Diese Eskalation gilt
  weiterhin für jedes Kommando, das mit `sudo` oder `doas` beginnt, solange
  ein Sudo-Passwort hinterlegt ist, auch wenn es das Passwort nach Abschnitt 5
  nicht erhält.

## 8. Sicherheitszusagen

- Das Passwort verlässt den Rechner nur über die Standardeingabe genau eines
  einfachen `sudo -S`-Aufrufs auf dem bereits authentifizierten Kanal, und nur
  nachdem der Prompt-Marker erschienen ist (Abschnitt 5). Direkt danach wird
  die Standardeingabe geschlossen; erscheint der Marker nicht, wird nichts
  gesendet. Andere Teile einer Kommandozeile erhalten es nie, weil nur ein
  einzelner `sudo`-Aufruf es bekommt.
- **Redaction:** Das hinterlegte Sudo-Passwort ist zusätzlich als Muster
  Teil der Ausgabe-Redaction der Sitzung: Taucht es dennoch wörtlich in einer
  Ausgabe auf, erreicht es weder KI-Kontext noch Log im Klartext.
  Eine Edition kann über die Sitzungs-Erweiterung (Spec 0038) weitere
  serverbezogene Secret-Werte beisteuern; sie werden zusätzlich zum
  Sudo-Passwort, wörtlich und nur für diesen Server, maskiert.
- Das Passwort liegt wie alle Secrets nur in der verschlüsselten Datenbank
  (Spec 0096, Spec 0101).
- Das Passwort ist kein Teil von Kommandotext, Chatverlauf oder
  Log-Eintrag.

## 9. Grenzen

- Ein `sudo` in einer Kommandokette, Pipe oder Substitution und `doas`
  werden nicht unterstützt (Abschnitt 3).
- Ein Sudo-Passwort ist nur für Konten gedacht, bei denen `sudo` nach dem
  Passwort fragt. Fragt `sudo` mit einer eigenen Abfrage (z. B. ein
  PAM-Modul mit anderem Prompt), erscheint der Marker nicht; das Kommando
  läuft dann ohne Passwort und scheitert.
- Das Sudo-Passwort hat kein Ablaufdatum und keine erneute Abfrage; es folgt
  damit dem Modell des Login-Passworts.
