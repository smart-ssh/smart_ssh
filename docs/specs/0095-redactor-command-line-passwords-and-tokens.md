# Spec 0095 — Redactor: Passwort-Argumente von Kommandozeilenprogrammen und weitere Token-Formen

Status: umgesetzt
Zweck: Der Redactor erkennt Passwörter, die als Argument gängiger Kommandozeilenprogramme übergeben werden, sowie weitere Token- und Hash-Formen. Programm, Schalter, Benutzername und Host bleiben lesbar.
Bezüge: Spec 0006 (Redaction), Spec 0078 (Zugangsdaten in URLs), Spec 0094 (Log), ADR 0069.

## 1. Passwort-Argumente

**A1.** Es wird nur der Wert redigiert; der Rest der Eingabe bleibt stehen.

- A1.1 `mysql`, `mysql5`, `mysqlsh`, `mysqlpump`, `mysqldump`, `mysqladmin`,
  `mariadb` und die `mariadb-*`-Clients (`mariadb-dump`, `mariadb-admin`, …):
  `-p<wert>` (angehängt), auch in einfachen oder doppelten
  Anführungszeichen. Ein Wert in Anführungszeichen darf einen
  Zeilenumbruch enthalten, solange der schließende Quote in der folgenden
  Zeile steht; fehlt er, bleibt der Folgetext unverändert. `--password=<wert>`
  wurde schon vorher erkannt. Formen mit Leerzeichen (`mysql -p mydb`,
  `--password mydb`) bleiben unverändert: Ohne angehängten Wert fragt der
  Client interaktiv, der folgende Wert ist der Datenbankname.
- A1.2 `sshpass -p <wert>` und `sshpass -p<wert>`.
- A1.3 `curl` mit `-u`/`--user`, getrennt oder angehängt (`-uuser:wert`),
  auch als letzter Buchstabe eines Kurzschalterblocks (`-sSu`, `-sSuuser:…`),
  gefolgt von `user:wert`, auch in Anführungszeichen: redigiert wird der Teil
  nach dem ersten `:`. `curl -u user` ohne `:` bleibt unverändert.
- A1.4 `htpasswd` mit einem Schalterblock, der `b` enthält (`-b`, `-bc`,
  `-nbB` …): Nach den Schaltern und ihren Werten (`-C <n>`, `-r <n>`) ist das
  Passwort mit `n` im Block das zweite, sonst das dritte Positionsargument.
  Was danach kommt (`> out`, `| tee`), bleibt.
- A1.5 `redis-cli -a <wert>` und `--pass <wert>`.
- A1.6 `smbclient`/`rpcclient` `-U user%wert` und `--user=user%wert`.
- A1.7 `openssl`: bei `-pass`, `-passin`, `-passout` die Form `pass:<wert>`,
  auch in Anführungszeichen (`env:`, `file:`, `fd:`, `stdin` bleiben); bei
  `-k <wert>` und `-K <wert>` (roher Hex-Schlüssel) der Wert selbst;
  `-iv <wert>` bleibt lesbar.
- A1.8 Die Regeln greifen auch mitten in Verkettungen (`&&`, `;`, `|`,
  `$(…)`) und nach `sudo`, `env VAR=x`, `command`, absoluten Pfaden
  (`/usr/bin/mysql`), mit Tab oder mehreren Leerzeichen, unabhängig von der
  Groß-/Kleinschreibung des Programmnamens.

Bei angehängten Werten ohne Trennzeichen (`-pX`, `sshpass -pX`) nimmt die
nachgelagerte Bereinigung der Platzhalter-Nachbarschaft den Schalter mit;
das wird hingenommen.

## 2. Tokens und Hashes

**A2.** Redigiert werden:

- A2.1 Twilio API-Key-SID: `SK` + 32 Hex-Zeichen als ganzes Wort.
- A2.2 SendGrid: `SG.` + 22 + `.` + 43 Zeichen aus `[A-Za-z0-9_-]`.
- A2.3 Azure-Connection-Strings: der Wert von `AccountKey=` und
  `SharedAccessKey=` bis zum nächsten `;`, Leerraum oder Anführungszeichen.
  `AccountName=` bleibt lesbar.
