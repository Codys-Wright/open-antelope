# Antelope Manager Server — Wire Protocol (WIP)

> Living document. Confirmed sections cite the capture file that proved
> them. Hypothesis sections are ideas to verify in subsequent captures.

## What we know from public docs

- LAN-resident server bridging Antelope hardware ↔ Antelope software
  (Launcher, Control Panel, AFX2DAW).
- Multicast announces "~3×/sec on every interface" (we measure ~4×/sec —
  see capture-1 notes).
- Stays on the local broadcast/multicast domain.

## Confirmed: discovery (UDP multicast)

Source: `captures/20260505-130940_idle-en0.pcap`,
`captures/20260505-131405_idle-lo0.pcap`. Server v1.8.19, Galaxy 32.

- **Group:** `239.192.5.8`  (IANA Organization-Local Scope)
- **Port:** `5008` UDP
- **Source:** server emits one announce stream **per network interface**,
  bound to that interface's address; ephemeral source port per stream.
- **Cadence:** payload declares `"interval": 500.0` ms; observed ~2 pps
  per service type (~4 pps aggregate when two types are present).
- **Wire framing:** none. One UTF-8 JSON object per UDP datagram. No
  length prefix, no compression, no encryption.

### Announce JSON envelope

```json
{
  "ip": "<host ip>",
  "port": <tcp port>,
  "uuid": "<service-instance uuid, stable while server runs>",
  "name": "<human-readable label + DNS-SD-style fqdn>",
  "type": "_<service>._tcp.local.",
  "protocol": "TCP",
  "properties": { /* type-specific */ },
  "interval": 500.0
}
```

The `name` field embeds an mDNS/DNS-SD-style fully-qualified service name
ending in `._tcp.local.`. Antelope reuses the naming convention of
Bonjour but does **not** use real mDNS as the carrier — they multicast on
their own group/port instead.

### Service type: `_antelope_admin._tcp.local.`

The Manager Server itself.

- TCP port: **2029**
- `uuid`: server-instance, stable across interfaces and across reconnects
  while the same server process runs.
- `properties`:
  - `server_version`: e.g. `"1.8.19"`.

### Service type: `_antelope_control._tcp.local.`

A control endpoint for one connected device. The server emits one such
announce per attached device.

- TCP port: **2030** (single port shared across devices? to be confirmed
  when we attach a second device).
- `uuid`: per-device, stable while the device stays attached.
- `properties` (Galaxy 32 example):
  - `device_name`: `"Galaxy32"`
  - `serial_number`: device serial (string)
  - `hardware_version`, `firmware_version`: dotted strings
  - `connection_type`: `"Thunderbolt"` / (likely also `"USB"`/`"Ethernet"`)
  - `mode`: `"app"` (other modes hypothesized: `"recovery"`, `"standalone"`)
  - `vendor_id`, `product_id`: USB-style VID/PID hex strings
  - `server_version`: same value as the admin announce

## Confirmed: control-channel framing

Source: `captures/20260505-132901_control-2030.pcap`.

Every TCP frame on both the control (2030) and admin (2029) channels uses
the same wire framing:

```
[ u32 length, big-endian, INCLUSIVE of these 4 bytes ]
[ UTF-8 JSON body, (length - 4) bytes              ]
```

Frames concatenate with no delimiter. No magic, no compression, no TLS.

### Port 2030 envelope — `type:"cyclic"` (device state push)

```json
{
  "type": "cyclic",
  "protocol_version": 1,
  "header": { "cmd": <int>, "seq": <int>, "ext2": <int>, "ext3": <int> },
  "contents": { ... 79 device-state fields ... }
}
```

- `cmd=115` for Galaxy 32 cyclic state push (per-device-class opcode).
- `seq` echoes the last command sequence the server processed; stays
  pinned across idle cyclic pushes. Use it to ack-correlate writes.
- `ext2` is a bitmap of "valid fields" in `contents` (observed
  `0x3FFFFFFF` while idle). `ext3` always 0 in idle captures.
- Cadence: ~10 Hz; full state retransmitted each frame, no diff
  suppression.
- See `notes/samples/cyclic_state_galaxy32_idle.json` for a complete
  sample frame body (Galaxy 32, FW 8.24).

### Port 2029 envelope — `type:"notification"` (admin status)

