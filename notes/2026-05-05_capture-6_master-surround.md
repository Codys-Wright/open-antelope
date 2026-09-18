# Capture #6 — Master + bass management exercise (2026-05-05)

## Setup

- Same Mac, Galaxy 32 attached, Launcher + Control Panel open.
- 90 s capture on `lo0`.
- User: "did a ton of master stuff and then the whole bass management
  system, moved all of that".

## Pcap

`captures/20260505-140718_cp-many-controls.pcap` (~90 s, lo0).

## Methods observed

| method                | count | notes                                          |
|-----------------------|------:|------------------------------------------------|
| `set_surround_global` |   143 | bass-management config (16-channel crossover)  |
| `set_volume`          |     5 | master fader drag                              |
| `set_dim`             |     2 | toggle dim on, then off                        |
| `set_mute`            |     2 | toggle master mute on, then off                |
| `set_mono`            |     2 | toggle mono sum on, then off                   |

Zero `set_mixer` calls — master/monitor never touches the strip-mixer
path.

## Confirmed: master / monitor RPCs are `[output_id, value]`

```
["set_volume",  [<output_id>, <value>], {}]
["set_dim",     [<output_id>, <0|1>],   {}]
["set_mute",    [<output_id>, <0|1>],   {}]
["set_mono",    [<output_id>, <0|1>],   {}]
```

All five `set_volume` calls used `output_id = 0` (main monitor).
Observed value range during a fader drag: **30..35**. With Galaxy 32's
typical 0..127 monitor scale this is consistent with a small fader move
near the middle of the throw. Other `output_id`s (1+) are presumably
headphone / cue / aux monitor outputs — not exercised in this capture.

The `33rd entry` in `get_mixer.returns` (count: 33) is therefore
**not** the master — master is on a separate path. The 33rd record is
likely a sum/aux readback row not directly user-writable through
`set_mixer`.

## Confirmed: `set_surround_global` is the bass-management RPC

One call carries the entire monitor-section config in a single nested
JSON object. Top-level keys:

- `channels_count`, `lfe_index`, `channel_order` (10-element ubyte array)
- `pre_post_eq`, `pre_post_meters`, `filters_order`
- **`enabled_bitmask`, `mute_bitmask`, `dim_bitmask`** — 16-bit masks
  (observed transitions 0 ↔ 65535; one bit per crossover channel).
- `equalizer_bypass`, `total_delay_bypass`, `global_delay_bypass`
- `global_delay`
- **`global_gain`** — surround master gain. Observed walk
  490 → 560 → 570 → 600 over the drag. Roughly ½-dB ticks; the 90-tick
  range maps to ~45 dB.
- `trim`, `crossover_enabled` (master enable for bass management,
  observed flipping 0 ↔ 1)
- `xlink_hp_*`, `xlink_lp_*`, `xlink_level` — shared/linked crossover
  for the LFE/sub channel.
- **`crossover[16]`** — 16-channel array of per-channel crossover
  configs:

```json
{
  "lp_bypass": 0, "lp_freq": 80, "lp_ftype": 0, "lp_order": 0,
  "hp_bypass": 0, "hp_freq": 80, "hp_ftype": 0, "hp_order": 0,
  "level": 600,
  "mute": 0
}
```

Default crossover frequency is **80 Hz** for both HP and LP — the
classic LFE/sub-bass-management split point. Per-channel `level`
varied 360 → 600 across snapshots, confirming the user dragged
individual channel level sliders inside the bass-management UI.

143 separate writes carried 66 distinct crossover-array snapshots —
i.e. each visible UI tick triggered one full-state replacement. This
is consistent with the rest of the protocol: write the entire section
on every micro-change.

## Architectural takeaways

- **There are at least three independent "level" pathways:**
  1. `set_mixer` per-strip mixer faders (channel + bus mix)
  2. `set_volume(output_id, ...)` per-output master volume
  3. `set_surround_global.crossover[ch].level` per-monitor-channel
     bass-management trim
- The Manager Server reimpl needs three independent state machines for
  these, because writes from any of them may converge on the same
  speaker-out gain in the device firmware. Order of application
  matters — needs verification once we look at how the device exposes
  its mixers internally.
- Zero server replies for any of these RPCs — same fire-and-forget
  pattern as `set_mixer`. The next subscriber would presumably observe
  changes via the cyclic_reports channels (cmd 115 carries some
  master-related fields like `level`, `mute_left`, `mute_right`,
  `monitor_out`, `monitor_trim`).

## Files saved

- `notes/samples/client_rpc_log_master_surround.json` — all 154
  decoded RPCs from this capture.
