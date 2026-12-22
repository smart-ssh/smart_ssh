# Spec 0019 — Häufigere Notiz-Vorschläge mit Änderungs-Vorschau

Status: umgesetzt
Zweck: Die KI schlägt Notiz-Aktualisierungen schon während der Sitzung vor,
und jeder Vorschlag zeigt vor der Bestätigung, was sich an der Notiz
ändert.
Bezüge: Spec 0003 (Notizen, Bestätigungspflicht), Spec 0009
(Farbpalette), Spec 0010 (Vorschlag beim Beenden), Spec 0023
(Ziel-Kennzeichnung), Spec 0030 (Diff in der Historie).

## 1. Überblick

Ein Notiz-Vorschlag der KI enthält immer den vollständigen neuen Notiztext
und wird nie automatisch übernommen (Spec 0003). Diese Spec regelt zwei
Dinge: wie oft die KI vorschlagen soll (Abschnitt 2) und wie der Nutzer die
Änderung vor der Bestätigung sieht (Abschnitte 3 und 4).

## 2. Instruktion an die KI

Die KI wird angehalten, während der **gesamten** Sitzung auf dauerhafte
Fakten zu achten, die künftigen Sitzungen Erkundungs-Kommandos ersparen und
Fehler verhindern, und dafür eine Notiz-Aktualisierung vorzuschlagen, bei
Bedarf mehrfach pro Sitzung und nicht erst am Ende, sobald sich ein
dauerhafter Fakt als neu oder geändert zeigt. Für bloße Ereignisse
(„nginx neu gestartet“) schlägt sie nichts vor. Sie soll nichts
wiederholen, was schon in den Notizen steht.

### 2.1 Notiz-Format

Dieselbe Beschreibung gilt für den System-Prompt, die Anregung beim
Verbindungsende, die Beschreibung des Notiz-Werkzeugs und die Anweisung zum
Zusammenfassen einer großen Notiz, in Deutsch und Englisch je nach
Sprache der Oberfläche. Server- und Gruppen-Notizen folgen demselben
Format (Gruppen: Fakten, die für alle Server der Gruppe gelten).

- Feste Abschnitte in dieser Reihenfolge, leere entfallen: Constraints,
  Platform, Services, Paths (nie Werte von Geheimnissen), Runtime &
  Network, Quirks & Workarounds, Conventions & Users, Scripts & Aliases,
  Recent changes.
- Recent changes: höchstens 5 einzeilige Einträge `YYYY-MM-DD <dauerhafte
  Änderung>`, neueste zuerst, der älteste fällt weg; nur Änderungen mit
  dauerhafter Wirkung.
- Ein Fakt pro Zeile, knapp im Stil `key: value`. Ein geänderter Fakt wird
  an Ort und Stelle aktualisiert. Widerspricht eine Beobachtung der Notiz,
  gilt die Beobachtung. Eine vom Nutzer geschriebene Constraint ändert oder
  entfernt die KI nicht selbst, sie fragt.
- Nie gespeichert werden: Geheimnis-Werte, flüchtiger Zustand, rohe
  Kommandoausgaben, Routine-Aktionen, Fakten, die ein naheliegendes Kommando
  verrät und die die vorgeschlagenen Kommandos nicht ändern (außer
  Plattform-Fakten), Spekulation.
- Die ganze Notiz bleibt unter 7.500 Zeichen; darüber entfällt zuerst
  Recent changes, dann die am wenigsten nützlichen Quirks, nie Constraints.
- Verlässt sich eine destruktive Aktion auf einen Notiz-Fakt, den die
  Sitzung noch nicht bestätigt hat, prüft die KI ihn vorher mit einem
  günstigen, lesenden Kommando.

### 2.2 Änderungsregeln für eine bestehende Notiz

Bei der Aktualisierung einer bestehenden Notiz (Server- und Gruppen-Notiz)
steht in System-Prompt, Anregung beim Verbindungsende und Beschreibung des
Notiz-Werkzeugs (Deutsch und Englisch), dass die KI nur das wirklich
Betroffene ändert, damit die Vorschau nur echte Änderungen zeigt:

- Sie geht von der aktuellen Notiz aus und übernimmt jede Zeile, die noch
  stimmt, Zeichen für Zeichen, auch Leerzeilen, Überschriften, Listenzeichen
  und Einrückung.
- Reihenfolge der Zeilen und Abschnitte bleibt; eine Zeile wird nur
  verschoben, wenn ihre Position sonst falsch oder irreführend wäre.
- Ein geänderter Fakt wird innerhalb seiner Zeile geändert, der Rest der
  Zeile bleibt. Ein neuer Fakt kommt in den Abschnitt, in den er gehört; eine
  Zeile entfällt nur, wenn sie falsch oder veraltet ist oder wenn eine
  Regel aus 2.1 es verlangt (Geheimnis-Werte, Längengrenze, höchstens 5 Recent changes).
