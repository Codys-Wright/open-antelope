# Capture #7 — Routing visibility, renames, colors (2026-05-05)

## Setup

- Same Mac, Galaxy 32 attached, Launcher + Control Panel open.
- 90 s capture on `lo0`.
- User actions: toggle visibility on inputs/outputs in the routing
  mixer; rename a couple of inputs/outputs; change colors on some.

## Pcap

`captures/20260505-141227_cp-routing-labels-colors.pcap`.

## Methods observed

| method        | count | notes                                  |
|---------------|------:|----------------------------------------|
| `set_routing` |     7 | full-snapshot writes on pages 6 and 17 |

**Renames and colors produced ZERO wire traffic on TCP 2030 or 2029.**
A whole-stream printable-string scan turned up nothing the user typed —
all ASCII strings on the wire were field names from the existing JSON
schema (e.g. `adat_present`, `freq_left`, `dc_coupled_outputs`).

## Architectural conclusion: labels & colors are client-side metadata

Renames and color assignments are stored entirely in Launcher's own
local state (somewhere under
`~/Library/Application Support/Antelope Audio/`), not in the Manager
Server protocol or in device firmware. The hardware itself has no
display — it doesn't need to know what the user calls the channels.

**Implication for the reimpl**: the Manager Server doesn't need to
handle channel labels or colors. They belong to the GUI layer that we
will (eventually) build separately, and can be ignored at the protocol
level.

## Confirmed: `set_routing` is full-snapshot per page

```json
["set_routing", [<page_index>, [<32 source pairs>]], {}]
```

- `page_index` indexes the routing matrix destination (one of 19
  observed during Launcher cold-start, pages 0..18).
- The second positional arg is a 32-element array of `[src_type, src_idx]`
  pairs, one per channel slot of the destination. **Always 32 pairs;
  visibility-off is encoded inside the pair, not as a separate flag.**
- Like every other `set_*` we've decoded, this is a full-state write —
  the entire 32-element array is re-sent on each tick.

## Decoded user-visible action sequence

### Visibility toggles on page 6 (~34–40 s)

| call | t (s) | distinct pair types | hypothesis                   |
|-----:|------:|--------------------:|------------------------------|
|    0 | 34.84 |                  32 | initial state                |
|    1 | 37.59 |                  30 | one slot turned off (=duplicated default) |
|    2 | 39.78 |                  28 | two more slots turned off    |

A "visibility off" toggle reduces the number of distinct
`(src_type, src_idx)` pairs by replacing a unique pair with a default
sentinel. Source-type 0 with repeating indices is the most likely
"silent/unconnected" encoding.

### Routing edits on page 17 (~79–86 s)

| call | t (s) | new pair appearing                  |
|-----:|------:|-------------------------------------|
|    3 | 79.31 | `(7, 7)`                            |
|    4 | 81.36 | `(7, 13)` (replaces a `(0, 1)`)     |
|    5 | 83.38 | `(7, 18)`                           |
|    6 | 85.71 | `(7, 22)`                           |

User added four successive connections from source type 7 to different
slots on page 17. Source type 7 likely represents a specific input
bank (USB returns, AFX returns, or similar — to be cross-referenced
against `get_routing` reply schemas in a later capture).

## Source-type taxonomy observed so far

Source types seen across all captures:

| `src_type` | likely meaning                               | observed in            |
|-----------:|----------------------------------------------|------------------------|
|          0 | silent / unconnected (default fill)          | page 17 trailing slots |
|          1 | (TBD — first 2 slots of page 6)              | page 6                 |
|          3 | (TBD — bulk of page 6)                       | page 6                 |
|          7 | (TBD — actively routed in by user on page 17)| page 17                |

Will be disambiguated by:

1. Calling `get_routing` schema's reply against a labeled UI capture.
2. Crossing with the Galaxy 32 channel taxonomy (32 line, ADAT 1/2,
   S/PDIF, MADI, USB, monitor, headphones, AFX returns).

## Files saved

- `notes/samples/client_rpc_log_routing_labels_colors.json` — all 7
  decoded `set_routing` calls (the full 32-pair array of each).
