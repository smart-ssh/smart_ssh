# Spec 0002 — Filter- und Policy-Engine

Status: umgesetzt
Zweck: Jedes Kommando, das die KI vorschlägt oder das aus einem KI-Ablauf entsteht, wird geprüft, bevor es an eine SSH-Sitzung geht. Die Engine entscheidet, ob es automatisch laufen darf, bestätigt werden muss oder gar nicht erst angeboten wird.
Bezüge: Spec 0009 (Regelverwaltung, erklärte Auswertung), Spec 0037 (Herkunft von Regeln), Spec 0060 (Glob und `/`), Spec 0077 (ungültige Muster), Spec 0026 (Risiko-Hinweise), Spec 0092 (Rot verlangt Bestätigung), ADR 0001, ADR 0002.

## 1. Ziel

Die Engine liefert für ein Kommando genau eine von drei Entscheidungen:

- **AutoExec** — das Kommando läuft ohne Rückfrage.
- **Confirm** — der Nutzer muss bestätigen. Die Entscheidung trägt einen Grund.
- **Deny** — das Kommando wird gar nicht erst zur Bestätigung angeboten,
  etwa weil eine Deny-Regel greift oder es nicht sinnvoll prüfbar ist.

Kernprinzip: **Fail-safe.** Alles, was nicht eindeutig durch eine Allow-Regel
erlaubt ist, landet mindestens bei `Confirm`. Nichts wird automatisch
ausgeführt, außer es trifft ausdrücklich eine Allow-Regel. Ohne ladbare
Regeln gilt für jedes Kommando `Confirm`.

## 2. Regeln

Eine Nutzerregel besteht aus einem Muster, einer Aktion, einem Geltungsbereich
und einer Priorität.

- **Muster:** *Glob* (z. B. `ls *`, `cat /var/log/*`), *Regex* oder *Exakt*
  (das ganze Kommando, unverändert).
- **Aktion:**
  - *Allow* macht ein Kommando automatisch ausführbar.
  - *Confirm* erzwingt die Bestätigung, auch wenn eine Allow-Regel passt.
  - *Deny* blockiert das Kommando vollständig.
- **Geltungsbereich:** *Global* (gilt immer), *Server* (ein bestimmter Server)
  oder *Tag* (alle Server mit diesem Tag, z. B. `production`).
- **Priorität:** eine Zahl; höher wird zuerst geprüft.

Jede Regel hat zusätzlich eine Herkunft (eingebaut, Organisation, Nutzer;
Spec 0037).

## 3. Rangfolge

Die Reihenfolge der Auswertung ist nicht verhandelbar:

### 3.1 Hard-Blacklist

Eine fest eingebaute Liste gefährlicher Kommandos, die der Nutzer nicht
entfernen kann, etwa `rm -rf /`, `dd if=* of=/dev/*`, `mkfs*`, die
Fork-Bomb `:(){ :|:& };:`, direkte Änderungen an `/etc/shadow` sowie
`shutdown` und `reboot`. Ein Treffer ergibt immer mindestens `Confirm`, nie
`AutoExec`, unabhängig von Nutzerregeln.

### 3.2 Nutzerregeln

Nach der Hard-Blacklist werden die Nutzerregeln in dieser Reihenfolge
geprüft; der erste Treffer entscheidet:

1. **Deny-Regeln**
2. **Confirm-Regeln**
3. **Allow-Regeln**

Innerhalb einer Aktion gilt: zuerst nach Herkunft (Spec 0037, Abschnitt 5),
dann nach Spezifität des Geltungsbereichs (Server vor Tag vor Global), dann
nach Priorität.

Deny schlägt also immer Confirm, und Confirm schlägt immer Allow. Eine
Allow-Regel für `systemctl *` wird von einer Deny-Regel für
`systemctl stop nginx` auf Server-Ebene übersteuert. Stehen zwei
widersprüchliche Regeln gleicher Priorität und gleichen Geltungsbereichs
nebeneinander (Allow gegen Confirm), gewinnt die strengere.

