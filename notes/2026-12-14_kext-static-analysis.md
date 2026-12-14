# AntelopeUnifiedDriver.kext: static analysis of the Thunderbolt path (2026-12-14)

How the macOS kext drives the Galaxy 32 Thunderbolt (`1d4b:a2d0`), read
statically from the binary so we can write a Linux driver. Nothing here was
run against hardware.

## Method

- Binary: `hardware-capture/voyager-2026-12-14/antelope/AntelopeUnifiedDriver.kext`,
  version 4.6, build fb815c2, 2022-03-14. The x86_64 slice was extracted with
  `llvm-lipo -thin x86_64` (795,248 bytes).
- Ghidra 12.0.2 headless, with auto-analysis and a post-script that decompiles
  every function. The project and dumps are kept outside git at
  `/run/media/Development/codys-wright/open-antelope-ghidra/`:
  - `out/all.c` holds every decompiled function (1,716 of them).
  - `out/functions.txt` lists address, size and name.
  - `out/regaccess.txt` lists every BAR0 access, with the function that makes it.
  - `scripts/fn.sh <addr>` prints one function.
- C++ symbols are intact, so the class and method names below are the kext's
  own names. The `com_antelopeaudio_driver_` prefix is left out.
- All addresses are virtual addresses in the x86_64 slice. This kext maps
  file offset to vmaddr 1:1.
- Each claim carries a confidence: **[H]** high (read directly from code),
  **[M]** medium (strong inference), **[L]** low (a guess).

## Summary

The whole Thunderbolt hardware interface uses about 20 registers in BAR0. All
real configuration goes through a **message protocol over two DMA rings**:
identity, channel counts, sample rates, set rate, and stream on/off.

- The driver uploads no firmware and does no reset sequence. **[H]**
- The driver holds no per-model tables. The Galaxy 32 differs from the other
  ~20 models only in its PCI id and display name. **[H]**
- Audio is **S32_LE, interleaved**. Channel counts come from the device at
  runtime. **[H]**
- DMA is scatter-gather through a **512-entry page table (the "ATT")** at
  BAR0+0x6000. Each entry is a 4 KiB page frame number, and addresses must
  stay below 4 GiB. **[H]**

---

## 1. Register access

`AntelopeTBBar0` is the only object that touches BAR0. Field layout:
`+0x10` is the BAR0 virtual base, `+0x18` the IOPCIDevice, `+0x20` the
IOMapper, `+0x28` the IOMemoryMap, `+0x30` an IOSimpleLock, and `+0x38` the
**shadow of the system register**.

| Helper | Address | Behaviour |
|---|---|---|
| `address32(off)` | 0x6d30 (plus inlined copies) | `base + off`. No windowing and no indirect access. **[H]** |
| `read32(off)` | 0x51d0 | Plain 32-bit MMIO load. A result of `0xffffffff` calls `checkUnplugged()`, which reads config offset 0 and marks the device gone if that returns `0xffff`. **[H]** |
| `write32(off,v)` | 0x6ce0 | Plain 32-bit MMIO store. Does nothing once the device is unplugged. **[H]** |
| `shadowWrite / shadowSetBits / shadowClearBits(off, &shadow, v)` | 0x27b50 / 0x2c560 / 0x2c5c0 | Read-modify-write against a **software shadow** under a spinlock, then write the whole register. The hardware register is never read back. **[H]** |
| `systemWrite / systemBitsSet / systemBitsClear(v)` | 0x27240 / 0x2b170 / 0x2b1b0 | The shadow helpers applied to **offset 0x0000**, using the shadow at `this+0x38`. **[H]** |

Excerpt (`shadowSetBits`, 0x2c560):

```c
IOSimpleLockLock(lock);
*shadow = v | *shadow;
write32(this, off, *shadow);
IOSimpleLockUnlock(lock);
```

The kext never decodes BAR0+0 on a read. `measureIoLatencyNsBar0Read`
(0x27640) reads it eight times only to time a non-posted read. Treat the
system register as **write-only and keep a shadow copy in the driver**. **[H]**

Several registers return something other than what was written to them. This
is proven for 0x8008 and 0x800c, and strongly implied for 0x4004 and for the
0x6000 block (0x6008). See §§3, 5, 6. **[M–H]**

---

## 2. Bring-up

### 2.1 PCI and BAR (`AntelopeTBBar0::initWithDevice`, 0x26d80)

1. `mapDeviceMemoryWithRegister(0x10)` maps BAR0 (IOPCIDevice vtable +0x908
   with esi=0x10). **[H]**
2. Allocates a spinlock.
3. IOPCIDevice vtable +0x8c8 with argument 1. This is almost certainly
   `setMemoryEnable(true)`. **[M]**
4. **`systemWrite(0)`**, so `BAR0+0x0000 = 0`. **[H]**

`teardown` (0x27120) also writes `BAR0+0 = 0` and clears the shadow. On wake,
`exitSleepMode` (0x27440) writes `systemWrite(0)` again. **[H]**

### 2.2 `AntelopeTBAudioDevice::initHardware0` (0x33940)

