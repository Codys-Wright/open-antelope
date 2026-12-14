# Manager Server architecture (AntelopeAudioServer 1.8.20, 2026-12-14)

A map of the whole Manager Server application, so a Linux server can
reproduce what matters and skip what does not. The device wire format is in
`2026-12-14_device-protocol.md`; this note covers everything around it.
Read statically; no hardware was touched.

Confidence: **[H]** read from code, **[M]** inference, **[L]** guess.

## 0. Sources and decompilation status

- Bundle: `hardware-capture/voyager-2026-12-14/antelope/managerserver/servers/1.8.20/AntelopeAudioServer-1.8.20.app`.
  `Contents/MacOS/AntelopeAudioServer` is a PyInstaller (2.1+) archive,
  Python 3.8, entry point `main.pyc`, 335 modules in `PYZ-00.pyz`.
  `resources/variables/` holds `CP_VERSION` (`'1.8.20'`) and `BUILD_NUMBER`
  (54). `resources/dante/` holds two Windows DLLs (`dcon.dll`,
  `dcon_x64.dll`) that no server module references. **[H]**
- Decompiled tree (outside git):
  `/run/media/Development/codys-wright/open-antelope-ghidra/managerserver/decompiled/`.
  Each module has `.py` (decompyle3; failed code objects are listed and
  their nested functions still decompiled separately), `.pycdc.py` (pycdc,
  for the partial ones) and `.dis` (full disassembly).
  `decompiled/FAILURES.txt` lists the 21 modules with code objects
  decompyle3 could not rebuild (Python 3.8 `try/finally/with` patterns).
  Every one of them was read through `.dis` where it mattered; no module is
  unreadable. **[H]**
- Only the app's own code was decompiled: `main`, `device_listener`,
  `macos_service`, `windows_service`, `settingspy`, `antelope.*`.
  Third-party modules present: zeroconf 0.17.4 (vendored as
  `antelope/zeroconf.py` and also as a package), ifaddr, netifaces, psutil,
  PyQt5 (only `pyqtRemoveInputHook` in a debug helper), pywin32 (Windows
  paths), six, packaging, pkg_resources, async_timeout. **[H]**
- Also read: `AntelopeDriverDaemon` (Ghidra; the TB bridge, see the device
  note §1) and the 2026-12-14 logs (`managerserver.txt`, `galaxy32.txt`,
  `antelopelauncher.txt`).

## 1. Module / class map

| Module | Role |
|---|---|
| `main` | Entry. Sets `SETTINGSPY_CATALOG` to `resources/variables`, `DEVICE_SLUG = "managerserver"`, opens the log, loads preferences (creates `{"accept_remote_connections": false}` on first run), creates the device listener, enforces one instance, then runs the platform service (`--debug` runs in the foreground, `--force-run` skips the single-instance check). Writes `hardfault.txt` on an uncaught exception. |
| `device_listener` | `GenericDeviceListener`: owns the device `Manager`, the `BeaconServer`, the `AdminServer`, and one `DeviceServer` per device. `start/stop_serving`, `prepare_sleep`, `resume_serving`. |
| `macos_service` | Registers for IOKit system-power events: on sleep stops everything, on wake starts a fresh listener. `install/start/stop/remove` CLI verbs call `bundle_control`. |
| `windows_service` | Windows service wrapper (same role). |
| `antelope.dev.base` | `HWDevice` (per-device request/reply engine, segmentation, cyclic routing, keep-alive), `Manager` (scanner threads -> `device_match` / `device_remove` events), `HybridFwUpdateMixin` (firmware upload loop), `DeviceMode` (app/boot). |
| `antelope.dev.reports` | Binary report builder/parser driven by the client-supplied JSON format (`ReportFactory`, `Request`, `Payload`, `Field`, `IncomingReport`); built-in boot and app request tables. |
| `antelope.dev.device_info` | Model table: serial prefix, app PID (0xa…), boot PID (0xb…), boot packet size, has FPGA, has keep-alive, slug, name. Galaxy 32 = `420`, 0xa2d0 / 0xb2d0, 304, FPGA, no keep-alive, slug `galaxy32`. |
| `antelope.dev.__init__` | `thunderbolt_pid_hack`: old-bootloader TB devices report PID 0xdefa (or 0xb140); the server substitutes the boot PID from the serial prefix. |
| `antelope.dev.hid.osx_thunderbolt` | macOS TB transport: Bonjour browser for `_antelopendev._tcp.local.` and a TCP client per device to AntelopeDriverDaemon. |
| `antelope.dev.hid.darwin` | macOS USB HID transport (IOHIDManager via ctypes). |
| `antelope.dev.hid.win_usb`, `win_thunderbolt`, `win_tb_new`, `win_setupapi` | Windows USB and two generations of TB driver (DeviceIoControl; the new one pads to 320 bytes, reads 2048). |
| `antelope.dev.hid.gnu` | Linux: PyUSB scanner for USB HID devices (detaches the kernel HID driver, pads to the endpoint packet size). Never reached in the macOS build. No Linux TB path exists. |
| `antelope.dev.flash_protocol` | Bootloader / firmware-image protocol constants and a client-side updater (`DeviceUpdateProtocol`, `Programmable`). The server imports only constants from it. |
| `antelope.device_server` | `DeviceServer` (TCP control service per device), the JSON command handler, the passport/firmware handshake thread, cyclic and controller-event broadcasters. |
| `antelope.admin_server` | `AdminServer` (TCP admin service), state broadcast, admin commands. |
| `antelope.base_server` | `MultiInterfaceServer` (select loop, one listening socket per interface, framing, client queues), `BeaconAwareMultiInterfaceServer`, `PortRangeManager`. |
| `antelope.networking.beacon` | `BeaconServer` (multicast announces), `BeaconBrowser`, `ServiceInfo`. |
| `antelope.preferences` | `preferences.json` load/set/get. |
| `antelope.persistence` | JSON/pickle `PersistentDict` storage manager. Present but not used by any server code path (shared library code). **[H]** |
| `antelope.sw_bundle.bundle_config` / `bundle_control` | Install paths, update-server URLs, launchd / Windows-service install, start, stop, autostart, restart. |
| `antelope.one_instance` | Single-instance guard (macOS: named-pipe echo server; Windows: named semaphore). |
| `antelope.log` | Logger to `<antelope folder>/logs/<slug>.txt`, trimmed at 1,000,000 bytes, start/exit markers, thread dumps. |
| `antelope.events`, `threads.loop`, `components.singleton`, `utils`, `utils.net`, `platform`, `argparser`, `cocoasudo`, `abstract_ipc.*`, `settingspy` | Plumbing: observer pattern, loops, singletons, misc helpers, length-prefixed socket I/O and interface enumeration, OS flags, CLI parsing, macOS privilege elevation, named pipes/semaphores, settings catalog. `utils` also carries download/unpack helpers from the shared library; no server path calls them. **[M]** |

