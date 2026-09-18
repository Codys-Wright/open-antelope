# Session-file architecture (2026-05-05)

## Source

Antelope Launcher → Save Session → `~/Downloads/Testing Sesesion Save.as`
on Galaxy 32 with the device named "Galaxy 32 Synergy Core". Saved as a
reference at `notes/samples/session_save_galaxy32.json` (~354 KB).

## Top-level shape

```json
{
  "session_device_slug": "galaxy32",
  "session_device_name": "Galaxy 32 Synergy Core",
  "session_version": "0.0.0",
  "session_components": { /* 53 entries, see below */ }
}
```

## Component envelope (Memento pattern)

Every entry in `session_components` is keyed by a fully-qualified
component id and uses the same 8-key wrapper:

```json
{
  "cmp_version": <int|string>,
  "cmp_category": <null|string>,
  "cmp_id": "com.antelope.<...>",
  "cmp_display_name": "Routing",
  "cmp_default_persist": true,
  "cmp_description": "",
  "cmp_grouped_by": null,
  "cmp_session_memento": { /* the actual data */ }
}
```

The state lives in `cmp_session_memento`. This is a textbook Qt/C++
*Memento* — Antelope serializes each component's state through a
uniform interface.

## The 53 components, grouped

### Routing & visibility

- `com.antelope.components.common.routing` — the **complete routing
  graph** of the device.
  - `routing_matrix` is an array of 38 *groups*, each with
    `group_id`, `group_name`, and a `channels[]` array.
  - Each channel has `name` (user-editable label, e.g. `"Mic 1"`),
    `uniqueid` (the canonical id, e.g. `"LINE_IN0CH1"`), and
    `connected_to` (the uniqueid of the source feeding this destination
    channel — or `"MUTE0CH1"` to leave it silent/unconnected).
- `com.antelope.components.common.routing.views` — visibility + colors:
  - `input_table.hide_buttons[]` — booleans per input visibility.
  - `input_table.colors[]` — hex strings per input (e.g. `"#3399ff"`).
  - `output_table[]` — booleans per output visibility.

### Mixers

- `com.antelope.components.modelled_mixer#$#0..3` — **four** modelled
  mixers (Mixer1..Mixer4). Each has `MIXER_INx` (32 channels) →
  `MIXER_OUTx` (2 channels stereo).

### AFX (Antelope FX)

- `com.antelope.components.common.afx#$#0..31` — **32** AFX rack
  instances (Afx1..Afx32). Each has `effects`, `daw_slots`, and
  `VERSION`. One rack per mixer-channel slot.
- `com.antelope.components.common.afx` — top-level "AfxStereoLinking"
  with 32 keys, presumably one stereo-link bool per AFX rack.

### Master / monitor

- `com.antelope.app.monitor_headphones` — 4 arrays:
  `volumes`, `dims`, `mutes`, `monos`. **Exactly the four wire RPCs**
  `set_volume/set_dim/set_mute/set_mono` decoded in capture #6.
  `args[0]` in those RPCs indexes into these arrays.
- `com.antelope.app.line_out` — `volumes`, `mutes` per line out.

### Per-feature components