This runs from `AntelopeAudioDevice::initHardware` (0xf060) as "phase 0".
Phase 1 runs later from a completion timer (`completeInitHardware`, 0xecd0)
once the user client is up.

1. Zero the state. Set `this+0x818 = nanoseconds_to_absolutetime(0x80000)`,
   which is 524,288 ns and is used for interrupt timestamps (§5). **[H]**
2. Create `AntelopeTBBar0` and run `initWithDevice` (§2.1). **[H]**
3. `configRead16(0)` and `configRead16(2)` read the vendor and device ids
   into `+0xa38` and `+0xa3a`. They are only logged and returned to the user
   client. **[H]**
4. Create a work loop. `findInterruptIndex(0)` (0x27330) scans interrupt
   sources and picks the **first whose type has bit 0x10000 set**
   (kIOInterruptTypePCIMessaged). The driver uses **one MSI vector**. **[H]**
5. Create an `IOFilterInterruptEventSource`. The filter is
   `primaryInterruptHandler` and the action is `secondaryInterruptHandler`.
   The source is created here but enabled only in `initHardware1`. **[H]**
6. Create an `IOTimerEventSource` that runs `auxilliaryInterruptHandler`.
   **[H]**
7. Load properties from the IOKit personality (`AntelopeDriverProperties::load`).
   For the Galaxy 32 TB the personality holds only a display name: no latency
   arrays and no null-playback flags. **[H]**
8. IOPCIDevice vtable +0x8d8 with argument 1. This is almost certainly
   `setBusMasterEnable(true)`. **[M]**
9. `measureBusLatencyNs` (0x27810):
   - Sets PCIe LTR to "1 µs" through `setLatencyTolerance(…, 3)`.
   - Times two rounds of 8 back-to-back reads of BAR0+0 against an empty
     baseline.
   - Stores the result at `+0xa48`, where it feeds the latency reported to
     CoreAudio.
   - Linux can skip this. **[H]**
10. Create `AntelopeTBControl` and run `initWithHardware`. This makes two
    `AntelopeTBMessageQueue`s of 64 nodes each. **[H]**
11. `setNotification` on queues 0 and 1 (`messageNotification`). **[H]**
12. **`AntelopeTBControl::start`** (0x2d890) brings up the control rings and
    protocol. Details in §6.3. **[H]**
13. **`loadStaticDeviceData`** (0x34cc0) sends three request messages (§6.5):
    - message 3, device info: name, serial, three 8-char strings;
    - message 4, channel info: input and output counts, plug-in partition;
    - message 5, sample-rate ranges.
    **[H]**
14. Set the device name, short name and manufacturer "Antelope Audio".
    Transport type is `'thun'`. **[H]**

### 2.3 `initHardware1` (0x34f80)

1. Enable the filter interrupt source (vtable +0x150). **[H]**
2. Arm the aux timer. **[H]**
3. Create `AntelopeTBAudioEngine`. `construct(device, bar0, sendPartition, recvPartition)`
   copies the input and output channel counts. **[H]**
4. `activateAudioEngine` calls `AntelopeTBAudioEngine::initHardware`
   (0x28bd0). That function:
   - sends message 6 (get rate) and snaps it to the device's ranges;
   - **allocates the two audio DMA buffers and programs the ATT** (§3.1);
   - creates an input stream and an output stream (§3.2). **[H]**

### 2.4 Firmware, resets, identity registers

- No firmware upload, no flash or FPGA strings, and no reset bit on the
  normal TB path. The only "firmware" strings concern the control protocol
  handshake ("firmware may not respond to commands"). **[H]**
- No identity or version register is read from BAR0. Identity comes only
  from PCI config space and from message 3. **[H]**
- The `…Update` personalities (`b2d0`) use the same class with
  `AntelopeNullPlayback/Record`. This note leaves them out on purpose.

---

## 3. DMA

### 3.1 Buffers and the ATT (`AntelopeTBBuffer`)

`AntelopeTBBuffer::allocate(bar0, firstAttIndex, pageCount, dirIn, dirOut)`
is at 0x2f900.

- Checks: `pageCount` is 1–512, `firstAttIndex` is at most 511, and the two
  together stay within 512. **[H]**
- Memory is an `IOBufferMemoryDescriptor` created with
  `inTaskWithPhysicalMask(kernel_task, 0x20|dir, pageCount<<12, 0x1000, 0xfffff000)`.
  That gives page-aligned pages below 4 GiB, and they are **not** required to
  be physically contiguous. **[H]** (option bit 0x20 is not decoded.)
- `IODMACommand::withSpecification(OutputHost64, 32 address bits, …, alignment 0x1000, mapper)`
  makes the device addresses 32-bit and IOMMU-mapped. **[H]**
- `prepare` then `programAtt` (0x30480) walk the segments 4 KiB at a time:

```c
// programAttEntry, 0x30c40
write32(bar0, 0x6000 + idx*4, (u32)(dma_addr >> 12));   // idx < 0x200
```

**ATT:** `BAR0 + 0x6000 + 4*i` for i = 0..511, written with the 4 KiB page
frame number of the bus address. The hardware sees each ring as virtually
contiguous through the ATT. **[H]**

The fixed ATT layout:

