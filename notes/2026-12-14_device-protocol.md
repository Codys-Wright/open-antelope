# Device protocol: Manager Server <-> Galaxy 32 (2026-12-14)

How Antelope's Manager Server turns the JSON RPC (docs/PROTOCOL.md) into
the binary messages the Galaxy 32 receives as kext "message code 10", and
back. Read statically from AntelopeAudioServer 1.8.20 (a PyInstaller-frozen
Python 3.8 app) and AntelopeDriverDaemon (AntelopeUnifiedDriver 4.6), then
checked against Antelope's own code running under CPython 3.8 and against
two code-10 payloads captured from the real device. Nothing here was sent to
hardware.

Confidence: **[H]** read directly from code or checked byte-for-byte,
**[M]** strong inference, **[L]** guess.

Companion notes: `2026-12-14_manager-server-architecture.md` (the rest of
the server), `2026-12-14_kext-static-analysis.md` (rings, §6).

## Method

- Unpacked with pyinstxtractor-ng (335 PYZ modules, Python 3.8 bytecode).
- Decompiled every app module with decompyle3 3.9.3 (per code object where
  the whole module failed) plus pycdc/pycdas for disassembly. Tree, tools
  and failure list live outside git in
  `/run/media/Development/codys-wright/open-antelope-ghidra/managerserver/`
  (`decompiled/`, `decompiled/FAILURES.txt`, `tools/d3.py`, `tools/fdis.py`).
- Ghidra 12.0.2 headless on the x86_64 slice of `AntelopeDriverDaemon`
  (`managerserver/daemon/out/all.c`).
- **Oracle**: Antelope's original `antelope/dev/reports.pyc` imported by a
  CPython 3.8.20 interpreter with three stub modules
  (`managerserver/oracle/`). Every byte string in this note marked "oracle"
  was produced by Antelope's code, not by ours.
- `tools/antelope_codec.py` (this repo) is our own reimplementation. The
  harness `managerserver/oracle/compare.py` cross-checks it against the
  oracle: 935/935 random `set_*` encodings over all 220 schema requests,
  99/99 `returns` layouts, 40/40 cyclic decodes, and 750/750 real client
  calls from `notes/samples/client_rpc_log_*.json` are byte-identical. **[H]**

## 1. Transport chain on macOS

```
Launcher / Control Panel / AFX2DAW
   |  TCP, [u32 BE len incl. itself][JSON]   _antelope_control._tcp (port 2020+)
   v
AntelopeAudioServer (Python)  ThunderDevice, one per device
   |  TCP to 127.0.0.1, [u32 BE len incl. itself][binary report]
   |  found via Bonjour "_antelopendev._tcp." (TXT: VendorID, ProductID, SerialNumber)
   v
AntelopeDriverDaemon  AntelopeDeviceServer, one per device
   |  shared-memory AntelopeTBMessageStream (code, status, size, data)
   |  + IOConnectCallMethod(selector 4) as doorbell
   v
AntelopeUnifiedDriver.kext  AntelopeTBControl queue 1
   |  16-byte "PCIe" header (magic, length, code=10, status=0) + report
   v
Galaxy 32 control ring (BAR0 0x8008 / 0x800c, kext notes §6.2)
```

- **Server -> daemon.** `osx_thunderbolt.ThunderScanner` browses Bonjour
  `_antelopendev._tcp.local.`, accepts only local addresses, reads
  `VendorID` / `ProductID` (hex) and `SerialNumber` (first 3 chars = model
  id) from TXT, and opens a TCP socket (`TCP_NODELAY`, 10 s timeout) to it.
  `_write` sends `[u32 BE len+4][report]`; a heartbeat thread sends an empty
  frame (just `00 00 00 04`) every 100 ms. **[H]**
- **Daemon.** `AntelopeDeviceServer handleNetworkReceive:` accepts frames
  whose body is 16..0x500 bytes and drops empty frames (the heartbeat). If
  the first u32 of the body is 0xe0 / 0xe2 / 0xe3 it handles the frame
  itself (driver latency settings, see §8); otherwise it calls
  `send(code=10, status=0, body, size)` into the shared message stream. The
  kext builds the PCIe header and puts it on the ring. **[H]**
  (Correction to kext notes §6.4: the PCIe header is built by the kext from
  the stream entry, not supplied by the daemon. **[H]**)
