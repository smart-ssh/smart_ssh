# Spec 0090 — CI-Prüfungen und Release-Gate

Status: umgesetzt
Zweck: Was die CI prüft, färbt sie auch rot. Jeder Stand der langlebigen
Branches durchläuft die Prüfungen auf Linux, Windows und macOS, dazu eine
Prüfung der Abhängigkeiten; ein Pull Request gegen `develop` läuft
schneller (§1). Ein Release entsteht nur aus
einem Commit, auf dem genau diese Prüfungen grün sind.
Bezüge: Spec 0099 (Drittlizenzen), Spec 0084 (Tauri-freie
Anwendungslogik), ADR 0028 (Ausnahme RUSTSEC-2023-0071), ADR 0083
(Entscheidungen zu blockierenden Prüfungen), ADR 0085 und ADR 0122
(plattform- und zeitunabhängige Tests).

Diese Spec fasst die früheren Specs 0035, 0089, 0091 (CI-Teil), 0093 und
0097 (Gate-Teil) zusammen.

## 1. Wann die CI läuft

- Bei jedem Pull Request und bei jedem Push auf einen der langlebigen
  Branches: `main` (die veröffentlichte Version), `develop` (die nächste
  Version), `release/*` (eine Version im Test) und `hotfix/*` (eine
  dringende Korrektur der veröffentlichten Version). Ein Commit eines
  Pull-Request-Branches läuft einmal, nicht doppelt unter denselben
  Prüfnamen.
- Zusätzlich läuft die CI jede Nacht um 02:30 UTC auf `develop` und lässt
  sich von Hand starten. Beide Läufe führen jede Prüfung aus, die auch ein
  Push auf `develop` ausführt, damit eine Prüfung, die ohne neuen Commit rot
  wird (z. B. durch eine neue Sicherheitsmeldung), innerhalb eines Tages
  auffällt.
- Ein neuer Push auf denselben Pull Request bricht dessen noch laufenden
  Lauf ab. Push-Läufe auf den langlebigen Branches sowie nächtliche und von Hand
  gestartete Läufe brechen sich gegenseitig und andere Läufe nicht ab.
- **Umfang bei Pull Requests gegen `develop`.** Ein solcher Pull Request
  führt den Test-Job nur auf Linux aus, dazu die beiden Teile der
  Browser-Tests, die Abhängigkeitsprüfung, die Android-Prüfungen und (nur
  bei Änderungen an startrelevanten Pfaden) die Prüfung der echten App. Die
  Test-Jobs für Windows und macOS laufen dort nur, wenn `Cargo.lock`, die
  `Cargo.toml` im Wurzelverzeichnis, `rust-toolchain.toml`, `.cargo/**`, ein
  `build.rs`, der CI-Workflow oder `.github/actions/**` geändert wurde. Ein
  Pull Request gegen `develop`, der nur Dokumentation ändert (`*.md`,
  `docs/**`, Issue-Vorlagen), überspringt alle Test-, Audit- und Build-Jobs.
  Pushes auf die langlebigen Branches, der nächtliche Lauf, der Lauf von Hand
  und Pull Requests gegen jeden anderen Basis-Branch (z. B. `release/*`)
  führen immer alle Prüfungen auf allen drei Betriebssystemen aus, auch bei
  reinen Dokumentationsänderungen. Ein plattformspezifischer Fehler kann
  deshalb erst im Push-Lauf auf `develop` oder im nächtlichen Lauf auffallen.
  Lässt sich der Umfang nicht ermitteln (das Skript schlägt fehl), wird der
  Lauf rot, statt Prüfungen zu überspringen; liefert es keine ausdrückliche
  Angabe „full=false“, laufen alle drei Betriebssysteme.
- Jeder Lauf endet mit einer einzigen Gesamtprüfung. Übersprungene Prüfungen
  zählen dabei als bestanden; scheitert eine Prüfung oder wird sie
  abgebrochen, ist die Gesamtprüfung rot. Ein Pull Request, der nur
  Dokumentation ändert, erhält dadurch ein grünes Ergebnis.
- Die CI baut aus einem frischen Klon ohne Secrets. Scheitert ein Schritt,
  weil etwas außerhalb dieses Repositorys fehlt, ist das ein Fehler.

## 2. Test-Job

Läuft auf Linux, Windows und macOS (bei Pull Requests gegen `develop` gemäß §1 meist nur auf Linux). Ein rotes Betriebssystem bricht die
anderen nicht ab, jedes meldet sein eigenes Ergebnis.

