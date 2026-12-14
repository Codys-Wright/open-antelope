# Reverse Engineering Methodology

## Goal

Reimplement Antelope's Manager Server in Rust, on Linux, well enough that
the official Antelope Launcher and per-device Control Panels (running on a
Mac or Windows machine on the same LAN) can discover the Galaxy 32 and
control it through our server, with no Antelope-authored code on the Linux
host.

## Phases

### Phase 0 — Tooling (current)

- [x] Repo skeleton, license, docs scaffolding.
- [x] `tools/capture.sh` for one-command pcap capture.
- [x] `tools/pcap-summary` Rust crate for first-pass triage.
- [ ] Decide on a long-term decoder host: Wireshark Lua dissector vs. a
      Rust `nom`/`binrw` pipeline. Defer until we have one decoded message.

### Phase 1 — Passive observation

Goal: produce annotated pcaps + notes describing every packet the official
stack emits in these scenarios:

1. Idle (Manager Server running, Galaxy 32 connected, no client app open).
2. Launcher opens and lists the device.
3. Control Panel opens.
4. A single, simple parameter change in Control Panel (e.g. mute toggle).
5. Control Panel closes; Launcher closes; idle resumes.

Each scenario gets its own pcap and its own notes file in `notes/`.

**Do not** attempt to send any traffic in this phase. We are read-only.

### Phase 2 — Discovery decode

- Identify multicast group + port.
- Decode one announce packet byte-by-byte.
- Diff announces across reboots / IP changes / device disconnect to find
  which fields are stable (serial, model id) vs. dynamic (uptime, sequence).
- Document in `docs/PROTOCOL.md` under "Confirmed packet formats".

### Phase 3 — Control channel decode

- Identify TCP port(s).
- Decode the framing layer first (length prefixes? delimiters?).
- Decode the handshake.
- Decode at least one round-trip of state push and one parameter write.

### Phase 4 — Active discovery responder

First code that *transmits*. A minimal Rust binary that joins the multicast
group and emits announce packets that mimic the official server. Success
criterion: the official Launcher on macOS lists "our" device.

### Phase 5 — Control channel responder

Accept TCP connections from Launcher / Control Panel and respond enough to
keep them happy with a static/fake device state. Success: Control Panel
opens without timing out.

### Phase 6 — Bridge to real hardware

Connect the server to the actual Galaxy 32. Until the Thunderbolt driver
exists, this likely means proxying control traffic to the device via a
co-resident macOS/Windows machine. Out of scope for now; mentioned for
completeness.

## Rules

This is reverse engineering for **interoperability** (DMCA §1201(f), EU
Directive 2009/24/EC Art. 6), on hardware we own. It is **not** clean-room:
every tool is allowed, including disassembling and decompiling Antelope's
kext, Manager Server and panels, and tracing them with DTrace.

1. **Use whatever is there.** Ghidra on `AntelopeUnifiedDriver.kext` (its
   C++ symbols are intact), DTrace on the kext, lldb on the Manager Server,
   pcaps, ioreg. Decompiler excerpts, symbol names and strings may go in
   `notes/` when they explain a finding.
2. **Write our own code.** The driver and the server are written from what
   we learned (register maps, sequences, message layouts), not pasted
   decompiled functions.
3. **Don't redistribute Antelope's files.** No kext, firmware images,
   Manager Server binaries or panel assets in the repo or in releases. If
   something from the vendor install is needed at runtime, read it from
   the user's own install, as Open Apollo does.
4. **Hardware we own.** Only capture and trace devices and networks we own.
5. **Never touch firmware update paths.** The update/bootloader personality
   (`1d4b:b2d0`) and anything that flashes the device is off limits.

## Tooling

- **tcpdump / Wireshark** — capture and visualize.
- **`tools/capture.sh`** — wrapper to standardize filename and BPF filter.
- **`tools/pcap-summary`** — quick "what's in this capture" Rust binary.
- **Wireshark Lua dissectors** — once we know the framing, write a dissector
  so we can read live captures naturally. Add under `tools/dissectors/`.
- **`nom` or `binrw`** — Rust parser combinators for binary frames.
- **Ghidra** — the kext (`AntelopeUnifiedDriver`, symbols intact) and the
  Manager Server. A normal tool here, not an emergency one.
- **DTrace** (`fbt` on the kext, SIP partly off on the test Mac) — the
  real order of register writes, DMA setup and messages.
