# open-antelope

**Open-source Linux driver and tools for Antelope Audio interfaces**, the
counterpart of [open-apollo][oa] for Universal Audio's Apollos.

It starts with the **Galaxy 32 Synergy Core**: the Manager Server control
protocol first (decoded here, used by patchbay's Antelope adapter), then a
Thunderbolt audio driver (`docs/THUNDERBOLT.md`). Antelope's macOS driver
covers about twenty Thunderbolt models with one kext, so the driver should
reach most of the range. Inspired by
[`jamie-steele/presonus-quantum2626-linux`][q2626] as well.

[oa]: https://github.com/rolotrealanis98/open-apollo
[q2626]: https://github.com/jamie-steele/presonus-quantum2626-linux

## Status

Pre-alpha. Repo skeleton + capture tooling. **No working server, no working
driver, no audio yet.**

## Why start with the Manager Server, not the Thunderbolt driver?

Antelope's stack has two distinct surfaces a Linux port has to attack:

1. **Thunderbolt / PCIe transport** — the kernel-mode driver that moves
   audio samples between the host and the device. Hard. Requires Ghidra,
   register-level RE, and careful DMA work. This is where the Quantum 2626
   project is currently stuck.
2. **Manager Server** — a userland TCP/UDP service on the LAN that
   advertises devices via multicast (~3 announcements/sec per interface)
   and brokers control traffic between the hardware and Antelope's
   Launcher / Control Panel / AFX2DAW applications.

The Manager Server is observable with Wireshark in minutes, runs entirely
in userland, and — critically — can be tested against the *real* official
clients running on macOS or Windows. That gives us a continuous test
oracle that pure-driver projects don't have. We start there.

The Thunderbolt driver work will follow once the control protocol is
understood, because device configuration almost certainly happens over the
Manager Server channel anyway.

## Repository layout

    manager-server/        Rust crate — userland Manager Server reimpl (WIP)
    tools/
      capture.sh             tcpdump wrapper for Mac/Linux side captures
      pcap-summary/          Rust crate — pcap triage helper
    docs/
      PROTOCOL.md            Living document of the discovered wire protocol
      REVERSE_ENGINEERING.md Methodology + clean-room rules
    captures/                .pcap files (gitignored by default)
    notes/                   Free-form scratch findings

## Quickstart

Enter the Nix dev shell (provides Rust toolchain, tcpdump, tshark, and
helpers — no system installs needed):

    nix develop
    # or, with direnv:
    direnv allow

Build the Rust workspace:

    cargo check

Capture a few seconds of Antelope traffic on the machine running the
official Manager Server (Mac or Windows):

    sudo ./tools/capture.sh -i en0 -d 30

Then, on the same or another machine, summarize the pcap:

    cargo run -p pcap-summary -- captures/<file>.pcap

## Legal

This project is a clean-room reverse engineering effort for **interoperability
purposes**, performed on hardware the contributors lawfully own. In the United
States this is protected under DMCA §1201(f); in the EU under
Directive 2009/24/EC Art. 6. We do not redistribute Antelope firmware, drivers,
binaries, or extracted strings. Contributors should never paste decompiler
output into this repo. See `docs/REVERSE_ENGINEERING.md`.

## License

GPL-2.0-or-later. See `LICENSE`.

## Disclaimer

Not affiliated with or endorsed by Antelope Audio. Use at your own risk.
Running custom code that talks to professional audio hardware can produce
loud, unexpected audio — turn your monitors down.