- A2.4 Argon2 (`$argon2id$`, `$argon2i$`, `$argon2d$` mit Parametern, Salt,
  Hash), phpass (`$P$`/`$H$` + 31 Zeichen) und Drupal 7 (`$S$` + Hash-Körper),
  wie die übrigen Crypt-Hashes. Ein `$S` ohne Hash-Körper bleibt.
- A2.5 Ein JWT ohne Präfix: drei durch `.` getrennte base64url-Teile, die
  ersten beiden beginnen mit `eyJ`.

## 3. Bereits erkannte Formen

**A6.** Diese Formen werden erkannt und bleiben es: `mssql://`,
`sqlserver://`, `oracle://`, `jdbc:`-URLs (Zugangsdaten und `password=`),
ADO-Strings `Password=…;`, `glpat-`, `sk-ant-`, `sk-proj-`, `x-api-key:`,
`Authorization: Basic`, Zugangsdaten in `https://`- und `ftp://`-URLs,
`wget --password=`.

## 3a. Schlüsselnamen und mehrwortige Werte (Issue #1951)

**A7.** Ein Schlüsselname, der ein Schlüsselwort mit Präfix und/oder Suffix
aus Buchstaben (jeder Schrift), Ziffern, `_` oder `-` enthält (`db_password=`, `clientSecret:`,
`password-file=`, `token_größe:`) oder auf `key` endet und einen geheimnistypischen Stamm hat
(`app`, `api`, `secret`, `encryption`, `signing`, `master`, `private`,
`access`; `SECRET_KEY=`, `APP_KEY=`, `ENCRYPTION_KEY=`, `SIGNING_KEY=`,
`apiKey`), gefolgt von einem optionalen schließenden Anführungszeichen und
`:` oder `=`, wird im Wert geschwärzt. Bei Namen, die erst diese Regel
erfasst (Schlüsselwort mit Suffix, `…_KEY`-Stämme), bleibt der Schlüsselname
lesbar (`SECRET_KEY=[REDACTED]`, `{"apiKey": [REDACTED]}`); bei einem
Schlüsselwort unmittelbar vor dem Trenner (`db_password=`, `clientSecret:`)
bleibt die Ausgabe der bisherigen Regel, die auch einen Teil des Namens mit
schwärzen kann. JSON-Schlüssel in
Anführungszeichen zählen mit, ebenso die Query-Parameter-Form
(`?apiKey=abc@def`). Ein bloßes `key=` und Namen ohne Geheimnis-Stamm
(`primary_key`, `sort_key`, `cache_key`, `foreign_key`, `ssh_key_path`)
bleiben unverändert.

**A8.** Ein Wert in Anführungszeichen wird bis zum schließenden Anführungszeichen
geschwärzt. Ein Wert ohne Anführungszeichen hinter einem Kennwort-Schlüssel
und `:` oder `=` wird bis zum Zeilenende geschwärzt, so dass
`passphrase: correct horse battery staple` keines der Wörter behält. Kennwort-
Schlüssel sind `password`, `passwd`, `passphrase` und die Wörter für Kennwort
und Passphrase in jeder Sprache der Schlüsselwortliste (A2), mit denselben
Schreibweisen (Akzentformen, typografischer Apostroph), auch als Teil eines
längeren Namens (`db_passphrase`). Beginnt der Wert mit einem Anführungszeichen,
zu dem es auf der Zeile kein schließendes gibt, gilt er als Wert ohne
Anführungszeichen und reicht bis zum Zeilenende. Steht der Wert erst auf der
nächsten Zeile (`password:` ⏎ `hunter2`), wird er wie bisher geschwärzt, bei
Wert ohne Anführungszeichen bis zum Ende seiner Zeile.

