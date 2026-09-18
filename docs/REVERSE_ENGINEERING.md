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

## Clean-room rules

To keep this project legally defensible and free of contamination:

1. **Never paste decompiler output into the repo.** Not into code, not into
   docs, not into comments. Describe what the protocol *does*, never what
   Antelope's binary *says*.
2. **Never copy Antelope strings, art, or symbols.** No GUIDs, no error
   message text, no resource names.
3. **Public-doc citations are fine** (see `PROTOCOL.md` "What we know from
   public docs"). Link, don't paraphrase from leaked sources.
4. **Hardware you own.** Only RE devices that the contributor lawfully
   owns. Don't bring in pcaps from someone else's network.
5. **No firmware extraction or redistribution** — even of stuff we own.
   Owning the device gives us the right to study it, not to publish its
   firmware.
6. **One person can both observe and implement.** The strict two-room
   clean-room model (separate "spec writer" and "implementer") is *not*
   legally required for interoperability RE in the US/EU and would slow us
   to a crawl. We use a relaxed model: anyone may decode and implement, but
   the rules above are absolute.

## Tooling

- **tcpdump / Wireshark** — capture and visualize.
- **`tools/capture.sh`** — wrapper to standardize filename and BPF filter.
- **`tools/pcap-summary`** — quick "what's in this capture" Rust binary.
- **Wireshark Lua dissectors** — once we know the framing, write a dissector
  so we can read live captures naturally. Add under `tools/dissectors/`.
- **`nom` or `binrw`** — Rust parser combinators for binary frames.
- **Ghidra** — *only* for an emergency where the wire protocol is opaque
  and we need to peek at the official server's logic. Findings recorded as
  protocol descriptions, never as code or pseudocode.