### 3.3 Standard

Trifft nichts, lautet die Entscheidung `Confirm` mit dem Grund „keine Regel
gefunden".

### 3.4 Regeln nicht ladbar

Lassen sich die Regeln nicht (vollständig) laden – etwa weil der lokale
Regelspeicher nicht lesbar ist oder eine Regelquelle ausfällt –, gilt keine
Allow-Regel mehr: Ein Kommando, das sonst automatisch liefe, braucht
Bestätigung, mit dem Code `FILTER_RULES_UNAVAILABLE` und dem Hinweis, dass die
Regeln nicht geladen werden konnten. Deny-Regeln, die sich laden ließen, und
die Hard-Blacklist gelten unverändert und gewinnen; der Ausfall senkt nie
eine Entscheidung.

## 4. Zerlegung und Schutz vor Verkettung

Dies ist der sicherheitskritischste Teil. Ein Vorschlag wie

```
ls -la && rm -rf /var/backup
```

wird nicht als Ganzes gegen `ls *` geprüft. Stattdessen gilt:

1. Das Kommando wird in Teilkommandos zerlegt, getrennt durch `&&`, `||`,
   `;`, `|` sowie durch Command-Substitution `$(...)` und Backticks.

   Schreibende Ausgabe-Umleitungen (`>`, `>>`, `2>`, `&>`) werden
   ebenfalls modelliert. Ein Umleitungsziel ist ein Schreibzugriff auf eine
   Datei und wird als solcher geprüft: `ls -la > /etc/passwd` läuft nicht
   automatisch unter einer Regel `Allow: ls *`, nur weil es mit `ls`
   beginnt. Das Ziel ist ein eigener Prüfbestandteil mit mindestens
   `Confirm`, kein bloßes Argument von `ls`.

   Ausgenommen sind genau diese nicht schreibenden Umleitungen:
   `>/dev/null` (auch `1>/dev/null`), `2>/dev/null`, `&>/dev/null`, `2>&1`
   und `>&2` (auch `1>&2`). Zwischen Operator und `/dev/null` darf Leerraum
   stehen; `/dev/null` bzw. die Ziffer muss das ganze Zielwort sein. Sie
   lösen die Umleitungs-Bestätigung nicht aus; Blacklist, Regeln,
   Substitution und Risikoeinstufung entscheiden unverändert. Jede andere
   Umleitung bleibt mindestens `Confirm`, z. B. `>/dev/null2`,
   `>/dev/zero`, `>"/dev/null"`, `>$OUT`, `>>/dev/null`, `>|/dev/null`,
   `<>/dev/null`, `>&3`, `3>&1`, `>&file`, `>&-` sowie ein Kommando, das
   neben einer erlaubten Form eine weitere Umleitung enthält.

   Eingabe-Umleitung (`<`) wird bewusst nicht gesondert behandelt. Ein
   Lesezugriff wie `cat < /etc/shadow` bekommt dieselbe Entscheidung wie
   `cat /etc/shadow`, weil das Kommando selbst schon auf die Datei zugreift.
2. Jedes Teilkommando durchläuft einzeln die vollständige Rangfolge aus
   Abschnitt 3.
3. Die Gesamtentscheidung ist das **strengste** Ergebnis aller Teile:
   `Deny` vor `Confirm` vor `AutoExec`. Ein einziges `Deny`-Teilkommando
   macht den ganzen Befehl zu `Deny`.
