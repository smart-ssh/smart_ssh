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
- **Allow-Regeln gleichen genauer ab als Deny- und Confirm-Regeln:**
  - Ein *Allow-Regex* muss den **ganzen** Kommando-Teil treffen (als stünde
    `^(?:…)$` darum). `ls` trifft nur `ls`, nicht `ls -la` und nicht
    `rm -r /srv/tools`; `ls( .*)?` trifft beides.
  - In einem *Allow-Glob* steht ein `*`, das nicht das letzte Zeichen des
    Musters ist, für genau **ein** Argument, und `?` sowie jede Zeichenklasse für ein Zeichen, nie für
    Leerraum und nie für Zeichen, die die Shell auslegt (Anführungszeichen,
    `$`, Backtick, `\`, Klammern, Klammer-/Glob-Zeichen, `;`, `&`, `|`, `<`,
    `>`, `~`, `#`, `!`, `^`, und am Wortanfang `=` und `%`): Ein solches Wort
    würde nach der Expansion für mehrere oder andere Wörter stehen und führt
    zur Bestätigung. Das gilt auch für ein Pfadsegment, das ein `..` wieder
    entfernt (`/var/log/*/../x`). Entfernt ein `..` den ersten Teil eines relativen
    Worts (auch `ok/../ok/f`; bei `--file=/../x`: `--file=` ist ein Optionspräfix, kein Verzeichnis), führt das
    ebenfalls zur Bestätigung. `systemctl * nginx` trifft `systemctl restart nginx`, aber nicht
    `systemctl restart foo nginx`; `find . -name * -print` trifft nicht
    `find . -name x -delete -print`. Ein `*` am Ende des Musters deckt alle
    restlichen Argumente (`git log *` trifft `git log --oneline -5`). Für
    pfadförmige Globs gilt das zusätzlich zur `/`-Regel (Spec 0060).
  - *Deny-* und *Confirm-Regeln* treffen unverändert alles, was sie bisher
    trafen (unverankerter Regex, `*` überquert Leerraum). Hard-Blacklist und
    Risikoeinstufung sind unverändert.
  - Gespeicherte Regeln werden nicht umgeschrieben: Ein Kommando, das eine
    Allow-Regel nicht mehr trifft, wird zur Bestätigung vorgelegt (nie
    verweigert oder automatisch ausgeführt). Wer mehr abdecken will, setzt ein
    `*` ans Ende bzw. `.*` in den Regex.
- **Aktion:**
  - *Allow* macht ein Kommando automatisch ausführbar.
  - *Confirm* erzwingt die Bestätigung, auch wenn eine Allow-Regel passt.
  - *Deny* blockiert das Kommando vollständig.
- **Geltungsbereich:** *Global* (gilt immer), *Server* (ein bestimmter Server)
  oder *Tag* (alle Server mit diesem Tag, z. B. `production`). Eine Regel für
  einen nicht existierenden Server wird beim Speichern abgelehnt (Spec 0009,
  Abschnitt 2).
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

Ein vom Nutzer bearbeitetes Kommando wird mit denselben Lesezugriffen
ausgewertet wie ein neuer Vorschlag (Abschnitt 5). Sind die Regeln nicht
ladbar, lässt sich der Server nicht lesen oder nicht mehr finden, oder ändern
sich seine Tags während der Auswertung, läuft das bearbeitete Kommando nicht:
Der Klick auf „Ausführen“ ersetzt diese Prüfung nicht. Nutzer und KI erhalten
einen Hinweis mit dem Grund (`EDIT_RULES_UNAVAILABLE` bzw.
`EDIT_SERVER_DATA_UNAVAILABLE`, jeweils mit eigenem Text auf der Karte), dass das Kommando erneut vorgeschlagen
werden kann; er wird wie eine blockierte Bearbeitung festgehalten. Das gilt
auch für die Vorschau des Textes nach einer Umwandlung. Ein `Deny` blockiert
weiter, jedes andere `Confirm` gilt durch den Klick als bestätigt. Der lokale
Pseudo-Server hat keine gespeicherte Zeile und läuft weiter.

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

   `&>` ist nur für einen Teil der erlaubten Shells ein einziger Operator.
   Andere (z. B. `dash`, `posh`) lesen ein `&`, das das Kommando in den
   Hintergrund schickt, und danach ein neues Kommando mit einer Umleitung.
   Folgen auf `&>ziel` (auch `&>>ziel`) weitere Wörter, gelten deshalb beide
   Lesarten: Das Kommando ist mindestens `Confirm`, und die Wörter hinter dem
   Ziel werden zusätzlich als eigenes Teilkommando geprüft und angezeigt;
   Deny-Regeln, Hard-Blacklist und Risikoeinstufung gelten auch dafür, das
   strengere Ergebnis gewinnt (`ls &>/dev/null rm x` trifft eine Deny-Regel
   für `rm *`). Folgt nur ein Trenner, das Ende oder eine weitere Umleitung
   (`ls &>/dev/null; pwd`, `ls &>/dev/null 2>&1`), führt keine der Lesarten
   mehr aus, und es bleibt beim Ergebnis nach den Regeln oben.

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
   Zeichen, ebenso Leerraum außerhalb von ASCII, unsichtbare
   Formatzeichen und leer dargestellte Zeichen (U+2800, U+FFFC,
   U+1BCA0–U+1BCA3, U+16FE4, U+1D159), als sichtbares Escape (`\r`, `\u200b`), nie als
   Zeilenumbruch. Solange das Feld solche Escapes enthält, steht darunter ein Hinweis; er
   verschwindet, sobald keine dieser Escapes mehr im Feld stehen. Bleibt das
   Feld unverändert, läuft das Original. Gelangt später ein verstecktes Zeichen
   ins Feld (etwa durch Einfügen), zeigt die Karte unter dem Feld das bearbeitete
   Kommando mit sichtbaren Escapes und einem Text, dass es versteckte Zeichen
   enthält; ein Screenreader bekommt den Text, sobald er erscheint. Solange das
   bearbeitete Kommando ein solches Zeichen oder einen Escape enthält, der vom
   vorgeschlagenen Kommando stammt, ist „Ausführen“ gesperrt und der Text sagt,
   was zu entfernen ist; „Ablehnen“ geht immer. Vom Nutzer getippte Escapes sind
   gewöhnlicher Text, außer sie sind gleich einem Escape des vorgeschlagenen
   Kommandos. Das Feld ändert getippten oder eingefügten Text nie selbst; ein
   bearbeitetes Kommando ohne solche Zeichen wird so gesendet, wie es im Feld steht.
   Den Pfad einer Lese- oder Schreibaktion für eine entfernte Datei zeigt die
   Bestätigungskarte genauso mit sichtbaren Escapes, getrennt vom Titel in Normalschreibung
   (Groß-/Kleinschreibung und Leerzeichen bleiben erhalten, Schreibrichtung
   links nach rechts); ausgeführt wird der ursprüngliche Pfad.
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

   Für `git` gilt das nicht: Ein Programm, das `git` wegen einer Option
   (`--upload-pack`, `--receive-pack`, `rebase --exec`, `grep -O…`, …),
   einer Einstellung (`-c core.sshCommand=…`, `-c alias.x=…`,
   `clone -c …`, `config core.pager …`), einer Umgebungsvariablen
   (`GIT_SSH_COMMAND=…`) oder eines Remote-Helfers (`ext::…`) startet,
   braucht eine eigene Allow-Regel. Eine Regel wie `git pull *` nennt nur
   `git`; passt keine Regel auf das gestartete Programm, bleibt es bei
   mindestens `Confirm`. Das gilt auch für `git submodule foreach …` und
   `git bisect run …`, und auch, wenn ein anderes Programm dieses `git`
   ausführt (`ssh host git …`). Mit `Allow "git rebase *"` und
   `Allow "make *"` läuft `git rebase -x 'make test' main` automatisch.
   Ein Alias ohne `!` zählt als `git`-Kommando mit diesen Argumenten.
   Kann eine Expansion den Namen einer solchen Option oder Einstellung noch
   ändern (`git pull --up$X=…`), oder nimmt `git` seine eigenen Programme
   aus einem angegebenen Verzeichnis (`--exec-path=…`), ist der Aufruf
   ebenfalls mindestens `Confirm`.

   Dasselbe gilt für drei weitere Fälle, in denen die Regel des Aufrufs das
   gestartete Programm nicht nennt:

   - Das Kommando von `find … -exec`, `-execdir`, `-ok` und `-okdir`: Mit
     `Allow "find /srv *"` allein fragt `find /srv -exec ls {} +` nach, mit
     `Allow "ls *"` dazu läuft es automatisch. `find -delete` startet kein
     Programm und bleibt wie oben beschrieben.
   - Ein Programm, das `ssh` wegen einer Option auf dem Rechner startet, auf
     dem es selbst läuft: `ProxyCommand`, `LocalCommand`,
     `KnownHostsCommand` und `XAuthLocation` hinter `-o`, in jeder
     Schreibweise, die `ssh` annimmt. `LocalCommand` zählt auch ohne
     `PermitLocalCommand`, weil das in der Konfigurationsdatei stehen kann;
     der Wert `none` startet nichts. Für das entfernte Kommando
     (`ssh host kommando`, `RemoteCommand`) entscheidet weiter die Regel des
     `ssh`-Aufrufs.
   - Ein Programm hinter `--ssh` oder `--client` von `mosh`, auch wenn die
     Option hinter dem Host steht. Mit `--local` gilt es auch für `--server`
     und das Kommando, weil dann alles auf demselben Rechner läuft; sonst
     entscheidet für beide die Regel des `mosh`-Aufrufs.

   Bei `ssh` ist außerdem mindestens `Confirm` nötig, wenn Einstellungen oder
   Code aus einer Datei kommen, die der Filter nicht kennt: eine andere
   Konfigurationsdatei (`-F datei`, außer `none`, `/dev/null` und
   `/etc/ssh/ssh_config`), eine Bibliothek (`-I`, `PKCS11Provider`,
   `SecurityKeyProvider`), `Match` und `Include` als Option, ebenso bei
   Shell-Sonderzeichen in `ProxyJump`/`-J` oder, neben einem lokalen Programm,
   in Host und Benutzer. Kann bei `find`, `git` oder `ssh` erst die Shell aus
   einer Expansion eine solche Option machen (`find . -ex$X …`,
   `find . {-exec,…}`, `ssh -o "$X" …`) oder ein Wort in mehrere zerlegen
   (`$IFS`, `$_`), ist der Aufruf ebenfalls mindestens `Confirm`. Eine
   Variable als Startpfad oder Wert (`find $DIR -name "$X"`) ändert nichts.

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

   Wann eine Shell oder ein Interpreter sein Programm von der
   Standardeingabe liest, erkennt der Filter in den folgenden Schreibweisen und
   verlangt dafür mindestens `Confirm`: den Optionsbuchstaben für die
   Standardeingabe (`-s`) in jedem Optionsbündel der Shell, auch mit `+`
   (`bash +s`, `bash -xs`); den interaktiven Modus von Python (`-i`, allein
   und im Bündel: `python3 -i`, `python3 -iu`), Node (`-i`,
   `--interactive`) und PHP (`-a`); `csh -t` und `csh -i`; den Debugger von Perl
   (`perl -d`) und Python-Module, die Befehle von der Standardeingabe lesen
   (z. B. `python3 -m pdb`, `-m code`, `-m asyncio`, `-m sqlite3`, auch als
   Untermodul wie `-m asyncio.__main__`); und einen Pfad, der die Standardeingabe
   benennt (`-`, `/dev/stdin`, `/dev/fd/N`, `/proc/…/fd/N`), auch bei
   `source` und `.`. Ein Pfad wird allein als Text normalisiert, ohne
   Dateisystemzugriff: Mehrfach-Schrägstriche und `.` fallen weg, `..`
   entfernt die Komponente davor (`//dev/./stdin`, `/dev/fd/../stdin`). Es
   zählt auch der Pfad, wie er geschrieben ist (ein `..` hinter
   `/dev/fd/` bleibt Standardeingabe). Ein relatives Wort mit führendem
   `..` kann zur Wurzel führen, ebenso `/proc/<pid>/root` und
   `/proc/<pid>/cwd`; die Auflösung beginnt dort neu an der Wurzel.
   Ein führendes `~`, `~name`, `$HOME` oder `${HOME}` steht für ein
   beliebiges Verzeichnis: Das Wort zählt, wenn der Rest ab der Wurzel oder
   als Ende eines dieser Namen die Standardeingabe benennt (`~/dev/stdin`,
   `~/stdin`, `~name/fd/0`, `$HOME/0`), als Ende nur mit `stdin` oder einer
   Deskriptornummer am Schluss. Ein Skriptwort oder Optionswert, das nur aus
   dem Home-Verzeichnis besteht (`~`, `"$HOME"`), zählt ebenfalls, da sein
   Wert unbekannt ist. Auch ein `root` oder `cwd` dahinter führt
   zur Wurzel (`~/self/root/dev/stdin`). Dieselbe Bedingung am Ende gilt
   hinter einer führenden Expansion oder `**`: `bash "$APP_DIR/deploy.sh"`
   behält seine Entscheidung, `"$DIR/stdin"` und `"$DIR/0"` zählen. Ein
   Skriptwort in Anführungszeichen, das nur aus einer Expansion besteht oder
   hinter einer führenden Expansion oder einem Home-Präfix auf eine solche
   endet (`bash "$SCRIPT"`, `"$D/x$V"`), zählt. Hat das letzte Teilstück eine
   ausgeschriebene Endung (`"$DIR/$name.sh"`), kann es keiner dieser Namen
   sein und zählt nicht.

   Unabhängig davon verlangt der Filter `Confirm`, sobald eine Option, ein
   Optionswert, das Skriptwort oder das Code-Wort hinter `-c` etwas enthält, das die Shell in mehrere
   Wörter zerlegen kann, gleich an welcher Stelle im Wort: eine Expansion oder
   Substitution ohne doppelte Anführungszeichen (auch `$HOME`), `$@`,
   `${a[@]}` und `${!name}` auch darin, und jede `{` ohne
   Anführungszeichen, weil sie eine Klammerliste wie `{a,b}` öffnen kann (nur
   das Wort `{}` allein zählt nicht). Ein Optionswort (beginnt mit `-` oder `+`) zählt mit jeder
   Expansion, auch in Anführungszeichen (`"-$X"`), und eine vorangestellte
   Substitution ändert daran nichts, auch nicht für die Substitutionen hinter
   dem Programmnamen. Ebenso zählt ein Optionswert, der nur aus einer
   Expansion in Anführungszeichen besteht (`python3 -W "$X" x.py`,
   `bash -o "$X" x.sh`), da sein Wert die Standardeingabe benennen kann. So
   fragen `bash $HOME/deploy.sh`, `bash scripts/$NAME`, `. $NVM_DIR/nvm.sh`
   und `bash --rcfile=$F x.sh`. In Optionen und Optionswerten zählt auch ein
   Platzhalter ohne Anführungszeichen; im Skriptwort gilt für Platzhalter die
   Regel unten. Ebenso zählt ein Python-Modulname hinter `-m`, der eine
   Expansion oder einen Platzhalter enthält, auch in Anführungszeichen. Die
   Argumente eines Skripts oder Moduls zählen dabei nicht (`bash x.sh
   $DIR/file`, `python3 -m venv "$DIR"`); ein ausgeschriebener Name der
   Standardeingabe unter ihnen zählt wie bisher. Hinter einem Python-Modul
   sind auch die Optionen dessen Argumente (`python3 -m pytest -i`,
   `-W "$X"`); was dort schon als Option gefragt hat (eine unbekannte lange
   Option, `-c`), fragt weiterhin. Ausnahme sind die Module, die eine
   Skriptdatei ausführen (`cProfile`, `profile`, `trace`): Ihre Wörter bis
   einschließlich des Skripts werden wie ein Skriptwort gelesen
   (`python3 -m cProfile /dev/std*`), der Wert einer bekannten Option nur
   darauf, ob die Shell ihn zerlegen kann.
   Bekannte Grenze: Hinter einem festen Verzeichnisnamen in Anführungszeichen
   (`"scripts/$NAME"`) zählt das Wort nicht, obwohl der Filter den Wert nicht
   kennt und er mit `..` aus dem Verzeichnis herausführen kann; `/dev/"$NAME"`
   zählt. Ein führendes `--` bei
   `source` und `.` beendet deren Optionen. Ein
   Skriptpfad mit Platzhaltern (`*`, `?`, `[…]`, `{a,b}`, erweiterte Muster
   wie `@(a|b)`), der für einen dieser Namen stehen kann (`/dev/std*`,
   `/dev/fd/[0-9]`, `/proc/*/task/*/fd/0`, `[[:digit:]]`, ein Ausdruck
   wie `$x` im Muster), zählt ebenfalls als Standardeingabe. Eine Komponente
   mit Platzhalter, die für `..` stehen kann (`.*`, `.?`, `.[.]`, `@(..)`),
   gilt als unbekanntes Verzeichnis, das auch aus den davorliegenden
   herausführen kann (`/tmp/.*/dev/stdin`). Ein Muster, dessen
   Klammer-Expansion zu groß wäre, und ein überlanges Wort zählen ebenfalls,
   eine `[…]`-Klammer steht für beliebige Zeichen (welche davon in
   Anführungszeichen stehen, wird nicht unterschieden), und eine Komponente mit
   unvollständiger `[…]`-Klammer kann für jeden Namen stehen. Der Aufwand dieser Prüfung ist außerdem je Kommando insgesamt
   begrenzt; ist die Grenze erreicht, zählen die weiteren Wörter als
   Standardeingabe. So hält kein Kommando unterhalb des Längenlimits die
   Auswertung damit auf. Nicht erkannt wird ein relativer Name, der erst aus einem
   bestimmten Arbeitsverzeichnis zur Standardeingabe führt (`bash dev/stdin`):
   Das Arbeitsverzeichnis kennt der Filter nicht. Steht zusätzlich
   Code in einem Argument (`python3 -i -c "…"`), wird dieser Code wie sonst
   als eigenes Kommando geprüft (ein `Deny` darauf bleibt `Deny`), und der
   Aufruf braucht mindestens `Confirm`. Ein Here-String für einen solchen
   Aufruf einer Shell wird wie bei den übrigen Schreibweisen geprüft.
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

   - **Anzeige-Layout (nur Anzeige).** Für die lesbare Darstellung eines
     Kommandos (eine unabhängige Anweisung pro Zeile, z. B. in der
     Aktionskarte) bietet die Engine eine reine Lesefunktion. Sie teilt den
     **Originaltext** an denselben Top-Level-Trennern wie die Zerlegung
     oben (`;`, `&&`, `||`, Hintergrund-`&`, Zeilenumbruch), nicht an `|`/`|&`
     und nicht am `&` der nicht schreibenden Formen `&>/dev/null`,
     `2>&1`, `>&2`. Schreibende `&>`/`&>>`/`>&` (z. B. `&>datei`,
     `>&datei`) und `<&` (`cat <&3`) sind dagegen ein Fall für `None`. Jede Zeile ist der
     unveränderte, getrimmte Ausschnitt des Originals, dazu der Trenner, der
     ihr folgte (kein Trenner bei Zeilenumbruch und letzter Zeile; ein
     abschließendes `;`/`&` bleibt erhalten). Nie wird in Quotes, `$(…)`,
     Backticks, `<(…)` oder `${…}` hineingeteilt. Es gibt kein Layout
     (`None`), wenn die Zerlegung oben kein Ergebnis liefert (leer, Here-Doc,
     komplexes `bash -c`, Steuerzeichen, unausgeglichene Quotes/Klammern),
     wenn der Befehl unsichtbare Unicode-Zeichen (auch U+2800, U+FFFC, U+1BCA0–U+1BCA3, U+16FE4 und U+1D159), Unicode-Leerraum, Bidi-Steuerzeichen oder ANSI-C-Quoting mit Escapes enthält, wenn der Lexer Escapes, Zeilenfortsetzungen, Kommentare oder eine
     ungültige `${…}`-Substitution meldet, wenn der kanonische Text vom
     Original abweicht, wenn die erlaubten Shells
     ein Teilkommando verschieden lesen (Wörter hinter `&>ziel`, Punkt 1; eine
     ungequotete Klammer in einem Argument), wenn ein leeres Teilkommando entstünde (`;;`) oder
     wenn nur eine Zeile herauskäme. Die Zeilen decken sich mit der Zerlegung
     der Engine: wird jede Zeile weiter zerlegt, entstehen genau deren
     Teilkommandos. Das Layout ist reine Anzeige: es fließt in keine
     Entscheidung ein und ändert weder Regeln noch Auswertung.

## 5. Auswertungskontext und Auswertung

Eine Auswertung bekommt das Kommando und einen Kontext: den Server, auf dem
es laufen soll, und dessen Tags. Aus dem Kontext ergibt sich, welche Regeln
gelten (Global immer, Server und Tag nur bei Übereinstimmung).

Die Tags eines Servers liest die App für jede Aktion neu aus dem Profilspeicher.
Schlägt das fehl, gelten die beim Verbinden gemerkten Tags, und eine Aktion, die
sonst automatisch liefe, verlangt eine Bestätigung
(`FILTER_SERVER_TAGS_UNAVAILABLE`); ein `Deny` bleibt `Deny`. Dasselbe gilt,
wenn der Server nicht mehr gespeichert ist (er wurde gelöscht, solange die
Sitzung offen war: seine Server-Regeln sind mit ihm gelöscht). Die Zeile wird
vor und nach der Auswertung gelesen; fehlt sie bei einer der beiden Lesungen,
wird bestätigt. Zeile und Tags kommen bei jeder Lesung aus einer einzigen
konsistenten Sicht des Speichers: eine gleichzeitige Änderung oder ein Löschen
kann nicht zwischen beide fallen, sodass nie eine Zeile ohne ihre Tags
ausgewertet wird. Weichen die Tags der zweiten Lesung von denen der ersten ab
(Tags und Regeln wurden gleichzeitig geändert), gilt das wie ein nicht
lesbarer Server: Bestätigung statt automatischer Ausführung; ein `Deny` bleibt
`Deny`. Nur der lokale Pseudo-Server hat keine Zeile und behält die
Verbindungs-Tags ohne Bestätigung.

Dieselbe Prüfung läuft noch zweimal vor einer automatischen Ausführung: nach
einer eventuell wartenden KI-Zweitmeinung und ein letztes Mal unmittelbar vor
dem Senden, nachdem die Aktion auf den Befehlsplatz und die Verbindung (bzw.
den SFTP-Kanal) gewartet hat und diese hält. Ist der Server dann nicht mehr
lesbar (gelöscht) oder haben sich seine Tags gegenüber der Auswertung geändert,
wird nichts gesendet; die Aktion wird nicht automatisch ausgeführt, sondern wie
eine Eskalation nach der Zweitmeinung zur Bestätigung
(`FILTER_SERVER_TAGS_UNAVAILABLE`, vor dem Ereignis registriert, auch für MCP).
Das gilt für jede Aktion, die automatisch laufen könnte. Die Prüfung verschärft
nur: `Confirm` und `Deny` bleiben, und ein Stopp der automatischen Ausführung
hat Vorrang (keine Bestätigung). Hat die Zweitmeinung selbst eskaliert, gilt
deren Code. Ohne Änderung am Server ändert sich nichts. Eine vom Nutzer
bestätigte Aktion wird nicht erneut geprüft.

Beim Verbinden bestimmt die App einmal, welche Shell die Kommandos der
Sitzung ausführt: über ein festes internes Kommando, das nicht durch den
Filter läuft, oder, beim lokalen Pseudo-Server, über dessen Transport
(`sh -c` unter Unix, `cmd /S /C` unter Windows). Nur unter `sh`, `bash`, `dash`,
`ksh`, `ash` (auch BusyBox), `mksh` und `posh` darf ein Kommando automatisch
laufen. Unter jeder anderen Shell
(zsh, fish, csh, `cmd.exe`, PowerShell, …), und wenn sich die Shell nicht
bestimmen lässt, verlangt ein Kommando, das sonst automatisch liefe, eine
Bestätigung (`FILTER_SHELL_NOT_POSIX_REQUIRES_CONFIRM`); ein `Deny` bleibt
`Deny`. Das Lesen und Schreiben von Dateien läuft über SFTP und ist davon
nicht betroffen (ein Schreiben über das hinterlegte Sudo-Passwort verlangt
ohnehin immer eine Bestätigung). Bei einer Wiederverbindung wird die Shell
der neuen Verbindung erneut bestimmt.

Ein von der KI vorgeschlagenes Kommando läuft nur auf der Art von Login-Shell,
unter der darüber entschieden wurde: Ändert sich die Art bis zum Start (etwa
nach einer Wiederverbindung), oder ist keine bekannt, läuft das Kommando nicht,
und das Ergebnis nennt den Grund und bittet darum, es erneut anzufordern. Das
gilt für automatische Läufe, bestätigte und bearbeitete Kommandos (Spec 0018).

Auch ein bearbeitetes Kommando wird mit den aktuellen Tags des Servers
ausgewertet, die vor und nach der Auswertung gelesen werden; Abschnitt 3.4
beschreibt, wann es deshalb nicht läuft.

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
| 11 | Kommando über dem Längenlimit (in Bytes) | Confirm; Deny, wenn eine Deny-Regel greift | Schutz vor Verschleierung durch sehr lange Eingaben, Deny gewinnt |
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
  aus (Spec 0038, „Umwandlung ausgehender Texte“). Nennt die Umwandlung zu
  einem Befehl eine **Vorschau** (der Text mit allen anzeigbaren Ersetzungen,
  z. B. einem Pfad), wertet der Kern Original und Vorschau mit denselben
  Regeln, demselben Kontext und derselben Eskalationskette aus; es gilt die
  strengere Entscheidung. Ein Treffer der Vorschau auf eine Deny-Regel lehnt
  ab, ein Fund der Vorschau (Geheimnis-Pfad, `sftp-server`, rotes Risiko)
  verlangt Bestätigung mit dem üblichen Code (ebenso im Regelvorschlag-Hinweis und in der Erklärung der Bestätigung; das Risiko-Badge zeigt je Achse die höhere Stufe, Spec 0038). Die Vorschau senkt nie die
  Entscheidung des Originals. Beim Senden wird die Vorschau mit dem dann
  aktuellen Server-Bezug (Gruppe, Tags) erneut ermittelt; weicht sie von
  der ausgewerteten ab (etwa weil der Server nach der Entscheidung in eine
  andere Gruppe verschoben oder gelöscht wurde), wird nichts gesendet und
  die KI erhält eine Meldung ohne den Text. Ein umgewandelter Befehl wird
  danach nur noch gegen die Hard-Blacklist geprüft; ein Treffer lehnt ab.
  Die vollständige Regel steht in Spec 0038, „Bindung des Sendens“.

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