## 2. Startup sequence (macOS) **[H]**

1. launchd starts `AntelopeAudioServer runsasosxdaemon`
   (`/Library/LaunchDaemons/com.antelopeaudio.daemon.plist`).
2. `main`: settings catalog, log open, start marker, preferences load.
3. `device_listener.start(local_only = not accept_remote_connections)`
   builds the listener (Manager, BeaconServer).
4. Single-instance check (exit 0 if another instance answers).
5. `macos_service.service_main`: power-event thread, then
   `device_listener.start_serving()`. If system uptime is under 100 s it
   waits 15 s first.
6. `GenericDeviceListener.start`: raise process priority (psutil, "65 %"),
   start the beacon, the notify thread, the Manager (which starts its
   scanners), and the AdminServer.
7. Per device found: `on_device_match` -> `GetDevicePassportThread`
   (get_passport, get_firmware; device note §5) -> `DeviceServer` on success.
8. Main thread sleeps in a 0.3 s loop until stopped.

Sleep: stop all device servers, scanners, beacon and admin. Wake: build a
new listener from scratch (new UUIDs and ports).

## 3. Threads

| Thread | Owner | Job |
|---|---|---|
| main | `main` | service loop |
| Service | `macos_service` | CFRunLoop for power events |
| ManagerListener-NotifySelf | listener | runs queued listener calls, starts DeviceServers when passport threads finish |
| BeaconServer | beacon | sends every announce on every interface every 0.333 s |
| DeviceManager-Thread | `Manager` | turns scanner callbacks into `device_match` / `device_remove` events |
| ThunderScanner + zeroconf threads | TB scanner | Bonjour browse, dead-device reaping (33 ms poll) |
| MacOSDeviceScanner (+ HID run loop) | USB scanner | USB HID devices |
| TB-<name> | ThunderDevice | blocking read from the daemon socket -> `on_received_data` |
| HeartBeatLoop-<name> | ThunderDevice | empty frame to the daemon every 100 ms |
| Srv deferred logger | HWDevice | prints id-211 debug text from the firmware |
| GetDevicePassport | listener | handshake |
| DeviceServer-MultiInterface, Sender, MultiInterfaceServer-Processing | DeviceServer | select loop, writer, JSON command handler (commands run one batch at a time) |
| DeviceCyclicReportsSender | DeviceServer | merged cyclic JSON every 33 ms (+ "unknown" reports) |
| DeviceControllerEventsSender | DeviceServer | id-257 events |
| Keep alive <name> | HWDevice | only for models with `has_keepalive` (not Galaxy 32) |
| AdminServer (+ Sender, Processing), Admin server Heartbeat | AdminServer | admin socket; state broadcast every 0.5 s |
| EchoServer | one_instance | answers "is another instance running" on macOS |