Ist der Wert ein YAML-Blockskalar (`|`, `|-`, `|+`, `>`, `>-`, `>+`, auch mit
Einrückungsziffer oder Kommentar), werden alle folgenden Zeilen geschwärzt, die
tiefer eingerückt sind als die Schlüsselzeile (Leerzeichen und Tabulatoren
zählen je als eine Einheit); leere Zeilen dazwischen gehören dazu, wenn danach
noch eine tiefere Zeile folgt. Die erste Zeile, die nicht tiefer eingerückt ist,
bleibt. Ein Wert reicht nie über den Zeilenumbruch oder das Ende des
Blockskalars hinaus. Als Zeilenende gelten `\n`, `\r\n` und ein einzelnes `\r`.

**A9 — Zwei Durchgänge.** Die bisherigen Regeln (A1 bis A6, Bearer/Basic,
Docker-Authentifizierung, htpasswd, netrc, URL-Zugangsdaten, das
Schlüsselwort-Muster) laufen unverändert als ein Durchgang über den Text. Die
Regeln aus A7 und A8 und die Sitzungsgeheimnisse (das sudo-Passwort) laufen als
zweiter Durchgang auf demselben Originaltext; geschwärzt wird die Vereinigung
beider. Was der erste Durchgang schwärzt, bleibt deshalb geschwärzt, was auch
immer der zweite findet: `password=a curl -u user:x http://h`,
`db_token: Bearer …` und ein netrc-Eintrag hinter einem Kennwort bleiben
wirksam, ein Text links neben einem Schlüsselwort (`xxpassword=`) ebenfalls.
Der zweite Durchgang schwärzt nur Werte; der Wert eines Namens, den erst A7
erfasst, steht auf der Zeile des Namens, ein Schlüssel auf der nächsten Zeile
gilt nie als sein Wert. Ein Schlüssel im Wert eines anderen Schlüssels behält
seinen eigenen Wert geschwärzt, auch mit mehreren Wörtern
(`{"apiKey": {"clientSecret": "a b"}}`, `secret: {db_token: x}`). Text, den
eine Regel des ersten Durchgangs unverändert zurückschreibt (Programmname und
Schalter vor einem Kommandozeilen-Passwort), wird geschwärzt, wenn er einen
solchen Wert enthält (`mysql SECRET_KEY=abc -pX db`). Der Rest einer Zeile hinter dem ersten Wort eines
Kennwort-Werts (A8) und das Token hinter `Bearer`/`Basic`/`Digest` hinter einem
beliebigen Schlüsselnamen werden ergänzt; das Token endet an `;`, `|`, `&`,
`<`, `>`, so dass ein folgendes Kommando seine eigene Regel behält. Ein
Schlüsselname, der ein Namensteil eines vom ersten Durchgang geschwärzten
Tokens ist (`…0123SECRETTAIL:` mitten in einem Hash), gilt nicht als
Schlüssel. Das Schwärzen von Terminal-Escape-Folgen (Spec 0068) gilt für beide
Durchgänge.

## 4. Sicherheitszusagen

- **A3 — Nichts wird schwächer.** Jede Eingabe, die vor dieser Spec
  redigiert wurde, wird weiter mindestens so weit redigiert.
- Neue und bestehende Regeln dürfen einander den Anker nicht nehmen
  (Anker-Diebstahl): Kombinationen, in denen mehrere Geheimnisse in einer
  Zeile stehen — Passwort-Argument neben URL-Zugangsdaten, `?password=`,
  einem Private-Key-Block oder einem `Authorization: Bearer`-JWT —, werden
  vollständig redigiert. Die Reihenfolge der Regeln ist daher Teil des
  Verhaltens.
- **A5 — Keine Fehlalarme.** Harmlose Eingaben bleiben wörtlich unverändert,
  z. B. `ssh -p 2222 host`, `mysql -u root -p mydb`, `mysql -P3306 -h db`,
  `curl -u admin https://x`, `curl -k https://x`, `sshpass -f pwfile ssh -p 2222 h`,
  `openssl enc -pass env:PW`, `htpasswd -D f user`, `scp user@host:/path .`,
  `git log -p`, `grep -p foo`, UUIDs, Git-Hashes, `SKU-12345`.
