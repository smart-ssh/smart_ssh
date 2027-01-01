# Spec 0005 — SSH-Verbindungsmodul

Status: umgesetzt
Zweck: Wie Smart SSH eine Verbindung zu einem Server aufbaut (auch über Jump-Hosts), dessen Host-Key prüft und über dieselbe Verbindung einzelne Kommandos, ein interaktives Terminal und Dateizugriffe bedient.
Bezüge: Spec 0003 (Server-Profile, Anmeldearten, Jump-Host-Feld), Spec 0002 (Filter-Engine), Spec 0007 (Sitzung, Host-Key-Abfrage im Ablauf), Spec 0020 (SFTP), Spec 0027 (Abbruch), Spec 0043 (Ausgabegrenzen), Spec 0069 (Fehlerarten, Zeitgrenzen), Spec 0076 (Schlüsseldatei), Spec 0100 (Host-Key-Dialog per Tastatur), ADR 0007, ADR 0012, ADR 0110.

## 1. Ziel und Betriebsarten

Eine Verbindung wird einmal aufgebaut und dann auf zwei Arten genutzt:

- **Einzelkommando.** Ein Kommando läuft in einem eigenen Kanal, Standardausgabe,
  Fehlerausgabe und Exit-Code werden eingesammelt. Das ist der Weg für alles,
  was die KI vorschlägt: jedes Kommando wird einzeln geprüft (Spec 0002) und
  bestätigt (Spec 0007), bevor es hier ankommt.
- **Interaktives Terminal.** Eine Shell mit Pseudo-Terminal für das
  Terminal-Panel. Hier tippt der Nutzer selbst; die Filter-Engine prüft diese
  Eingaben nicht, weil kein Vorschlag einer KI dazwischen liegt.

Beide Arten (und der Dateizugriff, Spec 0020) laufen als getrennte Kanäle über
**dieselbe** offene Verbindung; ein Kommando löst keinen neuen
Verbindungsaufbau aus. Je geöffnetem Server-Tab gibt es genau eine Verbindung
(kein Teilen zwischen Tabs).

## 2. Austauschbarkeit

Alles oberhalb des Transports (Filter-Engine, Risiko-Einstufung, Bestätigung,
KI-Anbindung) kennt nur die abstrakte Schnittstelle „Kommando ausführen,
Shell öffnen, Dateien lesen/schreiben, trennen". Der lokale Pseudo-Server
(Spec 0032) hängt an derselben Schnittstelle und durchläuft deshalb dieselben
Prüfungen. Die Host-Key-Ablage ist ebenfalls austauschbar; die Verbindungslogik
hängt nicht an ihrem Speicherort.

## 3. Keine externe SSH-Installation nötig

Smart SSH bringt seinen SSH-Client mit. Ein installiertes OpenSSH oder
`libssh` ist weder nötig noch wird es benutzt; das Verhalten ist auf Windows,
macOS und Linux gleich. Ein SSH-Agent des Systems wird nur für die Anmeldeart
„Agent" befragt (Spec 0003). Hält der Agent mehrere Identitäten, probiert
Smart SSH sie in der Reihenfolge des Agents der Reihe nach durch, bis der Server
eine akzeptiert; die Anmeldung endet mit dem ersten Treffer. Wird keine
akzeptiert, schlägt die Anmeldung fehl. Trennt der Server vorher (etwa wegen
`MaxAuthTries`), endet sie mit diesem Verbindungsfehler. Ein Zertifikat im
Agent wird als Zertifikat angeboten (der Agent signiert), sodass auch Server
anmelden, die nur der Zertifizierungsstelle vertrauen.

## 4. Betriebsarten im Einzelnen

**4.1 Einzelkommando.** Ergebnis ist Standardausgabe, Fehlerausgabe und der
Exit-Code. Beendet sich der Kanal ohne Exit-Code (etwa nach einem Abbruch,
Spec 0027), bleibt der Exit-Code leer; das ist kein Fehler. Der Server
bestätigt oder lehnt den Start des Kommandos ab; eine Ablehnung scheitert sofort
mit „Befehlsausführung nicht verfügbar“, ohne zu warten. Ein Kommando ohne
Eingabedaten bekommt gleich nach der Bestätigung das Ende der Standardeingabe
(wie `ssh host cmd </dev/null`), damit ein Programm, das von der Eingabe liest
(`cat`, ein erzwungener SFTP-Server), endet statt zu hängen.

