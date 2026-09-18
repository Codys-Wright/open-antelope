# Capture #8 — AFX rack: effect insertion + per-effect config (2026-05-05)

## Setup

- Same Mac, Galaxy 32, Launcher + Control Panel + AFX2DAW open.
- 90 s capture on `lo0`.
- User actions: opened AFX rack, inserted multiple effects (Tremolo,
  API 550, Altec 436c, Gyratec IX, RD-47, Auto-Tune, Neve 1073), and
  tweaked knobs on each.

## Pcap

`captures/20260505-144343_cp-afx-presets.pcap`.

## Methods observed (198 client RPCs total)

| count | method                                  |
|------:|-----------------------------------------|
|    54 | `set_antares_autotune_conf`             |
|    40 | `set_antelope_tremolo_conf`             |
|    22 | `set_altec_436c_conf`                   |
|    16 | `set_afx_order`                         |
|    16 | `set_api_550_conf`                      |
|    14 | `set_rd_47_conf`                        |
|    14 | `set_neve_1073_conf`                    |
|     8 | `get_afx_remaining_featured_instances`  |
|     8 | `get_afx_available_instances`           |
|     6 | `set_gyratex_ix_conf`                   |

## Confirmed: `set_afx_order` is the strip-insert chain RPC

```json
["set_afx_order", [<strip_index>, [{"type": <type_id>, "inst": <int>}, ...]], {}]
```

Cumulative full-state replacement (just like `set_mixer`,
`set_routing`, `set_surround_global`). Adding one effect re-emits the
whole insert chain. Each slot is `{type, inst}` where `type` is the
effect-type id and `inst` distinguishes multiple copies of the same
type.

## Decoded effect-type id catalog

`set_<effect>_conf`'s first positional arg always echoes the
`type` field of `set_afx_order`'s entry. Cross-walking:

| type_id | effect             | conf RPC                  | observed args |
|--------:|--------------------|---------------------------|--------------:|
|       7 | Neve 1073          | `set_neve_1073_conf`      | 10 positional |
|       8 | API 550            | `set_api_550_conf`        | 12 positional |
|      35 | Altec 436c         | `set_altec_436c_conf`     |  7 positional (incl. one bool `false`) |
|      43 | Gyratec IX         | `set_gyratex_ix_conf`     |  6 positional |
|      47 | RD-47              | `set_rd_47_conf`          |  4 positional |
|      52 | Antares Auto-Tune  | `set_antares_autotune_conf` | many incl. 12-element key bitmap |
|      53 | Antelope Tremolo   | `set_antelope_tremolo_conf` |  7 positional |

## Confirmed: per-effect-config wire shape

For all observed `set_<effect>_conf` calls, the positional args look
like:

```
[type_id, bypass_flag, <effect-specific params>...]
```

* `args[0]` echoes the type id (redundant with `set_afx_order` slot
  but useful for self-validation).
* `args[1]` is a 0/1 bypass flag (1 = enabled, 0 = bypassed).
* `args[2..]` are effect-specific parameters with effect-specific
  arity. Each effect ships its own schema in
  `notes/samples/rpc_schema_full.json`.

This matches the schema's "payload_id 21 reused across all effect
configs" finding from capture #5 — the binary path dispatches on the
loaded effect at the addressed strip; the JSON path is method-keyed
and schema-typed.

## Sample call decoded — Auto-Tune chromatic mask

The call

```json
["set_antares_autotune_conf", [52, 0, 0, 0, 0, [1, 0, 1, 0, 1, 1, 0, 1, 0, 1, 0, 1], 0, 0, ...], {}]
```

carries a **12-element array of 0/1** in `args[5]`. That's the
chromatic-scale enable mask: 12 semitones, 1 = "this note is in the
target scale," 0 = "this note is not." The pattern `[1,0,1,0,1,1,0,1,0,1,0,1]`
spells out the major scale: C, D, E, F, G, A, B (skipping C♯, D♯, F♯,
G♯, A♯).

## `get_afx_remaining_featured_instances` + `get_afx_available_instances`

Each fired once at the start of every effect-insert action — Launcher
checking what's available before showing the picker. No-arg, no-kwarg
reads.

## Outstanding

- `preset_save` / `preset_recall` not observed — needs a deliberate
  preset-save action.
- The full per-effect parameter mapping (which arg is which knob in
  the effect UI) — requires tweaking each knob alone with annotated
  capture, like we did for `set_mixer` in capture #4.

## Files saved

- `notes/samples/client_rpc_log_afx_presets.json` — all 198 decoded RPCs.