```json
{
  "type": "notification",
  "contents": "<plain text with embedded \\n>",
  "state": "running"
}
```

Simpler envelope: no `header`, no `protocol_version`. The `contents`
string is human-readable status text intended for a Launcher status
panel — it includes the server version, all bound IPs, the device list,
and the current connected-client list. Cadence: ~0.45 Hz.

The notification text explicitly states the server *"Accepts remote
connections to devices."* — i.e. cross-host control is in scope at the
protocol level.

## Confirmed: client → server is positional-RPC JSON

Source: `captures/20260505-133610_launcher-cold-start.pcap`.

Every client→server frame on port 2030 carries the same length-prefixed
framing as the server side, but the JSON body is a **top-level array**
representing a positional function call:

```json
[ "<method_name>", [ <args>... ], { <kwargs>... } ]
```

- Three fixed positional slots: method, args, kwargs.
- `args` is a JSON array of positional values; empty `[]` is common.
- `kwargs` is a JSON object; common keys: `ext3` (sub-index, 0..N),
  `return_headers` (bool, asks for header echo in reply).

This is essentially a Python-style call signature serialized to JSON.

## Confirmed: server uses `cyclic` and `single` envelopes

| `type`           | Use case                                                  |
|------------------|-----------------------------------------------------------|
| `"cyclic"`       | Periodic full-state push (~10 Hz). Cmd is per-device-class. |
| `"single"`       | Single-field/object state delta or RPC reply.              |
| `"notification"` | Human-readable status text (port 2029 only).               |

`seq` advances only on writes (`set_*`, `clear_*`). Reads echo the
current snapshot value. Cyclic pushes carry the most recent seq so
clients can ack-correlate writes.

## Confirmed: handshake = `initialize_format`

A fresh client opens a TCP connection to `:2030` and immediately sends:

```json
["initialize_format", [{
  "authorative": true,           // sic
  "version": 24,
  "cyclic_reports": { "0x<cmd>": [ [field, type, count], ... ], ... },
  /* more report-class keys */
}], {}]
```

The client uploads the schema it expects the server to use. The hex keys
in `cyclic_reports` correspond directly to the wire-level `header.cmd`
values used in subsequent cyclic frames. This means the server has a
binary serialization path keyed by these schemas; the JSON
`contents` we observe is one possible rendering.

A complete sample (Antelope Launcher startup, schema version 24,
Galaxy 32) lives at `notes/samples/client_initialize_format.json`
(~75 KB).

## Confirmed: full RPC catalog from `initialize_format` schema

The handshake spec (`notes/samples/client_initialize_format.json`,
schema version 24) contains:

- **`cyclic_reports`** with **2 entries**:
  - `0x73` (=115): 78 fields of top-level device state (preset, sync,
    presence flags, master mute/level, etc.). This is the cyclic stream
    we've been observing all along.
  - `0x83` (=131): 1 field, `afx_meters`. The high-rate AFX meter
    ticker — likely emitted only when AFX2DAW is active. This is almost
    certainly the source of the previously-mysterious
    `127.0.0.1:62258 ↔ :62259` flow we observed earlier.
- **`requests`** with **220 method entries**:
  - 119 `set_*` writes
  - 99 `get_*` reads
  - 2 `preset_*` (preset_save, preset_recall)

Every entry is fully typed. Each has a `header` (always
`{report_id, ext2, ext3}` for `set_*`/`get_*`), a `params` schema
(field tuples for the request body), and a `returns` schema (field
tuples for the response body where applicable). Some carry
`auto_send_notification: true` to indicate the server fans the write
out to other subscribers.

Saved verbatim as `notes/samples/rpc_schema_full.json` (10,500 lines).
A flat method index lives at `notes/samples/rpc_method_catalog.txt`.

### Wire-level dispatch: cmd 0x70 + payload_id

All `set_*` methods declare `header.report_id = "0x70"` (=112). They
are distinguished on the wire by an integer `payload_id`:

| payload_id | method                                        |
|-----------:|-----------------------------------------------|
|          0 | `set_none`                                    |
|          1 | `set_power`                                   |
|          2 | `set_config_feature`                          |
|          3 | `set_samp_rate`                               |
|          4 | `set_sync_source`                             |
|          5 | `preset_save`                                 |
|          6 | `preset_recall`                               |
|          7 | `set_volume`                                  |
|          8 | `set_mute`                                    |
|          9 | `set_peak_source`           *(auto-notify)*   |
|         10 | `set_sine_gen`                                |
|         11 | `set_trim_config`           *(auto-notify)*   |
|         13 | `set_usb_channels`                            |
|         14 | `set_brightness`                              |
|         15 | `set_pre_type`                                |
|         16 | `set_pre_gain`                                |
|         17 | `set_pre_phantom`                             |
|         18 | `set_pre_phaseinv` / `set_pre_phase_inv`      |
|         19 | `set_routing`               *(auto-notify)*   |
|         20 | `set_mixer`                 *(auto-notify)*   |
|         21 | *(reused by ~30 effect-model `set_*_conf`s)*  |
|         34 | `set_stereo_link`           *(auto-notify)*   |
|        ... | *(see catalog for the rest)*                  |

**payload_id 21 is reused** by every per-effect config method
(`set_neve_1073_conf`, `set_helios_69_conf`, `set_pultec_eqp_conf`,
`set_VCA160_conf`, `set_X903_conf`, `set_antares_autotune_conf`, …).
Dispatch is context-dependent: the receiver decodes the payload as
"whichever effect model is currently loaded on the addressed strip."

### Field schemas use bit-packed binary

The `params.fields` and `returns.fields` arrays are tuples of
`[name, type, count]` where **count, when present, is bits, not bytes**.
For example, `set_mixer.params.fields`:

```
[mixer_id, ubyte]       8 bits
[channel,  ubyte]       8 bits
[level,    ubyte]       8 bits
[pan,      ubyte, 6]    6 bits  ┐
[mute,     ubyte, 1]    1 bit   ├─ packed into 1 byte
[solo,     ubyte, 1]    1 bit   ┘
[send,     ubyte]       8 bits
                        ─────
                        5 bytes total binary
```

The same schema describes both the JSON key/value form (used
ubiquitously over TCP 2030) and an equivalent binary packing
(referenced in `cyclic_reports` keys; presumably used between the
Manager Server and the device firmware itself).

## Confirmed: full Launcher RPC vocabulary

28 unique methods, 216 calls during a single Launcher cold-start. Saved
verbatim as `notes/samples/client_rpc_log_launcher.json`. Categories:

- **Handshake:** `initialize_format`.
- **Device-level reads:** `get_assignment_status`, `get_feature_mask`,
  `get_tb_latency`, `get_daw_mode`, `get_panning_law`.
- **Routing matrix:** `get_routing(ext3=0..18)` — 19 pages on Galaxy 32.
- **Mixer / mic / DSP:** `get_mixer`, `get_mixer_links`,
  `get_mic_line_links`, `get_mic_emulations`, `get_trim_configs`.
- **Surround:** `get_surround_global`, `get_surround`.
- **AFX:** `get_afx_remaining_featured_instances`, `get_afx_strip_order`,
  `get_afx_links`, `get_reverb_config`.
- **DAW integration:** `get_hdx_compensation_delays`, `get_spdifs_links`,
  `get_adats_links`, `get_powergate_conf`.
- **Writes:** `set_peak_source`, `set_stereo_link`, `set_daw_mode`,
  `set_dc_coupled`, `set_smux_mode`, `clear_update_flag`.

Implementing handlers for these 28 methods (with feature-parity
semantics) is the working definition of *"reaches feature parity with
Antelope Launcher"*.

## Confirmed: write semantics — `set_*` is full-state replacement

Source: `captures/20260505-134330_cp-mute-toggle-2.pcap`. Observed during
mute-toggle, level-fader drag, and pan-knob drag in Control Panel.

Example (mixer-strip write):

```json
["set_mixer", [<strip>, <sender>], {
  "sender": 2, "level": 12, "pan": 62,
  "mute": 0, "solo": 0, "send": 96
}]
```

- `args` is the *target selector* (which strip, which sender).
- `kwargs` is the *full current state* of that target. Even if only one
  UI control changed, every other field is echoed. Implementations
  must accept and store the whole object atomically.
- Stereo-linked strips emit one RPC per sender (link is client-side).
- Drags emit one RPC per UI position change (~30/s, no batching).
- Control Panel issues these on the *same TCP socket* Launcher already
  holds open. Control Panel does not open its own connection.

