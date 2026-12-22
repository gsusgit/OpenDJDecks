---
title: Safe during a set
description: The audio line in the status band, what happens when the audio interface is lost, and the check before the gig.
keywords: [lock, locked, performance lock, sleep, awake, screen saver, background, pause analysis, crash, restore, recover, killed, power cut, session, audio, output, device, interface, latency, dropouts, xrun, lost, unplugged, disconnected, sound card, gig check, before the gig, disk space, missing files, safety, dead air, silence, nothing cued, running out]
features: [perform-dead-air, shell-audio-health, shell-gig-check, shell-crash-restore, shell-perform-lock]
---

OpenDJDecks keeps an eye on the things that can end a set early. This page explains what it shows and what you can do.

## The audio line

The status band at the bottom right always shows **AUDIO**, the output that plays, its latency in milliseconds and the dropouts so far. The line in front of it says the state at a glance:

| Line | Meaning |
|---|---|
| Solid green | Audio runs without dropouts |
| Dashed yellow | A dropout in the last 20 seconds |
| Struck | The device is lost |
| Half height | Audio has not started yet; it starts with the first track |

If dropouts keep coming, raise the buffer size in **Preferences › Audio**. The device, buffer size and headphone output there apply at once, without a restart. Only a new sample rate waits for the next start.

## Dead air

When the track on air is about to run out and no other deck is cued, OpenDJDecks warns before the music stops: *Dead air in 0:24* in red over the foot of the list in Perform, with which deck runs out, and the same words in the status band. **LOAD NEXT** in the warning loads the queue's next track to a free deck; with an empty queue it tells you to load one. The warning goes as soon as a deck is cued (a track loaded and not played out, or playing with its fader down) or the music carries on on another deck.

![The dead-air warning over the foot of the list with LOAD NEXT, and in the status band](../img/dead-air.png)

How early it warns is set in the queue under **WARN BEFORE SILENCE**: **15 S**, **30 S** or **60 S** before the end. With auto-play on and a track in the queue it does not warn, because auto-play takes care of it.

## When the audio interface is lost

If the interface is unplugged or stops working, a red band appears under the top bar at once and names the device. The decks wait where they were: tracks, positions, loops and the mixer stay as they are.

![The band when the audio output is lost](../img/audio-lost.png)

- Plug the interface back in: the sound returns by itself on the same device.
- **SWITCH OUTPUT** goes on on the computer's own output straight away.
- **TRY AGAIN** opens the lost device once more.

A device counts as lost when the system reports it gone, or when it has not asked for audio for one and a half seconds.

This was tested with a simulated device that fails the way an unplugged interface does. It has not yet been checked with a real interface being unplugged on every system.

## The gig check

Open the menu next to **GIG** in the top bar and press **RUN GIG CHECK**, or choose **View › Gig Check** (`⌥⇧⌘C`, `Ctrl+Alt+Shift+C` on Linux and Windows). A band shows four results:

- **AUDIO OUTPUT**: the device, its latency, whether master and headphones both have an output, and dropouts so far.
- **CONTROLLER**: the connected controller.
- **RECORDING SPACE**: free space where recordings go, and roughly how many hours of recording fit.
- **TRACK FILES**: tracks of the library whose file is missing.

A solid green line is ready, a dashed one is worth a look, a struck one needs fixing before you play. **CHECK AGAIN** runs it once more, **CLOSE** hides the band.

## After a crash

While you play, OpenDJDecks writes the state of the decks next to your library once a second: the tracks, their positions, tempo and range, keylock, key shift, sync, loops, and the mixer. It writes a new copy and then swaps it in, so a crash at any moment leaves a complete state behind.

If the app did not close properly, the next start offers it back in a band under the top bar:

![The restore offer after a crash](../img/restore.png)

- **RESTORE DECKS** loads the tracks where they were, with tempo, loops and the mixer, and opens Perform. The decks wait for **PLAY**.
- **START EMPTY** leaves the decks empty.

A recording that was running is kept either way. Its file is made whole up to the moment of the crash and is listed under Recordings with the tracklist so far. The band says how long it is.

## The performance lock

**LOCK** in the top bar (or **View › Lock for the Set**, `⌥⇧⌘K`, `Ctrl+Alt+Shift+K` on Linux and Windows) turns into a yellow **LOCKED** (on windows narrower than 1500 px the key is a padlock that fills yellow). While it is on:

- No track is loaded onto a deck that is playing. A stopped deck still loads, from the list, by dragging or from the controller.

**Preferences › Controller › Lock** chooses what else LOCK blocks. Deleting and beatgrid edits are off by default:

- Nothing is deleted: no list, no tracks from a list or the collection, no hot or memory cue, no registered stick.
- No beatgrid changes: the GRID key does not open, and grid keys, tap tempo and analysis lock do nothing.

Whatever is blocked says so in the status line. Click **LOCKED** to unlock.

![LOCKED in the top bar during a set](../img/lock.png)

## While decks play

As long as a deck in Perform plays, and for five seconds after the last one stops:

- The computer and its display stay awake. macOS and Windows are asked directly; on Linux this uses `systemd-inhibit`, and on a system without it the screen may still go dark, so set the power settings there by hand.
- Background work waits: automatic analysis, separating stems for a batch of tracks, and automatic stick sync. A track you ask to analyse by hand still runs, and the stems of a track on a deck are still separated.

This happens whether or not the lock is on.