- **Device -> daemon -> server.** `handleDeviceReceive` drains up to 32
  stream entries per 50 ms tick. Code 10: forward `data` (the report, PCIe
  header stripped) to the TCP client. Code 2: echo back as `0x80000002`.
  Other non-reply codes are bounced as `code|0x80000000` with status 4.
  Replies (bit 31 set) are ignored. **[H]**
- The **payload of a code-10 message is exactly the "report"** the Python
  server builds. Nothing between the server and the ring adds padding,
  sequence numbers or checksums on macOS. **[H]**

Windows uses the same reports with a different carrier: the new TB driver
(`win_tb_new`) pads every write to **320 bytes** and segments larger ones
(§3.3); reads are up to 2048 bytes. USB devices pad to the HID packet
size. **[H]**

## 2. The report (code-10 payload)

All little-endian. Every report, both directions, starts with four u32:

| Off | Name in server code | Meaning |
|---|---|---|
| 0x00 | `report_id` (requests) / `cmd` (replies) | message id, table below |
| 0x04 | `seq` | **total report length in bytes, header included**. Not a sequence number. Requests: `16 + payload bytes`. Device reports observed: always `0x140` (320). Boot-mode requests put `zlib.crc32(report)` here instead. **[H]** |
| 0x08 | `ext2` | request selector ("what to get"; echoed in the reply), or report-specific |
| 0x0c | `ext3` | index (bank, mixer, slot…), echoed in the reply |
| 0x10 | contents | request payload, or reply/cyclic body |

Note for `docs/PROTOCOL.md`: the JSON cyclic `header.seq` (320) is this
length word, so it does not "echo the last command sequence". **[H]**

### 2.1 Report ids

| id | Direction | Use | Conf. |
|---|---|---|---|
| 0x70 | host->dev | **set**: payload carries `payload_id` (most `set_*`) | H |
| 0x71 | dev->host | reply id for 0x70 (= id+1) if the device sends one; the server does not wait for it | M |
| 0x74 | host->dev | **get**: `ext2` selects the item, `ext3` the index; no payload | H |
| 0x75 | dev->host | reply to 0x74, echoes ext2/ext3, length 0x140 | H (Galaxy32 log: `cmd 117, ext2 25, ext3 21, seq 320`) |
| 0x73 | dev->host | cyclic device state ("cyclic_report", hard-coded default id 115) | H |
| 0x83 | dev->host | cyclic AFX meters (seen wrapped in a 0x1f75 segment) | H |
| 0x76 | host->dev | `clear_update_flag` (payload_id 0) | H |
| 0x06 | host->dev | `restart_boot` (to bootloader; never use) | H |
| 0x56 | host->dev | `get_keep_alive` echo (only devices with `has_keepalive`; not Galaxy 32) | H |
| 0x110 | both | feature/registration family (ext2 1..6), reply 0x111 | H |
| 0xd3 (211) | dev->host | firmware debug text: `report[16:len]` is ASCII, logged | H |
| 0x101 (257) | dev->host | controller events (keys/rotary), §5.3 | H |
| 0x1f74 / 0x1f75 | host->dev / dev->host | segment carrier, §3.3 | H |
| 0xe0 / 0xe2 / 0xe3 | server<->daemon only | driver latency get/set; never reach the device | H |
| bit 31 set | dev->host | status/error reply; the waiting request fails | M |

Ids the server treats as replies ("known response ids") are every request
id + 1, plus 19, 22, 97, 257, 259 and 255. **[H]**

### 2.2 `set_*` payload (report 0x70)

```
byte 0     bits 0-5 payload_id, bits 6-7 nparams
byte 1     nbytes            (only when the field data is >= 4 bytes)
byte 1/2.. field data, bit-packed per the schema
```