- Sonst korrekte Zeilen werden nicht umformuliert, umformatiert, übersetzt,
  sortiert oder verschmolzen.
- Eine bestehende Notiz in einem anderen Format wird nicht migriert und
  behält ihre Struktur; neue Fakten kommen dorthin, wo sie in diese Struktur
  passen. Nur die Abschnittsliste und der Zeilenstil aus 2.1 gelten für eine neue oder leere Notiz und für die
  ausdrückliche Zusammenfassung einer großen Notiz (Spec 0057); diese
  Anweisung enthält die Änderungsregeln nicht, denn sie soll umschreiben.
  Die übrigen Regeln aus 2.1 (keine Geheimnisse, Längengrenze, Nutzer-Constraints
  unverändert, lesende Prüfung vor destruktiven Aktionen) gelten für jede Notiz.
- Die KI bekommt gespeicherte Notizen mit `&amp;`, `&lt;`, `&gt;` für `&`, `<`, `>`
  und schreibt stets die Zeichen selbst zurück.

Format und Änderungsregeln sind reine Führung der KI. Die App prüft, verwirft oder kürzt
Vorschläge deswegen nicht; Schwärzung, Bestätigung und der Hinweis auf
große Notizen (Spec 0057) bleiben unverändert.

Es gibt keine feste Mindestgröße für einen Vorschlag. Ob eine Änderung
sinnvoll ist, entscheidet die KI nach dieser Instruktion; jeder Vorschlag
bleibt bestätigungspflichtig.

## 3. Grundlage der Vorschau

- Die KI liefert nur den neuen Notiztext, keinen Diff und keine
  Zusammenfassung der Änderung. Die Vorschau entsteht aus dem **aktuell
  gespeicherten** Inhalt des Ziels, nicht aus einer Selbstauskunft der KI.
- Die App liest den gespeicherten Inhalt des aufgelösten Ziels (Server
  oder Gruppe) in dem Moment, in dem sie den Vorschlag anzeigt. Das gilt
  für Vorschläge im Chat und für den Vorschlag beim Beenden (Spec 0010)
  gleichermaßen.
- Lässt sich das Ziel nicht auflösen (z. B. Server inzwischen gelöscht)
  oder ist die bisherige Notiz leer, zeigt die Vorschau den neuen Inhalt
  ohne Hervorhebung. Ein Fehler entsteht dadurch nicht.

## 4. Darstellung der Vorschau

- Zeilenbasierter Vergleich zwischen bisherigem und neuem Inhalt.
- **Kurz:** Nur geänderte Zeilen werden gezeigt, unveränderte entfallen.
  Hinzugefügte Zeilen sind grün, entfernte rot und durchgestrichen, in der
  Palette aus Spec 0009.
- **Geänderte Zeile:** Eine entfernte und eine hinzugefügte Zeile, die sich
  ähneln (mindestens etwa die Hälfte der Zeichen ohne Leerraum ist
  gemeinsam), erscheinen als **eine** Zeile. Unveränderte Teile haben die
  normale Textfarbe, entfernte Teile sind rot und durchgestrichen
  (`<del>`), hinzugefügte grün und unterstrichen (`<ins>`). Verglichen wird nach Wörtern
  und Satzzeichen; ein ersetztes Wort wird zeichengenau verglichen, wenn
  beide Wörter höchstens 32 Zeichen lang sind, keines in einer Zeichenfolge
  ohne Leerraum liegt, die wie ein Schlüssel, Hash oder eine Base64-/Hex-Folge
  aussieht (ein Wort ab 12 Zeichen mit Buchstaben und Ziffern gemischt, ein
  Wort ab 7 Zeichen, dessen Zeichen zu mindestens zwei Dritteln Hex-Ziffern
  sind (auch eine lange Zahl), oder mehrere durch
  Trennzeichen verbundene Hex-Stücke (drei, bei nur Ziffern vier) wie bei Fingerabdruck, MAC-Adresse,
  UUID), oder die Escape-Syntax enthält (Backslash-Escape `\x41`/`\u00e9`/`\u{e9}`,
  Zeichenverweis `&#233;`/`&#xE9;`, Prozent-Escape `%41`/`%u0041`; erkannt wird die
  Syntax, nicht die Ziffern, auch ein einzelnes `\u00e9`), die Hälfte seiner Zeichen gemeinsam ist und der Unterschied höchstens
  drei getrennte Stellen hat (`port: 80` → `port: 8080`
  markiert nur die hinzugefügten Zeichen, `webserver01` → `webserver02` nur
  die Ziffer), sonst (auch bei längeren Wörtern) als ganzes Wort entfernt und hinzugefügt. Die
  gemeinsamen Zeichen eines solchen Wortes zählen für die Ähnlichkeit der
  Zeile mit, die gemeinsamen Trennzeichen innerhalb einer schlüsselartigen
  Folge dagegen nicht, und entfernte oder hinzugefügte Trennzeichen einer solchen Folge zählen als Unterschied mit; Akzente bleiben bei ihrem Buchstaben. Mehrere geänderte
  Zeilen eines Blocks werden je mit ihrer eigenen alten Version gepaart.
  Unähnliche Zeilen bleiben getrennte entfernte und hinzugefügte Zeilen.
