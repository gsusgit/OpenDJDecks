---
title: The mixer
description: Trim, EQ, channel FX, faders, crossfader, headphones and master, and the options for each.
keywords: [mixer, external mixer, eq, kill, bass swap, swap, clip, trim, gain, fader, crossfader, headphones, phones, cue, master, level, limiter, meter, vu, booth, mic, microphone, talkover, auto fader, stem button, auto gain]
features: [mixer-trim, mixer-eq, mixer-eq-mode, mixer-channel-fx-knob, mixer-channel-fader, mixer-fader-curve, mixer-crossfader, mixer-crossfader-curve, mixer-crossfader-assign, mixer-crossfader-toggle, mixer-headphones, mixer-master-meters-limiter, mixer-master-cue, mixer-booth, mixer-auto-channel-fx-fader, mixer-mic-aux, mixer-auto-gain-toggle, mixer-stem-button, mixer-eq-kill, mixer-eq-swap, mixer-split-cue, mixer-external-mode, mixer-crossfader-curve-key, mixer-eq-values, mixer-clip-indicator, mixer-control-anatomy]
---

The mixer stands between the decks. Press **MIXER** in the top bar (`⌥⌘M`) to hide it when your controller does the job; the decks then meet in the middle.

## A channel

From top to bottom: the channel number with its **CLIP** lamp, **TRIM**, **HI**, **MID**, **LOW**, **CH FX** (the Channel FX knob), **STEM** and **CUE** side by side, and the channel fader with its meter. Every knob and the fader stand on the channel's centre line, and each knob's name sits right under it. Drag a knob up or down to turn it; double-click (or double-tap) it to reset it to the centre.

While you turn a knob, the name under it shows its value, and it goes back to the name when you let go: TRIM and the EQ in dB (**OFF** when an isolator band is turned fully down), CH FX as the filter side and depth (**LP40** is a low-pass at 40 %, **HP25** a high-pass at 25 %), other Channel FX as a signed percent.

