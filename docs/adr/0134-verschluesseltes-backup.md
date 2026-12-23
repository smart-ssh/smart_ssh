# ADR 0134 — Verschlüsseltes Voll-Backup: Hüllenmodell, Wiederherstellungscode, Ersetzen statt Zusammenführen

## Status

Accepted · Issue: #419 · Spec 0109

## Kontext

Nutzer wollen ihren gesamten Datenbestand auf eine neue Installation oder einen zweiten Rechner mitnehmen. Die Datenbank ist mit SQLCipher verschlüsselt, ihr Schlüssel stammt aus einem Wurzelschlüssel K (Spec 0101) und darf das Gerät nie verlassen. Der ssh_config-Export (Spec 0075, ADR 0074/0075) deckt das nicht ab: verlustbehaftet, unverschlüsselt, ohne Zugangsdaten, Regeln und Notizen.

## Entscheidungen

1. **Hüllenmodell (Envelope).** Ein zufälliger Datenschlüssel je Datei verschlüsselt den Inhalt; er wird in einem oder mehreren **Schlüsselplätzen** unter einem aus Code oder Passphrase abgeleiteten Schlüssel verpackt. Grund: Code oder Passphrase lassen sich wechseln oder ergänzen (Umverpacken), ohne den Inhalt neu zu verschlüsseln; mehrere Zugänge sind möglich; ein Schlüssel pro Datei vermeidet Nonce-Wiederverwendung über Exporte hinweg.
2. **Wiederherstellungscode als Standard.** Ein zufälliger Code mit mindestens 128 Bit ist sicherer als jede Nutzerpassphrase, braucht keine Stärkeprüfung und wird einmal notiert. Die Passphrase bleibt optional, weil manche Nutzer sich nichts notieren wollen; dafür gelten die Mindestlänge und die Warnung aus Spec 0101 A13. Argon2id mit denselben Mindestparametern wie bei der Master-Passwort-Verpackung (m = 64 MiB, t = 3, p = 1), auch für den Code, damit es einen Pfad gibt; die Parameter stehen in der Datei und haben Ober- und Untergrenzen beim Lesen.
3. **Eigener Backup-Schlüssel, getrennt von K.** Der Datenbankschlüssel darf das Gerät nie verlassen; eine Datei, die ihn (auch verpackt) enthielte, würde diese Zusage brechen und K an die Sicherheit des Codes binden. Der Backup-Schlüssel liegt in der verschlüsselten Datenbank (als reservierter Eintrag in der vorhandenen Geheimnistabelle oder gleichwertig; die Umsetzung soll ohne Schemaänderung auskommen, falls es geht), wird vom Export ausgenommen und vom Import nicht ersetzt, damit spätere Exporte ohne neue Eingabe laufen und der Import keinen Zugang zerstört.
4. **AEAD: XChaCha20-Poly1305.** Die 192-Bit-Nonce darf zufällig gezogen werden (es gibt viele Abschnitte und Dateien), ohne ein Zählerverfahren zu brauchen; das ist robuster als die 96 Bit von AES-GCM oder ChaCha20-Poly1305. Keine Abhängigkeit von Hardware-AES. Dieselbe Bibliothek wie die Verpackung nach Spec 0101, also keine neue Abhängigkeit. Zugehörige Daten sind der Kopfkern (alles außer den Schlüsselplätzen), die laufende Nummer und die Länge; damit sind Kopfkern, Reihenfolge und Anzahl gebunden. Die Schlüsselplätze sind bewusst ausgenommen, weil das Umverpacken sie ändert, den Inhalt aber nicht neu verschlüsseln soll; sie sind je durch eine eigene AAD gesichert, und ein falscher Datenschlüssel lässt jeden Abschnitt scheitern.
5. **Kopf im Klartext, aber authentifiziert; keine Inhaltsangaben.** Der Kopf trägt nur Verfahrensdaten (einzige Ausnahme: der Erstellzeitpunkt der Datei, nur zur Anzeige, im authentifizierten Kopfkern). Anzahlen und Namen stehen im verschlüsselten Teil, weil sie sonst Inhalt verraten.
6. **Versionierung und „erforderlich"-Kennzeichen.** Eine neuere Formatversion wird wie in Spec 0059 abgelehnt. Neue Abschnitte und Kopffelder können ohne Versionssprung hinzukommen: unbekannt + erforderlich → ablehnen, unbekannt + optional → ignorieren. Weil alles authentifiziert ist, kann es nicht unbemerkt entfernt werden.
7. **Ersetzen statt Zusammenführen.** Ein Merge bräuchte Identitätsabgleich (der ssh_config-Abgleich passt hier nicht), Konfliktbehandlung für Regeln und Notizen und ließe unklar, was nach dem Import gilt. Zudem könnte ein zusammengeführter Bestand Filterregeln unbemerkt mischen. Ersetzen ist vorhersagbar. Der Verlust wird abgefangen durch (a) eine Vorab-Sicherung des alten Stands mit demselben Code, (b) den Ordner „Alter Stand <Datum>" mit **neuen IDs**, damit Alt und Neu nie kollidieren oder verwechselt werden.
8. **Transaktion statt Dateiaustausch.** Der Import läuft in einer SQLCipher-Transaktion (Verschieben der alten Server und Einspielen der neuen). Ein Dateiaustausch wie bei der Klartextumwandlung (Spec 0101) wäre schwerer: Die Datenbank ist offen und entsperrt, und der Schlüssel ist derselbe. Die Host-Keys liegen seit #1719 in derselben Datenbank und werden seit #2036 in derselben Transaktion ersetzt (siehe ADR 0174); der laufende Speicher lädt nach dem Abschluss neu.
9. **Strenge Prüfung vor jeder Wirkung.** Vollständiges Entschlüsseln und Validieren (auch Filterregeln mit derselben Prüfung wie bei Regeln des Nutzers, Spec 0077) im Speicher, bevor etwas angewandt wird. Eine ungültige Regel lehnt die ganze Datei ab statt sie zu überspringen: Das Weglassen einer Deny-/Confirm-Regel wäre eine Abschwächung.
10. **Schlüsseldatei nur als Pfad.** Der Inhalt einer Schlüsseldatei gehört dem Nutzer, nicht der Backup-Datei; ein Pfad aus einer fremden Datei wird nie geöffnet (wie Spec 0075, 5.1).
11. **Atomares Schreiben als gemeinsamer Mechanismus.** Temporäre Datei im Zielverzeichnis, leeren, umbenennen. Es gibt heute drei lokale Fassungen (Host-Key-Speicher, Master-Passwort, Datenbankumwandlung). Die Umsetzung führt **einen** gemeinsamen Helfer in der Kernbibliothek ein und nutzt ihn für das Backup; die Umstellung der drei bestehenden Fassungen darf als Folgearbeit erfolgen, solange der neue Helfer für das Backup einheitlich ist.
12. **Vorhandene Sync-Begriffe nicht wiederverwenden.** Die ungenutzten Typen für ein verschlüsseltes Datenpaket, eine Quittung und ein Sync-Backend in der Kernbibliothek beschreiben einen künftigen Abgleich ohne Format. Das Backup definiert eigene Typen und führt kein Sync-Vokabular ein; die vorhandenen bleiben unverändert (Löschen oder Umbenennen wäre eine eigene Änderung).