## Confirmed: `seq` is per-cmd-class

`seq` does not advance for cmd 115 (the cyclic stream we've been
watching) when `set_mixer` writes happen — `seq` stayed at 320 across
542 cyclic frames during 59 writes. Each cyclic_reports class
(one entry per hex key in `initialize_format`) has its **own** seq
counter. The reimplementation must therefore maintain N independent
state machines + seq counters, one per cmd code, not a single global
counter.

## Confirmed: client → server is silent on persistent connections

The pre-existing `AntelopeGo` connections do not send any application
bytes after their initial subscription. Once a client has called
`initialize_format` and any subsequent `get_*`, it can sit idle and
receive cyclic pushes indefinitely. Reconnect to re-subscribe.

## Confirmed: control-channel clients exist before any GUI is opened

On the Mac running the server, even with no Antelope GUI app open, the
macOS `AntelopeGo` background agent holds:

- 1× persistent TCP connection to `127.0.0.1:2029` (admin) — heartbeat
  rate (~1.7 fps).
- 2× persistent TCP connections to `127.0.0.1:2030` (control) — each
  ~9 fps, server→client byte-skewed (state push + small acks).

This means we can decode the control-channel framing without ever opening
Launcher: a future capture of one `:2030` flow gives us a fully-active
session to study.

## Open questions

| # | Question | How we'll answer |
|---|----------|------------------|
| 1 | ~~Framing on port 2030~~ | **Resolved (capture #2): inclusive u32 BE length + JSON body.** |
| 2 | ~~Framing on port 2029~~ | **Resolved (capture #2): same wire framing, different envelope shape.** |
| 3 | ~~Authentication / pairing on a fresh connection?~~ | **Resolved (capture #3): no auth at all on localhost. Handshake is `initialize_format` with a schema upload.** |
| 4 | Multi-device port assignment | Attach a second Antelope device and re-capture announces |
| 5 | ~~Command write semantics~~ | **Resolved (capture #4): `set_*` is full-state replacement; selector in `args`, full state in `kwargs`.** |
| 6 | What does AFX2DAW add beyond Control Panel? | Capture AFX2DAW startup |
| 7 | Real mDNS announces on 224.0.0.251:5353? | Filter mDNS for `antelope` strings in capture #1 |
| 8 | `ext2`/`ext3` bitmap meaning — which bit = which field? | Toggle cable presence, diff bitmaps |
| 9 | ~~Mystery `127.0.0.1:62258↔62259` flow~~ | **Likely resolved (capture #5): cyclic_reports has key `0x83 = afx_meters`. The 1857 pps flow is almost certainly the AFX meter ticker.** Confirm with an AFX2DAW capture. |
| 10 | When does payload_id 21's effect dispatch decide which model to decode? | Inspect `set_routing` / strip-insert assignment messages |
| 11 | What do `src_type` values 0, 1, 3, 7 in `set_routing` map to? | Cross-reference `get_routing` reply schema vs. labeled UI capture |
| 12 | Where are user-visible channel labels & colors stored? | **Confirmed (capture #7): client-side, not in protocol.** Search `~/Library/Application Support/Antelope Audio/` |

## Hypothesis: control transport

Given the asymmetric byte skew, ~10 Hz cadence, and the "high-data-rate
state mirror" feel, our priors for port 2030's framing are, in order:

1. **Length-prefixed binary frames** (`u32` or `u16` length + opcode +
   payload). Most likely given byte rates.
2. **JSON lines** (one JSON object per `\n`-delimited frame). Cheap to
   build, consistent with the discovery layer.
3. **WebSocket / HTTP-upgrade** — possible but unusual for a daemon talking
   to an already-co-resident agent.
4. **TLS** — possible. We'll see a TLS ClientHello if so.

We will know in five minutes once we run capture #2.

## Glossary

- **Manager Server** — Antelope's userland LAN service.
- **Launcher** — Antelope's app for picking a device's Control Panel.
- **Control Panel** — per-device GUI for routing, gain, etc.
- **AFX2DAW** — plugin host that talks to the device's onboard FX engine.
- **AntelopeGo** — macOS background agent that hosts the server +
  pre-connects local control-channel clients.