**4.2 Eingabe über Standardeingabe.** Ein Kommando kann Eingabedaten
mitbekommen, die sofort nach dem Start geschrieben werden und danach den Kanal
für die Eingabe schließen. Das nutzt die Sudo-Passwort-Funktion (Spec 0018),
weil ein Einzelkommando kein Terminal hat.

**4.3 Ausgabegrenze.** Die eingesammelte Ausgabe je Kommando ist auf 2 MiB
begrenzt. Wird die Grenze erreicht, wird der Kanal geschlossen, die Ausgabe
endet mit dem Hinweis `[Output truncated: exceeded limit]`, und das Ergebnis
ist als abgeschnitten gekennzeichnet (Spec 0043).

**4.4 Interaktives Terminal.** Die Shell wird mit Terminal-Typ `xterm-256color`
geöffnet, die Größe wird beim Öffnen übergeben und kann später geändert werden.
Gelesen wird ein freier Datenstrom; Ende des Kanals meldet sich als leere
Antwort, danach gilt die Sitzung als getrennt (Spec 0017). Der Server
bestätigt oder lehnt die Shell ab; bei einer Ablehnung scheitert das Öffnen
sofort mit „Shell nicht verfügbar“, ein Schließen des Kanals vor der Antwort
meldet „Sitzung verloren“. Antwortet der Server nicht innerhalb von
30 Sekunden, scheitert das Öffnen mit „Zeitüberschreitung“. Das Limit gilt je
Anfrage (Terminal-Anfrage und Shell-Anfrage zusammen können 60 Sekunden
dauern) und ebenso für eine Kommando- und eine SFTP-Anfrage; für das Öffnen
des Dateikanals gilt zusätzlich das engere Limit aus Spec 0057 §10 (10
Sekunden). Ausgabe und Exit-Status, die der Server vor seiner Antwort einer
Shell- oder Kommando-Anfrage sendet, gehen nicht verloren, sondern kommen nach
der Bestätigung in der gesendeten Reihenfolge an; sendet er davor mehr als
1 MiB (oder mehr als 1024 Meldungen), scheitert die Anfrage mit
„Kanalfehler“. Das Ende der Ausgabe (EOF) vor der Antwort beendet das Warten
nicht: Der Server kann danach noch antworten, und das EOF kommt nach der
Bestätigung an der gesendeten Stelle an. Nur ein Schließen des Kanals vor der
Antwort meldet „Sitzung verloren“; sendet der Server EOF und danach nichts,
endet das Warten nach den 30 Sekunden mit „Zeitüberschreitung“. Die Ausgabe der
Terminal-Anfrage und der Shell-Anfrage zählt gegen dieselbe Grenze. Bei der
SFTP-Anfrage, auch bei SFTP über ein Kommando, wird solche Ausgabe verworfen,
weil ein SFTP-Server erst nach dem Init des Clients spricht (ADR 0173).

**4.5 Trennen.** Trennen schließt die Verbindung samt aller Kanäle. Ein Fehler
dabei lässt die Sitzung trotzdem als beendet gelten.

## 5. Jump-Hosts

Hat ein Server im Profil einen Jump-Host (Spec 0003), wird die Kette vom
äußersten Jump-Host bis zum Ziel aufgelöst und in dieser Reihenfolge
verbunden:

- Zum ersten Hop gibt es eine TCP-Verbindung. Jeder weitere Hop wird durch
  einen Tunnel-Kanal der vorherigen Verbindung erreicht, darüber läuft ein
  eigener SSH-Handshake. Es entsteht kein weiterer TCP-Socket vom eigenen
  Rechner aus.
- Jeder Hop meldet sich mit der **eigenen** Anmeldeart und den eigenen
  Zugangsdaten an; nichts von einem Hop wird an einen anderen weitergereicht.
- Jeder Hop hat eine **eigene** Host-Key-Prüfung (Abschnitt 6). Ein
  unbekannter Schlüssel auf der Bastion wird ebenso einzeln abgefragt wie
  der des Ziels.