## 4. Network services

| Service | Transport | Who connects | Notes |
|---|---|---|---|
| Admin `_antelope_admin._tcp.local.` | TCP, first free port from **2020** | Launcher, Control Panel | One per server. `[u32 BE len incl. itself][UTF-8 JSON]`. Commands below. **[H]** |
| Device control `_antelope_control._tcp.local.` | TCP, next free port (2021, 2022, …; incremented every time a device server is recreated, e.g. 2022, 2023, 2024 in the 2026-12-13 Control Panel log) | Launcher, Control Panel, AFX2DAW | One per device. Same framing. **[H]** |
| Beacon | UDP multicast **239.192.5.8:5008** (IPv6 `fff8::baba:ceca`, port 5008), TTL 1, loop on, one socket per interface | all clients | One JSON `ServiceInfo` per datagram (`uuid, type, name, protocol "TCP", ip, port, properties, interval` ms). Admin announces advertise `interval 500`, device announces `500`; both are re-sent every 0.333 s. **[H]** |
| Daemon link | TCP to 127.0.0.1, port from Bonjour `_antelopendev._tcp.` | the server connects | macOS TB only (device note §1). **[H]** |

- Port allocation: `PortRangeManager(2020, 2052)` hands out the lowest
  port not yet handed out; the server then test-binds upward from it to the
  end of the range and keeps the first that works. A port is released only
  when its server shuts down. (`MAX_BIND_ATTEMPT = 128` applies only to an
  explicitly given port, which no server uses.) **[H]**
- Every server binds **one listening socket per interface address**
  (refreshed every second; netifaces), not `0.0.0.0`. With
  `local_only`, non-local clients get
  `{"type":"rejection","contents":"This server is set up to reject incoming remote connections."}`
  on the control service and are disconnected when the setting flips. **[H]**
- A client whose output queue exceeds 16 messages counts as "bad"
  (slow consumer). **[H]**
- JSON requests are `[command, args, kwargs]`; bytes travel as
  `{"__class__":"bytes","__value__":[…]}` (`utils.to_json/from_json`). **[H]**

### 4.1 Admin commands **[H]**

| Command | Effect |
|---|---|
| `update` | no-op in 1.8.20 |
| `restart` | broadcast "Restarting...", restart the launchd/Windows service |
| `get_autostart` / `set_autostart [0|1]` | service autostart flag (only while state is `running`) |
| `stop_if_unused` | stops the service unless autostart is on, a non-local client is connected, or a registered decision-maker objects; replies with the decision |
| `get_accept_remote_connections` / `set_accept_remote_connections` | persists `accept_remote_connections` in preferences.json and applies it live to beacon, admin and device servers |

Every 0.5 s the admin server broadcasts
`{"type":"notification","contents":<text>,"state":<running|updating|restarting|needs_system_restart>}`.
The text lists server version, ports, plugged devices with serials,
connected clients and the remote-connection policy.

### 4.2 Device control commands **[H]**

Handled by `device_request_handle` (one DeviceServer per device):

| Command | Effect |
|---|---|
| `initialize_format [fmt]` | install the client's report format (requests + cyclic layouts); never sent to the device |
| `update_format [requests]` | merge extra request definitions |
| `send_notification` (kwargs `contents`) | relay `{"type":"notification",…}` to every other client |
| `get_boot_data_size` | `{"type":"single","contents":{"size":N}}` |
| `upload_file`, `upload_stop`, `get_upload_status` | firmware upload (§7) |
| any other name | looked up in the request table and sent to the device (device note §2) |

Outgoing envelopes: `single` (replies), `cyclic`, `notification`,
`controller_event`, `unknown`, `rejection`.

## 5. Device discovery and per-device handling

- **Thunderbolt on macOS**: Bonjour `_antelopendev._tcp.` services
  published by AntelopeDriverDaemon for each kext device; local addresses
  only; TXT gives VID/PID/serial. Supported when VID is 0x1d4b (TB) or
  0x23e5 (USB) and PID is in the model table. **[H]**
- **USB on macOS**: IOHIDManager (darwin.py), HID reports padded to the
  device's max output report size. **[H]**
- **Windows**: WinUSB, the old and the new TB driver (polled every second
  via SetupAPI). **[H]**
- **Linux**: PyUSB scanner for USB devices only. **[H]**
- **Dante**: nothing in the server. The DLLs in `resources/dante` are not
  referenced. **[H]**
- **Model handling**: there are **no per-model classes**. Every model is the
  same `HWDevice` with a `DeviceInfo` row; all model specifics (request
  names, payload ids, cyclic layouts) arrive from the client in
  `initialize_format`. The schema (`notes/samples/rpc_schema_full.json`,
  format version 24 for the Galaxy 32) therefore originates in the Control
  Panel / Launcher, not in the server. **[H]**