| ATT pages | Size | Owner | Allocated in |
|---|---|---|---|
| 0–3 | 16 KiB | control ring, device→host (host consumer) | `TBControl::start`, `allocate(…,0,4,…)` |
| 4–7 | 16 KiB | control ring, host→device (host producer) | `TBControl::start`, `allocate(…,4,4,…)` |
| 8–259 (0x08–0x103) | 252 pages = 1,032,192 B | **audio capture** buffer (engine `+0x190`) | engine `initHardware`, `allocate(…,8,0xfc,…)` |
| 260–511 (0x104–0x1ff) | 252 pages | **audio playback** buffer (engine `+0x1c8`) | engine `initHardware`, `allocate(…,0x104,0xfc,…)` |

All of these are **[H]**. The direction mapping rests on `createNewAudioStream(1)`
being the input stream: it uses the input channel count at `+0x150` and is
given buffer `+0x190` in `setDmaParameters`. Direction values follow IOKit:
0 is output and 1 is input. On wake, the ATT is reprogrammed from the same
pages (`TBBuffer::exitSleepMode`).

### 3.2 Sample format and interleaving

`createNewAudioStream` (0x29550) builds an `IOAudioStreamFormat` with these
fields:

| Field | Value |
|---|---|
| channels | `min(deviceCh, partition)` |
| format | `'lpcm'` |
| representation | `'sint'` |
| bitDepth | 32 |
| bitWidth | 32 |
| alignment | 0 |
| byteOrder | 1 (little-endian) |
| mixable | 1 |

**[H]**

In the hardware buffer, the **frame stride is always the full device channel
count**, even when the CoreAudio stream is narrower:

- `clipOutputSamples` (0x2b8e0) clips float, scales by 2^31, writes
  `SInt32NativeToLittleEndian`, and strides by `+0x154` (output channels).
- `convertInputSamples` (0x2bc60) does `int32 / 2^31 → float` and strides by
  `+0x150` (input channels).

So the format is **S32_LE, interleaved, all device channels per frame**. Full
scale is the whole 32 bits; the converter does not treat it as 24-in-32.
**[H]**

### 3.3 Geometry: `setDmaParameters` (0x2a040)

The rate is 32.32 fixed point: integer Hz in the high 32 bits.

1. `framesPerBlock` comes from `ratesToSizes` at 0x42e10. The nearest rate
   wins: **[H]**

   | Rate | 32k | 44.1k | 48k | 88.2k | 96k | 176.4k | 192k |
   |---|---|---|---|---|---|---|---|
   | framesPerBlock | 2 | 2 | 2 | 4 | 4 | 8 | 8 |

2. `framesPerPage(dir) = 1024 / channels(dir)`, since a page holds 1024
   32-bit words. The larger channel count must be an integer multiple of the
   smaller. **[H]**
3. Target buffer length: `pages = ceil-ish(0x1555 / framesPerPage)`, about
   5,461 frames. It is reduced until it fits in 252 pages (0xfc), and both
   directions must end up with the same `framesPerBuf`. **[H]**
4. Derived values: **[H]**
   - `wordsPerBlock = framesPerBlock * channels`
   - `blocksPerBuf = framesPerBuf / framesPerBlock`
   - each stream's buffer length is `pages << 12`
5. Latency reporting adds a bus-latency term:
   `busLatNs/10 * rateHz / 1e8 + 1`, capped at 32. The user client can pick
   one of three latency modes. Not needed for Linux.

Worked values at **48 kHz**. Channel counts come from message 4 and are
unknown until the hardware is read; the driver defaults to 32/32 before the
reply arrives.

| in/out ch | frames/page | pages | frames/buf | frames/block | words/block | blocks/buf |
|---|---|---|---|---|---|---|
| 32/32 | 32 | 171 | 5472 | 2 | 64 | 2736 |
| 64/64 | 16 | 252 | 4032 | 2 | 128 | 2016 |

### 3.4 Stream descriptor registers (0x4000–0x401c)

There are four channels, each a pair of registers: a base and a config.

| Offset | Channel | Value the kext writes |
|---|---|---|
| 0x4000 | playback: first ATT page | `0x104` |
| 0x4004 | playback: config | `0xA0000000 \| (blocksPerBuf-1)<<12 \| (wordsPerBlock-1)` |
| 0x4008 | capture: first ATT page | `8` |
| 0x400c | capture: config | `0xF0000000 \| (blocksPerBuf-1)<<12 \| (wordsPerBlock-1)` |
| 0x4010 | control host→device: first ATT page | `4` |
| 0x4014 | control host→device: config | `0xA007F01F`, i.e. 128 blocks × 32 words (128 B) |
| 0x4018 | control device→host: first ATT page | `0` |
| 0x401c | control device→host: config | `0xE007F01F` |

**[H]** for the values. Field decoding:

- **Config word layout** **[M]**: bits [11:0] are words per block minus 1,
  and bits [~23:12] are blocks per ring minus 1. The control rings match this
  exactly (0x01f = 31, 0x7f = 127).
