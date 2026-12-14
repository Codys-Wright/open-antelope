# driver/

Linux kernel modules for the Antelope Galaxy 32 over Thunderbolt
(PCI `1d4b:a2d0`). GPL-2.0-or-later. Hardware facts come from
[`notes/2026-12-14_kext-static-analysis.md`](../notes/2026-12-14_kext-static-analysis.md);
comments in the code cite its sections as `§n`.

| Source | Module | What it does |
|---|---|---|
| `galaxy_probe.c` | `galaxy_probe` | First contact: brings the control link up, asks messages 3/4/5, logs the replies, stops the link. No audio. Verified on hardware 2026-12-14. |
| `galaxy.c` | `snd_galaxy` (`snd-galaxy.ko`) | The driver: long-lived control link, `/dev/galaxyN` for the Manager Server, ALSA card `Galaxy32`. |

Both bind to the same PCI id. Load only one of them.

Neither touches the update-mode id `1d4b:b2d0`.

## snd_galaxy

### BAR0 assignment

The Galaxy reports PCI class `0x000000`, and Linux never assigns resources to a
classless device. Module init therefore gives it class `0x040100` and calls
`pci_assign_unassigned_bridge_resources()` on its parent bridge before it
registers the PCI driver. This is the same trick as `galaxy_probe`.

### Control link

- Two 16 KiB DMA rings sit at ATT pages 0–3 and 4–7. The mailbox is at
  `0x8000`–`0x800c` (§6.2, §6.3).
- A kernel thread, `galaxy-rx/<pci>`, drains the device→host ring every
  `poll_ms` (default 4 ms).
  - Replies (`code | 0x80000000`) wake the waiting request. One request is in
    flight at a time.
  - Code-10 messages go to the `/dev/galaxyN` queue.
  - An unsolicited message 7 (a device-side rate change) is noted, and the
    running PCM is stopped with an XRUN.
  - Anything else is logged.
- Requests use a 5 s timeout for messages 3–6. Messages 7–9 use 1.5 s, and
  are resent every 50 ms while the device answers status 3 (busy) (§6.5).
- At probe the driver asks messages 3, 4, 5 and 6 and logs the replies. The
  PCM is sized from message 4.
- MSI is off by default, and the INTx line is disabled so the device cannot
  raise an unhandled shared interrupt. To try MSI, load with `msi=1`. The
  handler reads the status at `0x6008` and wakes the rx thread on bit 1, and
  the thread re-arms with system bit `0x200` (§5.1, §5.2). Polling continues
  as the fallback either way.

### /dev/galaxyN (misc device, mode 0660)

The device node carries raw control messages: the 16-byte `PCIe` header plus
the payload (§6.1).

- **write()**: exactly one whole message.
  - Magic `0x65494350`, length equal to the write size, code `10`, size at
    most `0x500`.
  - The status field is passed through as written.
  - Returns `-EAGAIN` if the ring stays full (immediately with `O_NONBLOCK`,
    otherwise after 1 s).
- **read()**: one whole received code-10 message per call, either a request or
  an unsolicited message.
  - Blocks, or returns `-EAGAIN` with `O_NONBLOCK`.
  - Returns `-EMSGSIZE` without consuming the message if the buffer is too
    small. A 0x500-byte buffer is always enough.
- **poll()**: `EPOLLIN` when a message is queued, `EPOLLOUT` while the link is
  up, and `EPOLLHUP` after the device is removed.
- **Queue**:
  - It holds 64 messages. When it is full the oldest is dropped, and dmesg
    shows a running count.
  - Messages that arrive while the node is closed are kept, within the same
    limit. This includes the unsolicited `0x73` / `0x83` reports sent at
    link-up.
- **Opening**: one opener at a time (`-EBUSY` otherwise), so that two readers
  never split the message stream.

To give the node to the audio group, add a udev rule:

```
KERNEL=="galaxy[0-9]*", SUBSYSTEM=="misc", GROUP="audio", MODE="0660"
```

On NixOS, put that line in `services.udev.extraRules`.

### ALSA card `Galaxy32`

- **Layout**: one PCM device (`hw:Galaxy32,0`) with playback and capture.
- **Format**: `S32_LE`, interleaved (§3.2). Full scale is the whole 32 bits,
  not 24-in-32.
- **Channels**: playback = message 4 byte `0x50` (outputs), capture = byte
  `0x51` (inputs). Expect 64 and 64. A frame always holds every channel.
- **Rates**: the message 5 ranges intersected with the known table (§3.3):
  32k, 44.1k, 48k, 88.2k, 96k, 176.4k and 192k. Use `max_rate=48000` to
  restrict this. Frames per block at each rate come from the kext's table
  (2/2/2/4/4/8/8), so they are not guesses. Two things are unverified:
  - whether the channel counts change at high rates (message 4 is asked once,
    at probe);
  - anything at all on real hardware.