- Eine Kette, die auf sich selbst zurückführt, endet vor jedem Netzwerkzugriff
  mit dem Fehler „Jump-Host-Zyklus". Ein Jump-Host, der nicht mehr gefunden
  wird, endet mit einem Verbindungsfehler, der ihn nennt.
- Verweigert eine Bastion die Weiterleitung zum nächsten Hop (z. B. wegen
  `AllowTcpForwarding no`), gilt der Schritt als gescheitert **an der
  Bastion**: Verbindungsprotokoll und Fehlermeldung nennen die Bastion als
  verweigernden Hop. Schlägt dagegen das Erreichen des Ziels fehl
  (unauflösbarer Host, geschlossener Port), nennt der Fehler weiterhin den
  Ziel-Hop.
- Der lokale Pseudo-Server kann kein Jump-Host sein (Spec 0032).

Befehle, Dateizugriffe und das Terminal laufen auf dem **letzten** Hop; die
Zwischenverbindungen bleiben so lange offen wie die Sitzung.

## 6. Host-Key-Prüfung (Trust on First Use)

Smart SSH akzeptiert **nie** einen unbekannten oder geänderten Host-Key
von selbst.

**6.1 Ablauf.** Der Schlüssel wird während des Handshakes geprüft, **bevor** die
Anmeldung beginnt: Zugangsdaten gehen nie an einen Server, dessen Schlüssel
nicht bestätigt ist. Das Ergebnis ist eines von drei:

- **Bekannt.** Der gespeicherte Schlüssel für diesen Host, diesen Port und diesen
  Schlüsselalgorithmus stimmt überein; der Aufbau läuft ohne Rückfrage weiter.
- **Unbekannt.** Für Host und Port ist noch gar kein Schlüssel gespeichert,
  in keinem Algorithmus. Der Aufbau hält an, der Nutzer sieht Host:Port und den
  Fingerprint und entscheidet. Erst mit „Vertrauen" wird der Schlüssel
  gespeichert und der Aufbau von vorn wiederholt; bei einer Kette folgt für
  jeden weiteren unbekannten Hop eine eigene Abfrage.
- **Geändert.** Für Host, Port und Algorithmus ist ein anderer Schlüssel
  gespeichert, oder für Host und Port sind nur Schlüssel anderer Algorithmen
  gespeichert. Das ist ein harter Stopp mit eigener, deutlich strengerer
  Warnung (Abschnitt 6.3). Ein bekannter Host bekommt nie die Abfrage
  „Unbekannt".

Sind für Host und Port schon Schlüssel gespeichert, bietet die App deren
Algorithmen beim Aushandeln zuerst an (in der sonst üblichen Reihenfolge,
der veraltete `ssh-rsa` bleibt hinten, Abschnitt 7b). Ein Server, der den
bekannten Schlüssel noch hat, legt deshalb diesen vor und nicht einen anderen
Typ. Die Reihenfolge entscheidet nie über das Vertrauen.

**6.2 Fingerprint und Schlüsseltyp.** Der Fingerprint wird als `SHA256:` mit
Base64 angezeigt, wie ihn `ssh-keygen -l` und OpenSSH-Clients ausgeben, sodass
er sich mit einer Angabe des Server-Betreibers vergleichen lässt. Beide
Abfragen zeigen zusätzlich den Schlüsseltyp (z. B. `ssh-ed25519`), damit der
Nutzer Host:Port, Fingerprint und Typ gegen eine Quelle außerhalb der
Verbindung halten kann. Lässt sich der Typ nicht lesen, entfällt die Zeile.
Diese Typ-Zeile ist rein anzeigend; die Entscheidung folgt allein Abschnitt 6.1. Präsentiert
der Server ein Host-Zertifikat, zählt der darin enthaltene Schlüssel.

**6.3 Dialog.**

- *Unbekannt:* Überschrift „Unbekannter Host", Host:Port, Fingerprint,
  Schlüsseltyp, Schaltflächen „Ablehnen" und „Vertrauen".