- **Verschobene Zeile:** Eine Zeile, die unverändert nur ihre Position
  wechselt, erscheint einmal an der neuen Position mit der Marke
  „verschoben" und ihrer alten und neuen Zeilennummer; eine verschobene und
  leicht geänderte Zeile zeigt Marke und Hervorhebung. Leere und mehrfach
  vorkommende identische Zeilen gelten nie als verschoben.
- Die Einträge folgen der Reihenfolge des neuen Textes, entfernte Zeilen
  stehen, wo sie waren. Die Zeilennummer ist die im neuen Text, bei
  entfernten Zeilen die im alten.
- Die Vorschau verbirgt keine Änderung: Auch ein Unterschied nur im Leerraum
  (am Anfang, am Ende oder innen) ist sichtbar, und jede entfernte,
  hinzugefügte oder verschobene Zeile erscheint genau einmal. Im Zweifel
  zeigt sie getrennte Zeilen. Ob zwei Zeilen ähnlich sind, entscheidet der
  Vergleich nach Wörtern (bei ersetzten kurzen Wörtern zählen die gemeinsamen Zeichen mit); ganz verschiedene Zeilen (etwa zwei Schlüssel)
  werden so nie zu einer Zeile gemischt. Unsichtbare Zeichen in geänderten
  Teilen (Zeilenende CR, Nullbreiten-, Richtungs-, Füll- und Zeilentrenn-
  zeichen, nicht zugewiesene Zeichen) erscheinen als sichtbare Schreibweise, z. B. `‹U+200B›`, in einem Rahmen; eine Folge
  desselben Zeichens ist ein Rahmen mit Anzahl (`‹U+200B›×40`), bei sehr vielen
  verschiedenen Zeichen fasst je Teil ein letzter Rahmen den Rest zusammen; die
  Rahmen der ganzen Vorschau sind auf eine feste Zahl begrenzt, auch bei vielen
  Zeilen. Screenreader
  lesen statt der Schreibweise einen Namen („Unsichtbares Zeichen U+200B"),
  entfernte und hinzugefügte Zeilen und Teile sind als solche benannt, und vor
  dem Inhalt steht die Zahl der echten unsichtbaren Zeichen darin, auch 0 („Entfernt
  (Unsichtbare Zeichen: 1)"); sie hängt nicht vom Text ab, so klingt ein
  entferntes echtes Zeichen nie wie sein von Hand getippter Name. Derselbe Text, von
  Hand getippt, erscheint ohne Rahmen und wird als Text gelesen;
  ein Kombinationszeichen ohne Grundzeichen im hervorgehobenen Teil erscheint
  auf einem gepunkteten Kreis `◌`.
- Die Art der Änderung ist ohne Farbe erkennbar (Zeichen vor der Zeile,
  durchgestrichen bzw. unterlegt, sichtbare Marke „verschoben") und für
  Screenreader benannt (hinzugefügte, entfernte, geänderte, verschobene
  Zeile; in allen Sprachen). Lange Zeilen werden umgebrochen, ohne dass die
  Seite horizontal scrollt.
- Dieselbe Darstellung gilt an beiden Stellen: in der Aktionskarte eines
  Notiz-Vorschlags im Chat und in der Benachrichtigung beim Beenden
  (dort im aufgeklappten Zustand nach „Anzeigen"); ebenso in der
  Notiz-Historie (Spec 0030), bei Dateischreibvorschlägen in der
  Aktionskarte und in den beiden Upload-Dialogen des Dateibrowsers.

## 5. Grenzen

- Paarung und Vergleich innerhalb von Zeilen haben eine eigene Grenze
  (Menge der Vergleiche). Darüber zeigt die Vorschau getrennte entfernte und
  hinzugefügte Zeilen. Ist nur die Grenze für den Zeichenvergleich
  innerhalb von Zeilen aufgebraucht, werden weitere ersetzte Wörter als
  Ganzes entfernt und hinzugefügt (sichtbar, nur gröber). Die Größenbegrenzung der Vorschau insgesamt bleibt.
- Die Vorschau ist reine Anzeige. Gespeichert wird bei Annahme der
  vollständige neue Text als neue Revision; die Notiz-Historie bleibt davon
  unberührt.