- **App vs boot mode** from the PID (`>= 0xb000` is boot). Boot mode uses the
  built-in boot request table (packet size from the model table, probed
  with `get_bootldr_info`). **[H]**

## 6. State and persistence

- The server is essentially **stateless**. It keeps the latest cyclic report
  per id and the passport/firmware strings in memory only. **[H]**
- Only persisted file: **preferences.json** at
  `<antelope folder>/managerserver/preferences.json`, where `<antelope
  folder>` is `/Users/Shared/.AntelopeAudio` (macOS), `%PUBLIC%\.AntelopeAudio`
  (Windows), `~/.AntelopeAudio` (other). Key: `accept_remote_connections`.
  The captured file holds `{"accept_remote_connections": true}`. **[H]**
- Sessions (`*.as`), presets and the session JSON
  (`notes/2026-05-05_session-file-architecture.md`) are **client-side**. The
  server has no session or preset code; `persistence.py` is library code
  with no caller in the server. **[H]**

## 7. AFX / effects

The server does not know about effects. AFX requests (`set_*_conf`,
`get_afx_*`, strip order, instance counts) are ordinary schema requests it
forwards, and the AFX meters arrive as cyclic report 0x83 that it merges
into the cyclic envelope untouched. **[H]**

## 8. Update / firmware flows (description only)

- `upload_file(data)` from a client starts `HybridFwUpdateMixin._worker`:
  the device must be in boot mode; the server loops `get_cmd_ready` (0x02)
  and `get_cmd_send_data` (0x14, `ext2` = request number, `ext3` = offset)
  driven by the device's `HID_RQ_DATA` / `HID_RQ_DATA_END` / ack codes,
  with progress for `get_upload_status`. The surrounding orchestration
  (download, bundle parsing, CRC checks, `restart_boot` 0x06,
  `get_cmd_update_code` 0x40, `get_cmd_start_user_app` 0x52,
  `clear_update_flag` 0x76) is driven by the client using
  `flash_protocol`-style logic. **[H]**
- Download URLs (`my.antelopeaudio.com`, `antelopeaudio.com/cgi-bin/`, a
  staging host) and service install paths live in `bundle_config`; the
  server process itself does not download anything. **[M]**
- A Linux server should not implement any of this; it should reject
  boot-mode devices and the upload commands.

## 9. Licensing / activation (what exists, high level only)

- The built-in app request table includes registration and feature
  requests (0x74 with ext2 2 and 17, and a 0x110 family). They are only
  relayed on a client's behalf; the server holds no keys, makes no network
  calls for them and keeps no licensing state. **[H]**
- A Linux reimplementation needs none of it to talk to the device: it
  forwards whatever request names a client sends, like the original. This
  note deliberately does not analyse these messages further.

## 10. Logging

- `log.open("managerserver")` -> `<antelope folder>/logs/managerserver.txt`
  (mode 0666), trimmed at 1,000,000 bytes; levels D/I/W/E with timestamps.
  **[H]**
- Every device request is logged as
  `Request: id len ext2 ext3 (NAME) => Success`, with the decoded payload,
  and every reply as `Response: cmd len ext2 ext3` plus the decoded fields
  (except boot mode unless `FWU_LOG`). This log is the best ground truth
  for new captures. **[H]**
- Firmware debug text (report 211) is logged as `DBG: [...]`. **[H]**
- Crashes: `hardfault.txt` in the log folder. **[H]**

## 11. Notes for a Linux Manager Server

Must have:

1. Beacon on 239.192.5.8:5008 with admin and per-device control
   announces (properties as in PROTOCOL.md).
2. Admin and control TCP services with the shared framing, per-interface
   binding (or `0.0.0.0` plus a local-only filter).
3. The control command handler (§4.2) and the device engine (device note):
   passport/firmware handshake, one request in flight, reply matching,
   segment reassembly, cyclic merge every ~33-100 ms, notifications.
4. A transport to the kernel driver that carries raw reports as code-10
   messages.

Can skip: firmware upload, boot mode, service management, sleep/wake
handling (restart instead), keep-alive (Galaxy 32 has none), Windows/USB
transports, licensing requests beyond forwarding, the macOS latency
messages (0xe0/0xe2/0xe3; their job belongs to our ALSA driver).

Behaviour clients may rely on (keep it):

- `initialize_format` is accepted from any client and only upgraded by a
  higher version or an authoritative format.
- Cyclic JSON keeps flowing with unchanged data.
- `auto_send_notification` requests are echoed to other clients.
- Failed `get_*` produce the `COMMAND_STATUS: FAIL` envelope.