- *Geändert:* rot gestalteter Warndialog „Host-Schlüssel geändert" mit dem
  Hinweis auf einen möglichen Man-in-the-Middle-Angriff und der
  Gegenüberstellung „Bekannt" und „Jetzt angeboten". Sind für den Host nur
  Schlüssel anderer Algorithmen gespeichert, steht unter „Bekannt" jeder davon
  mit Typ und Fingerprint; Schaltflächen
  „Verbindung abbrechen" und „Trotzdem vertrauen". Der Anfangsfokus liegt auf
  der ablehnenden Schaltfläche; Escape lehnt ab (Spec 0100).

**6.4 Entscheidung.**

- „Ablehnen"/„Verbindung abbrechen", Escape und eine ungelöste Abfrage nach
  einer Stunde gelten als Ablehnung. Die Verbindung wird
  nicht aufgebaut, der Schlüssel nicht gespeichert; der Fehler trägt den Code
  `SSH_HOST_KEY_NOT_TRUSTED` bzw. beim Ablauf die Meldung „Die Host-Key-Abfrage
  für host:port ist abgelaufen. Die Verbindung wurde nicht aufgebaut, dem
  Schlüssel wird nicht vertraut."
- „Vertrauen" speichert den Schlüssel. Bei „geändert" ersetzt der neue Schlüssel
  den alten desselben Algorithmus, sodass der alte, womöglich kompromittierte
  Schlüssel nicht weiter gilt. Schlüssel anderer Algorithmen desselben Hosts
  bleiben nebeneinander bestehen. Ein Schlüssel eines neuen Algorithmus für
  einen bekannten Host kommt nur über „Trotzdem vertrauen" in diesem
  Warndialog hinzu.
- Gespeichert wird nur, wenn die bekannten Schlüssel beim Speichern noch das
  ergeben, was der Dialog gezeigt hat; sonst wird erneut gefragt bzw. erneut
  getestet (Spec 0100, A11).