- Der Redactor wirkt nur auf Ausgaben, Log- und KI-Kontext. Die
  Filter-Engine sieht das Originalkommando; Nutzer und Oberfläche sehen es
  weiterhin unverändert.
- Die Laufzeit bleibt linear in der Eingabelänge.

## 5. Grenzen

Bewusst nicht erkannt:

- `user:pw@host` ohne Schema (zu nah an harmlosen Formen wie `scp`-Zielen,
  IPv6, Zeitangaben).
- `echo <pw> | sudo -S …`: das Geheimnis ist im Text nicht als solches
  erkennbar.
- `mysql -p <wert>` und `--password <wert>` mit Leerzeichen (auch
  `mysql -u root --password mydb`) sowie
  `ssh -p <port>`.
- Datenbank-Strings mit rohem `,`, `;` oder `"` im Passwort (bräuchte
  Prozent-Dekodierung oder URL-Parsing).
- `--password<U+00A0>wert` und andere Unicode-Leerzeichen zwischen Schalter
  und Wert: Sie gehören für die Shell zum Wort (wie auch `-pSEC<U+00A0>RET`
  ganz geschwärzt wird); die Form mit ASCII-Leerzeichen bleibt ohnehin
  unverändert.
- Bekannte Teilschwärzung (Spec 0078): `postgres://u:Secret1?x=Secret2&token=b@h/db`
  wird zu `postgres://u:Secret1?x=Secret2&[REDACTED]`; ein Test hält den
  Ausgang fest.
- Solaris-Crypt-Formen (`$sha1$`, `$md5$`).
- Ein generischer Hoch-Entropie-Fallback.
- Schlüsselnamen (A7): Eine Zeile mit einem Namen, der kein Schlüsselwort
  enthält und nicht auf `key` mit einem der genannten Stämme endet
  (`token_value` ist erfasst, `credential_blob` nicht), bleibt unverändert.
  Ein Name mit einem Schlüsselwort darin wird auch dann geschwärzt, wenn es
  kein Geheimnis ist (`tokenizer=…`).
- Mehrwortige Werte (A8): Der Wert endet am Zeilenende, nicht an einem
  Trenner; `--password=x --host=h` schwärzt auch `--host=h`. Ein Wert in
  Anführungszeichen, der über einen Zeilenumbruch reicht, wird nur bis zum
  Zeilenende geschwärzt.
- Blockskalare (A8): Die Schlüsselzeile muss `|`/`>` unmittelbar als Wert
  tragen. Die Live-Ausgabe (Spec 0106) hält die
  Schlüsselzeile eines offenen Blockskalars im Kontext; ist der Rumpf länger als
  256 KB, endet die Live-Anzeige dieses Stroms, das Ergebnis im Chat bleibt
  vollständig geschwärzt.
- Arrays (A7): Bei einem Schlüssel mit einem Array als Wert
  (`"apiKey": ["a", "b"]`) wird nur das erste Element geschwärzt; die weiteren
  Elemente bleiben lesbar, wie bei der bisherigen Regelliste.
- Verschachtelte Schlüssel (A7, A8): Ein weiterer Schlüssel im Wert eines
  anderen wird nur gesucht, wenn dieser Wert höchstens 4 KB lang ist. Bei
  minifiziertem JSON über 4 KB behalten die Werte späterer Schlüssel mit
  mehreren Wörtern ihre hinteren Wörter im Klartext, wie bei der bisherigen
  Regelliste. Je Zeile wird solcher Aufwand (die erneut durchsuchten Werte plus
  ein fester Betrag je gefundenem Schlüssel) nur bis zu einer Grenze
  betrieben, die mit der Länge der Zeile wächst (höchstens 32 KB), gezählt vom
  Zeilenanfang (unabhängig von den Zeilen davor, in der Live-Anzeige wie im
  Ergebnis); ist sie aufgebraucht, wird der Rest der Zeile des Schlüssels
  vollständig ersetzt, auch weitere Schlüssel dahinter (lieber zu viel als zu
  wenig). Eine sehr kurze Zeile mit mehreren Schlüsseln kann dadurch ab einem
  späteren Schlüssel bis zum Zeilenende ersetzt werden.