- **Top nibble** **[L–M]**:
  - 0xA (1010) is used on both host→device rings.
  - 0xE (1110) is used for device→host control.
  - 0xF (1111) is used for device→host audio.
  - Guess: bit 31 is enable, bit 29 always set, bit 30 means "device writes
    to host memory", and bit 28 means "audio capture" (perhaps sample-clock
    paced or the interrupt source). Unconfirmed.
- **Readback of 0x4004** is the **hardware position**:

```c
// getInputDmaSampleFrameIndex, 0x2b510  (reads the PLAYBACK config register)
v = read32(bar0, 0x4004);
frame = ((v & 0x0fff0000) >> 16) * framesPerBlock;
if (frame >= framesPerBuf) frame = 0;
```

  Bits [27:16] of the read value are the current block index. These bits
  overlap the written block-count field, so the read and write sides of this
  register must be different registers. **[M–H]** Despite the function's
  name, only the playback channel register is ever read.

`getCurrentSampleFrame` (0x2b4a0) reports `frame - 64`, modulo `framesPerBuf`
(`kSafetyOffset` = 64 at 0x42e00). **[H]**

### 3.5 Period and interrupt configuration

No register sets a period or an interrupt rate. The only audio interrupt is
status bit 0 (§5), used for `takeTimeStamp(incrementLoop)`. Under IOAudioEngine
semantics that is **one interrupt per ring wrap** (once per `framesPerBuf`).
**[M]**

A Linux ALSA driver therefore needs one of two approaches:

- report one period per buffer and use the wrap interrupt;
- or, more practically, run an hrtimer that polls `0x4004` and calls
  `snd_pcm_period_elapsed`, the same way the kext's clients poll position.

---

## 4. Start, stop, and sample-rate change

### 4.1 `performAudioEngineStart` (0x29910)

1. `setDeviceAudioStreamEnable(false, 1500 ms)`:
   - `system &= ~0x100`;
   - send **message 9** (stream disable) through `sendRetryMessage`. **[H]**
2. `setDeviceSampleRate(rate, 1500)` sends **message 7** with an 8-byte u64
   in 32.32 Hz. For 48 kHz the payload bytes are
   `00 00 00 00 80 BB 00 00`. **[H]**
3. Read 0x4010–0x401c. This is only for logging. **[H]**
4. `setDmaParameters(rate)` (§3.3). **[H]**
5. `memset` both audio buffers to 0. **[H]**
6. Write the stream descriptors: **[H]**
   - `0x4000 = 0x104`
   - `0x4004 = 0xA<<28 | (outBlocks-1)<<12 | (outWords-1)`
   - `0x4008 = 8`
   - `0x400c = 0xF<<28 | (inBlocks-1)<<12 | (inWords-1)`
7. **`system |= 0x3`**. This enables both audio DMA channels. Which bit is
   which direction is unknown. **[H]** for the write, **[L]** for the bit split.
8. `setDeviceAudioStreamEnable(true, 1500)`:
   - send **message 8** (stream enable);
   - on status 0, set `requireMaxBusStall` / `requireMaxInterruptDelay`, zero
     the interrupt counter `+0x820`, and set **`system |= 0x100`**. **[H]**
9. If enabling fails: zero 0x4000–0x400c and `system &= ~0x3`. **[H]**
10. `waitForAudioStreamStable` (0x361c0) polls up to 200 × 10 ms until at
    least two audio interrupts have arrived (`+0x820 > 1`). **[H]**

### 4.2 `performAudioEngineStop` (0x2b1f0)

1. Read 0x4010–0x401c (for the log).
2. `setDeviceAudioStreamEnable(false)`: `system &= ~0x100`, then message 9.
3. Zero 0x4000, 0x4004, 0x4008 and 0x400c.
4. `system &= ~0x3`.

**[H]**

### 4.3 Sample-rate change

- **Host-initiated** (`performFormatChange`, 0x2b5b0): `setDeviceSampleRate`
  (message 7, 1500 ms retry). The DMA geometry is rebuilt on the next start.
  **[H]**
- **Device-initiated**:
  1. The device sends an unsolicited **message 7** with a new 32.32 rate on
     queue 0. `processDeviceMessages` (0x375c0) compares the snapped old and
     new rates.
  2. If they differ, it calls `deviceDidChangeSampleRate` (0x2bf40), which
     arms a 5 ms timer.
  3. `completeDeviceDidChangeSampleRate` (0x29240) then pauses the engine,
     runs `setDmaParameters(newRate)`, sets the rate and resumes.
  4. It does **not** rewrite the 0x4000–0x400c registers, which suggests the
     firmware handles the geometry change itself. That is an open question
     (§7).
  **[H]** for the flow, **[L]** for the interpretation.
- Rate validity comes from message 5. Ranges are accepted only within
  8,000–512,000 Hz. `snapSampleRate` (0x36730) clamps a rate to the nearest
  advertised range. **[H]**

---

## 5. Interrupts

There is one MSI vector, and `findInterruptIndex(0)` picks the first
message-signalled source. **[H]**

### 5.1 `primaryInterruptHandler` (filter, 0x34970)