**6.5 Wo die Abfrage erscheint.** Dieselbe Abfrage erscheint bei jedem
Verbindungsaufbau: aus der Serverliste, bei „Verbindung testen" im Server-Formular
(nach „Vertrauen" wird erneut getestet) und für eine von einem externen
MCP-Client ausgelöste Verbindung (Spec 0028). Sie steht über der Oberfläche,
auch wenn gerade ein anderer Tab aktiv ist. Ein Neuladen der Oberfläche
während der Abfrage lässt die wartende Verbindung nicht verschwinden: sie
bleibt als „wartet auf Host-Key" in der Sitzungsliste (Spec 0017).

**6.6 Ablage.** Bekannte Schlüssel liegen dauerhaft in einer Datei im
App-Datenverzeichnis, je Eintrag Host, Port und Schlüssel, getrennt nach
Algorithmus. Host und Port gelten so, wie sie im Profil stehen; es gibt keine
Zuordnung zwischen verschiedenen Schreibweisen oder Aliasen desselben Servers.
Unter Unix ist die Datei nur für den Besitzer lesbar. Sie wird atomar
geschrieben; ein Schreibfehler bei „Vertrauen" bricht die Verbindung ab, statt
den Schlüssel nur für diese Sitzung zu merken. Eine nicht lesbare oder defekte
Datei verhindert den App-Start mit einer Fehlermeldung; sie wird nie
stillschweigend durch eine leere ersetzt.

Das Server-Formular zeigt die für Host und Port gespeicherten Schlüssel
(Algorithmus und Fingerprint) schreibgeschützt an.

## 7. Fehler und Zeitgrenzen

Ein Verbindungsfehler trägt eine Kategorie, damit die Oberfläche eine
verständliche Meldung zeigen kann (Texte und Codes: Spec 0069, Spec 0024):

| Kategorie | Bedeutung |
|---|---|
| Verbindung fehlgeschlagen | allgemeiner Fehler beim Aufbau |
| Verbindung abgelehnt | Port zu oder kein SSH-Dienst dort |
| Host nicht gefunden | Name nicht auflösbar |
| Host nicht erreichbar | keine Route |
| Verbindung beendet | Gegenseite hat den Aufbau abgebrochen |
| Anmeldung fehlgeschlagen | Server hat die Zugangsdaten abgelehnt |
| Host-Key abgelehnt | siehe Abschnitt 6 |
| Zeitüberschreitung | eine Zeitgrenze (unten) ist abgelaufen |
| Jump-Host-Zyklus | siehe Abschnitt 5 |
| Kein gemeinsamer Algorithmus | siehe Abschnitt 7b |
| Zugangsdaten nicht auflösbar | Eintrag fehlt oder ist ungültig |
| Secret-Speicher nicht erreichbar | der Speicher der Zugangsdaten hat nicht geantwortet (Spec 0098, Spec 0101) |
| Kanalfehler | Fehler bei einem Kommando, einer Shell oder einem Dateizugriff |
| Shell nicht verfügbar | der Server lehnt die Shell-Anfrage ab (z. B. erzwungener SFTP-Zugang) |
| Befehlsausführung nicht verfügbar | der Server lehnt die Kommando-Anfrage ab |
| Sitzung verloren | eine bereits aufgebaute Verbindung ist abgerissen |
| fehlende Rechte | Dateizugriff ohne die nötigen Rechte (Spec 0020) |

Je Hop gilt eine Zeitgrenze von 10 Sekunden für Verbindung und Handshake und
60 Sekunden für die Anmeldung. Um den gesamten Versuch liegt ein
Sicherheitsnetz, das mit der Zahl der Hops wächst. Auf die Antwort des Servers
auf eine Terminal-, Shell-, Kommando- oder SFTP-Anfrage wartet die Sitzung je
Anfrage höchstens 30 Sekunden (Abschnitt 4.4). Das Warten auf eine
Host-Key-Entscheidung zählt nicht dazu und kann nie als „vertraut"
enden. Scheitert das Lesen von Zugangsdaten in einer Kette, nennt die Meldung den
betroffenen Hop als `Benutzer@Host:Port`.

Jeder Schritt des Aufbaus (Namensauflösung, TCP-Verbindung, Tunnel, Handshake,
Host-Key-Prüfung, Anmeldung, Sitzung bereit) wird mit Dauer und Ergebnis in ein
Schritt-Protokoll geschrieben, das im Fehlerfall und beim Verbindungstest
zugeklappt unter der Meldung steht (ADR 0110). Es enthält keine
Zugangsdaten, nur die Art der Anmeldung, und geht nie in die Log-Datei oder den
Diagnose-Export.

## 7a. Interaktive und mehrstufige Anmeldung

Die Anmeldung an einem Hop kennt neben Schlüssel, Agent und Passwort das
Verfahren `keyboard-interactive` (Zwei-Faktor-Codes, PAM-Abfragen) und
mehrstufige Anmeldungen, bei denen der Server eine Methode nur als Teilerfolg
annimmt und weitere verlangt (etwa `publickey` und danach
`keyboard-interactive`, oder die umgekehrte Reihenfolge).

- **Ablauf.** Die zuerst verwendete Methode ergibt sich aus dem Profil. Meldet
  der Server einen Teilerfolg, werden die danach angebotenen Methoden der Reihe
  nach versucht. Jeder Versuch und jede Abfragerunde steht im Schritt-Protokoll
  (Methode, Nummer der Runde, Texte der Abfrage, Teilerfolg, noch angebotene
  Methoden).
- **Abfragen.** Bei `keyboard-interactive` schickt der Server beliebig viele
  Runden mit je null oder mehr Eingabefeldern (mit oder ohne Anzeige der
  Eingabe). Die Antworten kommen vom Nutzer; die Texte der Abfrage stammen vom
  Server und werden nur als Text angezeigt, nie als Anweisung gedeutet.
- **Gespeichertes Passwort.** Hat das Profil ein gespeichertes Passwort und
  bietet der Server `password` nicht an, wohl aber `keyboard-interactive`,
  beantwortet das gespeicherte Passwort einmal ein einzelnes Eingabefeld ohne
  Anzeige. Alles andere wird dem Nutzer vorgelegt. Das Passwort wird nie an
  eine Abfrage mit sichtbarer Eingabe oder mit mehreren Feldern gesendet.
- **Keine Antwortmöglichkeit.** Gibt es keinen Weg, eine Abfrage zu
  beantworten, oder bricht der Nutzer ab, endet der Versuch als „Anmeldung
  fehlgeschlagen"; die Meldung nennt die vom Server noch angebotenen Methoden.
  Antwortet der Nutzer 5 Minuten lang nicht, gilt das als Abbruch. Ein Aufbau
  ohne Nutzer (automatischer Wiederaufbau, Verbindungstest) hat keinen solchen
  Weg und fragt nie.
- **Anmeldedialog.** Verlangt der Server bei einem vom Nutzer ausgelösten
  Verbindungsaufbau eine Eingabe, öffnet die App einen Dialog „Anmeldung bei
  {Hop}" (Hop als `Benutzer@Host:Port`, bei mehreren Hops der Hop, der fragt).
  Er zeigt Name und Hinweistext des Servers als reinen Text (kein HTML, kein
  Markdown), je Abfrage ein Feld — verdeckt, wenn der Server keine Anzeige der
  Eingabe wünscht — und den Hinweis, dass die Angaben nur zur Anmeldung dienen
  und nicht gespeichert werden. Der Fokus liegt im ersten Feld; Enter sendet die
  Antworten, Escape und „Abbrechen" brechen die Anmeldung ab (Fehler wie bei
  fehlender Antwortmöglichkeit, keine weitere Abfrage). Eine weitere Runde oder
  ein weiterer Hop öffnet den Dialog erneut mit den neuen Abfragen. Die
  Antworten werden einmal gesendet, nicht im Zustand der Oberfläche gehalten
  und nach dem Senden aus den Feldern gelöscht. Fragen mehrere Verbindungsaufbauten gleichzeitig, werden ihre Dialoge
  nacheinander in der Reihenfolge des Eintreffens gezeigt; der offene Dialog wird
  nie ersetzt, und der nächste öffnet sich erst, wenn der vorige beantwortet oder
  abgebrochen ist (Fokus im ersten Feld). Endet eine wartende Abfrage (Frist,
  abgebrochener Aufbau), verschwindet sie aus der Warteschlange. Wird der Aufbau abgebrochen
  oder läuft die Frist ab, schließt sich der Dialog von selbst.
