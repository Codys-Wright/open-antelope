# Capture #2 — Control channel framing decode (2026-05-05)

## Setup

Same Mac, same Galaxy 32, no Antelope GUI open. AntelopeGo background
agent already holds the persistent control-channel connections we want to
study (carried over from capture #1).

## Pcap

`captures/20260505-132901_control-2030.pcap` — 30 s on `lo0`,
52,382 packets.

## TCP streams of interest

| Stream | Endpoints                             | Frames (each dir) | Notes                              |
|-------:|---------------------------------------|------------------:|------------------------------------|
|      1 | `127.0.0.1:2030 ↔ 127.0.0.1:64738`    |               266 | control-channel cyclic state push  |
|      2 | `127.0.0.1:2030 ↔ 127.0.0.1:64777`    |               266 | second control-channel session     |
|      3 | `127.0.0.1:2029 ↔ 127.0.0.1:64737`    |                51 | admin "notification" status feed   |

## Confirmed: control-channel framing

Every TCP frame on the control (2030) and admin (2029) channels carries:

```
+----+----+----+----+--------------------------------+
|        u32 length (big-endian, INCLUSIVE)          |  4 bytes
+----+----+----+----+--------------------------------+
|              UTF-8 JSON body                       |  length - 4 bytes
+---------------------------------------------------+
```

- Big-endian u32 length prefix.
- **Length includes its own 4 bytes.** JSON body is `length - 4` bytes.
- Frames concatenate directly with no delimiter; the next frame begins
  at offset `start + length`.
- No magic bytes, no compression, no encryption.

Verified by parsing 15 consecutive frames of stream 1 and 8 of stream 3
with `tools/decode_frames.py`.

## Confirmed: control envelope (port 2030, `type:"cyclic"`)

```json
{
  "type": "cyclic",
  "protocol_version": 1,
  "header": {
    "cmd":  <integer opcode>,
    "seq":  <integer; sequence of last processed command, echoed>,
    "ext2": <integer bitmap>,
    "ext3": <integer; meaning unknown>
  },
  "contents": { ... device-specific state ... }
}
```

- `cmd=115` for cyclic device-state push (Galaxy 32). Other cmd codes will
  appear when we capture commands; **115 is just the "broadcast cyclic"
  opcode for this device class.**
- `seq` is **stable across 30 s of idle pushes** (locked at 320 in this
  capture). Hypothesis: it echoes the last *command* sequence the server
  processed, so cyclic pushes carry the most recent ack-correlator value.
- `ext2 = 0x3FFFFFFF` (30 low bits set) — almost certainly a "valid
  fields" bitmap covering the first 30 entries of `contents`. Will
  fluctuate when fields drop in/out (e.g. cable unplugged).
- `ext3 = 0` always observed; could be a higher-bits extension of the
  same bitmap, or reserved.
- Frames are **byte-identical** across the 30 s window because the device
  state itself is idle — no diff suppression on the server side.

## Confirmed: admin envelope (port 2029, `type:"notification"`)

```json
{
  "type": "notification",
  "contents": "<plain text with embedded \\n>",
  "state": "running"
}
```

Different envelope shape from 2030: no `header`, no `protocol_version`,
no `cmd/seq`. The `contents` field is a free-form human-readable string
verbatim suitable for a status panel:

> Server ver. 1.8.19 running on 192.168.0.38, 100.123.80.40, 10.10.10.186
> port 2029
>
> Accepts remote connections to devices.
>
> Plugged devices:
> Galaxy32 with SN:4202524000109
>
> Connected clients:
> 127.0.0.1
> 127.0.0.1
>
> Status: running

Cadence: ~0.45 fps (every ~2.2 seconds). Identical content across the
window.

> The "Accepts remote connections to devices." string is significant:
> the server itself documents that cross-host control is in scope at the
> protocol level. This validates the project's "Linux client controlling
> hardware on a Mac/Windows host" milestone.

## Sample frames (saved as reference)

- `notes/samples/cyclic_state_galaxy32_idle.json` — full 4443-byte JSON
  body of one cyclic push, pretty-printed. Contains the entire 79-field
  device-state schema for Galaxy 32 firmware 8.24 (sample fields:
  `power_on`, `current_preset`, `sync_source`, `adat_present`,
  `spdif_present`, `freq_left/right`, `mute_left/right`, `level`, …).
- `notes/samples/admin_notification_idle.json` — one admin notification.

## Client → server traffic on persistent connections

**Empty** for the duration of the capture, on all three streams. The
clients just open a TCP socket and listen; subscription is implicit.

This implies command-side behavior must be observed on a *fresh*
connection (e.g. open Launcher, or open Control Panel and move a knob).
Plan that as capture #3.

## Outstanding

- Capture a fresh client connection (Launcher startup) to see:
  - the handshake/subscribe message, if any;
  - command framing (probably the same length-prefix + envelope, with
    a different `cmd` value).
- Capture during active Control Panel UI manipulation to see:
  - which `cmd` value writes a parameter;
  - whether `seq` advances and the cyclic push's `seq` follows.
- Decode `ext2` field-bitmap mapping to specific contents keys (probably
  by toggling cable presence, etc., and watching which bit clears).