4. Kann das Kommando nicht sicher zerlegt werden (verschachtelte Quotes,
   ungewöhnliche Escape-Folgen, Steuerzeichen, Here-Docs), lautet die
   Entscheidung `Confirm` mit dem Grund „Kommando konnte nicht sicher
   analysiert werden", nie `AutoExec`.

   Deny-Regeln und die Hard-Blacklist gelten trotzdem: Der Text wird
   zusätzlich naiv in Bruchstücke geschnitten, einmal ohne Rücksicht auf
   Quotes und einmal nur außerhalb von Quotes: an jedem `;`, `&`, `|`,
   Zeilenumbruch, Nullzeichen, an `)`, `{`, `}` und Backticks, an einem `(`
   nur dort, wo es eine Substitution oder Subshell öffnet (nach `$`, `<`,
   `>`, einem Operator, `)`, nach `if`, `then`, `!` und ähnlichen
   Schlüsselwörtern oder am Anfang). Die Wörter jedes so gefundenen
   Kommandos werden wie von der Shell gelesen (Quotes, `$'…'`, Escapes,
   zusammengesetzte Wörter), und ein Wort, das die Shell als Code ausführt,
   wird ein eigenes Bruchstück und selbst wieder geschnitten:
   - nach `<<<` (der Here-String ist die Eingabe, bei einer Shell das
     Programm);
   - alle Wörter nach `eval`, der Handler von `trap`, der Wert von
     `alias NAME=…` (auch nach `--`);
   - das erste Wort nach `-c` (auch kombiniert wie `-lc`) oder `--command`
     einer Shell (`sh`, `bash`, `zsh`, `dash`, `ksh`, `mksh`, `yash`,
     `fish`, `ash`, `busybox`) oder von `su`, `runuser`, `script`, `flock`,
     die damit eine Shell starten, auch hinter Shell-Optionen wie `--`,
     `-e`, `+x`, `-o name`; ebenso nach `$SHELL -c` und einem
     Kommandowort aus einer Substitution;
   - das Programm von `python -c`, `perl -e` (auch `-lne`), `ruby -e`,
     `node -e`/`--eval`, `php -r` und `awk`; darin schneidet jeder Quote,
     weil Shell-Kommandos dort in Zeichenketten stehen
     (`os.system("…")`);
   - der Text von `env -S`/`--split-string`;
   - jedes Argument hinter `watch`, `ssh`, `tmux`, `screen` und `parallel`,
     die ihre Argumente als Kommandozeile ausführen.
   Läuft der Text in eine Shell, die von der Eingabe oder einer Datei liest
   (`… | sh`, `bash <(…)`, `source <(…)`, `eval "$(…)"`, `… | at now`),
   schneidet jeder Quote. Quotierte Daten sonst (`git log
   --grep='docker build'`) und Klammern im Fließtext bleiben ungeschnitten.
   Dasselbe gilt für den Text ohne Zeilenfortsetzungen sowie für den Text,
   in dem einfache Substitutionen (`$(…)`, Backticks) durch ein Leerzeichen
   ersetzt sind. Der ganze Text und jedes Bruchstück werden ohne weiteres
   Zerlegen normalisiert: führende Schlüsselwörter wie `then`, `do` oder
   `eval` fallen weg (auch hinter Wrappern, `sudo eval …`), `sudo`, Wrapper
   und Variablenzuweisungen werden abgeschält und das Kommandowort
   entquotet (Abschnitt 4.6). So geprüft werden sie gegen die Deny-Regeln
   und die Hard-Blacklist. Trifft eine Deny-Regel, ist das Ergebnis
   `Deny`; ein Hard-Blacklist-Treffer wird als solcher gemeldet. Ohne
   Treffer bleibt es bei `Confirm`; Allow-Regeln werden auf den
   Bruchstücken nie angewendet. Beispiele mit `Deny: docker *`, die `Deny`
   ergeben: `ls<BEL>; docker rm -f prod`, `bash -c 'true'; docker rm -f
   prod`, `docker rm -f prod <<< y`, `ls<BEL>; sudo sh -c "docker rm -f
   prod"`, `ls<BEL>; sudo -u "a;b" docker rm -f prod`, eine
   Here-Doc-Zeile `docker rm -f prod`.

   Im Zweifel strenger: Ein Bruchstück kann auch Text sein, den die Shell
   nicht ausführt. Mit `Deny: docker *` ergeben in einem nicht sicher
   zerlegbaren oder zu langen Kommando auch eine Here-Doc-Zeile, die mit
   `docker` beginnt, und ein Here-String `cat <<< "docker ps"` `Deny`;
   solche Kommandos müssen umformuliert werden. Quotierte Daten ohne
   Code-Kontext und Klammern im Fließtext (`see (docker docs)`) bleiben
   `Confirm`.

   Als Here-Doc oder Here-String zählt nur ein `<<`, das die Shell als
   Operator liest: außerhalb von Quotes oder in einer Command-Substitution.
   `echo "<<"` und `grep -F '<<' datei` werden normal zerlegt und
   ausgewertet.

   Die Zerlegung liest das Kommando so, wie die Shell es liest: Ein
   Backslash außerhalb von Quotes macht das nächste Zeichen zu einem
   gewöhnlichen Zeichen (`\'` öffnet keinen quotierten Bereich, `\;` trennt
   nicht), ein Backslash vor einem Zeilenumbruch verbindet zwei Zeilen (auch
   innerhalb doppelter Quotes, z. B. `r\` + Zeilenumbruch + `m` ist `rm`),
   und ein `#` am Wortanfang außerhalb von Quotes beginnt einen Kommentar bis
   zum Zeilenende (auch direkt nach `)`, `<` oder `>`, etwa in
   `(true)#...`). Ein dahinter verstecktes Kommando ist damit ein eigenes
   Teilkommando, für das Deny-Regeln und die Hard-Blacklist gelten. Ein
   einfacher Backslash-Escape wird dabei genau aufgelöst und wie quotierter
   Text gegen die Regeln geprüft: `echo a\ b` oder `find . -exec ls {} \;`
   laufen unter einer passenden Allow-Regel weiter automatisch, `\rm -rf /`
   trifft eine Deny-Regel für `rm *`. Weil der bestätigte Text sonst vom
   geprüften abweicht, ist ein Kommando mit Zeilenfortsetzung, mit Kommentar
   oder mit Backslash in Backticks mindestens `Confirm` (z. B. `echo a #
   Kommentar`); ein `Deny` bleibt `Deny`. Ein Backslash oder `#` innerhalb
   von Quotes und ein `#` mitten im Wort (`a#b`, `$#`) ändern nichts.
   Der Text einer Parameter-Expansion (`${...}`) wird zusätzlich als Code
   zerlegt, obwohl die Shell darin außerhalb einer Substitution nichts
   ausführt: `echo ${a;rm -rf /;}` trifft eine Deny-Regel für `rm *`. Ein
   `${`, auf das weder eine Funktions-Substitution noch eine gültige
   Parameter-Expansion folgt (`${a;b}`, `${a|b}`, `${a b}`, `${}`), ist
   mindestens `Confirm`.
5. Command-Substitution (`$(...)`, Backticks, `<(...)`/`>(...)` und die
   bash-5.3-Formen `${ ...; }` und `${| ...; }`) ist ein eigener
   Prüfbestandteil und erzwingt mindestens `Confirm`, weil sie zur Laufzeit
   anderen Code ausführen kann, der bei der Prüfung nicht vollständig bekannt
   ist. Das innere Kommando wird wie ein eigenes Kommando geprüft, auch
   innerhalb doppelter Quotes oder einer Parameter-Expansion; es wird dabei
   so gelesen, wie die Shell es liest: mit eigenen Quotes, Kommentaren,
   Subshells und `case`-Mustern (`"$(echo ")"; rm -rf /)"` endet nicht am
   ersten `"` oder `)`) und mit seinen Zeilenumbrüchen als Trennern. Eine
   Deny-Regel oder die Hard-Blacklist greift also auch darin.

   **Hinterlegter Code** wird genauso behandelt: Ein Kommando, das Code für
   später speichert, erzwingt mindestens `Confirm` mit einem Grund, der
   `trap` bzw. `alias` nennt, auch hinter `command`/`builtin`. Das betrifft
   einen `trap`-Handler (läuft bei einem Signal oder beim Beenden der
   Shell) und eine Alias-Definition `alias NAME=WERT` (läuft bei jedem
   späteren Aufruf des Namens). Lässt sich der hinterlegte Code als
   Zeichenkette lesen, wird er zusätzlich wie ein eigenes Kommando geprüft;
   eine Deny-Regel oder die Hard-Blacklist greift also auch darin. Reine
   Abfrage- und Rücksetzformen speichern keinen Code und bleiben
   unverändert: `trap`, `trap -p`, `trap -l`, `trap - SIG`, `trap '' SIG`,
   `alias`, `alias NAME`, `alias -p`.
6. **Wrapper werden vollständig abgeschält.** Ein `sudo`- oder
   `doas`-Präfix wird vor dem Abgleich entfernt und zusätzlich vermerkt
   („erhöhte Rechte"), sodass sich z. B. eine Regel „alles mit sudo →
   immer Confirm" formulieren lässt.

   Die Normalisierung bleibt nicht bei einem einzelnen Token stehen. Ein
   Angreifer kann beliebig umhüllen: `env rm -rf /`, `sudo -u root rm -rf /`,
   `sudo sudo rm -rf /`, `timeout 5 rm -rf /`, `xargs rm`, `chroot`, bloße
   `VAR=wert`-Präfixe oder `sudo bash -c "rm -rf /"`. Deshalb werden
   bekannte Wrapper (Rechteerhöhung, `env`, `timeout`, `xargs`, `chroot`,
   Variablenzuweisungen) so lange abgeschält, bis sich der Kommandokopf
   nicht mehr ändert; erst dann wird verglichen. Das normalisierte Kommando
   ist die Grundlage **jeder** Prüfung (Hard-Blacklist, Nutzerregeln,
   Risiko-Einstufung), damit keine Ebene eine schwächere Sicht hat als die
   anderen.

   `bash -c "..."` und `sh -c "..."` sind ebenfalls Wrapper: Der Inhalt des
   `-c`-Arguments wird als eigenes Kommando geprüft (bei Nicht-Parsebarkeit
   gilt `Confirm`), nicht als undurchsichtiges Argument durchgelassen.

   Dasselbe gilt für Code, den eine Shell aus einem Here-String liest
   (`bash <<< "rm -rf /"`, auch hinter `sudo` oder Wrappern): Er wird als
   eigenes Kommando geprüft, das Gesamtergebnis ist mindestens `Confirm` und
   wird `Deny`, wenn der Inhalt `Deny` ergibt. Lässt sich der Inhalt nicht
   eindeutig bestimmen (Here-Docs, mehrere Here-Strings, weitere
   Eingabe-Umleitungen, ein Here-String-Wort mit `$`- oder
   Backtick-Expansion, ein Ziel, das keine von stdin lesende Shell ist),
   bleibt es bei `Confirm`, soweit die Bruchstücke aus Abschnitt 4.4 nichts
   treffen.
7. **Begrenzungen als Absturzschutz.** Vor dem Zerlegen wird die Länge
   geprüft (Standardgrenze 4096 Bytes). Gemessen wird in Bytes der
   UTF-8-Kodierung, nicht in Zeichen: Ein Kommando mit Mehrbyte-Zeichen
   (z. B. „€", 3 Bytes) erreicht das Limit mit weniger Zeichen. Alle
   Konsumenten messen gleich, ein Kommando liegt also entweder für alle
   innerhalb des Limits oder für alle darüber. Auch die Verschachtelungstiefe
   von Command-Substitution (`$(echo $(echo ...))`) ist begrenzt.
   Überschreitung ergibt `Confirm` mit entsprechendem Grund, nie einen
   unbegrenzten Abstieg, der den Prozess per Stack-Überlauf beenden könnte.
   Die Grenzen gelten für **jeden** Konsumenten der Zerlegung gleichermaßen,
   für die Filter-Engine wie für die Risiko-Einstufung.

   Die Längengrenze begrenzt nur den Aufwand des Zerlegens, sie schwächt
   keine Deny-Regel: Ein zu langes Kommando wird nicht zerlegt, aber wie in
   Abschnitt 4.4 in Bruchstücke geschnitten und gegen die Deny-Regeln und
   die Hard-Blacklist geprüft (`docker rm -f prod` mit angehängtem
   Kommentar oder Leerraum über der Grenze bleibt `Deny`). Der Aufwand
   dafür wächst linear mit der Länge: Wrapper werden nur am Anfang eines
   Bruchstücks abgeschält (nach den führenden Variablenzuweisungen
   mindestens 256 Bytes und 16 Wörter). Ein
   Bruchstück, das danach noch aus Wrappern besteht, verdeckt ein
   unbekanntes Kommando; es ergibt `Deny`
   (`FILTER_SUBSTITUTION_TOO_DEEP`), sobald für den Kontext irgendeine
   Deny-Regel gilt, sonst bleibt es bei `Confirm`. Das gilt ebenso für
   nicht sicher zerlegbare Kommandos unter der Grenze.

8. **Nachvollziehbarkeit je Teilkommando.** Die Auswertung kann erklärt
   werden (Testansicht, Protokoll). Reine Berichterstattung: die
   Entscheidung ändert sich dadurch nie.
   - Jeder Teil hat eine Art: Teilkommando einer Verkettung/Pipeline
     (mit laufendem Index ab 0), Inhalt einer Command-Substitution oder
     eingebetteter Code (`bash -c`, `eval`, Here-String, `trap`, `alias`).
     Substitutionen und eingebetteter Code haben keinen Index.
   - Je Teil: Entscheidung, gegriffene Regel (falls vorhanden) und die
     regelunabhängigen Prüfungen, die mindestens `Confirm` erzwungen haben:
     Hard-Blacklist, Ausgabe-Umleitung, Command-Substitution,
     nicht sicher analysierbare Eingabe (jeweils als Grundcode).
     Beispiel `ps aux | grep java 2>/tmp/e | wc -l` mit `Allow: ps *` und
     `Allow: grep *`: Teil 0 `AutoExec` (Regel `ps *`), Teil 1 `Confirm`
     (Regel `grep *`, Prüfung Ausgabe-Umleitung), Teil 2 `Confirm` ohne Regel.
   - Der Kommandotext eines Teils steht nicht in der Auswertung; wer ihn
     braucht, zerlegt das Kommando selbst.
   - Die Protokollzeile der Entscheidung (Stufe `info`) nennt je Teilkommando
     Index, Entscheidung samt Grundcode, Regelkennung oder „none“ und die
     Prüfungen — nie Kommandotext.
   - **Auswertung mit Kandidatenregeln.** Die Engine kann ein Kommando so
     auswerten, als wären zusätzliche, nicht gespeicherte Regeln vorhanden
     (gleiche Scope-Behandlung und Rangfolge; eine Regel, deren Scope nicht
     zum Kontext passt, hat keine Wirkung). Es wird nichts gespeichert und
     keine bestehende Regel verändert. So lässt sich zeigen, ob eine neue
     Regel das Kommando automatisch ausführbar machen würde (im Beispiel
     oben bleibt es mit `Allow: wc *` wegen der Umleitung bei `Confirm`).

## 5. Auswertungskontext und Auswertung

Eine Auswertung bekommt das Kommando und einen Kontext: den Server, auf dem
es laufen soll, und dessen Tags. Aus dem Kontext ergibt sich, welche Regeln
gelten (Global immer, Server und Tag nur bei Übereinstimmung).

Die Tags eines Servers liest die App für jede Aktion neu aus dem Profilspeicher.
Schlägt das fehl (anders als „Server nicht gespeichert“, etwa beim lokalen
Pseudo-Server), gelten die beim Verbinden gemerkten Tags, und eine Aktion, die
sonst automatisch liefe, verlangt eine Bestätigung
(`FILTER_SERVER_TAGS_UNAVAILABLE`); ein `Deny` bleibt `Deny`.

Die Regeln kommen aus einer austauschbaren Quelle. Tests und die laufende
App nutzen dieselbe Auswertung, nur mit anderer Quelle; die Logik hängt
weder von SSH noch von einer KI-API noch von der Oberfläche ab.

Zusätzlich zur Entscheidung gibt es eine erklärte Auswertung, die
nachvollziehbar macht, welche Regel oder welcher Hard-Blacklist-Eintrag
gegriffen hat (Spec 0009, Abschnitt 4).

## 6. Prüffälle

| # | Eingabe | Erwartung | Grund |
|---|---------|-----------|-------|
| 1 | `ls -la` (Allow: `ls *`) | AutoExec | einfacher Allow-Treffer |
| 2 | `rm -rf /` | mindestens Confirm | Hard-Blacklist greift immer |
| 3 | `ls -la && rm -rf /var/backup` | strengstes Teilergebnis (Deny oder Confirm) | Verkettung umgeht die Blacklist nicht |
| 4 | `ls $(cat /etc/passwd)` | Confirm | Command-Substitution erzwingt Confirm |
| 5 | `systemctl status nginx` (Tag „production": Deny für `systemctl *`) | Deny | Server und Tag stehen vor Global |
| 6 | `echo "ls -la"` | wie für `echo *` konfiguriert | der Inhalt von `echo` wird nicht interpretiert |
| 7 | `sudo apt update` | Confirm, wenn die Regel „sudo → Confirm" aktiv ist | Kennzeichen „erhöhte Rechte" |
| 8 | Kommando mit verschachtelten oder unklaren Quotes | Confirm | nie AutoExec bei Zweifel |
| 9 | `ls -la; rm important.txt` (nur `ls` erlaubt) | Confirm | Standard für den unbekannten Teil |
| 10 | leere oder nur aus Leerraum bestehende Eingabe | Deny | kein sinnvolles Kommando |
| 11 | Kommando über dem Längenlimit (in Bytes) | Confirm; Deny, wenn ein Bruchstück eine Deny-Regel trifft oder hinter einer zu langen Wrapper-Kette steht, während eine Deny-Regel gilt (4.7) | Schutz vor Verschleierung durch sehr lange Eingaben, ohne Deny abzuschwächen |
| 12 | zwei widersprüchliche Regeln gleicher Priorität (Allow gegen Confirm, gleicher Geltungsbereich) | Confirm | im Zweifel die strengere Regel |

## 7. Sicherheitszusagen

- Fail-safe: Zweifel führt zu `Confirm`, nie zu `AutoExec`. Das gilt auch,
  wenn die Regeln nicht geladen werden können (3.4).
- Eine Deny-Regel oder die Hard-Blacklist wird durch keinen weiteren Pfad
  abgeschwächt; Eskalation geht nur in eine Richtung (strenger).
- Das Kommando wird vor jeder Prüfung normalisiert, und alle Ebenen sehen
  dieselbe Form.
- Begrenzungen für Länge und Verschachtelung gelten für alle Konsumenten.
- Der Filter wertet immer den Text vor einer Umwandlung durch eine Edition
  aus (Spec 0038, „Umwandlung ausgehender Texte“). Ein umgewandelter Befehl
  wird danach nur noch gegen die Hard-Blacklist geprüft; ein Treffer lehnt ab.

## 8. Grenzen

- Mehrzeilige Skripte und Here-Docs werden nicht im Einzelnen analysiert,
  sondern als Ganzes bestätigt (ADR 0001); Deny-Regeln und die
  Hard-Blacklist gelten auf ihren Bruchstücken trotzdem (4.4).
- Die Simulationsansicht („teste diese Regel gegen ein Beispielkommando")
  ist in Spec 0009 beschrieben.
- Zeitlich befristete Regeln gibt es nicht.