- **A9 — Rust.** In dieser Reihenfolge, jeder Schritt blockierend:
  Formatprüfung (`cargo fmt --all --check`), Clippy über alle Ziele mit
  Warnungen als Fehler, alle Tests des Workspace, Build des Workspace ohne
  Test-Features. Der Testschritt läuft bis zum Ende weiter, auch wenn ein
  Test-Binary scheitert, damit ein Lauf alle scheiternden Ziele zeigt. Die
  Tests laufen mit `cargo nextest` (Profil `ci`: bis zu zwei Wiederholungen,
  ein hängender Test wird nach 3 × 120 s abgebrochen und scheitert mit
  seinem Namen); Doctests laufen in einem eigenen Schritt. Der Lauf schreibt
  einen JUnit-Bericht, der je Betriebssystem als Artefakt hochgeladen wird,
  auch bei Fehlern. Ein Test, der erst bei einer Wiederholung besteht,
  lässt den Job scheitern, und seine Namen werden ausgegeben. Der
  Build ohne Test-Features fängt Produktivcode, der einen nur für Tests
  gedachten Zugang aufruft.
  `cargo-nextest` wird in der angepassten Version als fertiges Programm
  installiert, nicht aus dem Quelltext gebaut. Unterstützt die eingesetzte
  Installationsaktion die Version nicht selbst, lädt sie das Programm über
  `cargo-binstall`; die Aktion prüft dann keine eigene Prüfsumme.
  Build-Zwischenstände (Rust-Cache, Gradle-Cache) werden nur bei Läufen auf
  einem Branch geschrieben, nicht bei Pull Requests: ein Pull Request liest
  den Cache seines Basis-Branches, legt aber keinen eigenen an. So verdrängen
  Pull Requests die Caches des Basis-Branches nicht, und ein Lauf findet
  seinen Cache auch ohne vorherigen Lauf desselben Pull Requests. Ein Pull
  Request, der `Cargo.lock` ändert, baut ohne passenden Cache von Grund auf.
- **A10 — Grenzprüfung.** Die Tauri-freie Anwendungslogik (Spec 0084) hat
  in ihrem gesamten Abhängigkeitsbaum — direkt oder transitiv, normale,
  Build- und Dev-Abhängigkeiten, unter allen Features — weder Tauri noch
  ein Tauri-Paket, `wry`, `tao` oder `rfd`. Die Prüfung läuft auf allen
  drei Betriebssystemen. Lässt sich der Baum nicht ermitteln, ist der
  Schritt rot, nicht grün.
- **A11 — Drittlizenzen.** Die Liste der Drittlizenzen (Spec 0099) wird auf
  allen drei Betriebssystemen erzeugt; scheitert die Erzeugung, ist der Job
  rot.
- **A5 — Frontend.** Nach der Installation der Abhängigkeiten laufen Lint,
  Tests und Build. Ein Lint-Verstoß der Stufe „error" und ein
  fehlschlagender Test färben den Job rot; Lint-Warnungen bleiben
  Warnungen. Der Lint-Schritt prüft zuerst, dass jedes Backend-Kommando,
  das das Frontend aufruft, registriert ist.
- **A6 — Strenges TypeScript.** Das Frontend wird im strikten Modus von
  TypeScript übersetzt; das steht ausdrücklich in der Konfiguration und
  hängt nicht von der Voreinstellung des Compilers ab.

## 2a. Start der echten App

Eigener Job, nur auf Linux. Er baut die Community-App und startet sie
tatsächlich — nicht gegen ein nachgebautes Backend (Browser-Tests) und nicht
ohne Tauri (Rust-Tests). Er fängt einen Start, der seinen eigenen Zustand
fallen lässt, bevor ein Release entsteht (Issue #234: im Schlüsselbund-Modus
scheiterte jedes Kommando, das Fenster zeigte keine Server).

- **A14 — Drei Startpfade.** Je Pfad startet die App auf einem eigenen,
  vorbereiteten Datenverzeichnis, in einer Sitzung mit einem entsperrten
  Test-Schlüsselbund und einer virtuellen Anzeige:
  1. frisches Datenverzeichnis im Schlüsselbund-Modus,
  2. Aktualisierung: eine von Version 0.5.2 geschriebene Datenbank mit den
     zugehörigen Zugangsdaten im Schlüsselbund, **vor dem Start bereits
     umgewandelt**, weil die App eine Klartext-Datenbank erst nach einer
     Rückfrage im nativen Dialog umwandelt (Spec 0101, D5), die das
     Fahrzeug nicht beantworten kann (ADR 0168),
  3. Passwort-Modus: gesperrter Start, Entsperren im Fenster, Liste.
- **A15 — Was jeder Pfad prüft.** Das Fenster listet die erwarteten
  Server, und kein Kommando wird mit einem Zustands- oder Sperrfehler
  abgelehnt. Im Passwort-Modus wird vor dem Entsperren jedes Kommando
  abgelehnt und danach beantwortet. Scheitert der Start der App, der
  Treiber oder eine Erwartung, ist der Job rot; ein Pfad wird nie
  übersprungen.
- **A16 — Testdaten.** Die Fixtures enthalten ausschließlich erkennbar
  erfundene Werte, keine echten Zugangsdaten. Die Aktualisierung geht von
  einer Datei aus, die das Release selbst geschrieben hat, nicht von einer
  mit dem heutigen Code erzeugten.
- **A17 — Wann.** Auf `main`, `develop`, `release/*` und `hotfix/*` immer;
  bei einem Pull Request, wenn er den Start der App, die Anwendungslogik
  des Starts oder den Einstiegspunkt des Frontends berührt. Der Job bleibt
  kurz: ein Build, drei Starts.

