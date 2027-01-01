---
title: Die Grundlagen von Perform
description: Decks, Layouts, Sync, Keylock, Tempo, Loops und Beat Jump und jeder Pad-Modus am Deck.
keywords: [booth, booth-ansicht, zweiter bildschirm, entfernung, groß, phase, phasenanzeige, beatmatching, angleichen, üben, tempounterschied, synchron, perform, deck, decks, play, cue, sync, beat sync, master, keylock, tonart halten, master tempo, tempo, tempofader, pitch, bend, nudge, jog, jogwheel, vinyl, scratch, slip, quantisieren, quantize, beat jump, pads, pad modus, hot cue pad, key shift, key sync, tonarten passen, harmonisch mischen, passende tonart, slicer, vier decks, 4 decks, layout, vertikal, browse, wellenform, zoom, einfach, standard, voll, deck-layout, ausblenden, gruppen, gespeichertes layout, warteschlange, als nächstes, wunsch, wünsche, auto-play, automix, nicht spielen, nächsten laden]
features: [perform-queue, perform-requests, perform-auto-play, deck-key-relation, deck-count-layers, deck-play-cue, deck-jog, deck-tempo-fader, deck-key-lock, deck-key-shift, deck-key-sync, deck-beat-sync, deck-quantize, deck-slip, deck-reverse, deck-censor, deck-cut-in, deck-beat-jump, deck-beat-jump-size, deck-needle-search, deck-search-buttons, pad-mode-hot-cue, pad-mode-beat-loop, pad-mode-beat-jump, pad-mode-keyboard, pad-mode-key-shift, pad-mode-slicer, pad-mode-memory-cue, pad-mode-timed-censor, pad-mode-phrase, pad-mode-cue-edit, deck-layout-platter, perform-set-plan, pad-led-feedback, deck-waveform-zoom, deck-waveform-overview-detail, deck-header-readouts, deck-platter-readout, deck-waveform-zone, shell-perform-layouts, perform-view-menu, deck-layouts, deck-layout-groups, deck-layout-saved, shell-panel-toggles, shell-splitters, deck-phase-meter, perform-booth-view, deck-centre-group, deck-waveform-calm, deck-waveform-anchor, deck-waveform-drag, shell-help-overlay, shell-touch-layout, shell-compact-decks-fill, deck-edit-in-prepare]
---

Perform ist der Live-Modus: Decks, Mixer und Browser in einer Ansicht.

![Perform mit zwei Decks, Mixer und Browser](../img/perform.png)

## Laden und spielen

Doppelklicke einen Track im Browser, ziehe ihn auf ein Deck oder nutze `⇧←` und `⇧→`. **Play** und **CUE** funktionieren wie an einem Player: CUE im Stillstand setzt den Cue-Punkt, CUE während der Wiedergabe springt zurück, gehaltenes CUE spielt, bis du loslässt.

## Die Warteschlange, Wünsche und Auto-Play

**REIHE** in der Panelleiste neben der Liste zeigt, was als Nächstes kommt (`Ansicht › Warteschlange` öffnet sie auch):

![Perform mit der Warteschlange: Tracks, ein Wunsch, ein offener Wunsch und ein Nicht-spielen-Track, Auto-Play mischt](../img/perform-queue.png)