## Konsequenzen

- Verlorener Code und verlorene Passphrase machen Backups unlesbar; das ist gewollt und wird vor dem Bestätigen gesagt.
- Der Import ist teurer (Sicherung, Verschieben, Zählung), aber nie verlustbehaftet.
- Das Format ist erweiterbar, ohne Sync, Geräte oder Löschmarker vorwegzunehmen.
- Alte Server nach einem Import können Host-Key-Nachfragen auslösen, weil die Host-Keys ersetzt werden.
- Offen für die Umsetzung (im Rahmen der Spec): Wahl der serialisierten Darstellung von Kopf und Abschnitten (strikt typisiert, Duplikate und unbekannte Felder verboten) und ihre Bibliothek.

9. **Wiederhergestellte Einstellungen.** Ein Import übernimmt auch pro Server gewählte Einstellungen (etwa Risiko- oder Bestätigungsoptionen), weil sie zu einem rechtmäßig wiederhergestellten Stand gehören. Sie werden gegen bekannte gültige Werte geprüft (U6); Regeln werden wie vom Nutzer angelegte Regeln validiert.

## Umsetzung des Formats (Issue #663)

13. **Binärer Container, kein serialisiertes Objekt.** Kopfkern, Schlüsselplätze und Abschnittsrahmen sind feste Little-Endian-Felder mit Längenpräfix; jedes Feld hat eine Obergrenze, die vor jeder Speicherreservierung gegen die restliche Datei geprüft wird. Das schließt doppelte Schlüssel und unbekannte Felder in bekannten Strukturen aus. Die Abschnittsnutzdaten sind in dieser Stufe opake Bytes.
14. **Wiederherstellungscode:** 28 zufällige Zeichen (140 Bit) aus einem 32er-Alphabet ohne I, L, O, U plus zwei Prüfzeichen (einfache und positionsgewichtete Summe mod 32), in sechs Fünfergruppen. Anders als ein Hash-Prüfwert erkennt das **jede** Einzelzeichenänderung und jeden Tausch benachbarter verschiedener Datenzeichen sicher (ein Tausch, der ein Prüfzeichen betrifft, kann unbemerkt bleiben). Bei der Eingabe lesen sich O als 0 und I/L als 1.
15. **Mindestens ein Abschnitt je Datei.** Nur die Abschnitte authentifizieren den Kopfkern (F5); eine Datei ohne Abschnitt hätte einen ungeschützten Kopfkern und wird weder geschrieben noch gelesen.
16. **Ein Schlüsselplatz je Art beim Schreiben** (K5); beim Lesen sind bis zu 8 beliebige Plätze erlaubt. Unbekannte erforderliche Abschnitte und Kopffelder werden erst nach der Authentifizierung geprüft, damit eine manipulierte Datei denselben Fehler wie ein falscher Code liefert.