- **TRIM** sets the level of the channel. **Auto gain** in **Preferences › Controller › Mixer** levels tracks by their analysed loudness first, without pushing the peak the deck plays over full scale, so trim can stay at the centre. Each track can be corrected by ±0.5 dB steps in the [GRID panel](beatgrid.md#fix-a-grid-while-the-track-plays).
- The **EQ** knobs default to an isolator. **Preferences › Controller › Mixer › EQ** switches between **ISOLATOR** and **CLASSIC EQ**.
- **CH FX** drives the selected Channel FX; see [Effects](effects.md#channel-fx).
- **STEM** turns the channel's HI, MID and LOW knobs into controls for the vocals, the instruments and the drums of that track. The middle position is full level; the normal EQ stays as you left it. See [Stems](stems.md).
- **CLIP** lights red once the channel has gone over full scale before the fader (after trim and EQ), and stays lit so you see it even if you looked away. Turn the trim down, then click the lamp to clear it; the click clears every clip indicator, the master's too.

## Knobs, faders and meters

Each knob draws its value as an arc on its ring: from the small mark at the top for **TRIM**, the EQ knobs and **CH FX**, which turn both ways from the middle, and from the start for **MIX** and **LEVEL**. While you drag a knob its value stands above it and in the legend below (`−6.0`, `LP35`). The fader caps have a centre line to read them by.

The channel meters and the **MASTER** meter in the top bar hold their peak: a short tick stays at the highest recent level for about a second and a half, then falls back. It turns amber near the top and red at clip. The meters are never smoothed: they show the sound as it is.

## Bass swaps

![The mixer with one deck's LOW killed and a LOW swap waiting for the next bar](../img/mixer-bass-swap.png)

The names **HI**, **MID** and **LOW** under the EQ knobs are kill keys: tap one to take that band out (it fills in yellow and reads **KILL**), tap it again to bring the band back. The knob stays where it is; when you release the kill, the band comes back at the knob's value. With the isolator EQ a killed band is silent; with the classic EQ it is at the knob's lowest setting (−26 dB). With **STEM** on, the same keys mute the part their knob controls (vocals, instruments, drums) and read **KILL** while it is muted, so the kills stay under your fingers in every mode.

The swap row under the channels (marked with two opposed arrows) exchanges one band between the two decks in the mix with one tap:

1. Kill the LOW of the incoming deck (or turn it down) while the playing deck has its bass.
2. Tap **LOW** in the swap row. The two decks trade their LOW knob and kill: the incoming deck gets the bass, the outgoing deck loses it. **MID** and **HI** do the same for their bands.

The key at the end of the row sets when the swap happens: **NOW** (at once), **BEAT** (on the next beat) or **BAR** (on the next downbeat), counted on the master deck's beatgrid. Click it to step through the three. While a swap waits for its beat or bar, its key shows an outline; tap it again to cancel. When no deck is playing there is no beat to wait for, and the swap happens at once.

The swap acts on the two loudest playing decks. When only one deck plays, it swaps with the next deck that has a track loaded; with nothing playing, decks 1 and 2. With four decks, the row names the pair (for example **2/3**).

A controller can do both: map `mixer.eq_kill` (with `band = "low"`, `"mid"` or `"high"`) to a button of a channel, and `eq_swap` (with a `band`) to any button; see [Controller mappings](controllers.md). The guided controller setup asks for the kill keys too (all three bands on the two-deck templates, HI and LOW on the battle template, LOW on four decks); skip the ones your controller does not have. The two shipped controller mappings do not use them, and they have not been tried on a hardware controller; they are tested in software only.

## Crossfader

Below the mixer, the crossfader blends between its sides. The small **1** / **2** / **3** / **4** keys left and right send a deck to side A or B; press again to put the deck straight through.

**AUTO** beside the crossfader turns on Auto Fader: the crossfader also swaps the basses of the two sides and keeps the decks on it in tempo with the master.

**XF** above AUTO takes the crossfader out of use: while it is dark, every channel plays wherever the crossfader stands, as if each deck were put straight through. Press it again to use the crossfader; a controller button can do it with `crossfader_toggle`.

**BLEND** right of the crossfader curve turns on **Tempo Blend**: moving the crossfader glides the tempo linearly between the A and B decks while keeping beats in phase (with a 4% dead zone at each end, clean master handover, and automatic quantized start on the next bar when the incoming deck is stopped). On the MX2, **SHIFT + SYNC** toggles it; a controller button can map `tempo_blend`.

The key right of the B side shows the **crossfader curve** as a small drawing: two arcs for constant power (smooth blends), two straight lines for linear, and two steep corners for cut (scratching: both sides full until the last few percent). Click it to step to the next curve. It is the same setting as the **Crossfader curve** in **Preferences › Controller › Mixer**, where the **Channel fader curve** (linear, smooth, sharp) also lives; a controller button can do it with `crossfader_curve`.

**CUT IN** on a deck (see [Perform](perform-basics.md#reverse-and-cut-in)) lets a channel through as if the crossfader were open on its side, for as long as you hold it.

## Headphones and master

**PHONES** has the **MIX** between cue and master and the **LEVEL**. Press **CUE** on a channel to listen to it. On a controller, the master cue button listens to the master.

**SPLIT** (split cue) puts the cue in your left ear and the master in your right, both in mono, so you can hear both on one pair of headphones; **MIX** has no effect while it is on, **LEVEL** still does. A controller button can switch it with `split_cue`. It is tested with generated signals; it has not been tried at a gig. With only one stereo output, **Preferences › Audio › One stereo output** sends exactly this to outputs 1/2 ([Routing](preferences.md#routing)).

## External mixer

With **Preferences › Audio › Mixer: EXTERNAL**, each deck plays on its own outputs into an external mixer and the mixer in the app steps aside: the channel strips give way to a plate that says **EXTERNAL MIXER** and names each deck's outputs (for example deck 1 on **OUT 3/4**). Trim, EQ, faders, crossfader and channel **CUE** are then on the external mixer. See [Routing](preferences.md#routing).

![The mixer column with an external mixer: deck 1 on 3/4, deck 2 on 7/8](../img/mixer-external.png)

**MASTER** sets the output level with **−** and **+**, or the slider, and has a meter and a safety limiter that is always on. The record button and time sit next to it; see [Recording](recording.md). The booth output is set with the controller's booth knob.

## Microphone and aux

**MIC** in the bar below the mixer switches on an input, with the level, a meter and an input device selector. **TALK** ducks the music while you speak. The mic signal goes through the mixer, so Tempo FX and the recording include it.