- **Buffer**: with `fixed_buffer=1` (the default) it is exactly the kext's
  ring, 4032 frames at 64 channels and identical for both directions (§3.3).
  With `fixed_buffer=0`, ALSA may choose any whole number of pages, up to
  8192 frames and 252 pages. That mode is unverified.
- **DMA**:
  - Two fixed 252-page buffers below 4 GiB are allocated at probe and mapped
    through the ATT: capture at pages 8–259 and playback at pages 260–511
    (§3.1).
  - The ALSA runtime buffer is the start of that area, and the hardware ring
    is the ALSA buffer.
- **Prepare** runs while the hardware is idle, as §4.1 steps 1–2:
  1. system `&= ~0x100`, then message 9;
  2. message 7 with the 32.32 rate;
  3. compute the geometry;
  4. zero the buffers (§4.1.5 is done here, not at start, so pre-filled audio
     survives).
- **Trigger start** (first direction), as §4.1 steps 6–8:
  1. write `0x4000=0x104`, `0x4004=0xA…`, `0x4008=8`, `0x400c=0xF…`;
  2. system `|= 0x3`;
  3. send message 8;
  4. system `|= 0x100`.

  If message 8 fails, the §4.1.9 rollback runs.
- **Trigger stop** (last direction), as §4.2: system `&= ~0x100`, message 9,
  zero `0x4000`–`0x400c`, system `&= ~0x3`.
- **One hardware stream**:
  - Playback and capture share it. The kext always enables both, and so does
    this driver.
  - The hardware runs while either direction is triggered.
  - Playback that is not running is kept zeroed. It is zeroed at stop, at
    hw_free and at probe, so a capture-only stream plays silence.
  - A second direction must use the first one's rate and buffer size.
  - A direction that joins an already running stream starts wherever the
    hardware position is. ALSA counts the skipped frames as already played.
    Duplex clients (JACK, PipeWire pro-audio) should start both directions
    together, linked, which avoids this.
- **Position**: `.pointer` reads `0x4004`, takes bits 27:16 as the block
  index, multiplies by frames per block, and wraps to 0 at the end of the
  buffer (§3.4).
- **Periods**: a SCHED_FIFO kernel thread, `galaxy-pcm/<pci>`, polls the
  position every quarter period (250 µs to 2 ms) and calls
  `snd_pcm_period_elapsed()`. This is §3.5's second option. The PCM is
  `nonatomic`, because start and stop need message round trips, so the
  driver uses a thread and not an hrtimer.

### Teardown

Teardown is the same for remove, probe failure and surprise removal:

1. ALSA disconnect, which stops the streams.
2. Hardware stream off (§4.2).
3. Unregister `/dev/galaxyN`.
4. Stop the rx thread.
5. Protocol stop (§6.3).
6. System register = 0.
7. Clear all 512 ATT entries.
8. Free the IRQ.
9. `snd_card_free`, which waits for the last close.
10. Free the DMA memory.

A read of `0xffffffff` together with a failing config-space presence check
marks the device as gone (§1). After that, MMIO writes are skipped and
requests fail at once.

If an application still holds the PCM open, `rmmod` waits until it closes.

### Module parameters

| Parameter | Default | Meaning |
|---|---|---|
| `msi` | 0 | Use the MSI vector to wake the rx thread (polling stays on) |
| `poll_ms` | 4 | Control-ring poll interval (writable at runtime) |
| `fixed_buffer` | 1 | ALSA buffer = the kext's ring length |
| `max_rate` | 192000 | Highest rate offered to ALSA |

## Verified vs unverified

**Verified on hardware** (with `galaxy_probe`, 2026-12-14):

- BAR0 assignment;
- control link start and stop;
- ring send and receive with the erase pattern;
- messages 3, 4 and 5 ("Galaxy32", fw 8.24, 64 outputs / 64 inputs, rates
  32k–192k);
- the unsolicited code-10 traffic at link-up.

**Unverified**: the rest of `snd_galaxy`.

- The long-lived rx thread and routing.
- `/dev/galaxyN`.
- Messages 6, 7, 8 and 9.
- The stream registers, and the `0x4004` position readback (§7 q3).
- Which system bit, `0x1` or `0x2`, is which direction (§7 q2). The driver
  always sets both.
- The interrupt path (§7 q4, q5).
- Device-initiated rate change (§7 q7).

## Build

Against the running kernel:

```
make -C driver
```

Against THEBATTLESHIP's exact kernel with Nix (W=1, both modules):

```
nix build --impure --no-link --print-out-paths -f /tmp/galaxy-build.nix
```

`/tmp/galaxy-build.nix` takes the host's `boot.kernelPackages` from the
fleet flake and builds this directory with `kernelModuleMakeFlags`,
`KDIR=${kernel.dev}/lib/modules/${kernel.modDirVersion}/build` and `W=1`.
It adds `python3`, which W=1 needs.