- Ein Schlüsselname mit Wortteil vor `key` (`apiKey`, `SECRET_KEY`), der
  unmittelbar an einen schon ersetzten Schlüsselwort-Wert anschließt, verliert
  seinen Präfix; sein Wert bleibt dann sichtbar. Ebenso bei einem
  Namenspräfix von mehr als 64 Zeichen vor dem Schlüsselwort. Beides bleibt wie
  bei der bisherigen Regelliste.
- Ein Schlüsselwort-Name, dessen Wert die bisherige Regel schon schwärzt, behält
  deren Ausgabe (`clientSecret: x` → `[REDACTED]`); nur ergänzende Teile
  (Rest der Zeile, Token hinter einem Schema, Blockskalar-Rumpf) kommen aus A8/A9.

## 6. Abnahmefälle

Jeder Fall läuft über den Redactor; Geheimnis `Geheim-0095`.

- **T1 mysql-Familie:** `mysql -pGeheim-0095 -u root`, `mysql -p'Geheim-0095'`,
  `mysql -p"Geheim 0095"`, `mysqldump -u r -pGeheim-0095 db`,
  `mariadb -pGeheim-0095`, `/usr/bin/mysql -pGeheim-0095`,
  `sudo -u x mysql -pGeheim-0095`, `MYSQL -pGeheim-0095` → kein Treffer;
  `mysql`, `-u root` und `db` bleiben.
- **T2 sshpass:** `-p Geheim-0095` und `-pGeheim-0095` → kein Treffer;
  `ssh host` bleibt.
- **T3 curl:** `curl -u admin:Geheim-0095 https://x`, `--user`, `-sSu`,
  `-uadmin:…`, `-u 'admin:Geheim 0095'` → kein Treffer; `admin` bleibt.
- **T4 htpasswd:** `htpasswd -b f user Geheim-0095`,
  `htpasswd -nbB user Geheim-0095 > out`, `htpasswd -bB -C 12 f user Geheim-0095`
  → kein Treffer; `user`, `out`, `12` bleiben.
- **T5 redis/smb/openssl:** `redis-cli -a …`, `smbclient -U user%…`,
  `openssl enc -pass pass:…`, `openssl rsa -passin pass:…`,
  `openssl enc -k …`, `sshpass -p 'Geheim 0095' ssh h` → kein Treffer.
- **T6 Verkettung:** hinter `&&`, in `$(…)`, nach `env LANG=C`, mit Tab oder
  mehreren Leerzeichen → kein Treffer.
- **T7 Tokens:** Twilio-SID, SendGrid-Key, `AccountKey=`, `SharedAccessKey=` →
  kein Treffer; `AccountName=` bleibt.
- **T8 Hashes:** Argon2id-, Argon2i-, phpass-`$P$`- und `$H$`-Hash in einer
  `/etc/shadow`-artigen Zeile → Hash ersetzt, Benutzername bleibt.
- **T9 JWT:** ein JWT ohne Präfix in einer Textzeile und in einem JSON-Wert →
  ersetzt.
- **T10 Ausgabe:** dieselben Formen in stdout und stderr eines
  Kommando-Ergebnisses → kein Treffer.
- **T11 Anker-Diebstahl:** Kombinationen mehrerer Geheimnisse in einer Zeile
  (siehe §4) → kein Geheimnis im Ergebnis.
- **T12 Keine Fehlalarme:** die Beispiele aus A5 und weitere harmlose
  Formen (`mysql -P 3306 -h db`, `mysql --password mydb`,
  `openssl enc -pass file:/k`, ein Git-Hash, `eyJ` allein) → unverändert.
- **T15 Bereits erkannte Formen:** je ein Fall je Eintrag aus §3 → kein
  Treffer.
