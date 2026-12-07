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
Passwort **einmalig und flüchtig** an die klassische Passwortabfrage von
`sudo` selbst übergeben (`sudo -S`), nie an das Programm, das `sudo`
startet — nie als Umgebungsvariable, nie in einer Datei, nie auf dem
Zielserver abgelegt.

## 3. Abgrenzung

- Das Passwort gilt nur für ein Kommando, das **genau ein einfacher
  `sudo`-Aufruf** ist (führender Leerraum ist erlaubt), beurteilt mit dem
  Parser der Filter-Engine: keine Verkettung, keine Pipe, kein
  Hintergrund-`&`, kein Zeilenumbruch, keine Kommando-Substitution, keine
  Umleitung, keine Subshell oder Gruppe, kein Kommentar. Der Parser liest
  das Kommando nach POSIX-Regeln (Abschnitt 9). Jedes andere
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

1. Ist es genau ein einfacher `sudo`-Aufruf (Abschnitt 3), ist für die
   Sitzung ein Sudo-Passwort hinterlegt **und** ist der Login-Benutzer nicht
   `root` (Prüfung `id -u` beim Verbinden), wird es umgeschrieben zu

   ```sh
   sudo -S -p '<Prompt-Marker>' -v && printf '%s\n' '<Fertig-Marker>' >&2 && sudo -n <Optionen und Kommando>; exit $?
   ```

   Beide Marker sind zufällig und für jede Ausführung neu. Der erste Schritt
   prüft nur die Anmeldedaten (`sudo -v`) und startet nichts; erst danach
   erscheint der Fertig-Marker, und erst danach läuft das eigentliche
   Kommando mit `sudo -n`, also mit den eben von `sudo -v` gespeicherten
   Anmeldedaten und ohne eigene Passwortabfrage. `-v` steht bewusst ohne
   `-k`, sonst speichert es die Anmeldedaten nicht. Das abschließende
   `exit $?` verhindert, dass die Shell sich durch das letzte `sudo`
   ersetzt: Ohne Terminal bindet `sudo` die gespeicherten Anmeldedaten an
   den Elternprozess, und beide `sudo`-Aufrufe brauchen denselben.
2. Das Passwort wird mit abschließendem Zeilenumbruch genau einmal über die
   Standardeingabe gesendet, und nur, wenn der Prompt-Marker auf der
   Fehlerausgabe erscheint, solange weder der Fertig-Marker noch etwas auf
   der Standardausgabe kam. Direkt danach wird die Standardeingabe
   geschlossen. Kommt zuerst der Fertig-Marker oder Standardausgabe (z. B.
   gültige gespeicherte Anmeldedaten oder `NOPASSWD`), endet das Kommando,
   oder erscheint der Prompt-Marker nicht innerhalb weniger Sekunden, wird
   die Standardeingabe ohne ein einziges Passwort-Byte geschlossen. Ein
   Prompt-Marker nach dem Fertig-Marker kann nicht von `sudo` stammen und
   wird nie beantwortet.
3. Setzt der `sudo`-Aufruf selbst schon `-S`, `-A`, `-p` oder `-n` (auch als
   Langform oder in einer Optionsgruppe wie `-kS`), bleibt das Kommando
   unverändert und ohne Passwortübergabe. Es zählen nur die Optionen von
   `sudo` selbst, nicht die des Kommandos, das `sudo` startet (`sudo sort -S
   1M` erhält das Passwort). Optionen wie `-u`, `-g` oder `-U` sind erlaubt:
   Sie gehen nur an das zweite `sudo -n`; die Passwortabfrage stellt immer
   `sudo -v` für den Login-Benutzer selbst.
4. Sonst läuft das Kommando unverändert wie ohne Sudo-Passwort.
5. Kann der Transport die Abfrage nicht abwarten, wird das Passwort nicht
   übergeben; die Standardeingabe wird sofort geschlossen.
6. Scheitert ein mit `sudo` beginnendes Kommando, während ein Sudo-Passwort
   hinterlegt ist, hängt die App an die Fehlerausgabe einen Hinweis an, warum
   das Passwort nicht half: Das Kommando war kein einzelner einfacher
   `sudo`-Aufruf, oder `sudo` hat nicht mit seiner üblichen Passwortabfrage
   gefragt. Der System-Prompt nennt der KI dieselbe Regel (nur ein einzelner
   einfacher `sudo`-Aufruf erhält das Passwort).

- Das Passwort wird beim Verbinden einmal gelesen. Fehlt es, ist das der
  Normalfall und kein Verbindungsfehler. Schlägt das Lesen aus einem anderen
  Grund fehl (z. B. verweigert der Schlüsselbund den Zugriff), läuft die
  Sitzung ohne Sudo-Passwort weiter und der Vorfall wird ohne Fehlertext
  protokolliert.
- Das angezeigte und protokollierte Kommando ist das tatsächlich ausgeführte
  (in der Form aus Punkt 1, mit beiden Markern), nie das Passwort, weil
  dieses nie Teil des Kommandotexts ist.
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

- Das Passwort verlässt den Rechner nur über die Standardeingabe eines
  Kommandos in der Form aus Abschnitt 5, Punkt 1, auf dem bereits
  authentifizierten Kanal, und nur solange allein `sudo -v` läuft: Vor dem
  Fertig-Marker startet die App nichts außer `sudo -v`, danach wird nichts
  mehr gesendet. Ein Prompt-Marker, den das gestartete Programm selbst
  ausgibt, kommt deshalb immer zu spät. Direkt nach dem Senden wird die
  Standardeingabe geschlossen; erscheint der Prompt-Marker nicht, wird
  nichts gesendet. Andere Teile einer Kommandozeile und das Programm, das
  `sudo` startet, erhalten es nie.
- Als `root` angemeldet wird das Passwort nie übergeben.
- Vertraut wird dem Konto auf dem Zielserver selbst: Was dort vor dem
  Kommando läuft (z. B. Startdateien der Login-Shell), gehört zum Konto und
  wird nicht gesondert geschützt.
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
- Das hinterlegte Passwort geht nur an die klassische Passwortabfrage von
  `sudo` (der Marker über `-p`). Hosts, deren PAM-Modul mit einer eigenen
  Abfrage fragt (z. B. ein Einmalcode), erhalten das hinterlegte Passwort
  nicht; das Kommando scheitert dann, und die App ergänzt den Hinweis aus
  Abschnitt 5, Punkt 6.
- Das zweite `sudo -n` braucht die von `sudo -v` gespeicherten
  Anmeldedaten. Ist das Speichern abgeschaltet (`timestamp_timeout=0`) oder
  an etwas gebunden, das beide Aufrufe nicht teilen (ungewöhnliche
  `timestamp_type`-Einstellungen), scheitert das Kommando mit „a password is
  required“; das Passwort geht dabei trotzdem nur an `sudo -v`.
- Ob ein Kommando ein einzelner einfacher `sudo`-Aufruf ist, liest die App
  nach POSIX-Regeln. Die umgeschriebene Form setzt eine POSIX-artige
  Login-Shell voraus (sh, bash, dash, ksh, zsh). Liest eine andere Shell
  (fish, csh, cmd) das Kommando anders, kann es scheitern; das Passwort
  erreicht trotzdem nur `sudo -v`, weil der Teil des Nutzers erst nach dem
  Fertig-Marker läuft.
- Das Sudo-Passwort hat kein Ablaufdatum und keine erneute Abfrage; es folgt
  damit dem Modell des Login-Passworts.