- **Grenzen.** Höchstens 10 Abfragerunden je Methode und 3 Teilerfolge je Hop;
  danach endet die Anmeldung als fehlgeschlagen. Die Zeitgrenze von 60 Sekunden
  für die Anmeldung (Abschnitt 7) ruht, solange auf den Nutzer gewartet wird.
- **Geheimnisse.** Antworten und Passwörter stehen weder im Schritt-Protokoll
  noch in Logs oder Fehlermeldungen.

## 7b. Veraltete Algorithmen

Die App verbindet sich auch mit älteren Servern und Geräten, die nur
veraltete Algorithmen sprechen.

- Angeboten werden zuerst immer die aktuellen Algorithmen; veraltete stehen
  ausschließlich dahinter. Ein moderner Server handelt deshalb nie einen
  veralteten Algorithmus aus.
- Als veraltet gelten: die Schlüsselaustausche `diffie-hellman-group14-sha1`,
  `diffie-hellman-group-exchange-sha1` und `diffie-hellman-group1-sha1`, der
  Host-Key- und Anmelde-Signaturalgorithmus `ssh-rsa` (RSA mit SHA-1), die
  CBC-Verschlüsselungen (`aes128-cbc`, `aes192-cbc`, `aes256-cbc`,
  `3des-cbc`) und die MACs `hmac-sha1` und `hmac-sha1-etm@openssh.com`.
  Dasselbe gilt für jeden Hop einer Kette.
- Wird mit dem Server ein veralteter Algorithmus ausgehandelt, oder
  unterstützt er die strikte Schlüsselaustausch-Erweiterung nicht
  (Schutz vor dem Terrapin-Angriff), bleibt die Verbindung bestehen. Die
  Oberfläche zeigt einen Hinweis, der die Algorithmen nennt und rät, die
  SSH-Software des Servers zu aktualisieren; bei einer Kette nennt er den
  betroffenen Hop. Im Schritt-Protokoll (Spec 0112) steht je betroffenem Hop
  ein Schritt „Veraltete Algorithmen“ mit Status `warning` und den Namen.
  Wird ein Anmeldeschlüssel mit `ssh-rsa` signiert, zählt auch das dazu.
- Es gibt keine Einstellung, die einen Server mit veralteten Algorithmen
  ablehnt oder den Hinweis unterdrückt.
