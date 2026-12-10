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
   ungewöhnliche Escape-Folgen, Here-Docs), lautet die Entscheidung
   `Confirm` mit dem Grund „Kommando konnte nicht sicher analysiert
   werden", nie `AutoExec`.

   Deny-Regeln und die Hard-Blacklist gelten auch dann: Das Kommando wird
   zusätzlich in Stücke getrennt, und jedes Stück wird wie ein
   Teilkommando geprüft. Das strengere Ergebnis gewinnt: Ergibt ein Stück
   `Deny`, lautet die Entscheidung `Deny`; ein Hard-Blacklist-Treffer wird
   gemeldet. Jedes andere Ergebnis eines Stücks lässt das `Confirm`
   unverändert; ein Allow-Treffer macht ein solches Kommando nie
   automatisch ausführbar.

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
   Eine Klammer `(` oder `)` ohne Quotes in oder als Argument, die keine
   Subshell, Gruppe oder Substitution öffnet oder schließt (`ls (a)`,
   `ls a(b)`, `echo a)`), ist mindestens `Confirm`: Eine POSIX-Shell lehnt
   sie als Syntaxfehler ab, andere Shells geben ihr eine eigene Bedeutung.
   Quotiert oder mit Backslash (`'(a)'`, `\(a\)`) ist sie gewöhnlicher Text.
   Ein Wagenrücklauf (`\r`) trennt für die Shell nichts: Er gehört zu dem
   Wort, in dem er steht, auch in `\r\n` (das `\r` gehört zum Wort davor,
   das `\n` trennt). Die Zerlegung trennt deshalb nur am `\n`. Weil eine
   Anzeige ihn als Zeilenumbruch zeigen kann, ist ein Kommando mit `\r` wie
   eines mit anderen Steuerzeichen (außer Tab und Zeilenumbruch) mindestens
   `Confirm`; Deny-Regeln und die Hard-Blacklist gelten für die Lesart der
   Shell und für den am `\r` getrennten Text, das strengere Ergebnis
   gewinnt. Die Bestätigungskarte und ihr Bearbeitungsfeld zeigen solche
   Zeichen, ebenso Leerraum außerhalb von ASCII und unsichtbare
   Formatzeichen, als sichtbares Escape (`\r`, `\u200b`), nie als
   Zeilenumbruch. Solange das Feld solche Escapes enthält, steht darunter ein Hinweis, dass
   bearbeitet gesendet wird, was im Feld steht; er verschwindet, sobald keine
   dieser Escapes mehr im Feld stehen. Bleibt das Feld unverändert, läuft das Original; ein
   bearbeitetes Kommando wird so gesendet, wie es im Feld steht.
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

   Ebenso werden die Kommandos einer Subshell (`( ... )`) oder Gruppe
   (`{ ...; }`) wie eigene Kommandos geprüft; die Syntax selbst erzwingt
   weiterhin mindestens `Confirm`.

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

   **Ausgewerteter Variableninhalt:** Die Shell kann den Inhalt einer
   Variablen als Code auswerten (arithmetisch oder als Prompt-Text), ohne
   dass der Text eine Substitution zeigt. Deshalb ist jede
   Parameter-Expansion außer `$name`, `${name}` und den Spezialparametern
   (`$1`, `${10}`, `$?`, `$#`, `$@`, …) mindestens `Confirm`, z. B.
   `${a[i]}`, `${x:1}`, `${!x}`, `${#x}`, `${x:-a}`, `${x@P}`, ebenso
   `$[...]` und ein ungequotetes `$` vor `,` oder `}`, das die
   Klammer-Expansion zu einer solchen Expansion zusammensetzen kann
   (`{$,}{...}`). Dasselbe gilt für Builtins, die ein Argument arithmetisch oder
   als Variablennamen mit Index auswerten: `let`; `declare`, `typeset`,
   `local`, `export` und `readonly` mit `-i`/`-n` oder mit einem Namen, der
   einen Index (`[`) oder eine Expansion enthält; `printf -v`, `read`,
   `mapfile`/`readarray`, `unset`, `getopts`, `wait -p` und `test -v`/`-R`
   mit einem solchen Namen. Als solcher Name zählen auch die Variablen, die
   bash selbst ganzzahlig führt (`RANDOM`, `SRANDOM`, `HISTCMD`, `OPTIND`,
   `BASHPID`); eine Zuweisung an einen solchen Namen oder an einen Namen mit
   Index, auch als Wertliste `([i]=wert)`, ist ebenfalls mindestens
   `Confirm`, ebenso eine Umleitung, die ihren Dateideskriptor einem solchen
   Namen zuweist (`{name[i]}<datei`). `printf` wird an jedem `-v` geprüft. An der
   Stelle einer Option von `printf`, `wait`, `test`, `compgen`,
   `complete` und `mapfile`/`readarray` wird nur ein Wort nach seinem Text beurteilt, das keine
   Expansion enthält (kein `$`, keine Backticks, kein Glob, keine
   Klammer-Expansion, keine Tilde am Wortanfang). Nur die
   doppelt gequoteten `"$?"`, `"$#"`, `"$$"` und `"$!"` sind immer genau eine
   Zahl und nie eine Option; ungequotet können sie zu nichts expandieren,
   sodass das nächste Wort zur Option wird, und zählen wie jede andere
   Expansion (Ausnahme: `wait $!` als einziges Argument und bei `test` ein
   solcher Parameter vor einem binären Operator). Umleitungen (`2>datei`,
   `2>&1`, `> datei`) samt Ziel werden vor der Prüfung übersprungen, wo
   immer sie unter den Argumenten stehen. `--` beendet die Optionen nur,
   wenn es nicht der Wert einer Option mit Argument ist (`compgen -P -- -W …`
   prüft das `-W` weiter). Jedes andere Wort kann zur
   Laufzeit eine Option oder mehrere Argumente werden und zählt als die
   gesuchte Option, bei `printf` jedes Wort bis zum Format. Bei `test` gilt
   genau `"$name"` bzw. `"${name}"` als ein Argument und zählt nur, wenn ihm
   ein weiteres Wort folgt, das kein binärer Operator ist: `test -f "$f"`,
   `test "$a" = "$b"` und `test $? -eq 0` bleiben unverändert, `test $a = b`,
   `test -f $f` und `test -d ~/x` sind mindestens `Confirm`.
   `mapfile -C` sowie `compgen`/`complete` mit `-W`, `-C` oder `-F` führen
   ein Argument als Shell-Code aus und sind ebenfalls mindestens `Confirm`. Ebenso `set -x`,
   `set -o xtrace` und `shopt -o xtrace` (die Ablaufverfolgung wertet `PS4`
   als Prompt-Text aus). Eine Login-Konfiguration auf dem Server kann
   weitere Variablen ganzzahlig machen; das sieht der Filter nicht. Das gilt auch hinter
   `command`/`builtin` und im Code, den ein anderes Programm ausführt
   (`watch …`). `$((...))`, `((...))`, `for ((...))` und `[[ ... ]]` sind
   wie bisher mindestens `Confirm`. Ein `Deny` bleibt `Deny`.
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

   Hinter `env` und `sudo` zählt jedes Argument mit `=` vor dem Kommando als
   Zuweisung, auch in Anführungszeichen (`env 'A=1 2' cmd`), wie es die
   beiden Programme selbst lesen; der Wert von `env -S` wird wie von `env`
   in weitere Argumente aufgeteilt. Kann eine solche Zuweisung durch
   Expansion in mehrere Wörter zerfallen (`env A=$x cmd`), ist das
   Kommandowort unbestimmt: `Confirm`. Ohne `env`/`sudo` ist ein quotiertes
   `'A=1 2' cmd` für die Shell keine Zuweisung, sondern der Kommandoname
   selbst; ein Kommandowort mit `=` gilt deshalb ebenfalls als unbestimmt.

   `bash -c "..."` und `sh -c "..."` sind ebenfalls Wrapper: Der Inhalt des
   `-c`-Arguments wird als eigenes Kommando geprüft (bei Nicht-Parsebarkeit
   gilt `Confirm`), nicht als undurchsichtiges Argument durchgelassen.

   Dasselbe gilt für Programme, die ein anderes Kommando ausführen:
   `watch`, `su -c`, `runuser`, `sg`, `systemd-run`, `taskset`, `nsenter`,
   `chrt`, `unshare`, `setpriv`, `pkexec`, `run0`, `find -exec` (und `-execdir`, `-ok`, `-okdir`), `ssh host …`,
   `mosh`, `pdsh`, `tmux` (neue Sitzung, Fenster oder Pane, `run-shell`,
   `if-shell`, `send-keys`), `screen`, `parallel`, `kubectl exec`,
   `docker`/`podman exec` und `run`, `machinectl shell`, `ansible -a`,
   `flock -c`, `script -c`, `cmd /C`, `powershell`/`pwsh -Command`, die
   Befehlseinstellungen von `git -c` (`alias.x='!…'`, `core.sshCommand`, …)
   sowie Befehle, die Code einer anderen Sprache an `system()` und
   Vergleichbares übergibt (`awk`, `python -c`, `perl -e`, `lua -e`, …).
   Das Kommando, das sie ausführen, wird als eigenes Kommando geprüft, auch
   verschachtelt; Deny-Regeln, Hard-Blacklist und Risiko-Einstufung sehen es
   wie das nackte Kommando. `find -delete` wird wie `rm -r` auf die
   Startpfade geprüft. Eine eigene Allow-Regel braucht das ausgeführte
   Kommando nicht: Wie bei `env` oder `timeout` entscheidet die Regel des
   Aufrufs, solange keine Deny- oder Confirm-Regel, die Hard-Blacklist oder
   eine andere Prüfung darin anschlägt (`Allow "watch *"` lässt
   `watch df -h` laufen, `watch "rm -rf /srv"` aber nicht).
   Mindestens `Confirm` gilt, wo das ausgeführte Kommando nicht sicher
   bestimmbar ist: unbekannte Optionen oder Expansionen in Optionswörtern,
   Kommandos von der Standardeingabe oder aus einer Datei (`… | ssh host`,
   `… | su -`, `… | sudo -i`, `at`), an eine Sitzung geschickte
   Tastatureingaben (`tmux send-keys`, `screen -X stuff`), `cmd`- und
   PowerShell-Kommandozeilen sowie Code anderer Sprachen, der Kommandos
   starten kann. Der Code von `-EncodedCommand` wird, wo möglich,
   dekodiert und ebenfalls geprüft.

   Dasselbe gilt für Code, den eine Shell aus einem Here-String liest
   (`bash <<< "rm -rf /"`, auch hinter `sudo` oder Wrappern): Er wird als
   eigenes Kommando geprüft, das Gesamtergebnis ist mindestens `Confirm` und
   wird `Deny`, wenn der Inhalt `Deny` ergibt. Lässt sich der Inhalt nicht
   eindeutig bestimmen (Here-Docs, mehrere Here-Strings, weitere
   Eingabe-Umleitungen, ein Here-String-Wort mit `$`- oder
   Backtick-Expansion, ein Ziel, das keine von stdin lesende Shell ist),
   bleibt es bei `Confirm`.