- `nparams = data_bytes - 1` when the data is 0..3 bytes (0 bytes gives 3,
  the 2-bit wrap of -1). With 4 or more data bytes `nparams = 3` and an
  explicit `nbytes = data_bytes` follows. **[H]**
- Requests without a `payload_id` (the hard-coded boot/licensing ones)
  have no prefix; their fields start at offset 16. **[H]**
- Length word = 16 + prefix + data. **[H]**

**Field packing** (the schema's `[name, type, bits?, default?]` lists) is
whatever CPython 3.8 `ctypes` produces for `_pack_ = 1` on a non-Windows
build, because the server builds a `ctypes.Structure` from the list: **[H]**

- Every integer field is a bitfield; omitted `bits` means the full type
  width. Floats, arrays and nested structs are plain members.
- Bits are allocated LSB-first inside a storage unit of the field's type
  (ubyte: 1 byte, uint16: 2 bytes LE, …).
- A field continues the open unit if it is no wider and still fits;
  otherwise it starts a new unit at the next byte. (ctypes also has an
  "expand" rule for a wider type that fits; no schema v24 layout hits it.)
- No alignment padding (`_pack_ = 1`).
- Type names: `ubyte/uint8`, `byte/int8`, `uint16`, `int16/short`, `uint32`,
  `int32`, `float`, `char * n` (string), `T * n` arrays; dict types
  `{"fields": [...], "count": n}` (array of structs) and
  `{"elem_type": T, "count": n}` (array of T).

**Argument mapping** (`Payload._compose_kwargs`): fields with a default take
the kwarg or the default; the rest take a kwarg of the same name, else the
next positional argument, in schema order. Unknown kwargs (clients send
`"sender"`) are ignored. `ext2` / `ext3` kwargs override the header words.
**[H]**

### 2.3 `get_*` (report 0x74) and replies

- Request: 16 bytes, `report_id 0x74`, `ext2` from the schema, `ext3` from
  the schema or the `ext3` kwarg (the index). **[H]**
- Reply: `cmd 0x75`, same ext2/ext3, length 0x140, contents decoded with the
  schema's `returns` layout (same packing rules; `"count"` on `returns`
  makes `contents` a list). Extra bytes are ignored. **[H]**

### 2.4 Request/reply correlation

There is no sequence number. The server keeps **one request in flight per
device** (`HWDevice.write_lock`): **[H]**

1. Drain any stale replies from the input queue (logs
   "CLEANING SINGLE RESPONSE QUEUE").
2. Write the report.
3. If the schema entry has `returns`, wait up to 3 s (5 s in boot mode) for
   the next queued reply and accept it when **bit 31 of cmd is clear**,
   **cmd == report_id+1 (or 0xff)** and **ext2 matches** (`ext3` is not
   checked). Otherwise the request fails.
4. A failed `get_*` returns `{"type":"single","contents":"","COMMAND_STATUS":"FAIL"}`
   to the client. A successful one returns
   `{"type":"single","protocol_version":1,"header":{cmd,seq,ext2,ext3},"contents":…}`.
5. `set_*` (no `returns`) does not wait. With `auto_send_notification`
   the server sends `{"type":"notification","contents":[method,args,kwargs]}`
   to every other client.

## 3. Device-originated traffic

### 3.1 Routing (`HWDevice.on_received_data`) **[H]**

1. All-zero reports are dropped.
2. Segments (id 0x1f75) are reassembled (§3.3); partial ones wait.
3. id 211: queue to the debug logger (and keep going).
4. `report[3] & 0x80` (bit 31 of the id): put on the reply queue.
5. Known reply id: 257 goes to the controller-event queue, the rest to the
   reply queue.