```c
p = address32(bar0, 0x6008);          // interrupt status (read side of the 0x6000 block)
t0 = mach_absolute_time(); s = *p;
if (s & 1) {                          // audio / wrap event
    t1 = now(); s2 = *p; t2 = now();
    // pick the read with the smaller latency; bits[31:16] = elapsed since event in 1/65536 of 524,288 ns (= 8 ns units)
    ts = t - (abs(524288ns) * (sX >> 16) >> 16);
    if (engine) { if (count) engine->takeTimeStamp(count != 1, &ts); count++; s |= s2; }
}
if (s & 2) source->signalInterrupt(); // control message pending -> secondary handler on the workloop
return false;
```

- **Status register at BAR0 + 0x6008, read side.** **[H]** This address is
  ATT entry 2 on the write side, but the handler decodes bits 0 and 1 as
  events, so reads must reach a different register. **[M–H]**
  - bit 0: audio interrupt, once per ring wrap (§3.5). **[M]**
  - bit 1: device→host control message pending. **[H]**
  - bits [31:16]: time since the event, in 8 ns units (125 MHz), used to
    backdate the timestamp. **[M]**
- **No ack write anywhere.** The handler ORs the second read into the first,
  which only matters if reading clears bits. So the status is very likely
  **read-to-clear**. **[M]**

### 5.2 `secondaryInterruptHandler` (work loop, 0x348b0)

It runs only while the notification flag `+0x660` is set. In order:

1. `processDeviceUpdates()` drains the device→host ring into the queues.
2. **`system |= 0x200`**, which re-arms the message interrupt.
3. `processDeviceUpdates()` again, to close the race.
4. `flushDeviceUpdates()` posts the queue notifications.

**[H]**

Writing the 0x200 bit again implies the device clears its notification
enable after it fires, so the host must re-arm it each time. **[M]**

### 5.3 `auxilliaryInterruptHandler` (IOTimerEventSource, 0x34bb0)

A **150 ms** (0x96) poll. It runs `processDeviceUpdates` and
`flushDeviceUpdates`, then re-arms itself. This is the fallback for missed
message interrupts. It reads no other registers. **[H]**

### 5.4 Notification enable (`setControlMessageNotificationEnabled`, 0x35e40)

- On: enable the timer, arm it at 150 ms, then `system |= 0x200`.
- Off: cancel and disable the timer, then `system &= ~0x200`.
- It is called with true at the end of `startControlProtocol`, and with false
  from `stopControlProtocol`.

**[H]**

---

## 6. Control messages (the transport under the Manager Server)

### 6.1 Message format (`AntelopeTBMessage`)

Little-endian. A 16-byte header is followed by the payload:

| Off | Field | Notes |
|---|---|---|
| 0x00 | magic | `0x65494350`, bytes `50 43 49 65` = "PCIe" **[H]** |
| 0x04 | length | total bytes **including** the 16-byte header. Must be at least 0x10. Queue and user-client paths cap it at 0x500 (1,280). The ring itself allows up to 16384-128-16+16. **[H]** |
| 0x08 | code | request code `n`; replies are `n \| 0x80000000` **[H]** |
| 0x0c | status | 0 is OK; **3 is busy, retry** (`sendRetryMessage` resends every 50 ms until its deadline) **[H]** |
| 0x10 | data[] | `dataSize = length - 16` |

### 6.2 Rings (`AntelopeTBMessageChannel`)

- Each ring is **128 blocks of 128 bytes**, i.e. 16 KiB in 4 ATT pages
  (`log2BlockSize` = 7, `log2BlockCount` = 7). **[H]**
- A message takes `ceil(length/128)` consecutive blocks and **wraps** at the
  end of the ring (`wrappedCopyToBuffer` / `wrappedTransferFromBuffer`).
  **[H]**
- Indices are block indices from 0 to 127, masked with 127. **[H]**

**Mailbox registers.** The read and write sides differ, which the code shows
directly. **[H]**

| Offset | Host writes | Host reads |
|---|---|---|
| 0x8000 | 1 = start protocol, 2 = request stop, 0 = idle | bit 0 = protocol running (firmware ack) |
| 0x8004 | — | read once for a log line only (meaning unknown) |
| 0x8008 | **host→device write index** (producer) | **device's read index** on the host→device ring |
| 0x800c | **device→host read index** (consumer) | **device's write index** on the device→host ring |

**Host→device send** (`write`, 0x5710):

1. `checkWrite` computes the blocks needed. If the cached free count is too
   small, it refreshes the read index from `read32(0x8008)`.
2. Copy the header and payload into the ring at the write index.
3. `write32(0x8008, (wr + nblocks) & 127)`.

Nothing else is written; there is no separate doorbell. **[H]**

**Device→host receive** (`checkRead` 0x5b40, `read` 0x5fd0):

1. If the cached read and write indices are equal, refresh the write index
   from `read32(0x800c)`. Equal again means the ring is empty.
2. `waitForValidBlock(rd)`: poll until the block no longer holds the **erase
   pattern**. Up to 25 tries at 2 ms each.
3. Validate the header: magic, length within bounds and within the used
   blocks. On failure, retry once after 5 ms.
4. `waitForValidBlock` on the **last** block of the message.
5. Copy out the payload.
6. **Re-erase** the consumed blocks.
7. `write32(0x800c, (rd + nblocks) & 127)`.