7. **Begrenzungen als Absturzschutz.** Vor dem Zerlegen wird die Länge
   geprüft (Standardgrenze 16384 Bytes). Gemessen wird in Bytes der
   UTF-8-Kodierung, nicht in Zeichen: Ein Kommando mit Mehrbyte-Zeichen
   (z. B. „€", 3 Bytes) erreicht das Limit mit weniger Zeichen. Alle
   Konsumenten messen gleich, ein Kommando liegt also entweder für alle
   innerhalb des Limits oder für alle darüber. Auch die Verschachtelungstiefe
   von Command-Substitution (`$(echo $(echo ...))`) ist begrenzt.
   Überschreitung ergibt `Confirm` mit entsprechendem Grund, nie einen
   unbegrenzten Abstieg, der den Prozess per Stack-Überlauf beenden könnte.

   Ein zu langes Kommando wird nicht zerlegt, Deny-Regeln und die
   Hard-Blacklist gelten aber auch dafür: Seine Stücke werden ohne Zerlegen
   gegen sie geprüft, und das strengere Ergebnis gewinnt. Leerzeichen und
   ein Kommentar am Ende, die die Shell nicht ausführt, zählen dabei nicht:
   Passt das Kommando ohne sie in die Grenze, wird es wie jedes andere
   ausgewertet, die Entscheidung bleibt aber mindestens `Confirm`. Trifft eine
   Deny-Regel, lautet die Entscheidung `Deny`; ein Hard-Blacklist-Treffer
   wird gemeldet; sonst bleibt es bei `Confirm`. Die Risiko-Einstufung
   bewertet dieselben Stücke, statt ein zu langes Kommando als unauffällig
   zu melden.
   Die Grenzen gelten für **jeden** Konsumenten der Zerlegung gleichermaßen,
   für die Filter-Engine wie für die Risiko-Einstufung.

   Für die Prüfung der Kommandos hinter Shell-Syntax (Abschnitt 4.9) gilt
   eine eigene, niedrigere Grenze von **2048 Bytes** (gemessen wie oben).
   Ein Kommando darüber (aber unter dem Längenlimit) wird nicht so gelesen,
   sondern ausgewertet, als gäbe es diese Prüfung nicht: Es wird als Ganzes
   zerlegt, jede Deny-Regel und die Hard-Blacklist gelten wie für jedes
   Kommando (auch für Code von `-c`, Befehlszeilen von `watch`/`ssh`,
   Here-Strings, `trap` und Substitutionen), und das Ergebnis ist
   mindestens `Confirm`, nie `AutoExec`, auch nicht mit einer Allow-Regel.
   Ein `Deny` bleibt `Deny`. Der Grund: Die Lesarten vervielfachen die
   Arbeit mit der Länge und der Schachtelung.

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

9. **Kommandos hinter Shell-Syntax und Umleitungen.** Deny-Regeln, die
   Hard-Blacklist und die Risiko-Einstufung gelten für jedes Kommando, das
   die Shell ausführt, auch wenn vor dem Kommandonamen Syntax steht:
   - Reservierte Wörter und Öffner: `!`, `time` (mit `-p` oder `--`; jede
     andere Option von `time` macht das Kommando nicht lesbar und verlangt
     mindestens `Confirm`), `if`, `then`, `elif`, `else`, `while`, `until`,
     `do`, `coproc` (mit optionalem Namen), `case … in Muster)`, `{` und `(`. Schließer (`fi`, `done`, `esac`, `}`,
     `)`, `;;`) am Ende eines Teilkommandos zählen nicht zum Kommando.
   - Rümpfe zusammengesetzter Kommandos und von Funktionsdefinitionen
     (`name() { … }`, `name ( ) { … }`, `function name { … }`,
     `name() ( … )`) werden wie
     Kommandos auf oberster Ebene ausgewertet: Das Kommando darin wird gegen
     Deny-Regeln, Hard-Blacklist und Risiko-Einstufung geprüft.
   - Umleitungen (`N>Datei`, `N>>Datei`, `N>|Datei`, `<Datei`, `N<>Datei`,
     `N<&M`, `>&N`, `N>&M`, `>&Wort`, `&>Datei`, `&>>Datei`, `<<<Wort`,
     `<<EOF`, `{fd}>Datei`) vor dem
     Kommandonamen und zwischen seinen Wörtern werden übersprungen; auch
     das Kommando ohne sie wird geprüft.
   - Wo Bash und POSIX-Shells ein Zeichen verschieden lesen (`&>` und `&>>`:
     bei Bash ein Umleitungsoperator, bei dash, ksh und anderen `&` gefolgt
     von `>`), wird die POSIX-Lesart geprüft (das Kommando nach der
     Umleitung ist ein eigenes Kommando). Die Lesart von Bash (das Kommando
     ohne die Umleitung) wird nicht ausgewertet: Steht `&>` oder `&>>`
     (unquotiert) ohne Leerzeichen an einem Wort davor oder vor weiteren
     Wörtern, verlangt das Kommando mindestens `Confirm`, nie `AutoExec`.
     Ein `&>Datei` am Ende des Kommandos, hinter einem Leerzeichen, bleibt
     wie eine Umleitung.
   - `>&Wort` (bei Bash eine Umleitung in die Datei `Wort`, bei POSIX-Shells
     ein Duplizieren des Dateideskriptors `Wort`) trennt kein Kommando ab;
     das Kommando dahinter wird in beiden Lesarten wie jedes andere
     geprüft. `|&` trennt in jeder Lesart zwei Kommandos (bei Bash
     zusätzlich mit `2>&1`); das zweite wird wie jedes andere geprüft.
   - Ein Umleitungsoperator, der ohne Leerzeichen an einem Wort hängt
     (`docker rm>Datei -f`, `docker>Datei rm`), gilt wie ein getrenntes Wort.
     `&>` und `&>>` zwischen den Wörtern, mit beliebigem Ziel (auch `/dev/null`)
     und auch ohne Leerzeichen am Wort davor (`docker rm&>Datei -f x`), liest
     Bash als Umleitung: `docker rm &>Datei -f x` ist das Kommando
     `docker rm -f x`. Eine Deny-Regel auf `docker rm *` greift darauf nicht
     in jedem Fall; das Kommando verlangt deshalb `Confirm` (siehe oben).
   Diese Prüfung macht ein Ergebnis nur strenger: Das Teilkommando selbst
   behält seine Entscheidung (die Syntax davor wird nicht gelockert), und ein `Deny`, `Confirm` (auch aus einer Regel) oder
   Hard-Blacklist-Treffer eines enthaltenen Kommandos setzt sich durch. Nur
   „keine Regel gefunden“ für das eigene Kommando ohne die Syntax zählt
   nicht (`ls 2>/dev/null` ohne Umleitung passt auf keine Regel `ls *`);
   in der POSIX-Lesart von `&>` ist das Kommando nach der Umleitung ein
   eigenes Kommando, ohne passende Regel verlangt es `Confirm`. Hat das
   Kommando mehr Syntax vor dem Kommandonamen (mehr als 64 Schritte) oder
   mehr verschiedene enthaltene Kommandos (mehr als 8), als die Prüfung
   liest, wird es abgelehnt (`Deny`), weil im ungelesenen Teil ein
   Kommando stehen könnte, das eine Deny-Regel oder die Hard-Blacklist
   stoppt; die Risiko-Einstufung ist `Red`. Was die Zerlegung sonst nicht abbildet, bleibt ebenso
   mindestens `Confirm`.

   **Arbeitsgrenze.** Die Prüfung läuft nur für Kommandos bis 2048 Bytes
   (Ziffer 7). Darüber entfällt sie ganz: Das Kommando wird wie vor dieser
   Prüfung ausgewertet, jedes `Deny` und jeder Hard-Blacklist-Treffer dieser
   Auswertung bleibt erhalten, und das Ergebnis ist mindestens `Confirm`.
   Die Risiko-Einstufung liest das Kommando dann so, wie sie es ohne diese
   Prüfung tut (sie stuft ein Kommando hinter Shell-Syntax nicht gesondert
   ein). Die Grenze wird einmal für das ganze Kommando entschieden, nicht je
   gelesenem Teilstück. Eine Auswertung darf höchstens 256 Kommandos plus
   eines je Byte Text auswerten (Kommandos, Code und Substitutionen, die aus
   dem Text gelesen werden); braucht sie mehr, wird das Kommando abgelehnt
   (`Deny`), nicht nach dem gelesenen Teil eingestuft. Die Risiko-Einstufung
   hat ein eigenes Arbeitsbudget (Text, den sie zerlegt, begrenzt durch die
   Länge des Kommandos); ist es verbraucht, ist die Einstufung `Red`. Ein
   harmloses Kommando erreicht diese Budgets nicht, auch nicht tief
   verschachtelt.

## 5. Auswertungskontext und Auswertung

Eine Auswertung bekommt das Kommando und einen Kontext: den Server, auf dem
es laufen soll, und dessen Tags. Aus dem Kontext ergibt sich, welche Regeln
gelten (Global immer, Server und Tag nur bei Übereinstimmung).

Die Tags eines Servers liest die App für jede Aktion neu aus dem Profilspeicher.
Schlägt das fehl (anders als „Server nicht gespeichert“, etwa beim lokalen
Pseudo-Server), gelten die beim Verbinden gemerkten Tags, und eine Aktion, die
sonst automatisch liefe, verlangt eine Bestätigung
(`FILTER_SERVER_TAGS_UNAVAILABLE`); ein `Deny` bleibt `Deny`.

Beim Verbinden bestimmt die App einmal, welche Shell die Kommandos der
Sitzung ausführt: über ein festes internes Kommando, das nicht durch den
Filter läuft, oder, beim lokalen Pseudo-Server, über dessen Transport
(`sh -c` unter Unix, `cmd /C` unter Windows). Nur unter `sh`, `bash`, `dash`,
`ksh`, `ash` (auch BusyBox), `mksh` und `posh` darf ein Kommando automatisch
laufen. Unter jeder anderen Shell
(zsh, fish, csh, `cmd.exe`, PowerShell, …), und wenn sich die Shell nicht
bestimmen lässt, verlangt ein Kommando, das sonst automatisch liefe, eine
Bestätigung (`FILTER_SHELL_NOT_POSIX_REQUIRES_CONFIRM`); ein `Deny` bleibt
`Deny`. Das Lesen und Schreiben von Dateien läuft über SFTP und ist davon
nicht betroffen (ein Schreiben über das hinterlegte Sudo-Passwort verlangt
ohnehin immer eine Bestätigung). Bei einer Wiederverbindung wird die Shell
der neuen Verbindung erneut bestimmt.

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
| 8 | Kommando mit verschachtelten oder unklaren Quotes | Confirm; Deny, wenn eine Deny-Regel greift | nie AutoExec bei Zweifel, Deny gewinnt |
| 9 | `ls -la; rm important.txt` (nur `ls` erlaubt) | Confirm | Standard für den unbekannten Teil |
| 10 | leere oder nur aus Leerraum bestehende Eingabe | Deny | kein sinnvolles Kommando |
| 11 | Kommando über dem Längenlimit (in Bytes) | Confirm; Deny, wenn eine Deny-Regel greift | Schutz vor Verschleierung durch sehr lange Eingaben, Deny gewinnt; über 2048 Bytes (bis zum Längenlimit) entfällt die Prüfung hinter Shell-Syntax (4.9): Auswertung wie davor, mindestens Confirm |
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

- Der Filter liest ein Kommando so, wie eine POSIX-Shell (bash) es liest.
  Eine andere Shell kann denselben Text anders lesen; deshalb läuft dort
  kein Kommando automatisch (Abschnitt 5). Dass die beim Verbinden
  bestimmte Shell während einer Verbindung gleich bleibt, wird angenommen.
  Code, den ein Kommando an eine weitere Shell übergibt (`ssh host '…'`,
  `su -c`, `runuser -c`, `sudo -i`/`-s`) oder über `$SHELL` ausführt
  (`script -c`, `flock -c`, `tmux new-session '…'`; `$SHELL` kann von der
  beim Verbinden bestimmten Shell abweichen), wird ebenfalls nach
  POSIX-Regeln gelesen, obwohl diese Shell nicht bestimmt wird.
- Mehrzeilige Skripte und Here-Docs werden nicht im Einzelnen analysiert,
  sondern als Ganzes bestätigt (ADR 0001).
- Was ein Programm von der Standardeingabe, aus einer Datei oder aus seiner
  Konfiguration liest, wird nicht im Einzelnen geprüft. Die Kommandozeile
  für eine entfernte Shell (`ssh host …`) wird nach POSIX-Shell-Regeln
  gelesen.
- Die Simulationsansicht („teste diese Regel gegen ein Beispielkommando")
  ist in Spec 0009 beschrieben.
- Zeitlich befristete Regeln gibt es nicht.