6. Otherwise, **if no format has been initialised yet, drop it**. Cyclic ids
   (keys of the format's `cyclic_reports`) replace `latest_cyclic_reports[id]`.
   Anything else is kept as an "unknown" report and forwarded to clients as
   `{"type":"unknown",…}` (and logged unless id 211).

### 3.2 Cyclic reports -> JSON

- The device sends them unsolicited; the server never asks for them and
  never acknowledges them. **[H]** (Matches the Linux probe, which saw them
  without a Manager Server.)
- Every 33 ms a server thread takes the latest report of each cyclic id,
  decodes each with its layout, and **merges** them into one envelope:
  header from the first decoded report (0x73), `contents` = union of all
  fields (0x73 fields plus `afx_meters` from 0x83). It sends this to every
  client even if nothing changed. **[H]** (Captures measured about 10 Hz;
  the loop is paced by sleep plus decode time. **[M]**)
- The schema's 0x73 layout covers 224 bytes; the device sends 304. The
  remaining 80 bytes are ignored in format v24. **[H]**

### 3.3 Segments

Header `{id, chunk_len + 16, total_len, offset}` followed by the chunk. **[H]**

- Host->device id **0x1f74 (8052)**, used only when the transport has a
  maximum packet size and the report is bigger (Windows TB: 320). macOS
  sends whole reports up to the daemon's 0x500 limit.
- Device->host id **0x1f75 (8053)**. The server appends
  `data[16 : 16 + chunk_len]` per segment (so up to 304 bytes of a 320-byte
  message, padding included), resets at offset 0, and delivers when the
  buffer reaches `total_len`. The delivered report can therefore carry
  trailing padding.

### 3.4 Worked example: the two hardware payloads

**Payload 1 (0x73 cyclic state, message 336 bytes = 16 PCIe + 320):**

```
73 00 00 00  40 01 00 00  ff ff ff 3f  00 00 00 00   cmd 0x73, len 0x140, ext2 0x3fffffff, ext3 0
08 20 02 00 30 00 bb 80 00 00 64 08 | 06 04 00 00 00 00 58 02 00 ...
```

Decoded with the v24 layout (`tools/antelope_codec.py decode-cyclic`):

| Byte | Bits | Field | Value |
|---|---|---|---|
| 0 | 0-2 / 3 / 4 / 5-6 / 7 | current_preset / power_on / reserved / usb_mode / device_updated | 0 / **1** / 0 / 0 / 0 |
| 1 | 0..7 | oven, locked, locked_atomic, comp/madi/adat/spdif/dlink1_present | adat_present = 1, rest 0 (`locked` = 0: not locked at that moment) |
| 2 | 0-3 / 4-5 / 6-7 | base_index (signed 4 bit) / us_pull_mode / eu_pull_mode | 2 / 0 / 0 |
| 3 | 0-7 | sync_source | 0 |
| 4 | 0-1, 2-3, 4-5, 6, 7 | freq_left, freq_right, level, mute_left, mute_right | level = 3 |
| 5-7 | | sync_freq_hi / mid / low | 00 bb 80 = **48000** Hz (24-bit big-endian across three fields) |
| 8-9 | | adc_trim, monitor_out, monitor_trim, spdif_src, lock_sync_src, mon_b_trim, line_out_trim | 0 |
| 10 | | brightness | 100 |
| 11 | | adat_avail_channels | 8 |
| 12-20 | | volumes_and_mutes[3] (3 bytes each) | [0]: volume 6, mute 1; [1]: 0; [2]: volume 600 |
| 21-32 | | preamp_gains[12] | 0 |
| 33… | | preamps[12], hp/tb_mic flags, … peaks_* up to byte 224 | (not in the captured prefix) |

`ext2 = 0x3fffffff` is constant in all captures; the server passes it
through untouched. Meaning unknown (valid-field mask is a guess). **[L]**

**Payload 2 (0x1f75 segment carrying 0x83 AFX meters, 336 bytes):**

```
75 1f 00 00  40 01 00 00  68 00 00 00  00 00 00 00   segment: chunk_len 0x140, total 0x68, offset 0
83 00 00 00  68 00 00 00  00 00 00 00  00 00 00 00   inner report: cmd 0x83, len 104, ext2 0, ext3 0
… 60 08 60 00 60 00 60 00 60 00 00 00 00 dd 60 00 …  afx_meters bytes
```

One segment completes the 104-byte inner report (the server keeps the full
304-byte chunk, so `afx_meters[0:88]` is real data and the rest is
padding). Layout: `afx_meters: ubyte * 304`. The server does not interpret
the meter bytes; clients do. Why the device wraps a 104-byte report in a
segment is unknown. **[M]**

## 4. Worked examples (schema v24, oracle bytes)

All are the report the server writes (the code-10 payload). Add
`50 43 49 65 | len+16 | 0a 00 00 00 | 00 00 00 00` for the ring message.

| JSON call | Schema | Report bytes |
|---|---|---|
| `["set_mixer",[0,1,2,3,0,0,4],{}]` | 0x70, pid 20: mixer_id u8, channel u8, level u8, pan u8:6, mute u8:1, solo u8:1, send u8 | `70000000 17000000 00000000 00000000` `d4 05` `00 01 02 03 04` |
| `["set_mixer",[0,2],{"sender":2,"level":6,"pan":62,"mute":1,"solo":0,"send":96}]` (real client call) | same | `…17000000…` `d4 05 00 02 06 7e 60` (pan 62 \| mute<<6 = 0x7e) |
| `["set_volume",[0,300],{}]` | pid 7: id u8, volume u16 | `70000000 14000000 00000000 00000000` `87` `00 2c 01` |
| `["set_mute",[1,1],{}]` | pid 8: id u8, mute u8 | `70000000 13000000 00000000 00000000` `48 01 01` |
| `["set_samp_rate",[4],{}]` | pid 3: srate_idx u8 | `70000000 12000000 00000000 00000000` `03 04` |
| `["set_routing",[6,[[1,0],[1,1],…32 pairs]],{}]` | pid 19: bank_idx u8, bank_configs (u8*2)*32 | `70000000 53000000 00000000 00000000` `d3 41` `06 01 00 01 01 03 02 …` (65 data bytes; real client call from `client_rpc_log_routing_labels_colors.json`) |
| `["get_routing",[],{"ext3":2}]` | 0x74 ext2 3 | `74000000 10000000 03000000 02000000` |
| `["get_mixer",[],{"ext3":1}]` | 0x74 ext2 4 | `74000000 10000000 04000000 01000000` |

Replies: `get_routing` -> `cmd 0x75, len 0x140, ext2 3, ext3 bank`, then
`bank_idx u8` + 64 × `{in_periph_id u8, in_chann u8}` (129 bytes).
`get_mixer` -> 33 × `{level u8, pan u8:6, mute u8:1, solo u8:1, send u8}`
(99 bytes). The client sweeps `get_routing` ext3 = 0..0x12, `get_mixer` per
mixer, `get_afx_strip_order` ext3 = 0..N and so on after connecting (see
the 2026-12-14 managerserver.txt log). **[H]**

`set_samp_rate` takes an index (`srate_idx`); the index table lives in the
client, not the server. **[M]**

## 5. Device bring-up by the server (handshake)

### 5.1 What the server sends to a new device **[H]**

In `GetDevicePassportThread.run`, for a device in **app mode**
(`pid < 0xb000`):

1. `request_timeout = 3.0`.
2. **get_passport**: `74 00 00 00 | 10 00 00 00 | 01 00 00 00 | 00 00 00 00`,
   up to 5 tries, 0.5 s apart. Reply contents: `device_name char[20]`,
   `serial_number char[16]`, `hardware_version char[8]`. Accepted when the
   serial is all digits and 8..20 chars long. (Pid 0xa040, Orion 32, uses
   `get_compatibility_passport`, ext3 = 1.)
3. **get_firmware**: `74 00 00 00 | 10 00 00 00 | 00 00 00 00 | 00 00 00 00`,
   up to 5 tries, 1 s apart. Reply: `major u8, minor u8, unused[6],
   ascii_version[40]`. Version string = `"{major}.{minor:02}"`, or the
   ASCII string when `major == 0xff`.
4. If no passport arrived, the device is rejected ("Faulty device
   detected"). Otherwise a DeviceServer starts: TCP listener, beacon
   announce with the passport/firmware properties, keep-alive thread (only
   if the model has `has_keepalive`; the **Galaxy 32 does not**), cyclic and
   controller-event sender threads.

That is the whole server-side handshake. The server sends **nothing else**
on its own: no format, no subscription, no clock or rate commands. **[H]**

In **boot mode** (`pid >= 0xb000`, e.g. 0xb2d0) the server first probes the
bootloader packet size with `get_bootldr_info` (0x32, expects `AntBoot`)
at the model's `boot_report_size` (304 for Galaxy 32). Firmware-update path
only; never use it.

### 5.2 What clients send next

The first client (Launcher / Control Panel) sends
`["initialize_format", [ {authorative, version, cyclic_reports, requests} ], {}]`.
The server **does not forward it to the device**: it only installs the
request table and the cyclic layouts in its ReportFactory. Until then
cyclic reports are dropped and only the built-in requests work. The
format is accepted when none is set yet, when an authoritative one replaces
a non-authoritative one, or when its version is higher. **[H]**

### 5.3 Controller events (id 257)

`<IIII` header, then `u8 n` + n × `<HH>{id, elapsed}` presses, `u8 n` +
releases, `u8 n` + n × `<HbH>{id, delta, elapsed}` rotary events. Sent to
clients as `{"type":"controller_event",…}` with only the non-empty lists.
Probably remote-control hardware; not seen from the Galaxy 32. **[H]** (format)

## 6. What a Linux Manager Server must implement

Device side (above a kernel driver that exposes raw code-10 messages):

1. Wrap each report in nothing more than the code-10 message (or hand the
   report to the driver, which adds the PCIe header). Send unpadded, whole
   reports like macOS; implement 0x1f74 segmentation only if the device
   turns out to reject reports above 320 bytes. **[M]**
2. Reassemble 0x1f75 segments; route by §3.1.
3. One outstanding request per device; match replies with
   `cmd == id+1 && ext2 == ext2 && !(cmd & 0x80000000)`; 3 s timeout.
4. Handshake: get_passport, get_firmware. No keep-alive for Galaxy 32.
5. Decode cyclic 0x73/0x83 with the client-supplied layouts, merge, push
   about every 33-100 ms.
6. Field packing per §2.2 (reuse `tools/antelope_codec.py` or port its
   ~100-line layout engine to Rust; `antelope_codec.py selftest` gives
   vectors).

Client side (already documented in PROTOCOL.md): admin + control TCP
services, beacon on 239.192.5.8:5008, the JSON command set in
`device_request_handle` (`initialize_format`, `update_format`,
`send_notification`, `get_boot_data_size`, firmware-upload commands, and
any schema method by name). See the architecture note.

Not needed: the daemon's 0xe0/0xe2/0xe3 latency messages are for the macOS
driver; a Linux equivalent belongs to our own driver/ALSA side.

## 7. Open questions

| # | Question | Confidence in current answer |
|---|---|---|
| 1 | Does the device reply to 0x70 sets (0x71)? The server never waits; a stray reply would be drained before the next request. | M: probably not, or ignored |
| 2 | Will the TB device accept reports > 320 bytes unsegmented (macOS path says yes for ≤ 0x4f0)? | M |
| 3 | Meaning of 0x73 `ext2 = 0x3fffffff` and of the trailing 80 bytes. | L |
| 4 | Why 0x83 comes segmented, and the afx_meters byte format. | L |
| 5 | Which statuses come back with bit 31 set, and what the payload is. | L |
| 6 | Whether `ext3` must match in replies (server does not check). | H that it is echoed |
| 7 | `srate_idx` table and the effect of `set_samp_rate` vs the kext's message 7 rate change. | L |
| 8 | 0x110 / 0x74 ext2 17 traffic is licensing-related; a Linux server only forwards what clients send. Not analysed further on purpose. | n/a |

## 8. Daemon-local messages (macOS only)

The daemon answers these itself and never forwards them: **[H]**

- `0xe2`: get latency; reply `{e3, 0x24, 0, 0}` + mode, offset in/out,
  latency in/out (5 × i32).
- `0xe0`: set the same five values (validated by `AntelopeMLC::isValid`),
  saved to user defaults and pushed to the kext.
- `0xe3`: swallowed.