- **HINZU** (oder `⌥⇧⌘Q`, oder *Zur Warteschlange hinzufügen* im Zeilenmenü) fügt die im Browser ausgewählten Tracks hinzu. Jede Zeile hat Tasten, um sie nach oben oder unten zu schieben, und **×** zum Entfernen. Die Warteschlange bleibt bei der Bibliothek und übersteht einen Neustart.
- **NÄCHSTEN LADEN** (oder `⌥⇧⌘N`) lädt den nächsten Track der Warteschlange auf ein freies Deck: eines, das leer ist oder seinen Track zu Ende gespielt hat.
- **Wünsche**: Tippe, was sich jemand gewünscht hat, ins Wunschfeld (*Künstler, Titel*) und drück Return. Passt ein Track der Bibliothek zu jedem Wort, kommt der Wunsch mit ihm in die Warteschlange; sonst bleibt er als Notiz (*WUNSCH · NICHT IN DER BIBLIOTHEK*), bis du den Track im Browser auswählst und auf seiner Zeile die Haken-Taste drückst.
- **Nicht spielen**: Ein so markierter Track (siehe [Bibliothek](library.md#tags-bewertung-und-farbe)) steht rot durchgestrichen in der Warteschlange und in der Liste, NÄCHSTEN LADEN und Auto-Play gehen an ihm vorbei, und lädst du ihn doch, erscheint eine rote Warnung über dem Fuß der Liste mit **ENTLADEN** und **BEHALTEN**.

**AUTO-PLAY** spielt die Warteschlange von selbst. Es hält ein Deck mit dem nächsten Track bereit, startet die Warteschlange, wenn nichts spielt, und wenn der laufende Track so viele Beats vor seinem Ende ist, startet es das bereite Deck und mischt hinein: über **SCHNITT** (ganz am Ende), **8**, **16** oder **32** Beats unter **MIX-BEATS**. Der Mix kreuzt die beiden Kanalfader (oder bewegt den Crossfader, wenn die beiden Decks auf seinen beiden Seiten liegen) und schaltet SYNC für das kommende Deck ein, wenn beide Tracks ein Beatgrid haben. Während es mischt, sagt das Panel es in Gelb. Schaltest du Auto-Play mitten im Mix aus, gehen die Pegel sofort ans Ziel. Der Fader des abgehenden Kanals bleibt danach unten; schieb ihn hoch, bevor du dieses Deck von Hand spielst.

## Deck-Anzeigen

Der Deck-Kopf zeigt Nummer, Cover, Titel und Artist, **BPM**, Rest- oder verstrichene Zeit, **TONART** und den Sync-Zustand. Der Platter darunter zeigt das Tempo, den Taktzähler und die aktuelle Phrase mit Countdown, und unter dem Tempo die Takte bis zum nächsten Drop und Break ([Phrasen](phrases.md#auf-der-phrase-mixen)). **½** und **2×** neben **BPM** halbieren oder verdoppeln das Grid des Tracks ([Beatgrids](beatgrid.md#schnelle-musik-und-halb-oder-doppelt-am-deck)).

Die schmale Wellenform in jedem Deck ist der ganze Track mit Hot Cues und Phrasen. Ein Klick springt dorthin (Needle Search); am Controller tut das der Touch Strip.

Über den Decks zeigt der breite Bereich eine scrollende Wellenform pro Deck. Das Mausrad über einer Spur zoomt dieses Deck, Doppelklick setzt zurück, und die Tasten links gelten für alle Decks: eine Spalte mit Hineinzoomen, Herauszoomen, dann ein größerer und ein kleinerer Wellenform-Bereich. Sind die Spuren zu niedrig für alle vier, wandern die Höhentasten hinter **⋯**. Die Abspielmarke steht in der Fenstermitte, auf einer Linie mit dem Mixer darunter; die vergangene Seite einer Spur ist daher etwas schmaler als die kommende.

### Eine Wellenform ziehen

Ziehe eine Spur mit der Maus (über einer Spur mit Track wird der Zeiger zur Hand):

- **Deck in Pause:** Die Wellenform folgt dem Zeiger eins zu eins im aktuellen Zoom, und der Track bleibt, wo du ihn hinlegst. Nach links ziehen geht weiter in den Track.
- **Laufendes Deck:** Nichts springt. Die Geschwindigkeit deines Ziehens verbiegt das Tempo kurz, wie eine Hand auf dem Plattenteller, so schiebst du die Beats übereinander; eine ruhige Hand lässt das Deck laufen, und beim Loslassen spielt es wieder in seinem Tempo. Mit **SLIP** springt es beim Loslassen dorthin, wo der Track ohne dich wäre.

Beim Ziehen zeigt eine kleine Anzeige an der Abspielmarke den Versatz in Sekunden (Pause) oder die Tempobiegung in Prozent (laufend). Ein Klick ohne Bewegung tut, was er vorher tat, und die Performance-Sperre blockiert beides nicht.

### Ruhige Wellenform

**Einstellungen › Ansicht › Ruhige Wellenform** zeichnet die großen Wellenformen ruhiger: eine scharfe, dünne Abspielmarke zwischen zwei dunklen Kanten, zarte Beatlinien (einfache Beats nur als kurze Striche an den Rändern) und sanftere Bandfarben. In der Voreinstellung ist sie aus.

## Die Analyse korrigieren, während du spielst

Merkst du mitten im Set, dass Phrasen, Grid, Cues oder Tonart eines Decks falsch sind? Korrigiere sie, ohne deinen Platz zu verlieren:

- **EDIT** im Deck-Kopf (unter **MASTER**; auf kompakten Decks neben dem Titel) holt den Track des Decks an der Position des Decks in den Prepare-Player, mit offenem **PHRASE**-Tab (dem Grid-Editor, wenn das **GRID**-Panel des Decks offen ist). Die Decks spielen weiter: Prepare zeigt nur denselben Track, nichts wird neu geladen. `⌥⇧⌘D` tut das für Deck 1 (`⌥⇧⌘J`, `F`, `H` für die Decks 2 bis 4), am Controller `deck.edit_in_prepare`.
- Ein **Rechtsklick** auf die Wellenform des Decks, seine Phrasenleiste oder seine **TONART** öffnet das Menü: *Phrasen bearbeiten*, *Beatgrid bearbeiten*, *Cues bearbeiten*, *Tonart bearbeiten*, *Gain bearbeiten*, *Track-Info bearbeiten* und *Stems bearbeiten* öffnen Prepare mit diesem Editor. Darunter stehen die schnellen Korrekturen, die in Perform bleiben: der Downbeat einen Beat früher oder später, die Phrasengrenze nächst der Abspielmarke einen Takt früher oder später und *Wahrscheinliche Tonart nehmen*, wenn die Analyse unsicher war ([Tonart gegenüber den anderen Decks](#tonart-gegenueber-den-anderen-decks)). Jede schnelle Korrektur ist ein Rückgängig-Schritt.
- Jede Änderung in Prepare und jedes Rückgängig erreicht die geladenen Decks sofort: Phrasen-Countdowns, phrasengenaue Übergänge, die Lichtshow und die Wellenformen nutzen die korrigierten Daten, während der Track weiterspielt.
- **ZURÜCK ZU PERFORM** in der oberen Leiste, `Esc`, `⌥⌘2` oder der **PERFORM**-Tab bringen dich zu den Decks zurück, genau so, wie du sie verlassen hast.

## Die Mitte des Decks

![Perform in einem großen Fenster: der Plattenteller mittig mit seinen Tasten, SYNC, CUE und PLAY auf derselben Achse](../img/perform-large.png)

Der Plattenteller steht mittig in den Reihen des Decks, mit **REV**, **SLIP**, **QUANTIZE**, **KEYLOCK**, dem Tempobereich und **CUT IN** als ein Block an seiner inneren Seite. Ihre inneren Kanten folgen dem Ring mit einem Tastenabstand, und **SYNC**, **CUE** und **PLAY** stehen auf derselben Achse. In einem größeren Fenster wächst der Plattenteller bis zu einer Grenze und die Tasten mit ihm; übriger Platz geht nach oben und unten, nie zwischen die Tasten. Auf den Player-Screens im Club-Modus umschließen die Tasten ◀◀ / ◀ CALL und ▶▶ / CALL ▶ das Jogwheel auf dieselbe Weise.

## Regler, Fader und Pegel

Ein Drehregler zeigt seinen Wert als Bogen auf seinem Ring. Regler, die von einer Mitte in beide Richtungen drehen (Trim, EQ, Filter, der FX-Parameter), haben oben eine kleine Marke und zeichnen den Bogen von dort. Während du einen Regler ziehst, steht sein Wert darüber; beim Tempofader steht das Tempo neben der Kappe, zum Deck hin. Der Tempofader hat bei 0 eine Mittenrast-Marke, und jede Faderkappe hat eine Mittellinie zum Ablesen. Zu den Pegeln siehe [Der Mixer](mixer.md#regler-fader-und-pegel).

## Layout und Ansichten

Der Ansichts-Knopf oben in Perform öffnet ein Menü mit einem Bild jeder Ansicht: **2 Decks** oder **4 Decks**, jeweils **horizontal** oder **vertikal**, und **Browse**, das die Decks klein hält und dem Browser den Platz gibt. Kurzbefehle: `⌥⌘V` für vertikale Wellenformen und `⌥⌘B` für Browse. Ein Vierdeck-Controller schaltet automatisch auf vier Decks.

Die obere Leiste hat drei Zonen. Links stehen die Arbeitsmodi, in der Mitte das, was der aktuelle Modus zeigt, rechts das, was gerade läuft: Master-Tempo, Aufnahme, Controller und Master-Ausgang. **FX**, **VORSCHAU**, **SAMPLER** und **MIXER** blenden Panels ein und aus, dazu **CLUB** und **LICHTLEISTE**. **AUFNAHME** startet eine Aufnahme und wird rot mit der laufenden Zeit; die kleine Taste daneben zeigt oder verbirgt den Aufnahmebereich. **UNDO** erscheint in Prepare, wo du bearbeitest. Ziehe die Trennbalken zwischen den Bereichen, um die Größe zu ändern; Doppelklick setzt zurück.

## Hilfe zu jedem Bedienelement

Drücke `F12`, oder `?`, wo kein Kurzbefehl die Taste belegt, oder die Taste **?** rechts in der oberen Leiste: Die Hilfe benennt jedes Bedienelement auf dem Bildschirm. Jedes bekommt eine kleine Nummer an seiner Ecke, und die Liste an der Seite nennt zu jeder Nummer den Namen und den Kurzbefehl. Die Nummern verdecken sich nie gegenseitig; ist ein Element zu klein für seine Nummer, steht sie daneben, mit einer kurzen Linie zum Element. Klickst (oder tippst) du bei offener Hilfe auf ein Element, sagt das Feld, was es tut, mit demselben Text wie sein Tooltip, statt es auszulösen. Die Pfeiltasten gehen durch die Liste, die Pfeiltaste oben in der Liste setzt sie auf die andere Seite, und `F12`, `?`, `Esc` oder **SCHLIESSEN** beenden die Hilfe. In Perform tippt `?` auf einer englischen Tastatur das Tempo von FX 2; nimm dort `F12`.

![Die Hilfe über Perform: nummerierte Bedienelemente und die Liste mit Namen und Kurzbefehlen](../img/help-overlay.png)

## Touch-Layout

**Einstellungen › Ansicht › Touch** macht jedes Bedienelement der Decks, des Mixers, der Pads, der Effekte, des Browsers und des Lichts mindestens 44 px groß, für einen Touchscreen oder ein Tablet neben dem Controller. Die erste Berührung auf einem Bildschirm bietet es einmal in einem Band unter der oberen Leiste an (**TOUCH-LAYOUT** oder **JETZT NICHT**). Die Decks werden zu Touch-Decks: Anzeigen, Spur-Tasten und Transport oben, die Hot-Cue-Pads A–D über E–H, eine Zeile mit Beat Jump, Loop-Länge und **LOOP**, und die eigene Wellenform des Decks im Rest der Spalte. Der Mixer setzt jeden Regler neben seine Beschriftung, die zugleich die Kill-Taste ist; die Effekt-Einheiten stehen untereinander; der Browser hat 44 px hohe Zeilen und lässt die Cover-Spalte weg; die Bereiche behalten ihre Größe (ein schmaler Griff ist kein Ziel). In einem Fenster schmaler als etwa 1060 px überlassen die Touch-Decks den Mixer dem Controller, wie der Kiosk auf dem Raspberry Pi. Prepare behält seine Desktop-Tasten.

![Perform mit dem Touch-Layout](../img/touch-layout.png)

Das Touch-Layout wurde noch nicht auf einem echten Touchscreen ausprobiert.

## Kleine Fenster

In einem kleinen Fenster (oder bei großer Skalierung) sind die Decks kompakt: oben die Anzeigen, dann Tonart, Sync und Master, die Spur-Tasten, der Transport, die Hot-Cue-Pads und die Loop-Zeile, mittig in dem Platz, den der Mixer lässt, sodass darunter nichts leer bleibt.

![Perform in einem Fenster von 960 × 640](../img/perform-compact.png)

## Deck-Layouts

![Perform im Layout Einfach: große Pads, Loop, SYNC, CUE, PLAY und der Tempo-Fader](../img/deck-simple.png)

Wie viel jedes Deck zeigt, bestimmst du. Wähle im Ansichtsmenü oben in Perform, unter **Ansicht › Deck-Layout** oder in der Checkliste beim ersten Start:

- **Einfach** ist ein ruhiges Deck mit etwa 25 großen Bedienelementen: Hot-Cue-Pads A–H, der Loop (**½**, **2×**, **LOOP**) und Beat Jump, **SYNC**, **CUE** und **PLAY**, der Tempo-Fader, die Stems und **MASTER**. Setup-Tasten, Plattenteller, Phasenleiste und Effekte bleiben weg, und die Pads spielen immer Hot Cues. BPM und Zeit bleiben groß im Kopf des Decks.
- **Standard** ist das Deck, wie es diese Seite beschreibt.
- **Voll** zeigt alles, mit offenem Tempo-FX-Bereich.

Unter **ZEIGEN** im selben Menü lassen sich ganze Gruppen aus- und wieder einblenden: **PADS**, **LOOPS**, **STEMS**, **FX** (der Tempo-FX-Bereich und seine Taste, die CH-FX-Regler), **MIXER** (die Mixerspalte, dasselbe wie **MIXER** in der oberen Leiste), **PHASE** (die Phasenleiste) und **SETUP-TASTEN** (REV, SLIP, QUANTIZE, KEYLOCK, der Tempobereich, CUT IN, GRID, KEY SYNC, Key Shift und ½ / 2× an der BPM) und **PLATTER** (der Plattenteller mit seinem Tastenblock: ausgeblendet nehmen die Pads seinen Platz, sie werden viel größer und zeigen die Cue-Namen ganz). Eine ausgeblendete Gruppe ist ganz weg, auch die Tastatur landet nicht mehr darauf. Der Pad-Modus bleibt bei den Pads.

Um ein Layout zu behalten, tippe unter **GESPEICHERTE LAYOUTS** einen Namen ein und drücke **SPEICHERN**. Ein Druck auf den Namen holt es zurück, **×** löscht es. Ein gespeichertes Layout merkt sich das Deck-Layout, die ausgeblendeten Gruppen, die Mixerspalte und den Tempo-FX-Bereich und bleibt in deinen Einstellungen. Speichern unter einem vorhandenen Namen ersetzt es.

Der Kiosk auf dem Raspberry Pi behält sein eigenes Deck und der Club-Modus seine Player-Ansichten, egal welches Layout gilt. Einfach und Voll wurden noch nicht auf einem Touchscreen ausprobiert.

## Der Set-Plan

![Perform mit dem Plan über der Liste: der laufende Track, der nächste mit seiner Notiz und wie weit das Set hinter dem Plan liegt](../img/perform-plan.png)

Das zuletzt im Browser geöffnete Set ist dein Plan. In Perform folgt ihm eine Zeile über der Liste:

- **PLAN** und der Name des Sets, dann **LÄUFT 4 / 10**: wo der Track, den du hörst, im Set steht.
- **ALS NÄCHSTES** mit Titel, Artist, Tempo, Tonart und Länge des nächsten Tracks.
- **NOTIZ**: die Übergangsnotiz, die du für den Wechsel vom laufenden zum nächsten Track geschrieben hast (siehe [Sets vorbereiten](preparing-sets.md#notizen-und-ersatz)).
- Rechts, wo du stehst: **IM PLAN** bis zu einer Minute Abweichung, sonst **1:20 ZURÜCK** oder **0:45 VORAUS**, gerechnet ab **GEPLANTER START** des Sets und den Tracklängen, und **1 TRACK ZURÜCK**, wenn der Plan inzwischen eine andere Position erwartet. Ohne geplanten Start steht dort **KEIN GEPLANTER START**, und es zählen nur die Positionen.

Die Linie davor folgt der Statusgrammatik: durchgezogen grün im Plan, gestrichelt gelb voraus oder zurück, halb ohne geplanten Start, rot durchgestrichen, wenn der laufende Track nicht im Set ist (**AUSSER PLAN**). **×** blendet die Zeile aus, bis du ein anderes Set öffnest. Der Plan ändert nicht, was läuft; er zeigt es nur. Ausprobiert mit der Demo-Bibliothek und der Uhr, nicht auf einem Gig.

## Tempo und Sync

- Der **Tempo-Fader** ändert die Geschwindigkeit; oben ist langsamer, wie am Player. Die Bereichstaste bei den Setup-Tasten neben dem Fader schaltet durch **±6 %**, **±8 %**, **±10 %**, **±16 %** und **WIDE**. Der Standard kommt aus **Einstellungen › Controller › Decks**, und im Feld auf dem Platter kannst du eine BPM eintippen.
- **SYNC**, über **CUE** und **PLAY**, koppelt ein Deck an das **MASTER**-Deck, nach Tempo und Taktposition. `⇧Q` und `⇧Y` machen Deck 1 und 2 zum Master. Unter **Einstellungen › Controller › Decks › Sync** wählst du Beat-Sync, nur Tempo oder Phrasen-Sync. Ein Rechtsklick auf **PLAY** startet ein gecuetes Deck auf der nächsten Phrase des Masters ([Phrasen](phrases.md#auf-der-phrase-mixen)).
- **Q** (Quantisieren) lässt Cues, Loops und Sprünge auf dem Beat landen.
- **KEY SYNC** verschiebt das Deck um höchstens zwei Halbtöne in eine Tonart, die harmonisch zum **MASTER**-Deck passt (dieselbe Camelot-Zahl oder eine benachbarte); passt sie schon, ändert sich nichts. Beim Ausschalten kehrt das Deck zur ursprünglichen Tonart zurück.
- **‹ ±0 ›** im Deck-Kopf verschiebt die Tonart um je einen Halbton; Klick auf den Wert setzt zurück.
- **KEYLOCK** hält die Tonart, wenn sich das Tempo ändert (auch bekannt als Master Tempo).
- Bend per Tastatur: `W` / `E` und `U` / `I`, solange gehalten.

### Tonart gegenüber den anderen Decks

Ab Version 0.8 ist die **TONART** im Kopf jedes Decks unterstrichen, solange ein anderes Deck spielt. So siehst du auf einen Blick, ob die beiden Tonarten zusammenpassen:

- eine durchgehende grüne Linie: die Tonarten **passen** (dieselbe Tonart, ein Schritt im Quintenzirkel oder die parallele Dur- bzw. Molltonart);
- eine gestrichelte gelbe Linie: ein **Energiewechsel** (ein Ganzton oder Halbton nach oben oder unten, oder ein Schritt mit getauschtem Dur und Moll), ein Wechsel, der die Stimmung bewusst hebt oder senkt;
- eine rote Linie, mit zwei Strichen durchgestrichen: die Tonarten **beißen sich**.

![Zwei Decks, deren Tonarten sich nach einer Tonverschiebung von +1 auf Deck 2 beißen](../img/key-relation.png)

Verglichen wird die Tonart, die du hörst: Die Tonverschiebung zählt mit, und ohne **KEYLOCK** auch das Tempo (auf den nächsten Halbton). Spielen mehr Decks, zeigt die Linie die schlechteste Paarung. Fahr mit der Maus über die Linie, dann steht es in Worten da, etwa „Beißt sich mit Deck 1 (11B)“. War sich die Analyse bei einer Tonart unsicher, steht der Prozentwert gelb darunter; siehe [Wie sicher die Analyse ist](beatgrid.md#wie-sicher-die-analyse-ist). Die Farben sind unsere eigenen und folgen dem Rest der App: Grün passt, Gelb will bedacht sein, Rot warnt.

## Phase und Tempo zwischen den Decks

Die Leiste unter den Wellenformen vergleicht jedes Deck mit dem **Bezugsdeck**: dem Sync-Master, sonst dem Deck, das spielt. **PHASE ZU 1** nennt es.

- Das Lineal reicht einen halben Beat zu jeder Seite. Die Mitte ist der Beat des Bezugsdecks; die eigene Linie des Decks (in seiner Farbe, neben seiner Ziffer) steht dort, wo sein Beat fällt. Links der Mitte ist hinterher, rechts voraus.
- Rechts daneben: der Tempounterschied in BPM und die Phase in Millisekunden.
- Stimmen Tempo und Phase beide (auf 0,05 BPM und 2 % eines Beats), wird die Mitte eine durchgehende grüne Linie, und die Anzeige sagt **SYNCHRON**.

Zum Angleichen von Hand bringst du den Tempounterschied mit dem Tempo-Fader auf ±0.00 und schiebst dann mit dem Jogwheel oder den Bend-Tasten nach, bis die Linie in der Mitte steht.

**ÜBEN** rechts in der Leiste schaltet SYNC auf allen Decks aus und lässt es aus, damit du ohne üben kannst. Ein weiterer Klick gibt SYNC wieder frei.

## Booth-Ansicht

**Ansicht › Booth-Ansicht** (`⌥⇧⌘B`, unter Linux und Windows `Strg+Alt+Umschalt+B`) öffnet die Decks in einem eigenen Fenster, so groß, dass man sie aus ein paar Metern lesen kann: die Wellenform, BPM, Tonart, die Restzeit und die Phrase mit dem Countdown zur nächsten. Stell es auf einen zweiten Bildschirm in der Kabine, oder doppelklicke für Vollbild. Alles wächst mit dem Fenster: Auf einem 1080p-Bildschirm sind BPM und Zeit etwa dreimal so groß wie am Deck. Es zeigt, was Perform zeigt, Bild für Bild; im letzten Zehntel eines laufenden Tracks wird seine Zeit gelb.

![Die Booth-Ansicht mit zwei Decks](../img/booth.png)

Die Booth-Ansicht ist ein Fenster der Desktop-App; der Raspberry-Pi-Kiosk hat kein zweites Fenster.

## Jogwheels

Am Controller scratcht, bendet oder sucht das Jogwheel. Am Anfang des Tracks kann der Platter noch acht Sekunden in die Stille zurück, damit ein Scratch vor dem ersten Beat Platz hat. Der Vinyl-Modus wird pro Deck und unter **Einstellungen › Controller › Decks › Jogwheel** geschaltet. Der Platter auf dem Bildschirm zeigt, wo du bist. Auf den Player-Screens suchen ◀◀ und ▶▶, solange gedrückt; sie und die CALL-Tasten umschließen das Jogwheel ([Die Mitte des Decks](#die-mitte-des-decks)).

## Slip und Censor

**SLIP** lässt dich loopen, cuen oder scratchen, während der Track im Hintergrund weiterläuft; lässt du los, ist er dort, wo er wäre.

**Censor** gibt es am Controller und als Pad-Modus **CENSOR** (siehe unten): Das Deck spielt mit Slip rückwärts und läuft dann dort weiter, wo es wäre. 

### Reverse und Cut in

**REV** über **SLIP** spielt das Deck rückwärts, bis du die Taste wieder drückst; mit **SLIP** kommt der Track dort zurück, wo er gewesen wäre. **CUT IN** unter dem Tempobereich lässt den Kanal des Decks zum Master durch, als stünde der Crossfader auf seiner Seite offen, solange du die Taste hältst: für Cuts und Scratch-Muster bei geschlossenem Crossfader. Der Kanalfader zählt weiter. Die beiden Tasten kommen in den Block des Plattentellers, wo sechs Tasten in seine Höhe passen (ein Fenster ab 1440 × 900); in niedrigeren Decks, etwa bei 1280 × 800, behält der Block seine vier Setup-Tasten, und REV und CUT IN gibt es nur am Controller. Am Controller: `deck.reverse` und `deck.cut_in`. Beides ist in der Software getestet, an einem echten Controller noch nicht ausprobiert.

## Loops und Beat Jump

**LOOP** startet einen Loop der angezeigten Länge, **½** und **2×** ändern sie; **IN** / **OUT** / **EXIT** machen einen manuellen. Mehr in [Cues und Loops](cues-and-loops.md).

**−** und **+** (mit der Sprungweite auf der Taste) springen um Beats; die Weite stellst du im Pad-Modus **BEAT JUMP** ein, von 1/8 bis 64 Beats.

## Pads und Pad-Modi

Die sechzehn Pads links an jedem Deck ändern mit dem Modus ihre Bedeutung. Wähle einen Modus mit **‹ ›** neben seinem Namen, oder klicke den Namen für die Liste. `⇧⌘D` und `⇧⌘S` schalten bei Deck 1 durch, `⇧⌘;` und `⇧⌘K` bei Deck 2. Am Controller leuchten die Pad-Modus-Tasten für den aktuellen Modus; Pads leuchten bei Aktivität, dunkler wenn belegt.

| Modus | Die Pads |
|---|---|
| **HOT CUE** | Hot Cues A bis H anspringen oder setzen; Bank mit ‹ › |
| **BEAT LOOP** | So viele Beats loopen; erneut drücken beendet |
| **BEAT JUMP** | Um so viele Beats springen; ‹ › stellt die Weite |
| **SAMPLER** | Sampler-Slots spielen: ungerade Decks Pads 1–8, gerade Decks 9–16 |
| **HOLD FX** | Beat- und Release-Effekte, solange gehalten; zwei Seiten mit ‹ › |
| **KEYBOARD** | Den gewählten Hot Cue bei −3 bis +4 Halbtönen spielen |
| **KEY SHIFT** | Die Tonartverschiebung von −3 bis +4 setzen |
| **SLICER** | Einen von acht Slices spielen, solange gehalten; Bereich 4 bis 64 Beats |
| **STEMS** | Die getrennten Stems stummschalten und formen, siehe [Stems](stems.md) |
| **MEMORY CUE** | Die Memory Cues des Tracks anspringen |
| **CENSOR** | ¼ bis 32 Beats zensieren, dann dort weiterlaufen, wo es wäre |
| **PATTERN** | Sampler-Sequenzen speichern und abrufen |
| **LIGHTING** | A–F Looks, G Strobe, H Flash, siehe [Lichtshow](light-show.md) |
| **ROLL** | 1/32 bis 4 Beats rollen, solange gehalten; SICHERN behält ihn, siehe [Loop Roll](cues-and-loops.md#loop-roll-und-sichern) |
| **PHRASE** | A eine Phrase zurück, B eine weiter, C zum markierten Drop, D markiert den Drop, E–H zum nächsten Build-up, Drop, Breakdown und Outro, siehe [Phrasen](phrases.md#phrasenspruenge-und-der-drop) |
| **CUE-EDIT** | Ein Pad wählt den Hot Cue, der neben der Liste bearbeitet wird, siehe [Cues](cues-and-loops.md#hot-cues-in-perform-bearbeiten) |

Die **GRID**-Taste neben dem Modus tauscht die Pads gegen das Grid- und Gain-Panel; siehe [Beatgrids](beatgrid.md#ein-grid-korrigieren-waehrend-der-track-laeuft).
