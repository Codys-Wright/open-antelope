# Capture #3 — Launcher cold-start RPC vocabulary (2026-05-05)

## Setup

- Same Mac, Galaxy 32 attached, server v1.8.19 running.
- Capture started, then Antelope Launcher cold-launched ~16 s into the
  30 s capture window.
- `lo0`, no sudo (ChmodBPF in place).

## Pcap

`captures/20260505-133610_launcher-cold-start.pcap` — 30 s on lo0.

## New stream

`127.0.0.1:51906 ↔ 127.0.0.1:2030`, opened at +16.6 s, alive 12.4 s.

| direction          | frames | bytes  | avg/frame |
|--------------------|-------:|-------:|----------:|
| client → server    |    515 | 744 kB |   1.4 kB  |
| server → client    |    732 | 126 kB |    172 B  |

Asymmetry **flipped** vs. the AntelopeGo persistent connection (where the
server side was dominant). Launcher *uploads* much more than it consumes
during startup — driven entirely by the `initialize_format` payload.

## Confirmed: client → server uses positional RPC envelopes

The same length-prefixed framing we found in capture #2 (`u32 BE inclusive`)
applies to client frames, but the **JSON body is a top-level array**, not
an object:

```json
["<method_name>", [<positional args...>], {<kwargs object>}]
```

Examples observed:

| Frame | Body                                                        |
|------:|-------------------------------------------------------------|
|     0 | `["initialize_format", [<schema spec>], {}]`  (75,735 bytes) |
|     1 | `["get_assignment_status", [], {}]`                          |
|     2 | `["get_feature_mask", [], {}]`                               |
|     3 | `["set_peak_source", [1, 0], {}]`                            |
|     4 | `["get_tb_latency", [], {}]`                                 |
|   5–23 | `["get_routing", [], {"ext3": 0..18}]`                      |
|    24 | `["get_daw_mode", [], {}]`                                   |
|    29 | `["get_afx_strip_order", [], {"ext3": 0, "return_headers": true}]` |

So client RPCs piggy-back the server's per-cmd indexing model: the
`ext3` sub-index is passed as a kwarg instead of a header field. That
implies the server's wire-level `header.ext3` is the same dimension —
client `kwargs.ext3` becomes server `header.ext3`.

## Confirmed: server → client adds a `"single"` envelope

Beyond the `cyclic` (cmd 115) we already knew, the server uses
`type:"single"` for non-cyclic state and replies. Observed during
Launcher startup:

| cmd | type    | observation                                                                |
|----:|---------|----------------------------------------------------------------------------|
| 115 | cyclic  | normal state heartbeat (4447 bytes)                                        |
| 117 | single  | high frequency, small `ext2` bitmaps (0x11, 0x03), 1–2 contents keys      |
| 227 | single  | one-shot, 5 contents keys, ~223 bytes — likely `initialize_format` reply  |

`seq=320` stays pinned across the whole stream, including server replies
to `get_*` reads. So **`seq` only advances on writes** (`set_*`,
`clear_*`); reads return the current seq snapshot.

## Confirmed: `initialize_format` is a self-describing schema upload

`notes/samples/client_initialize_format.json` (11k lines) holds the full
75 KB request body. Top-level shape:

```json
["initialize_format", [{
  "authorative": true,            // sic — typo in the protocol itself
  "version": 24,                  // schema version
  "cyclic_reports": {
      "0x73": [                   // cmd 0x73 = 115 (Galaxy 32 cyclic)
          ["current_preset", "ubyte", 3],
          ["power_on", "ubyte", 1],
          ["reserved", "ubyte", 1],
          ["usb_mode", "ubyte", 2],
          /* ...79 entries... */
      ],
      "0x...": [ /* schemas for other cyclic cmd codes */ ]
  },
  /* more keys: single_reports, requests, ... */
}], {}]
```

Each schema entry is a `[field_name, type_name, count]` tuple. Types
seen so far: `ubyte`. Likely also `ushort`, `uint`, `int`, `float`,
`string`. Count appears to be either array length or byte width — to
be confirmed by diffing with the JSON cyclic state.

The hex key `"0x73"` confirms the JSON cyclic frames we've been reading
correspond to a *binary* internal representation; the server has a
serialization path for both.

## Full RPC vocabulary observed at Launcher cold-start

216 calls, 28 unique methods. Saved as
`notes/samples/client_rpc_log_launcher.json` (every call with method,
args, kwargs, body length).

**Reads (22):**
`initialize_format`, `get_assignment_status`, `get_feature_mask`,
`get_tb_latency`, `get_routing`, `get_daw_mode`,
`get_hdx_compensation_delays`, `get_spdifs_links`, `get_adats_links`,
`get_afx_remaining_featured_instances`, `get_afx_strip_order`,
`get_powergate_conf`, `get_afx_links`, `get_reverb_config`, `get_mixer`,
`get_mixer_links`, `get_mic_line_links`, `get_mic_emulations`,
`get_surround_global`, `get_surround`, `get_trim_configs`,
`get_panning_law`.

**Writes (6):**
`set_peak_source`, `set_stereo_link`, `set_daw_mode`, `set_dc_coupled`,
`set_smux_mode`, `clear_update_flag`.

These divide cleanly into device-level / routing / mixer / surround /
AFX / DAW-integration buckets. Implementing this set is a working
definition of "Manager Server feature parity with Antelope Launcher."

## Outstanding

- Decode the server's reply envelope for an `initialize_format` call —
  the cmd 227 / 5-key frame is the prime suspect.
- Disambiguate "single cmd 117" vs. an explicit `get_*` reply.
- Move `routing`'s 19-page structure into `PROTOCOL.md` glossary.
- Capture #4: move a single, identifiable knob in Control Panel and find
  the corresponding `set_*` call + the resulting cyclic seq advance.