- Gibt es für den Schlüsselaustausch, den Host-Key, die Verschlüsselung oder
  den MAC keinen gemeinsamen Algorithmus, scheitert die Verbindung vor dem
  Senden von Zugangsdaten mit dem Code `SSH_NO_COMMON_ALGORITHM`. Die Meldung
  nennt Hop, Art und die Angebote des Servers.

## 8. Prüfbarkeit

Die Zusagen dieser Spec sind ohne echtes Netzwerk prüfbar: Auflösung und
Zirkelerkennung der Jump-Host-Kette, die Entscheidungslogik „bekannt /
unbekannt / geändert" und die Abbildung der Fehlerkategorien laufen gegen
Ersatzimplementierungen des Transports und der Host-Key-Ablage. Echte
Protokolltests (Einzelkommando, Terminal, Dateizugriff, Kette mit mehreren
Hops, Host-Key-Abfrage je Hop, Abbruch eines nie endenden Kommandos) laufen in
einer eigenen Testsuite gegen einen im Testprozess gestarteten SSH-Server; ein
Docker-Container oder ein externer Server ist dafür nicht nötig.

## 9. Sicherheitszusagen

- Kein unbekannter und kein geänderter Host-Key wird ohne ausdrückliche
  Entscheidung des Nutzers vertraut; Zeitablauf, Abbruch, Escape und
  Tab-Schließen sind Ablehnung.
- Zugangsdaten werden erst gesendet, nachdem der Schlüssel des jeweiligen Hops
  bekannt oder bestätigt ist.
- Ein geänderter Schlüssel wird nie wie ein unbekannter behandelt: eigener
  Dialog, kein „Vertrauen"-Standard, Fokus auf Ablehnen. Das gilt auch für
  einen Schlüssel eines anderen Algorithmus bei einem bekannten Host.
- Jeder Hop einer Kette wird einzeln geprüft; ein bestätigter Hop macht den
  nächsten nicht vertrauenswürdig.
- Ein Fehler im Fehlerpfad (Schreibfehler der Ablage, unlesbarer Schlüssel
  des Servers) endet als Fehler der Verbindung, nie als stilles „vertraut".
- Veraltete Algorithmen werden bei jeder Verbindung und jedem Hop angeboten,
  aber stets strikt hinter allen aktuellen (§7b). Weil die Reihenfolge des
  Clients entscheidet, werden sie nur ausgehandelt, wenn der Server keinen
  aktuellen Algorithmus anbietet. Jeder ausgehandelte veraltete Algorithmus
  und ein fehlender strikter Schlüsselaustausch werden dem Nutzer als Warnung
  gezeigt, ohne die Verbindung abzulehnen.
- Die App fordert weder X11-, Agent- noch Port-Weiterleitung an und lehnt
  jeden Kanal ab, den der Server von sich aus öffnet (X11, Agent,
  weitergeleiteter Port, Socket, Sitzung); der Server erhält eine
  Ablehnung („administrativ verboten"), gleich wie viele Kanäle er
  nacheinander öffnet. Shell, Kommandos, Dateizugriff und Jump-Hosts laufen
  unverändert weiter.
- Das Schritt-Protokoll beobachtet nur; keine Vertrauens- oder
  Anmeldeentscheidung hängt an ihm.

## 10. Grenzen

- **Kein automatischer Wiederaufbau.** Reißt die Verbindung ab, schlagen
  Kommandos und Dateizugriffe mit „Sitzung verloren" fehl. Der Tab zeigt
  „getrennt", sobald das Terminal endet; ohne geöffnetes Terminal bleibt der
  Statusquadrat auf „verbunden", bis der Tab geschlossen wird (Spec 0017). Der
  Nutzer schließt den Tab und verbindet neu.
- **Keine geteilten Verbindungen.** Ein Server-Tab hat seine eigene Verbindung;
  mehrere Tabs zum selben Server oder ein Pool werden nicht angeboten.
- **Abbruch ohne Garantie.** Das Schließen eines Kommando-Kanals beendet nur
  das lokale Warten, nicht den Prozess auf dem Server (Spec 0027).
- **Host-Key-Ablage ohne Austauschformat.** Die vertrauten Schlüssel liegen
  in der verschlüsselten Datenbank (Spec 0101), nicht in einer
  `known_hosts`-Datei; es gibt keinen Import oder Export der Schlüssel.