## 3. Prüfung der Abhängigkeiten

Ein eigener Job, nur auf Linux (das Ergebnis hängt nicht vom
Betriebssystem ab).

- **A2 — Blockierend.** Lizenzen, Herkunft und Banne der Rust-Abhängigkeiten
  sowie bekannte Sicherheitslücken (RustSec) blockieren: Ein Verstoß und
  jede nicht ausgenommene Sicherheitslücke färben den Job rot. Hinweise
  (`unmaintained`, `unsound`) und zurückgezogene Crate-Versionen (yanked)
  bleiben sichtbare Warnungen im Protokoll und blockieren nicht. Kein
  Schritt darf seinen Fehlschlag verschlucken. Beide Prüfungen laufen auch
  für das Fuzz-Projekt von `shell-syntax` mit seinem eigenen Lockfile.
- **A12 — Erlaubte Lizenzen.** Erlaubt sind nur Lizenzen auf einer festen
  Liste (permissive Lizenzen wie MIT, Apache-2.0, BSD, ISC, Zlib, Unicode).
  GPL, AGPL und LGPL stehen nicht darauf: Ein solcher Fund ist rot und
  verlangt eine bewusste Entscheidung. MPL-2.0 ist erst nach einer
  Einzelprüfung auf die Liste gekommen, BSL-1.0 (Boost) nach einer
  Maintainer-Entscheidung (permissive, nur Windows-Zwischenabhängigkeiten).
  Jede erlaubte Lizenz muss mit GPL-3.0 kompatibel sein; das erzwingt
  `check-license-compat`.
  Die Lizenzen `blessing` und WTFPL sind nur für die gebündelte
  SQLCipher-Quelle (`sqlcipher-src`) als Einzel-Ausnahme erlaubt, nicht
  allgemein. Ebenso ist NCSA nur für `libfuzzer-sys` erlaubt, das nur das
  Fuzz-Projekt von `shell-syntax` nutzt.
  Die Liste gilt für
  Drittabhängigkeiten, nicht für die eigenen, unveröffentlichten Crates des
  Workspace. Dieselbe Liste gilt auch für die Drittlizenzen des Frontends
  (Spec 0099, A1.5).
- **A13 — Herkunft.** Rust-Abhängigkeiten kommen nur aus crates.io. Eine
  Git-Abhängigkeit oder eine andere Registry ist rot, solange sie nicht
  als begründete Ausnahme eingetragen ist (heute keine).
- **A3 — Ausnahmen.** Sicherheitshinweise werden nur an einer Stelle
  ausgenommen. Jede Ausnahme nennt das betroffene Crate, die Version, gegen
  die entschieden wurde, die Begründung und woran man erkennt, dass sie
  überholt ist. Eine stillschweigende Ausnahme gibt es nicht.
- **A4 — Überholte Ausnahmen.** Eine Ausnahme, die auf keinen aktuellen
  Befund mehr trifft (Advisory zurückgezogen, Crate nicht mehr im Baum),
  färbt den Job rot. Als Befund zählt alles, was die Prüfung ohne
  Ausnahmen meldet, Lücken **und** Hinweise. Lässt sich dieser Abgleich
  nicht durchführen, ist der Schritt rot.

## 4. Release

- **A8 — Release nur über das Gate.** Ein Release-Build (Tag `v*` oder
  manueller Start) beginnt erst, wenn die vollständigen Prüfungen aus §2
  und §3 auf genau diesem Commit grün sind. Scheitert eine davon,
  entstehen weder ein Release noch Release-Dateien. Die Prüfschritte sind
  nur an einer Stelle definiert; Pull Requests und `main` behalten ihre
  Prüfnamen.
- Das Release wird für macOS (Universal-Binary), Windows und Linux gebaut
  und als Entwurf veröffentlicht. Jedes Paket enthält die Drittlizenzen
  (Spec 0099, A2).

## 5. Grenzen

- Ein neu veröffentlichtes oder zurückgezogenes Advisory kann einen Lauf
  rot färben, ohne dass sich am Code etwas geändert hat (A2, A4). Das ist
  gewollt; die Abhilfe ist eine Aktualisierung oder eine begründete
  Änderung der Ausnahmen.
- Die wiederkehrende inhaltliche Neubewertung bestehender Ausnahmen (etwa
  bei einem Update der SSH-Bibliothek, ADR 0028) ist keine automatische
  Prüfung.
- Release-Pakete aus diesem Repository werden weder signiert noch
  notarisiert; der Release-Lauf braucht keine Secrets außer dem Zugang zum
  eigenen Repository.
- Der Start der echten App (§2a) läuft nur auf Linux. Der Start unter
  Windows und macOS (anderer Schlüsselbund, anderer Treiber) ist nicht
  abgedeckt, ebenso wenig der Pfad „Neu anfangen“, der native Dialoge
  braucht.
- Es gibt keinen zeitgesteuerten Lauf; neue Advisories fallen beim nächsten
  Lauf auf.
