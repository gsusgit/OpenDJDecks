---
title: Erste Schritte
description: OpenDJDecks installieren, Musik hinzufügen und die Analyse laufen lassen. In zehn Minuten vom Download zu den ersten Tracks auf den Decks.
keywords: [installieren, installation, erste schritte, start, einrichten, musik hinzufügen, musik importieren, musikordner, analyse, analysieren, anfänger, neu, anleitung, loslegen, einstieg]
features: [shell-first-start-guide, browser-import-files, analysis-beatgrid, analysis-key, analysis-waveform-3band, analysis-loudness-auto-gain, shell-mode-switch, shell-status-band, browser-track-preview, analysis-reanalyse-priority, shell-i18n, shell-help-overlay]
---

OpenDJDecks hat zwei Arbeitsmodi. In **Prepare** sortierst du Musik und setzt Cues, zu Hause. **Perform** sind die Decks und der Mixer für den Gig. Oben links schaltest du jederzeit um; was geladen ist, bleibt geladen.

![Die Prepare-Ansicht mit einem Track im Player über einem Set](../img/first-start.png)

## Die Checkliste beim ersten Start

![Die Checkliste unter der oberen Leiste mit dem ersten Schritt](../img/first-start-guide.png)

Bei einer leeren Bibliothek erscheint unter der oberen Leiste eine Checkliste: **Musik hinzufügen**, **Analyse**, **Zwei Tracks** und **Abspielen und Sync**. Jeder Schritt hakt sich von selbst ab, und das Bedienelement für den nächsten Schritt bekommt einen pulsierenden Rahmen. **BEISPIELTRACKS** schreibt zwei kurze Tracks, die die App selbst erzeugt, damit du einen ersten Mix ohne eigene Musik ausprobieren kannst. **TESTTON** spielt einen leisen Ton auf Master und Kopfhörer. Sobald die Decks dran sind, wählt **DECKS** das Deck-Layout: **EINFACH** für ein ruhiges Deck mit etwa 25 großen Bedienelementen, **STANDARD** oder **VOLL** (in einem schmalen Fenster schaltet eine Taste weiter; siehe [Deck-Layouts](perform-basics.md#deck-layouts)). **AUSBLENDEN** schließt die Checkliste; **Ansicht › Einstiegs-Checkliste** holt sie zurück.

## 1. Installieren

Lade die App für deinen Rechner von der [Download-Seite](/download/) und folge dort der kurzen Anleitung für dein System. Auf dem Mac braucht der erste Start eine einmalige Bestätigung, weil die App nicht von Apple signiert ist.

### Was dein Rechner braucht

- **System:** macOS 13 oder neuer, mit Apple-Chip oder Intel. Windows 10 oder 11, 64 Bit (x86-64). Linux auf x86-64 oder 64-Bit-ARM: Ubuntu 24.04, Debian 13 oder neuer (die Pakete brauchen glibc 2.38). Ein Raspberry Pi 4 oder 5 mit 64-Bit Raspberry Pi OS (trixie oder neuer), siehe [Raspberry Pi Standalone](raspberry-pi.md).
- **Prozessor:** 64 Bit mit vier oder mehr Kernen. Mit zwei spielenden Decks hielt die App auf dem einen Rechner, auf dem gemessen wurde (ein Apple M1 Max, siehe unten), etwa einen Kern beschäftigt. Auf einem älteren oder langsameren Rechner schalte den **CPU-Sparmodus** unter **Einstellungen › Ansicht** ein.
- **Arbeitsspeicher:** 8 GB. Die App brauchte etwa 0,5 GB mit zwei kurzen spielenden Tracks; lange Tracks, vier Decks und Stems brauchen mehr, und das Trennen von Stems braucht etwa 1 GB zusätzlich, solange es läuft.
- **Speicherplatz:** etwa 150 MB für die App, etwa 170 MB mehr für das Stem-Modell, wenn du Stems trennst, und Platz für deine Musik und ihre getrennten Stems.
- **Bildschirm:** 1280 × 800 oder größer. Das Fenster lässt sich bis auf 800 × 640 verkleinern, die kleinste Größe, auf die die App geprüft wird; die Decks werden dann kompakt. Der Raspberry-Pi-Kiosk hat ein eigenes Layout für 800 × 480 große Touchscreens.

Das sind vorsichtige Angaben von einem gemessenen Rechner. Langsamere Rechner, ältere Systeme und der Raspberry Pi wurden noch nicht gemessen. Was gemessen wurde und wie, steht unter [Langlauf-Ergebnisse](long-run-results.md#die-ganze-app-mit-ihrem-fenster).

Die Oberfläche ist Deutsch, Englisch oder Spanisch (Spanien) und folgt deinem System. Selbst wählen kannst du sie unter **Einstellungen** (Zahnrad oben oder `⌘,` auf dem Mac und `Strg+,` auf Windows und Linux), dann **Ansicht › Sprache**.

### Einen Download kontrollieren

Jedes Release enthält `SHA256SUMS.txt` mit den Prüfsummen aller Dateien und `SHA256SUMS.txt.sig`, eine Signatur über diese Liste, gemacht mit dem Release-Schlüssel des Projekts. Ab 0.11.0 prüft die App beides, bevor sie ein Update installiert, und installiert kein Release, dessen Liste nicht mit diesem Schlüssel signiert ist. Um einen Download selbst zu prüfen, ohne dem Download-Server vertrauen zu müssen, brauchst du OpenSSL 3 oder neuer und den öffentlichen Schlüssel von dieser Website, [release-key.pub.pem](/release-key.pub.pem). Lege die drei Dateien neben deinen Download und führe aus:

```sh
openssl pkeyutl -verify -rawin -pubin -inkey release-key.pub.pem -in SHA256SUMS.txt -sigfile SHA256SUMS.txt.sig
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
```

Die erste Zeile muss `Signature Verified Successfully` ausgeben, die zweite `OK` hinter deiner Datei. Unter Linux macht `sha256sum -c` dasselbe wie `shasum -a 256 -c`; unter Windows gibt `certutil -hashfile`, gefolgt vom Dateinamen und `SHA256`, die Prüfsumme aus, die du mit der Liste vergleichst.

## 2. Musik hinzufügen

Die App verweist auf deine Musik dort, wo sie schon liegt. Dateien werden nie kopiert oder verändert.

1. Drücke auf dem leeren Bibliotheksbildschirm **MUSIKORDNER HINZUFÜGEN**, oder **MUSIK HINZUFÜGEN** über der Liste, oder **Ablage › Musikordner hinzufügen…**.
2. Wähle den Ordner mit deinen Tracks. Unterordner gehören dazu.
3. Die Tracks erscheinen sofort unter **Alle Tracks**.

Du kannst Dateien und Ordner auch aus dem Finder oder Dateimanager auf das Fenster ziehen; sie kommen in die Sammlung und, falls geöffnet, in die aktuelle Playlist oder das Set.

Hast du schon eine Bibliothek in anderer DJ-Software, lies zuerst [Bibliothek importieren](importing-your-library.md): Der Import bringt deine Cues und Grids mit.

## 3. Die Analyse laufen lassen

Neue Tracks werden von selbst im Hintergrund analysiert: BPM und Beatgrid mit der ersten Zählzeit, Tonart, Wellenformen in drei Farbbändern, Phrasen und Lautheit. Das Band ganz unten im Fenster zeigt den Fortschritt, und du kannst währenddessen weiterarbeiten.

- Eine kurze Linie in der Statusspalte heißt: Der Track wartet auf die Analyse. Eine durchgestrichene Linie heißt: Die Datei fehlt; hilft [Fehlersuche](troubleshooting.md#ein-track-hat-eine-durchgestrichene-linie).
- Um einen Track neu zu analysieren: Rechtsklick und **Analysieren** (oder `⇧⌘A` im Player). Grids und Tonarten, die du von Hand gesetzt oder importiert hast, bleiben erhalten; einen Track ganz schützt **Analyse sperren / entsperren** im selben Menü.
- Das Tempo wird standardmäßig in den Bereich 87 bis 175 BPM gefaltet. Für Hip-Hop oder Drum & Bass stellst du vor der Analyse **Einstellungen › Analyse › BPM-Bereich** um.

## 4. Reinhören

Klicke einen Track in der Liste an, er öffnet sich im Player oben in Prepare. Mit `Leertaste` hörst du ihn vor; ein Klick auf die große Wellenform springt dorthin.

## 5. Zu Perform

1. Klicke oben auf **PERFORM**.
2. Doppelklicke einen Track in der Liste, er lädt auf ein freies Deck. In Prepare öffnet ein Doppelklick stattdessen den Player.
3. Drücke den Play-Knopf am Deck oder `Z` für Deck 1 und `N` für Deck 2.

Hast du einen kompatiblen Controller, stecke ihn per USB ein; er wird in wenigen Sekunden erkannt und sein Audio-Interface automatisch benutzt. Siehe [Controller](controllers.md).

## Begriffe in OpenDJDecks

Die App benutzt für jede Sache ein Wort, in der Oberfläche und in diesen Anleitungen. Wo eine Taste für das ganze Wort zu klein ist, steht hier die Kurzform, und der Tooltip schreibt es aus.

| Wort | Bedeutung | Kurzform |
|---|---|---|
| **Keylock** | Die Tonart bleibt gleich, wenn sich das Tempo ändert. | **LOCK** auf kleinen Decks |
| **Quantize** | Hot Cues und Loops rasten auf den Beat. | **Q** auf kleinen Decks |
| **Stems** | Die getrennten Anteile eines Tracks: **VOCAL**, **DRUMS**, **BASS** und **INST** (Instrumental). | |
| **Sync** | Tempo und Beat folgen dem Master-Deck. | |
| **Lighting** | Der Arbeitsmodus mit Rig, Bühne und Show. | |
| **Lichtleiste** | Das kleine Licht-Panel in Perform, unter den Waveforms. | **LEISTE** in einer schmalen oberen Leiste |
| **Laden auf** | Wohin ein Doppelklick einen Track in Perform lädt: auf das freie Deck oder ein festes Deck. | **LADEN: FREI**, wenn ein Seitenpanel offen ist |
| **Zeilen** | Wie hoch die Zeilen der Trackliste sind: kompakt, normal oder großzügig. | **ZEILEN**, wenn ein Seitenpanel offen ist |
| **Seitenleisten** | Die hohen Streifen neben dem Browser: Quellen links (**ALLE**, **LISTEN**, **ÄHNLICH**, **SAMPLER**, **DATEIEN**, **USB**, **VERLAUF**, **AUFNAHMEN**, **TAG-LISTE**), Panels rechts (**TAGS**, **ÄHNLICH**, **SAMPLER**, **INFO**, **SUB-BROWSER**). | Kurzformen im Touch-Layout |
| **Tag-Liste** | Tracks, die du für später sammelst. | |
| **Set** | Eine geordnete Liste, vorbereitet für einen Gig. | |
| **Ähnlich** | Tracks, die nach dem laufenden passen. | |
| **Sub-Browser** | Ein zweiter Baum mit Liste unter dem Browser, um Tracks zwischen Listen zu ziehen. | |
| **Channel FX** | Der Effekt auf einem Mixer-Kanal, mit dem **CH FX**-Regler. | |
| **Hot Cue** / **Memory Cue** | Ein gespeicherter Punkt auf einem Pad / ein gespeicherter Punkt, den du auf der Waveform ansteuerst. | |
| **Gig-Preset** | Ein Klick für hohen Kontrast, die Palette für Farbenblinde und eine größere Oberfläche; **GIG** in der oberen Leiste. | |
| **Beatgrid** | Die Beat-Marken eines Tracks. | |

## Hilfe auf dem Bildschirm

Drücke `F12` oder die Taste **?** rechts in der oberen Leiste: Jedes Bedienelement auf dem Bildschirm bekommt eine Nummer, und die Liste daneben nennt jedes mit seinem Kurzbefehl. Klicke auf eine Nummer oder ein Element, um zu lesen, was es tut. Siehe [Hilfe zu jedem Bedienelement](perform-basics.md#hilfe-zu-jedem-bedienelement).

## Wie es weitergeht

- [Bibliothek und Playlists](library.md): Tracks sortieren und finden
- [Cues und Loops](cues-and-loops.md): die Stellen markieren, die du spielst
- [USB-Sticks](usb-sticks.md): die Musik zum Raspberry Pi oder auf einen anderen Rechner bringen
- [Die Grundlagen von Perform](perform-basics.md)