**[H]**

**Erase pattern** (`eraseBlocks` 0x43a0, `isBlockErased` 0x4810). Word *i*
of a block is `0xFEEDF00D + i*0x1B74D9B1` (mod 2^32), for 32 words. The host
pre-fills every receive block with this pattern so it can tell when the
device's DMA write has landed. That check is needed because the index
register can update before the data arrives. **[H]**

`reset()` sets both indices to 0, writes the index register owned by that
side (0x800c for the consumer, 0x8008 for the producer), and erases every
block. **[H]**

### 6.3 Protocol start and stop (`AntelopeTBControl`)

**`start()`** (0x2d890):

1. `stopControlProtocol(2000)`.
2. `teardownDma`: `system &= ~0xC`, `0x4014 = 0`, `0x401c = 0`.
3. Allocate and ATT-map the receive buffer (pages 0–3) and the send buffer
   (pages 4–7).
4. Attach the channels: consumer on pages 0–3, producer on pages 4–7.
5. `startControlProtocol(2000)`.

**[H]**

**`startControlProtocol(ms)`** (0x2dd60):

```
stopControlProtocol(2000)
0x4010 = 4 ; 0x4014 = 0xA007F01F ; 0x4018 = 0 ; 0x401c = 0xE007F01F
system |= 0x0C                      // enable both control DMA channels
reset(rx) ; reset(tx)               // 0x800c=0, 0x8008=0, erase rings
log MBOX 0x8000..0x800c
0x8000 = 1                          // "READY"
poll read32(0x8000) & 1 until set   // sleep 1,2,..10 ms steps; timeout = ms
setControlMessageNotificationEnabled(true)   // system |= 0x200, 150 ms timer
running = true
```

**[H]**

**`stopControlProtocol(ms)`** (0x2d430). It acts only if
`read32(0x8000) & 1`:

1. Write `0x8000 = 2`.
2. Disable notifications (`system &= ~0x200`).
3. Poll until bit 0 clears, with a 2 s timeout.
4. Write `0x8000 = 0`.
5. Zero 0x4010–0x401c and set `system &= ~0xC`.

**[H]**

### 6.4 Queues and routing

- `AntelopeTBMessageQueue` is software only: 64 nodes of up to 0x500 bytes.
  **[H]**
- `validateSend` (0x2ea00):
  - **queue 0** carries every code except 10 (driver requests and
    unsolicited device events);
  - **queue 1** carries only **code 10**, the CPANEL / Manager Server
    passthrough.
  - The device→host demux in `processDeviceUpdates` (0x2f140) uses the same
    rule: `(code & 0x7fffffff) == 10` goes to queue 1, everything else to
    queue 0.
  **[H]**
- `sendWaitMessage` (0x2e680) writes the message, then sleeps on the queue
  until a message with code `req | 0x80000000` arrives or the timeout
  expires. **[H]**
- **Daemon → device**: `userClientDaemonReceivedMessage` (0x358a0) passes
  anything with code 10 to `TBControl::sendMessage(1, msg)`, which writes the
  user's whole message (header included) into the host→device ring. The base
  class answers code 2 (echo) itself. **[H]**
- **Device → daemon**: `processDeviceMessages` (0x375c0) pops queue 1 and
  calls `userClientDaemonSendMessage(msg)`. That function writes the message
  into an `AntelopeTBMessageStream` in memory shared with the daemon
  (`AntelopeUserClient`, 0xd400) and signals the daemon. **[H]**

So the Manager Server's control traffic is **message code 10**. The payload
is the JSON or binary protocol already documented, carried inside this
16-byte header. A Linux driver can expose it as a char device or a hwdep
node that sends and receives raw code-10 messages. **[M]**

### 6.5 Known request codes (queue 0)

| Code | Name (from caller) | Request data | Reply data |
|---|---|---|---|
| 2 | echo (kext ↔ daemon only, never sent to the device) | — | — |
| 3 | get device info | none | 0x3c bytes:<br>• `[0x00,20)` name<br>• `[0x14,16)` serial<br>• `[0x24,8)`, `[0x2c,8)`, `[0x34,8)` three short strings, likely versions **[L]** |
| 4 | get channel info | none | 0x52 bytes, or at least 0x56:<br>• `byte[0x50]` = **output** channels<br>• `byte[0x51]` = **input** channels<br>• optional `u32 @0x52` = plug-in partition, used if below both counts<br>• `[0,0x50)` unknown |
| 5 | get sample rates | none | `u16 count`, pad to 4, then `count × {u32 minHz, u32 maxHz}`. Size = count*8+4. |
| 6 | get sample rate | none | 8 bytes: u64 in 32.32 Hz |
| 7 | set sample rate (request), or rate-changed event (unsolicited) | 8 bytes: u64 in 32.32 Hz | status only |
| 8 | audio stream enable | none | status |
| 9 | audio stream disable | none | status |
| 10 | CPANEL / Manager Server passthrough | opaque | opaque (also unsolicited) |

Timeouts are 5000 ms for the info requests (3–6) and 1500 ms with retry for
7, 8 and 9. **[H]**

