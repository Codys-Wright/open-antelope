# Capture #4 — Mixer write semantics (2026-05-05)

## Setup

- Same Mac, Galaxy 32 attached, Launcher + Control Panel both already
  open at capture start.
- 60 s capture on `lo0`.
- User actions, in rough order:
  1. ~13.8 s — toggle mute on a stereo-linked strip (mute ON)
  2. ~14.3 s — toggle the same mute (mute OFF)
  3. ~15.5–18.7 s — drag a level fader up to ~12 and back to 6
  4. ~18.7 s onward — drag a pan knob across the full range and back

## Pcap

`captures/20260505-134330_cp-mute-toggle-2.pcap` (108,500 packets).

## Confirmed: Control Panel reuses Launcher's TCP socket

Control Panel does *not* open a new connection to `:2030`. It writes
through Launcher's existing stream (`127.0.0.1:51906 ↔ :2030`,
established during capture #3). `AntelopeGo`'s persistent stream
(`64738 ↔ :2030`) sent zero application bytes during all 60 s — it
remains a passive cyclic-state subscriber.

This means Launcher's process hosts the actual UI for Control Panel and
multiplexes its control writes onto the single existing socket.

## Confirmed: `set_mixer` is a full-strip-replacement RPC

Every UI action emitted exactly one of these (per affected sender):

```json
["set_mixer", [<strip>, <sender>], {
  "sender": <int>,
  "level":  <int>,
  "pan":    <int>,
  "mute":   <0|1>,
  "solo":   <0|1>,
  "send":   <int>
}]
```

- Positional `args = [strip_index, sender_index]`. `strip_index` was 0
  in this capture (single strip touched). `sender_index` was 1 or 2.
- The `kwargs` object always carries the **entire current state of the
  strip-sender slot**, even when only one field changed. Changing
  `mute` re-sends `level`, `pan`, `solo`, `send` unchanged.
- Stereo-linked strips send **two RPCs per click**, one for each sender
  (sender 1 and sender 2). The link is enforced client-side; the
  protocol sees two independent writes at the same instant.
- Drags emit one RPC per visible UI tick (~30/s) with no batching.

### Decoded action timeline

| t (s) | Frames | Action                                           |
|------:|-------:|--------------------------------------------------|
| 13.80 |    0–1 | mute ON, senders 2 + 1 (stereo pair)             |
| 14.25 |    2–3 | mute OFF, senders 2 + 1                          |
| 15.51 |    4–5 | level 6 → 7 on both senders                      |
| 15.52 |    6–7 | level 7 → 8                                      |
| 15.55 |    8–9 | level 8 → 9                                      |
| 15.59 |  10–11 | level 9 → 10                                     |
| 15.62 |  12–13 | level 10 → 11                                    |
| 15.66 |  14–15 | level 11 → 12 (peak)                             |
| 15.90 |  16–17 | level 12 → 11 (dragging back down)               |
| ...   |  18–27 | continue draining to level 6                     |
| 18.07 |     28 | pan drag begins on sender 1 only                 |
| 18.07–18.71 | 28–58 | pan walks 2 → 62 → 2 (full sweep)         |

The pan drag was on sender 1 only — implies user un-linked the stereo
pair before dragging pan, or pan-link is independent of stereo-link.

## Confirmed: `seq` is per-cmd-class, not global

Cyclic stream on cmd 115 ran for 542 frames during this capture (60 s ×
~9 fps). `seq` stayed at **320 the entire time** despite 59 mixer writes.

Therefore writes to the mixer state class do **not** advance cmd 115's
seq. Each cmd code (i.e. each cyclic_reports key in
`initialize_format`) has its own seq counter. Mixer writes presumably
advance the seq of *another* cmd class (one we haven't yet identified
in the cyclic stream).

This shapes our reimplementation: maintain N independent
state-machines + seq counters, one per cmd code. Don't try to use a
single global seq.

## Decoded `set_mixer` value ranges (Galaxy 32, FW 8.24)

From this single capture only — provisional, ranges may extend:

- `level`: integer, observed 6–12. Resting value 6. Likely a 7-bit
  fader index (0..127 expected) rather than dB.
- `pan`: integer, observed 2–62. Resting value 2 (hard left for
  sender 1 of a stereo strip is plausible). Likely 6-bit (0..63),
  with 32 as center.
- `mute`, `solo`: booleans (0/1).
- `send`: constant 96 across all observed frames. Almost certainly an
  FX-bus selector or a "no send" sentinel; needs a different capture
  scenario to disambiguate.

## Outstanding

- Identify the cmd code whose cyclic_reports schema lists mixer state
  fields. Look for a cyclic stream on stream 2 with `cmd != 115` and
  contents containing `level/pan/mute/strip` keys.
- Confirm `level` units (toggle a known dB-marked fader) and `pan`
  center value.
- Decode whether the server `ack`s individual `set_mixer` calls back
  on the wire, or only reflects state in cyclic pushes.
- Capture an AFX2DAW session for the AFX-related call set.