- `com.antelope.components.common.surround` — 27 keys; mirror of the
  wire `set_surround_global` payload (capture #6).
- `com.antelope.components.common.preamp`, `…mic_emu` — preamp + mic
  emulation state.
- `com.antelope.components.common.aes`, `…spdif` — input bank state.
- `com.antelope.components.common.trim` — list of trim configs.
- `com.antelope.components.common.sample_rate` — `source`, `rate`.
- `com.antelope.components.common.hdx.compensation`, `…loop_sync` —
  Pro Tools HDX integration.
- `com.antelope.components.common.reverb` — Auraverb config (10 keys).
- `com.antelope.components.ghd.settings` — 8 sub-components: panning
  law, oscillators, DC-coupled outputs, brightness, TB latency, etc.
- `com.antelope.components.window.positions` — UI window state (not
  device state).

## Routing-graph taxonomy (the complete signal-flow map)

### Sources (groups that appear as `connected_to` targets)

| group_id     | display name      | channels |
|--------------|-------------------|---------:|
| LINE_IN0     | LINE IN 1-32      |       32 |
| COM_PLAY0    | DAW OUT 1-32      |       32 |
| COM_PLAY1    | DAW OUT 33-64     |       32 |
| DANTE_IN0    | DANTE IN 1-32     |       32 |
| DANTE_IN1    | DANTE IN 33-64    |       32 |
| DIGI_IN0     | HDX IN 1-32       |       32 |
| DIGI_IN1     | HDX IN 33-64      |       32 |
| MADI_IN0     | MADI IN 1-32      |       32 |
| MADI_IN1     | MADI IN 33-64     |       32 |
| ADAT_IN0     | ADAT IN 1-8       |        8 |
| SPDIF_IN0    | SPDIF IN          |        2 |
| AFX_OUT0     | AFX OUT 1-32      |       32 |
| MIXER_OUT0   | MIX1 OUT          |        2 |
| MIXER_OUT1   | MIX2 OUT          |        2 |
| MIXER_OUT2   | MIX3 OUT          |        2 |
| MIXER_OUT3   | MIX4 OUT          |        2 |
| MIC_OUT0     | MIC EMU OUT       |        8 |
| SURROUND_OUT0| SURROUND OUT      |       16 |
| MUTE0        | MUTE              |        1 |
| OSCILLATOR0  | OSCILLATOR        |        2 |

### Destinations (groups whose channels carry `connected_to`)

| group_id     | display name      | channels |
|--------------|-------------------|---------:|
| LINE_OUT0    | LINE OUT 1-32     |       32 |
| MONITOR0     | MONITOR           |        2 |
| COM_REC0     | DAW IN 1-32       |       32 |
| COM_REC1     | DAW IN 33-64      |       32 |
| DANTE_OUT0   | DANTE OUT 1-32    |       32 |
| DANTE_OUT1   | DANTE OUT 33-64   |       32 |
| DIGI_OUT0    | HDX OUT 1-32      |       32 |
| DIGI_OUT1    | HDX OUT 33-64     |       32 |
| MADI_OUT0    | MADI OUT 1-32     |       32 |
| MADI_OUT1    | MADI OUT 33-64    |       32 |
| ADAT_OUT0    | ADAT OUT 1-8      |        8 |
| SPDIF_OUT0   | SPDIF OUT         |        2 |
| AFX_IN0      | AFX IN 1-32       |       32 |
| MIXER_IN0..3 | MIX1..MIX4 IN     |   4 × 32 |
| MIC_IN0      | MIC EMU IN        |        8 |
| SURROUND_IN0 | SURROUND IN       |       16 |

### Channel uniqueid convention

`<GROUP_ID>CH<n>` where `n` is 1-indexed within its group, but offset
groups carry the device-wide channel number (e.g. `COM_PLAY1CH33` not
`COM_PLAY1CH1`).

## Key cross-mapping between session and protocol

| Local component                                          | Wire RPC family                              |
|----------------------------------------------------------|----------------------------------------------|
| `…app.monitor_headphones`                                | `set_volume`/`set_dim`/`set_mute`/`set_mono` |
| `…app.line_out`                                          | (likely `set_volume` with another `output_id`) |
| `…common.surround`                                       | `set_surround_global`                        |
| `…common.routing`                                        | `set_routing` (per-page, but in the session it's by-group, see below) |
| `…common.routing.views`                                  | **none** — purely client-side                |
| `…modelled_mixer#$#0..3`                                 | `set_mixer` (per-mixer, per-channel)         |
| `…common.afx#$#0..31` + `…common.afx`                    | `set_*_conf` (payload_id 21) + `set_stereo_link` |
| `…common.preamp`                                         | `set_pre_*` (payload_id 15..18)              |
| `…common.sample_rate`                                    | `set_samp_rate`, `set_sync_source`           |
| `…common.trim`                                           | `set_trim_config`                            |
| `…ghd.settings`                                          | `set_brightness`, `set_panning_law`, `set_dc_coupled`, `set_sine_gen`, `set_tb_latency`, … |

## Routing-payload reconciliation

Wire `set_routing(page_index, [[src_type, src_idx]; 32])` clearly
denormalizes the local `routing_matrix`. The session file uses string
uniqueids (`"COM_PLAY0CH4"`); the protocol uses numeric `(src_type, src_idx)`
pairs. The mapping is:

- **page_index** → which destination *group* in `routing_matrix`. The
  19 routing pages observed during Launcher cold-start (`get_routing`
  with `ext3` 0..18) probably correspond to the 19 destination groups
  that have **32 channels** (the others — `MONITOR0` (2), `ADAT_OUT0`
  (8), `SPDIF_OUT0` (2), `MIC_IN0` (8), `SURROUND_IN0` (16) —
  presumably use other RPCs or different pages).
- **src_type** → integer encoding of the source group (LINE_IN0=?,
  COM_PLAY0=?, etc.). To be cross-walked by capturing a `get_routing`
  reply and comparing against this taxonomy.
- **src_idx** → channel index within that source group.

## Implications for the reimpl

1. **Mirror the component model.** Each `com.antelope.components.<x>`
   becomes a Rust module. State is stored exactly as the
   `cmp_session_memento` body; persistence to disk uses the same JSON
   shape so the official Launcher's "Save Session" feature can load
   our state files and vice versa.
2. **Wire RPCs are component mutators.** `set_*` RPC handlers
   delegate to the corresponding component's mutator. Each component
   carries its own state machine and seq counter — confirmed by
   capture #5's per-cmd-class seq finding.
3. **Labels & colors are not in scope** for the protocol crate. They
   live in the components but never traverse the wire. Whoever builds
   the GUI later handles them.
4. **The signal-flow graph is fixed for a given device model.** All
   38 routing groups + their channel counts are device-specific
   metadata. Hard-code (or generate from the schema) per device.