---

## 7. Galaxy 32 specifics, other models, open questions

### What is Galaxy 32 specific

- **Nothing in the code.** No constant `0xa2d0`, `0xb2d0` or `0x1d4b` appears
  in any function. **[H]**
- The personality `AntelopeAudioGalaxy32TB` carries only `IOPCIMatch 0xa2d01d4b`
  and the display name "Galaxy 32 Thunderbolt". It has no
  `AntelopeLatencyIn/Out` arrays (the USB personality does), so the reported
  signal latency is 0. **[H]**
- 21 TB application ids share the same class, plus a wildcard
  `0xa0001d4b & 0xf000ffff`. The Linux driver can therefore match
  `1d4b:a0xx–a2xx` generically. Channel counts, rates and names all come from
  messages 3, 4 and 5. **[H]**

### Open questions

1. **Channel counts at 48 kHz** for the Galaxy 32. They come only from the
   message 4 reply. The kext defaults to 32/32 before the reply arrives.
   Check this on hardware first.
2. **Bits 0x1 and 0x2 of the system register**: which is playback and which
   is capture. The kext always sets and clears them together. **[L]**
3. **0x4004 field widths.** The write field [23:12] against the read field
   [27:16] is inferred from usage and from the 128-block control value. The
   meaning of the top nibble (0xA, 0xE, 0xF) is a guess. **[L–M]**
4. **Interrupt cadence.** Is bit 0 really once per ring wrap? Does it come
   from playback or capture? Under IOAudioEngine it has to be per wrap, but
   the hardware could fire per block, with the kext's counter only gating
   stability. **[M]**
5. **Interrupt ack**: read-to-clear at 0x6008 is inferred from the double
   read OR-ed together. There may also be an MSI mask we never see. **[M]**
6. **0x8004 readback**: a status or version word, meaning unknown.
7. **Device-initiated rate changes**: the kext recomputes the geometry but
   never rewrites 0x4000–0x400c while running. Either the firmware handles it
   (for example, the device stops streaming and the next host start rewrites
   them) or this is a latent kext bug. **[L]**
8. **Bus-address width**: the ATT entry holds 32 bits of page frame number,
   which in principle covers 44-bit addresses. The kext still restricts DMA
   to 32 bits, so use `dma_set_mask(DMA_BIT_MASK(32))`. **[H]**
9. **Option 0x20** on the IOBufferMemoryDescriptor is not decoded. It is
   irrelevant on Linux.
10. **Whether an audio-only driver needs the control protocol.** Streaming
    requires message 8 (stream enable) and message 7 (set rate), so **yes**:
    the message rings are mandatory even for playback. **[H]**

---

## 8. Checklist for a minimal Linux playback driver (48 kHz)

The smallest ordered set of operations needed to bring the device up and
play. Section references point to the evidence above.

1. **PCI setup.**
   - `pci_enable_device`, `pci_set_master`, `pci_iomap(BAR0)`.
   - `dma_set_mask_and_coherent(32)`.
   - Allocate 1 MSI vector (§2.1, §2.2, §3.1).
2. **Quiesce.**
   - `system = 0`, by writing BAR0+0x0000 = 0 and keeping a shadow (§1, §2.1).
   - If `read(0x8000) & 1` is set:
     1. write 0x8000 = 2;
     2. poll until bit 0 clears (up to 2 s);
     3. write 0x8000 = 0;
     4. zero 0x4010–0x401c.
     (§6.3)
3. **Control rings.**
   - Allocate 2 × 16 KiB of DMA memory as 4 KiB pages: RX and TX.
   - Write the ATT: `0x6000 + 4*i = page_dma >> 12`, using i = 0–3 for RX
     and i = 4–7 for TX (§3.1).
4. **Ring reset.**
   - Fill every RX block with the erase pattern (§6.2).
   - Write 0x800c = 0 and 0x8008 = 0.
5. **Start the protocol.**
   1. Write `0x4010 = 4`, `0x4014 = 0xA007F01F`, `0x4018 = 0`, `0x401c = 0xE007F01F`.
   2. Set `system |= 0x0C`.
   3. Write `0x8000 = 1`.
   4. Poll until `read(0x8000) & 1` is set (up to 2 s).
   5. Set `system |= 0x200`, and start a 150 ms poll timer as the fallback
      for message interrupts.
   (§6.3, §5.4)
