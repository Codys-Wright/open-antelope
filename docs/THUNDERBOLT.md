# Thunderbolt audio driver

The goal: a Linux kernel driver that streams the Galaxy 32's audio over
Thunderbolt, for recording latency that Dante can't reach. Our Dante loop
measured roughly 12 ms + 0.04 ms × quantum round trip. The driver also
carries control messages, so the Manager Server work in this repo can talk
to the hardware with no Mac in the loop.

Model: [open-apollo](https://github.com/rolotrealanis98/open-apollo), which
did the same for UA Apollos (kernel driver traced from UA's macOS kext with
DTrace, mixer daemon in userspace).

## What we know (probed on macOS 26.6, 2026-12-14)

| | |
|---|---|
| PCI id | `1d4b:a2d0`, subsystem `1d4b:3040` |
| Link | x1, 2.5 GT/s, MSI |
| BARs | one memory BAR, 256 KiB |
| Update mode | enumerates as `1d4b:b2d0`, **never drive it** |
| macOS driver | `AntelopeUnifiedDriver.kext` 4.6 (2022-03-14), universal x86_64 + arm64e, **C++ symbols not stripped** |
| Driver model | classic IOAudioFamily: `AntelopeTBAudioDevice` → `AntelopeTBAudioEngine` with one input and one output `IOAudioStream` (a DMA ring) |
| Family | the same kext drives about 20 Antelope Thunderbolt models, all `1d4b:aX..`, so a Linux driver could cover most of them |

The kext's functions show the pieces a Linux driver needs:

- Bring-up: `initHardware0`, `initHardware1`, `loadStaticDeviceData`, `getDeviceInfo`, `getChannelInfo`
- Streaming: `setDmaParameters`, `performAudioEngineStart` / `Stop`, `getCurrentSampleFrame`, `getInputDmaSampleFrameIndex`, `setDeviceAudioStreamEnable`, `waitForAudioStreamStable`
- Clock: `setDeviceSampleRate`, `getDeviceSampleRate(s)`, `deviceDidChangeSampleRate`
- Interrupts: `primaryInterruptHandler` (filter), `secondaryInterruptHandler`, `auxilliaryInterruptHandler` (a timer)
- Control: `userClientDaemonReceivedMessage(AntelopeTBMessage const*)`, `processDeviceMessages`, `setControlMessageNotificationEnabled`

Control path on macOS: panel / Launcher → Manager Server (TCP, see
`PROTOCOL.md`) → `AntelopeAudioServer` (root) → kext user client
(`AntelopeTBMessage`) → device. PROTOCOL.md already has the `report_id 0x70`
+ `payload_id` and bit-packed field layouts; the hypothesis is that these
reports are what `AntelopeTBMessage` carries to the firmware. Verifying
that is step 3 below.

## On Linux (THEBATTLESHIP, 2026-12-14)

Chain: ASM4242 USB4 host → OWC Thunderbolt Hub → UA Twin X / UA x16D
option card → Galaxy32. bolt enrolls it (`boltctl enroll --policy auto`);
the Galaxy enumerates as `1d4b:a2d0` / subsystem `1d4b:3040`, x1 at
2.5 GT/s, exactly as on macOS.

**Linux never gives it a BAR.** The Galaxy reports PCI class `0x000000`,
and `drivers/pci/setup-bus.c` skips classless devices ("Don't touch
classless devices or host bridges or IOAPICs"): no memory window on its
bridge, BAR0 left unassigned (it reads back `0xfffc0000` from the device,
`<unassigned>` after clearing it). macOS matches by id and never cares.
Options for the driver:

1. a PCI quirk giving `1d4b:a2d0` a real class at enumeration (built-in
   only: a kernel patch);
2. the driver sizing its bridge window and assigning BAR0 itself at probe;
3. for a read-only register dump before either: program the bridge
   window and BAR by hand (`setpci`) and read through a throwaway module.

Separately, a deep Thunderbolt chain exhausts the default 2 MiB of MMIO a
hotplug bridge reserves (`BAR 0 … can't assign; no space`); nix-config
sets `pci=hpmmiosize=16M`, and removing the chain's top bridge plus a PCI
rescan re-sizes it in place.

## Plan

1. **Enumerate on Linux.** Plug the Galaxy into THEBATTLESHIP's USB4 port
   (ASM4242), `boltctl authorize`, confirm `lspci -nn` shows `1d4b:a2d0`,
   then dump BAR0 read-only, idle and with audio running on the Mac for
   comparison.
2. **Static analysis.** Ghidra on the kext: init sequence, DMA buffer
   layout and registers, start/stop, the interrupt status/ack registers,
   sample-rate and clock writes, the message mailbox.
3. **Dynamic trace.** DTrace `fbt` on the kext on a Mac (SIP partly off):
   register writes in order for cold start, stream start/stop, a rate
   change, and one control message from the panel; match the message to
   its Manager Server RPC.
4. **Minimal ALSA driver.** 48 kHz, internal clock, fixed channel count,
   stream on/off, period interrupts. Out-of-tree module packaged in the
   nix fleet. Measure round-trip latency against the Dante path.
5. **Control channel.** Expose the message mailbox as a char device;
   point `manager-server` (or patchbay-antelope) at it.
6. **Then:** all sample rates, external clock, channel counts per rate,
   suspend/hot-unplug, other Antelope TB models.

## Open questions

- Does the device need host-side firmware or a DSP load before it streams,
  or does it come up ready? (The kext has no firmware blobs of its size;
  check `initHardware0/1`.)
- Interleaved or per-channel DMA layout, sample format (24-in-32?).
- Is the period interrupt from the device, or does the kext poll a
  frame counter on a timer (`auxilliaryInterruptHandler`)?
