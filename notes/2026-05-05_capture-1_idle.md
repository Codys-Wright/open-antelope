# Capture #1 — Idle baseline (2026-05-05)

## Setup

- Host: macOS Mac running `antelope_manager.app` (server v1.8.19), Galaxy 32
  attached via Thunderbolt.
- Galaxy 32 firmware: 8.24, hardware rev 11.4, S/N 4202524000109.
- USB/TB descriptors advertised in announce JSON: `vid 0x1d4b / pid 0xa2d0`,
  `connection_type "Thunderbolt"`, `mode "app"`.
- No Antelope GUI apps open (no Launcher, no Control Panel, no AFX2DAW).
  However the macOS-side `AntelopeGo` background agent is active and
  already holds local TCP connections to ports 2029 and 2030 (see below).
- LAN: `192.168.0.0/24`, host IP `192.168.0.38`. Tailscale up
  (`100.123.80.40`) and another bridged iface at `10.10.10.186`.

## Pcaps

- `captures/20260505-130940_idle-en0.pcap` — 30 s, en0, 222 packets.
- `captures/20260505-131405_idle-lo0.pcap` — 30 s, lo0, 55,703 packets.

## Confirmed protocol facts

### Discovery (UDP multicast)

- **Multicast group:** `239.192.5.8` (IANA Organization-Local Scope).
- **Destination port:** `5008` (UDP).
- **Source port:** ephemeral, distinct per outgoing interface.
- **Source address:** the host's address on the outgoing interface. The
  server emits *one announce stream per interface* — observed on
  `127.0.0.1`, `192.168.0.38`, `100.123.80.40`, `10.10.10.186` simultaneously.
- **Cadence:** ~4.84 packets/sec per interface. The payload itself
  declares `"interval": 500.0` (ms), i.e. 2 announces/sec per service
  *type*; with two service types interleaved we see ~4 pps per interface
  (slight excess from initial bursts).
- **Payload:** plain UTF-8 JSON, one message per UDP datagram, no length
  prefix or framing.

### Two service types observed in announces

Both share the JSON envelope shape:

```json
{
  "ip": "<host ip>",
  "port": <tcp port>,
  "uuid": "<stable per-instance uuid>",
  "name": "<human-readable + DNS-SD-style fqdn>",
  "type": "_<service>._tcp.local.",
  "protocol": "TCP",
  "properties": { ... type-specific ... },
  "interval": 500.0
}
```

#### `_antelope_admin._tcp.local.` — the Manager Server itself

- TCP port: **2029**
- UUID stable across all four interface announces (server-instance UUID).
  Observed: `682b2df0-d85b-4158-abba-1f5d48c69411`.
- Properties: `{"server_version": "1.8.19"}`.
- Purpose hypothesis: Launcher discovery + admin control of the server.

#### `_antelope_control._tcp.local.` — per-device control endpoint

- TCP port: **2030**
- UUID stable per device (different from the admin uuid).
  Observed: `676c783a-5f14-410f-b9f6-7c85f768f127`.
- Properties carry the full device descriptor:
  - `device_name`: "Galaxy32"
  - `serial_number`: "4202524000109"
  - `hardware_version`: "11.4"
  - `firmware_version`: "8.24"
  - `connection_type`: "Thunderbolt"
  - `mode`: "app"
  - `vendor_id`: "0x1d4b"
  - `product_id`: "0xa2d0"
  - `server_version`: "1.8.19"
- Purpose hypothesis: Control Panel + AFX2DAW connect here per device.

### Naming convention

The `name` field encodes a DNS-SD-style FQDN ending in `_tcp.local.`. We
think Antelope reused the *naming convention* of Bonjour/mDNS but built
their own multicast carrier (group `239.192.5.8:5008`) instead of using
real mDNS — likely to avoid collisions with the OS mDNS responder and to
get more control over interval and TTL. We do **not** yet see real mDNS
queries for `_antelope_admin._tcp.local.` on `224.0.0.251:5353`; if any
exist they're separate from this discovery channel.

## Observed control-channel clients (on lo0, no GUI open)

`AntelopeGo` (macOS background agent) holds three persistent TCP
connections to the server with no GUI app open:

| local      | server  | frames in 30 s | bytes in 30 s | direction skew |
|------------|---------|---------------:|--------------:|----------------|
| ephemeral  | :2029   |             51 |        21 kB  | ~equal         |
| ephemeral  | :2030   |            534 |     1.22 MB   | server→client  |
| ephemeral  | :2030   |            534 |     1.22 MB   | server→client  |

Two parallel `:2030` sessions even though only one device is attached —
one is plausibly the Control Panel backend cache and the other AFX2DAW's
DSP-state mirror. To be confirmed when we open each app.

Each `:2030` flow runs at ~9 fps with strong server→client byte skew
(4.5 kB/s vs 0.5 kB/s) — consistent with the server pushing periodic
device state and the client sending small acks/requests. The `:2029` flow
runs at ~1.7 fps — looks like a heartbeat.

## Outstanding

- Decode the actual TCP framing on port 2030. Length-prefixed binary?
  JSON-over-newline? Mixed? — capture #2.
- Check whether multicast packets with `mode != "app"` ever appear (e.g.
  during firmware update or recovery).
- Identify the mystery `127.0.0.1:62258 ↔ 62259` flow (1857 pps, 7.7 MB in
  30 s). Probably internal Manager Server IPC; defer.

## Anomalies / curiosities

- `vendor_id 0x1d4b` is the Linux Foundation's USB VID, not a private
  Antelope VID. Strange choice for a shipping pro-audio product. Worth
  watching for in the eventual driver — implies the device may also speak
  USB-IF generic descriptors over Thunderbolt's USB tunnel.
- Public Antelope docs say "3 announces/sec"; we measure 2/sec per service
  type × 2 types = 4/sec aggregate. Either a doc rounding or a version
  change. Not load-bearing.
