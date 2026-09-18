# Capture #5 — Single-strip exhaustive exercise (2026-05-05)

## Setup

- Same Mac, Galaxy 32, Launcher + Control Panel open at start.
- 60 s capture on `lo0`.
- User: "hit all the buttons on a single mix strip".

## Pcap

`captures/20260505-134929_cp-strip-buttons.pcap` (107,410 packets).

## Observed RPCs

Total: **118 client→server RPCs** on Launcher's `:51906 ↔ :2030` socket
(AntelopeGo's `:64738 ↔ :2030` was silent throughout).

| method            |  count | timing window |
|-------------------|-------:|---------------|
| `set_mixer`       |    116 | t=6.02s – 11.50s (~21 fps drag) |
| `set_stereo_link` |      2 | t=11.93s, t=12.27s              |

After t=12.27 s, Launcher sent **zero** further bytes for the remaining
~48 s of the capture, despite the user reporting they continued clicking.
Conclusion: any controls touched after that toggle target a *different
page* of the strip (input/preamp/HPF/mic-emulation) and emit `set_*`
methods that this capture didn't observe — those almost certainly live
under a different RPC family routed through a different state class.

## Confirmed: `set_stereo_link` shape

```json
["set_stereo_link", [<pair_index>, <?>, <link_state>], {}]
```

Both observed calls targeted pair_index = 3:

| t (s) | args        | meaning                       |
|------:|-------------|-------------------------------|
| 11.93 | `[3, 0, 0]` | unlink the pair               |
| 12.27 | `[3, 0, 1]` | re-link the pair              |

Middle arg always 0 in this capture. Idempotent kwargs `{}`. Like
`set_mixer`, this is fire-and-forget — no server reply observed.

## Confirmed: `set_mixer` `send` field is variable

Earlier hypothesis (capture #4) that `send` was a constant 96 was wrong.
This capture had `send: 95` across all 116 calls — a different per-strip
or per-session value. So `send` is a real adjustable parameter (likely
an FX-bus index or aux-send level), not a sentinel.

## Confirmed (again): no server-side ack for mixer writes

Server side during the same window: 540 frames, **all** `cyclic` cmd 115
with `seq=320`, byte-identical to idle. Zero `single` frames, zero other
cmd codes, zero responses correlated with the writes. The server stays
silent on mixer mutations. Reimplementation can model this as
fire-and-forget with no on-wire ack.

## Implication: there are RPC families we haven't observed yet

To enumerate them, future captures should:

1. Open the **input/preamp page** of an input strip and toggle
   phantom/pad/polarity/HPF — looking for `set_phantom_power`,
   `set_pad`, `set_polarity`, `set_hpf`, etc.
2. Switch to a **different mixer page** (Aux 1, Headphones, Reverb
   Send, etc.) and move a fader — likely a different `set_*` (or a
   different `args[0]` "bus selector" inside `set_mixer`).
3. Save / load a **preset** — likely emits `set_preset` or
   `load_preset` plus a flurry of cyclic state changes.
4. Toggle **AFX2DAW** — opens a separate session that exercises the
   `get_afx_*` and (presumably) `set_afx_*` family.

## Followup: extracted the entire schema from `initialize_format`

While analyzing this capture I cross-referenced the handshake payload
saved during capture #3 and found it contains the full self-describing
RPC catalog. Findings:

- `cyclic_reports` has **only 2 keys**: `0x73` (=115, device state, 78
  fields) and `0x83` (=131, single field `afx_meters`).
  - **Mixer state is not in cyclic_reports.** Confirmed: no cyclic push
    for mixer. Read-only via `get_mixer`; write via fire-and-forget
    `set_mixer`.
  - The mystery `127.0.0.1:62258 ↔ :62259` flow we observed at
    ~1857 pps is almost certainly the `afx_meters` cyclic stream —
    cmd 131. Will confirm by capturing while AFX2DAW is open.
- `requests` has **220 method entries**, fully schema'd:
  - 119 `set_*` writes
  - 99 `get_*` reads
  - 2 `preset_*` (preset_save, preset_recall)
- All `set_*` use `report_id 0x70` and a unique `payload_id`. Dispatch
  table excerpt:
  - 1 = set_power, 4 = set_sync_source, 7 = set_volume, 8 = set_mute,
    19 = set_routing, 20 = set_mixer, 34 = set_stereo_link, …
  - **payload_id 21 is reused across ~30 effect models** (Neve 1073,
    Helios 69, Pultec EQP/MEQ, Harrison 32C, VCA160, X903, …) — the
    server decodes it according to whichever effect is currently
    loaded on the addressed strip.
- Field schemas pack bits, not bytes: e.g. `["pan", "ubyte", 6]` means
  6-bit field. set_mixer's binary form is exactly 5 bytes.

Full catalogs saved:

- `notes/samples/rpc_schema_full.json` — every method's full schema.
- `notes/samples/rpc_method_catalog.txt` — flat name → shape index.

## Updated outstanding list

- Confirm `0x83 / afx_meters` is the high-rate flow by capturing while
  AFX2DAW is open.
- Enumerate the input-page RPC family by toggling phantom/pad/polarity
  in a future capture (`set_pre_phantom`, `set_pre_phaseinv`,
  `set_pre_gain`, `set_pre_type` — all already in the schema, just not
  yet observed live).
- Verify our binary-format inference of `set_mixer` (5 bytes) by
  examining whether any path uses the binary form rather than JSON.
