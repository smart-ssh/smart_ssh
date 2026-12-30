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
  Passwort verlangt, nur wenn der Prompt-Marker die ganze letzte Zeile von
  stderr ist, und ohne Passwort-Dialog.
  Ebenso dient es dem rekursiven Löschen, chmod und chown dieses Browsers,
  die als ein sudo-Befehl auf dem Server laufen (Spec 0054, Teil 3): in der
  Form aus Abschnitt 5 (`sudo -v` mit Prompt-Marker, dann der Befehl mit
  `sudo -n`), das Passwort geht nie an das Werkzeug.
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
   set +eu; sudo -S -p '<Prompt-Marker>' -v && printf '%s\n' '<Fertig-Marker>' && sudo -n <Optionen und Kommando>; s=$?; sudo -k; exit "$s"
   ```

   Auf einer POSIX-Login-Shell läuft diese ganze Form unter `/bin/sh -c '…'`
   (einfach gequotet), sodass der Zustand der Login-Shell aus ihren
   Startdateien (z. B. eine schreibgeschützte Variable `s`, `set -e` oder ein
   vererbtes `errexit`/`IFS`) weder `sudo -k` überspringen noch den Exit-Status verändern kann. Fehlt
   `/bin/sh`, scheitert der Aufruf, bevor `sudo` startet, und das Passwort
   wird nicht gesendet. Enthält das Kommando `$'…'` oder `$"…"` (Quoting, das
   bash und dash verschieden lesen) oder eine Parameter-Expansion über ein
   einfaches `$name` bzw. einen Spezialparameter hinaus (`${a:-b}`, `${a[1]}`,
   `${!a}`, `${a@P}`, `$[…]`, die bash anders liest oder auswertet), wird das
   Passwort nicht gesendet (auf jeder Shell). Bei `$'…'`/`$"…"` auf einer
   POSIX-Shell nennt der Hinweis genau diesen Grund, nicht „keine POSIX-Shell“.

   Beide Marker sind zufällig und für jede Ausführung neu. Der erste Schritt
   prüft nur die Anmeldedaten (`sudo -v`) und startet nichts; erst danach
   erscheint der Fertig-Marker auf der Standardausgabe, ohne jede Umleitung
   (eine Umleitung wie `>&2` liest nicht jede Shell gleich), und erst
   danach läuft das eigentliche
   Kommando mit `sudo -n`, also mit den eben von `sudo -v` gespeicherten
   Anmeldedaten und ohne eigene Passwortabfrage. `-v` steht bewusst ohne
   `-k`, sonst speichert es die Anmeldedaten nicht. Danach verwirft
   `sudo -k` die gespeicherten Anmeldedaten, damit sie die Ausführung nicht
   überdauern; `exit "$s"` gibt den Exit-Status des Kommandos zurück. Weil
   nach dem zweiten `sudo` noch Befehle folgen, ersetzt die Shell sich
   nicht durch dieses: Ohne Terminal bindet `sudo` die gespeicherten
   Anmeldedaten an den Elternprozess, und alle `sudo`-Aufrufe brauchen
   denselben. Auf einer Login-Shell, die die Sitzung nicht als POSIX-Shell
   liest, aber als fish, csh, tcsh oder zsh erkennt (Abschnitt 9), endet die
   Form stattdessen auf `; exit $status`, denn `s=$?` ist in csh keine
   Zuweisung und `$?` in fish ein Syntaxfehler; `$status` ist in diesen
   Shells eingebaut. Auf jeder anderen Shell, auch einer unbekannten, die in
   Wahrheit POSIX sein kann (dort liest `set -u` ein ungesetztes `$status` als
   Fehler, und eine geerbte Variable `status` ergäbe einen falschen
   Exit-Code), wird das Passwort nicht gesendet (Abschnitt 9). Auf den
   erkannten Shells bleiben die Anmeldedaten bis zum
   Ablauf der `sudo`-eigenen Frist gespeichert.
2. Das Passwort wird mit abschließendem Zeilenumbruch genau einmal über die
   Standardeingabe gesendet, und nur, wenn der Prompt-Marker als
   ganze letzte Zeile der Fehlerausgabe ansteht, bevor irgendetwas auf der Standardausgabe kam.
   Direkt danach wird die Standardeingabe geschlossen. Kommt zuerst
   Standardausgabe (der Fertig-Marker, z. B. bei gültigen gespeicherten
   Anmeldedaten oder `NOPASSWD`), endet das Kommando, oder erscheint der
   Prompt-Marker nicht innerhalb weniger Sekunden, wird die Standardeingabe
   ohne ein einziges Passwort-Byte geschlossen; danach wird für diese
   Ausführung nie mehr gesendet, was auch immer noch kommt. Ein
   Prompt-Marker nach dem Fertig-Marker kann nicht von `sudo` stammen und
   wird nie beantwortet.
   Die App nimmt die Zeile mit dem Fertig-Marker aus der Standardausgabe,
   bevor das Ergebnis protokolliert, gespeichert oder an die KI gegeben
   wird; nur die Live-Anzeige während der Ausführung kann sie kurz zeigen.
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
   gefragt (nicht rechtzeitig mit ihrer üblichen Passwortabfrage). Ob die
   Abfrage angenommen und das Passwort gesendet wurde, meldet der Transport
   selbst; wurde es nicht gesendet, erscheint der Hinweis auch dann, wenn der
   Prompt-Marker irgendwo in der Ausgabe steht (etwa nach Text ohne
   Zeilenumbruch unmittelbar vor der Abfrage, dann ist er nicht die ganze
   letzte Zeile). Hat `sudo` seine Prüfung ohne Passwort bestanden
   (zwischengespeicherte Anmeldedaten, NOPASSWD), bleibt der Hinweis aus.
   Meldet ein Transport nichts, entscheidet wie bisher die Ausgabe. Der
   Hinweis nennt für Umleitungen oder mehrere Schritte als root einen
   einzelnen Aufruf wie `sudo sh -c '…'` oder das Werkzeug zum Schreiben
   von Dateien. Der System-Prompt nennt der KI dieselbe Regel (nur ein
   einzelner einfacher `sudo`-Aufruf erhält das Passwort).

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
- Das hinterlegte Passwort wird nur verwendet, wenn es bereits hinterlegt war,
  als über das Kommando entschieden wurde (Hinweis im Bestätigungsdialog und
  automatische Ausführung). Wird es erst danach hinterlegt (etwa weil eine
  neue Verbindung es neu lädt), läuft das Kommando ohne Passwort, auch nach
  der Bestätigung durch den Nutzer; das Ergebnis nennt den Grund. Wurde es
  seither entfernt, läuft das Kommando ebenfalls ohne. Ein vom Nutzer
  bearbeitetes Kommando erhält das Passwort nur, wenn schon der Dialog es
  angekündigt hat und es noch hinterlegt ist. Hinweis und tatsächliche
  Verwendung stimmen so immer überein; die Bindung kann das Passwort nur
  zurückhalten, nie hinzufügen. Nur das Vorhandensein zählt, nicht
  der Wert: Ein geändertes Passwort ändert daran nichts. Der Nutzer fordert das Kommando danach neu
  an.

## 8. Sicherheitszusagen

- Das Passwort verlässt den Rechner nur über die Standardeingabe eines
  Kommandos auf dem bereits authentifizierten Kanal, in genau einer von drei
  Formen:
  - **Einzel-Prompt-Form** (Abschnitt 5, Punkt 1; KI-Kommandos und
    rekursiver Befehl des Dateibrowsers): Das Passwort wird nur
    gesendet, solange allein `sudo -v` läuft, und erst, wenn der Prompt-Marker
    die ganze letzte Zeile der Fehlerausgabe ist. Vor dem Fertig-Marker startet
    die App nichts außer `sudo -v`, danach wird nichts mehr gesendet: Das
    Senden endet mit dem ersten Byte auf der Standardausgabe, und der
    Fertig-Marker ist dieses Byte. Ein Prompt-Marker, den das gestartete
    Programm selbst ausgibt, kommt deshalb immer zu spät. Direkt nach dem
    Senden wird die Standardeingabe geschlossen; ist der Prompt-Marker nicht
    die ganze letzte Zeile von stderr, wird nichts gesendet. Andere Teile einer
    Kommandozeile und das Programm, das `sudo` startet, erhalten es nie.
  - **Start des erhöhten `sftp-server`** (Spec 0067): ein eigener Ablauf
    ohne `sudo -v` und ohne Fertig-Marker. Das Passwort wird einmal
    geschrieben, und nur, wenn der Prompt-Marker die ganze letzte Zeile der
    Fehlerausgabe ist; erscheint er nicht, wird der Kanal geschlossen, ohne
    dass etwas geschrieben wurde. Die Standardeingabe bleibt danach offen,
    weil sie das Protokoll des `sftp-server` trägt; das Passwort kommt nicht
    in dessen Kommandozeile.
  - **Schreib-Rückfall** (Spec 0020; `sudo -S cp` / `sudo -S install`, zum
    Anlegen einer noch nicht vorhandenen Datei `sudo -S sh -c`, für die
    Schreib-Aktion von KI und MCP): Das Passwort wird vor dem Start des
    Kommandos auf dessen Standardeingabe geschrieben, ohne Prompt-Marker, und
    nur nach der Bestätigung im Dialog (Spec 0020, Abschnitt 4.3). Die
    Prompt-Zusagen der Einzel-Prompt-Form gelten dafür nicht.
- Auch als `root` angemeldet wird das Passwort in der Einzel-Prompt-Form und
  beim Start des `sftp-server` nie übergeben; der Schreib-Rückfall kennt keine Ausnahme für `root`.
- Für den rekursiven Befehl des Dateibrowsers (Spec 0054, Teil 3) ist der
  Aktionsdialog des Browsers (Löschen, Rechte, Besitzer) die Bestätigung im
  Sinn von Abschnitt 7; er läuft nur im erhöhten Modus, nie als `root`. Er
  startet seine Werkzeuge (`rm`, `chmod`, `chown`) mit einem festen Suchpfad
  (`/usr/sbin:/usr/bin:/sbin:/bin`) und erkennt BSD/macOS am Werkzeug selbst;
  eine Zahl als Besitzer wird nie als Name gelesen.
- Diese Zusagen gelten je Ausführung. Vertraut wird dem Konto auf dem
  Zielserver selbst: Was dort vor dem Kommando läuft (z. B. Startdateien
  der Login-Shell, der Suchpfad, laufende Prozesse des Kontos), gehört zum
  Konto und wird nicht gesondert geschützt. Ein früher bestätigtes Kommando
  kann diese Umgebung so verändern, dass eine spätere Ausführung das
  Passwort preisgibt. Jedes Kommando, das das Passwort erhält, braucht
  deshalb immer eine Bestätigung (Abschnitt 7), und Änderungen am Konto
  sind wie jede andere Aktion zu prüfen.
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
  `sudo` (der Marker über `-p`); als Abfrage gilt nur ein Marker, der die ganze letzte Zeile der
  Fehlerausgabe bildet, nicht ein Text, der den Marker nur
  enthält (etwa eine Fehlermeldung der Shell mit der Kommandozeile). Hosts, deren PAM-Modul mit einer eigenen
  Abfrage fragt (z. B. ein Einmalcode), erhalten das hinterlegte Passwort
  nicht; das Kommando scheitert dann, und die App ergänzt den Hinweis aus
  Abschnitt 5, Punkt 6.
- Erscheint vor der Passwortabfrage etwas auf der Standardausgabe (z. B.
  aus Startdateien der Login-Shell oder ein PAM-Hinweis wie „password
  expires in …“), wird nichts gesendet, und das Kommando scheitert.
- Das zweite `sudo -n` braucht die von `sudo -v` gespeicherten
  Anmeldedaten. Ist das Speichern abgeschaltet (`timestamp_timeout=0`) oder
  an etwas gebunden, das beide Aufrufe nicht teilen (ungewöhnliche
  `timestamp_type`-Einstellungen), scheitert das Kommando mit „a password is
  required“; das Passwort geht dabei trotzdem nur an `sudo -v`.
- Ob ein Kommando ein einzelner einfacher `sudo`-Aufruf ist, liest die App
  nach POSIX-Regeln. Die umgeschriebene Form nutzt nur `&&`, einen
  `printf`-Aufruf ohne Umleitung, `;` und eine Zuweisung; sie ist für
  POSIX-artige Login-Shells gedacht. Der Schutz hat zwei Voraussetzungen:
  `&&` startet den nächsten Schritt erst nach dem vorigen, und die Shell
  liest den Teil des Nutzers als genau einen einfachen Aufruf, sodass er
  erst nach dem Fertig-Marker auf der Standardausgabe läuft und nichts
  davon gleichzeitig mit `sudo -v` die Standardeingabe liest.
- Ein von der KI vorgeschlagenes Kommando läuft nur auf der Art von Login-Shell,
  unter der die App darüber entschieden hat (und der Nutzer es bestätigt hat).
  Die Art wird einmal je Vorschlag gelesen und für alle Schritte der
  Entscheidung verwendet. Unmittelbar bevor die Anfrage zum Ausführen an den
  Server geht, wird sie mit der aktuellen Art der Sitzung verglichen. Ist sie
  eine andere (etwa nach einem erneuten Verbinden, während das Kommando auf die
  Zweitmeinung oder auf seinen Platz in der Warteschlange wartete) oder ist
  keine Entscheidungs-Shell bekannt, läuft das Kommando nicht. Das Ergebnis
  nennt, dass sich die Login-Shell seit der Entscheidung geändert hat und das
  Kommando erneut angefordert werden soll. Das gilt für automatische Läufe,
  bestätigte und bearbeitete Kommandos gleichermaßen; die Prüfung kann einen
  Lauf nur verhindern, nie auslösen.
- Liest die Sitzung ihre Shell nicht als POSIX-Shell (dazu zählen hier auch
  zsh und tcsh), braucht jedes Kommando ohnehin eine Bestätigung. Das
  Passwort geht dort nur dann an einen `sudo`-Aufruf, wenn die Shell als
  fish, csh, tcsh oder zsh erkannt ist (Name aus der Prüfung beim Verbinden);
  bei jeder anderen oder unbekannten Shell läuft das Kommando unverändert
  ohne Passwort und das Ergebnis nennt den Grund (die Shell ist nicht
  erkannt). fish hat kein `$0`; es wird deshalb nur dann erkannt, wenn die
  Prüfung einen leeren Namen liefert und eine zweite Prüfung eine
  Versionsnummer meldet. Eine Shell, die sich mit Namen meldet, gilt nie als
  fish, auch wenn eine Versionsvariable aus der Umgebung vorhanden ist. Die zweite Voraussetzung gilt dort nicht sicher: csh liest z. B. einen
  Backslash in doppelten Quotes nicht als Escape, ein Anführungszeichen
  endet dann früher, und ein Operator dahinter macht aus dem Aufruf eine
  Kette, die im Hintergrund läuft. Das Passwort geht dort deshalb nur an
  einen `sudo`-Aufruf, in dem nach `sudo` keines der Zeichen
  `& | ; \ # ( ) $ < > ! ^ % = ~`, kein Backtick, kein Zeilenumbruch und kein
  Wagenrücklauf (Carriage Return) vorkommt, auch nicht in Quotes (`=` und
  `~` expandieren am Wortanfang, den die Shells je nach Quote-Regel
  verschieden bestimmen). Jedes andere `sudo`-Kommando läuft unverändert
  ohne Passwort, und das Ergebnis eines fehlgeschlagenen Aufrufs nennt den
  Grund (eine erkannte Shell mit solchen Zeichen, oder eine nicht erkannte
  Shell: je ein eigener Hinweis). Auf einer nicht erkannten Login-Shell (z. B. cmd) wird die
  Form gar nicht erst gebildet. Das Ende ohne Zuweisung und ohne `sudo -k` (Abschnitt 5, Punkt 1)
  heißt für diese Shells: Die gespeicherten Anmeldedaten bleiben bis zum
  Ablauf der `sudo`-eigenen Frist bestehen.
- Das Kommando läuft nur auf der Art von Login-Shell, auf die sich die
  Bestätigung bezog (die Ankündigung im Dialog, Abschnitt 7; siehe die Bindung
  an die Shell-Art weiter oben). Hat die Sitzung zwischen Bestätigung und
  Ausführung eine andere Art von Shell erkannt (etwa nach einem Neuverbinden), läuft das Kommando
  nicht und es wird kein Passwort übergeben; das Ergebnis nennt den Grund. Das
  gilt für ein bestätigtes, ein bearbeitetes und ein automatisch ausgeführtes
  Kommando; fehlt die Shell der Entscheidung, läuft es ebenfalls nicht.
- Das Sudo-Passwort hat kein Ablaufdatum und keine erneute Abfrage; es folgt
  damit dem Modell des Login-Passworts.