6. **IRQ handler.**
   - Read `0x6008`, which is assumed read-to-clear.
   - bit 1: drain the RX ring (step 9's procedure), then set `system |= 0x200`
     again.
   - bit 0: audio wrap (§5.1, §5.2).
7. **Query** with message 4, then message 5, then optionally message 3
   (§6.5). Use the input and output counts from message 4.
8. **Allocate the audio buffers.**
   - The playback buffer goes in ATT pages 0x104 onward (up to 252 pages).
     Allocate capture at ATT page 8 even if unused, since the kext always
     programs both.
   - Compute `framesPerBlock = 2` at 48 kHz.
   - Compute the geometry with the §3.3 formula. With 32 output channels,
     for example: `wordsPerBlock = 64`, `blocksPerBuf = 2736`, 171 pages.
     ALSA can choose its own buffer size within 252 pages, provided it is a
     whole number of blocks.
   (§3.1, §3.3)
9. **Start playback.**
   1. Set `system &= ~0x100`, then send message 9 (§4.1.1).
   2. Send message 7 with payload `00 00 00 00 80 BB 00 00`, i.e. 48000.0 Hz
      as 32.32. If the status is 3, retry every 50 ms for up to 1.5 s (§4.1.2).
   3. Zero both buffers.
   4. Write the descriptors:
      - `0x4000 = 0x104`
      - `0x4004 = 0xA0000000 | (outBlocks-1)<<12 | (outWords-1)`
      - `0x4008 = 8`
      - `0x400c = 0xF0000000 | (inBlocks-1)<<12 | (inWords-1)`
      (§3.4)
   5. Set `system |= 0x3` (§4.1.7).
   6. Send message 8. On status 0, set `system |= 0x100` (§4.1.8).
   7. Wait for two audio interrupts (bit 0), or for 0x4004 bits [27:16] to
      move (§4.1.10).
10. **Run.**
    - Write S32_LE interleaved frames with stride = output channels (§3.2).
    - Hardware position = `((read(0x4004) >> 16) & 0xfff) * framesPerBlock`
      (§3.4).
    - Drive `snd_pcm_period_elapsed` from an hrtimer or from the bit-0
      interrupt (§3.5).
11. **Stop.**
    1. Set `system &= ~0x100`, then send message 9.
    2. Zero 0x4000–0x400c.
    3. Set `system &= ~0x3` (§4.2).
12. **Remove.**
    1. Run the protocol stop from step 2.
    2. Set `system &= ~0xC`.
    3. Write `system = 0`.
    4. Free the DMA memory (§2.1, §6.3).

---

## Appendix: function index (x86_64 slice)

| Function | Addr |
|---|---|
| TBBar0::initWithDevice / teardown / read32 / write32 / address32 | 0x26d80 / 0x27120 / 0x51d0 / 0x6ce0 / 0x6d30 |
| TBBar0::shadowWrite / shadowSetBits / shadowClearBits | 0x27b50 / 0x2c560 / 0x2c5c0 |
| TBBar0::findInterruptIndex / measureBusLatencyNs | 0x27330 / 0x27810 |
| TBAudioDevice::initHardware0 / initHardware1 / loadStaticDeviceData | 0x33940 / 0x34f80 / 0x34cc0 |
| TBAudioDevice::getDeviceInfo / getChannelInfo / getDeviceSampleRates | 0x36a40 / 0x36d10 / 0x36fb0 |
| TBAudioDevice::setDeviceSampleRate / getDeviceSampleRate / snapSampleRate | 0x36290 / 0x364b0 / 0x36730 |
| TBAudioDevice::setDeviceAudioStreamEnable / waitForAudioStreamStable | 0x35ff0 / 0x361c0 |
| TBAudioDevice::primary / secondary / auxilliary InterruptHandler | 0x34970 / 0x348b0 / 0x34bb0 |
| TBAudioDevice::processDeviceMessages / userClientDaemonReceivedMessage | 0x375c0 / 0x358a0 |
| TBAudioDevice::setControlMessageNotificationEnabled / performPowerStateChange / teardown | 0x35e40 / 0x35350 / 0x34580 |
| TBAudioEngine::initHardware / setDmaParameters / performAudioEngineStart / Stop | 0x28bd0 / 0x2a040 / 0x29910 / 0x2b1f0 |
| TBAudioEngine::getCurrentSampleFrame / getInputDmaSampleFrameIndex | 0x2b4a0 / 0x2b510 |
| TBAudioEngine::createNewAudioStream / performFormatChange / clipOutputSamples / convertInputSamples | 0x29550 / 0x2b5b0 / 0x2b8e0 / 0x2bc60 |
| TBAudioEngine::deviceDidChangeSampleRate / completeDeviceDidChangeSampleRate | 0x2bf40 / 0x29240 |
| TBBuffer::allocate / prepare / programAtt / programAttEntry | 0x2f900 / 0x30040 / 0x30480 / 0x30c40 |
| TBControl::start / startControlProtocol / stopControlProtocol / teardownDma | 0x2d890 / 0x2dd60 / 0x2d430 / 0x2d7e0 |
| TBControl::sendWaitMessage / sendRetryMessage / sendMessage / receiveMessage / validateSend | 0x2e680 / 0x2eb00 / 0x35bb0 / 0x37770 / 0x2ea00 |
| TBControl::processDeviceUpdates / flushDeviceUpdates | 0x2f140 / 0x2f300 |
| TBMessageChannel::reset / setReadIndex / setWriteIndex / eraseBlocks / isBlockErased | 0x4230 / 0x42e0 / 0x4340 / 0x43a0 / 0x4810 |
| TBMessageChannel::write / checkWrite / checkRead / read / isEmpty / waitForValidBlock | 0x5710 / 0x5250 / 0x5b40 / 0x5fd0 / 0x5f00 / 0x4b60 |
| Data: `ratesToSizes` / `kSafetyOffset` | 0x42e10 / 0x42e00 |
