#!/usr/bin/env python3
"""antelope_codec.py: encode/decode Antelope Manager Server device reports.

A self-contained re-implementation (no Antelope code) of the binary report
format that Antelope's Manager Server (AntelopeAudioServer 1.8.20) exchanges
with the device. See notes/2026-12-14_device-protocol.md for the evidence.

Layers, outermost first:

  PCIe code-10 message   16-byte kext header: magic "PCIe", total length,
                         code (10), status. Only on the kext <-> daemon/device
                         path; a Linux driver would add/strip it.
  segment (optional)     report_id 0x1f74 (host->dev) / 0x1f75 (dev->host),
                         header {id, chunk_len+16, total_len, offset}.
  report                 16-byte header {report_id, length, ext2, ext3}
                         (all u32 LE; "length" is the field the JSON calls
                         "seq") followed by the contents.
  payload (set_*)        1 byte {payload_id:6, nparams:2} [+ 1 byte nbytes]
                         then the schema's fields, bit-packed.

Field packing follows CPython 3.8 ctypes on a non-Windows host with
_pack_ = 1, because that is what the Manager Server uses to build the
bytes: every scalar is a bitfield (its width defaults to the type width),
bitfields are allocated LSB-first, a bitfield starts a new storage unit
when it does not fit the open one, little-endian storage.

The schema (the "initialize_format" a client sends, see
notes/samples/rpc_schema_full.json and client_initialize_format.json) is
data; this module interprets it.

Usage:
  antelope_codec.py selftest
  antelope_codec.py encode SCHEMA.json METHOD [JSON-ARGS [JSON-KWARGS]]
  antelope_codec.py decode-cyclic INIT_FORMAT.json HEX
"""
from __future__ import annotations

import json
import struct
import sys
import zlib
from dataclasses import dataclass, field

# ---------------------------------------------------------------- scalar types

# name -> (size in bytes, signed, kind)   kind: 'i' int, 'f' float, 'c' char
_SCALARS = {
    "byte": (1, True, "i"), "int8": (1, True, "i"), "ubyte": (1, False, "i"),
    "uint8": (1, False, "i"), "char": (1, False, "c"), "bool": (1, False, "i"),
    "short": (2, True, "i"), "int16": (2, True, "i"), "ushort": (2, False, "i"),
    "uint16": (2, False, "i"), "int": (4, True, "i"), "int32": (4, True, "i"),
    "uint": (4, False, "i"), "uint32": (4, False, "i"), "long": (8, True, "i"),
    "int64": (8, True, "i"), "ulong": (8, False, "i"), "uint64": (8, False, "i"),
    "longlong": (8, True, "i"), "ulonglong": (8, False, "i"),
    "float": (4, True, "f"), "double": (8, True, "f"),
}


@dataclass
class Type:
    """A laid-out type: scalar, array or struct."""
    size: int
    scalar: str | None = None          # scalar type name
    elem: "Type | None" = None         # array element
    count: int = 0                     # array length
    fields: list["Slot"] = field(default_factory=list)  # struct members

    @property
    def is_array(self) -> bool:
        return self.elem is not None

    @property
    def is_struct(self) -> bool:
        return self.scalar is None and self.elem is None


@dataclass
class Slot:
    """A struct member at a byte offset; bitfields carry (bitofs, bitlen)."""
    name: str
    type: Type
    offset: int
    bitofs: int = 0
    bitlen: int | None = None          # None: not a bitfield (array/struct/float)
    default: object = None


def parse_type(spec) -> Type:
    """Schema type spec -> Type. Mirrors antelope Field._parse_ctype."""
    if isinstance(spec, str):
        parts = [p.strip() for p in spec.split("*")]
        if len(parts) == 1:
            return _scalar(parts[0])
        try:
            elem, n = _scalar(parts[0]), int(parts[1])
        except (KeyError, ValueError):
            n, elem = int(parts[0]), _scalar(parts[1])
        return Type(size=elem.size * n, elem=elem, count=n)
    if isinstance(spec, dict):
        if "fields" in spec:
            st = layout(spec["fields"])
            if "count" in spec:
                return Type(size=st.size * spec["count"], elem=st, count=spec["count"])
            return st
        if "elem_type" in spec:
            elem = parse_type(spec["elem_type"])
            return Type(size=elem.size * spec["count"], elem=elem, count=spec["count"])
    raise ValueError(f"bad type spec {spec!r}")


def _scalar(name: str) -> Type:
    size, _signed, _kind = _SCALARS[name]
    return Type(size=size, scalar=name)


def layout(fields: list) -> Type:
    """Lay out a list of [name, type, bits?, default?] like CPython 3.8 ctypes
    (non-Windows rules, _pack_=1). Returns a struct Type."""
    slots: list[Slot] = []
    offset = 0          # next free byte
    field_size = 0      # bits in the open bitfield storage unit (0: none open)
    bitofs = 0
    for desc in fields:
        name, spec = desc[0], desc[1]
        bits = desc[2] if len(desc) > 2 else None
        default = desc[3] if len(desc) > 3 else None
        t = parse_type(spec)
        bitfield = t.scalar is not None and _SCALARS[t.scalar][2] != "f"
        if not bitfield:
            if bits is not None and not t.is_array:
                raise ValueError(f"{name}: bit length on non-integer type")
            slots.append(Slot(name, t, offset, default=default))
            offset += t.size
            field_size = bitofs = 0
            continue
        width = t.size * 8
        bits = width if bits is None else bits
        if bits > width:
            raise ValueError(f"{name}: {bits} bits do not fit {t.scalar}")
        if field_size and width <= field_size and bitofs + bits <= field_size:
            # continue the open unit; ctypes places the member at the LAST
            # `t.size` bytes of the unit but keeps the bit offset relative to
            # the unit start. Only safe when the types match; flag otherwise.
            if width != field_size:
                raise NotImplementedError(f"{name}: mixed-width bitfield continuation")
            slots.append(Slot(name, t, offset - t.size, bitofs, bits, default))
            bitofs += bits
        elif field_size and width >= field_size and bitofs + bits <= width:
            # expand the open unit to the wider type
            offset += t.size - field_size // 8
            field_size = width
            slots.append(Slot(name, t, offset - t.size, bitofs, bits, default))
            # earlier members of the unit stay at their old offsets (ctypes)
            bitofs += bits
        else:
            field_size, bitofs = width, 0
            slots.append(Slot(name, t, offset, 0, bits, default))
            offset += t.size
            bitofs = bits
    return Type(size=offset, fields=slots)


# ------------------------------------------------------------ encode / decode

def _put_int(buf: bytearray, slot: Slot, value: int) -> None:
    size = slot.type.size
    raw = int.from_bytes(buf[slot.offset:slot.offset + size], "little")
    mask = (1 << slot.bitlen) - 1
    raw = (raw & ~(mask << slot.bitofs)) | ((int(value) & mask) << slot.bitofs)
    raw &= (1 << (size * 8)) - 1
    buf[slot.offset:slot.offset + size] = raw.to_bytes(size, "little")


def _get_int(buf: bytes, slot: Slot) -> int:
    size = slot.type.size
    raw = int.from_bytes(buf[slot.offset:slot.offset + size], "little")
    v = (raw >> slot.bitofs) & ((1 << slot.bitlen) - 1)
    if _SCALARS[slot.type.scalar][1] and v >> (slot.bitlen - 1):
        v -= 1 << slot.bitlen
    return v


def encode_value(t: Type, value, buf: bytearray, base: int = 0) -> None:
    """Write `value` (dict for structs, list/bytes/str for arrays) at `base`."""
    if t.is_struct:
        for slot in t.fields:
            if isinstance(value, dict) and slot.name in value:
                _encode_slot(slot, value[slot.name], buf, base)
    elif t.is_array:
        if t.elem.scalar == "char" and isinstance(value, str):
            value = value.encode()
        for i, v in enumerate(value):
            encode_value(t.elem, v, buf, base + i * t.elem.size)
    else:
        kind = _SCALARS[t.scalar][2]
        if kind == "f":
            buf[base:base + t.size] = struct.pack("<f" if t.size == 4 else "<d", value)
        else:
            if isinstance(value, (bytes, str)):
                value = value[0] if isinstance(value, bytes) else ord(value)
            buf[base:base + t.size] = (int(value) & ((1 << t.size * 8) - 1)).to_bytes(t.size, "little")


def _encode_slot(slot: Slot, value, buf: bytearray, base: int) -> None:
    if value is None:
        return
    if slot.bitlen is not None:
        moved = Slot(slot.name, slot.type, base + slot.offset, slot.bitofs, slot.bitlen)
        _put_int(buf, moved, value)
    else:
        encode_value(slot.type, value, buf, base + slot.offset)


def decode_value(t: Type, buf: bytes, base: int = 0):
    """Read a value laid out as `t` at `base`; mirrors reports.centity_to_python."""
    if t.is_struct:
        out = {}
        for slot in t.fields:
            if slot.bitlen is not None:
                out[slot.name] = _get_int(buf, Slot(slot.name, slot.type, base + slot.offset,
                                                    slot.bitofs, slot.bitlen))
            else:
                out[slot.name] = decode_value(slot.type, buf, base + slot.offset)
        return out
    if t.is_array:
        if t.elem.scalar == "char":
            raw = bytes(buf[base:base + t.size])
            return raw.split(b"\0", 1)[0].decode(errors="replace")
        return [decode_value(t.elem, buf, base + i * t.elem.size) for i in range(t.count)]
    size, signed, kind = _SCALARS[t.scalar]
    chunk = bytes(buf[base:base + size])
    if kind == "f":
        return struct.unpack("<f" if size == 4 else "<d", chunk)[0]
    return int.from_bytes(chunk, "little", signed=signed)


# --------------------------------------------------------------- report level

HEADER = struct.Struct("<IIII")      # report_id/cmd, length ("seq"), ext2, ext3
SEGMENT_SEND_ID = 0x1F74             # host -> device segment
SEGMENT_RECV_ID = 0x1F75             # device -> host segment
DEVICE_REPORT_SIZE = 320             # TB devices: every device report is 0x140 bytes


@dataclass
class Report:
    report_id: int
    length: int
    ext2: int
    ext3: int
    body: bytes

    @classmethod
    def parse(cls, data: bytes) -> "Report":
        rid, ln, e2, e3 = HEADER.unpack_from(data)
        return cls(rid, ln, e2, e3, bytes(data[16:]))

    def pack(self) -> bytes:
        return HEADER.pack(self.report_id, self.length, self.ext2, self.ext3) + self.body

    @property
    def is_reply(self) -> bool:  # firmware-side error/status replies set bit 31
        return bool(self.report_id & 0x80000000)


class Request:
    """One schema entry: {"header": {...}, "params"?: {...}, "returns"?: {...}}."""

    def __init__(self, name: str, spec: dict):
        self.name, self.spec = name, spec
        hdr = spec["header"]
        self.report_id = int(hdr["report_id"], 0)
        self.ext2, self.ext3 = hdr.get("ext2", 0), hdr.get("ext3", 0)
        self.params = spec.get("params")
        self.payload_type: Type | None = None
        self.payload_id = None
        if isinstance(self.params, dict):
            user = layout(self.params["fields"])
            self.user_fields = self.params["fields"]
            self.payload_id = self.params.get("payload_id")
            self.payload_type = user
        self.returns_type = parse_type(spec["returns"]) if isinstance(spec.get("returns"), dict) else None
        self.auto_notify = spec.get("auto_send_notification", False)

    def _payload_prefix(self) -> bytes:
        """{payload_id:6, nparams:2} and, for >= 4 data bytes, nbytes."""
        n = self.payload_type.size
        if self.payload_id is None:
            return b""
        if n < 4:
            return bytes([(self.payload_id & 0x3F) | ((n - 1) & 3) << 6])
        return bytes([(self.payload_id & 0x3F) | 3 << 6, n & 0xFF])

    def encode(self, *args, **kwargs) -> bytes:
        """Build the report the server writes to the device. Positional args
        fill the schema fields that have no default, in order (like the
        server's Payload._compose_kwargs); kwargs fill by name; unknown
        kwargs (e.g. "sender") are ignored, as the server does. kwargs
        "ext2"/"ext3" override the header words (and, like the server, also
        fill a schema field of the same name if there is one)."""
        body = b""
        if self.payload_type is not None:
            values, it = {}, iter(args)
            for desc in self.user_fields:
                name, default = desc[0], (desc[3] if len(desc) > 3 else None)
                if default is not None:
                    values[name] = kwargs.get(name, default)
                elif name in kwargs:
                    values[name] = kwargs[name]
                else:
                    try:
                        values[name] = next(it)
                    except StopIteration:
                        raise ValueError(f"{self.name}: missing argument {name}") from None
            buf = bytearray(self.payload_type.size)
            encode_value(self.payload_type, values, buf)
            body = self._payload_prefix() + bytes(buf)
        e2 = kwargs.get("ext2", self.ext2)
        e3 = kwargs.get("ext3", self.ext3)
        return HEADER.pack(self.report_id, 16 + len(body), e2, e3) + body

    def matches_reply(self, sent: bytes, reply: bytes) -> bool:
        """Server rule (_sanitize_response, app mode): reply cmd is
        report_id+1 (or 0xff), bit 31 clear, and ext2 echoes the request."""
        r, s = Report.parse(reply), Report.parse(sent)
        if r.report_id & 0x80000000:
            return False
        return (r.report_id in (0xFF, s.report_id + 1)) and r.ext2 == s.ext2

    def decode_reply(self, reply: bytes):
        if self.returns_type is None:
            return None
        return decode_value(self.returns_type, reply, 16)


class Schema:
    def __init__(self, fmt: dict):
        reqs = fmt["requests"]
        self.requests = {n: Request(n, s) for n, s in reqs.items() if isinstance(s, dict) and "header" in s}
        cyc = fmt.get("cyclic_reports") or {}
        self.cyclic = {int(k, 0): layout(v) for k, v in cyc.items()}
        self.reply_ids = {r.report_id + 1 for r in self.requests.values()} | {19, 22, 97, 257, 259, 255}

    def encode(self, method: str, *args, **kwargs) -> bytes:
        return self.requests[method].encode(*args, **kwargs)

    def classify(self, report: bytes) -> str:
        """Mirror HWDevice.on_received_data routing for one (de-segmented) report."""
        rid = Report.parse(report).report_id
        if rid == 211:
            return "debug-log"
        if report[3] & 0x80:
            return "status-reply"
        if rid in self.reply_ids:
            return "controller-event" if rid == 257 else "reply"
        if rid in self.cyclic:
            return "cyclic"
        return "unknown"

    def decode_cyclic(self, report: bytes) -> dict:
        """-> the JSON envelope the server sends to clients for one report."""
        r = Report.parse(report)
        t = self.cyclic[r.report_id]
        body = r.body.ljust(t.size, b"\0")[:t.size]
        return {"type": "cyclic", "protocol_version": 1,
                "header": {"cmd": r.report_id, "seq": r.length, "ext2": r.ext2, "ext3": r.ext3},
                "contents": decode_value(t, body)}


# --------------------------------------------------------- segments / framing

def split_segments(report: bytes, max_pkt: int = DEVICE_REPORT_SIZE):
    """Host->device segmentation used when a report exceeds the packet size
    (the Windows TB driver path; on macOS the server sends whole reports)."""
    total, off = len(report), 0
    while off < total:
        chunk = report[off:off + max_pkt - 16]
        yield HEADER.pack(SEGMENT_SEND_ID, len(chunk) + 16, total, off) + chunk
        off += len(chunk)


class Reassembler:
    """Device->host: feed raw reports; returns a full report or None."""

    def __init__(self):
        self.buf = None

    def feed(self, data: bytes) -> bytes | None:
        rid, chunk_len, total, offset = HEADER.unpack_from(data)
        if rid != SEGMENT_RECV_ID:
            return bytes(data)
        if offset == 0:
            self.buf = bytearray()
        self.buf += data[16:16 + chunk_len]   # the server slices by chunk_len (incl. header) too
        if len(self.buf) < total:
            return None
        out, self.buf = bytes(self.buf), None
        return out


PCIE_MAGIC = 0x65494350              # b"PCIe"
CPANEL_CODE = 10


def pcie_wrap(report: bytes, code: int = CPANEL_CODE, status: int = 0) -> bytes:
    """Kext control-ring message around a report (what the device sees)."""
    return struct.pack("<IIII", PCIE_MAGIC, 16 + len(report), code, status) + report


def pcie_unwrap(msg: bytes) -> tuple[int, int, bytes]:
    magic, length, code, status = struct.unpack_from("<IIII", msg)
    if magic != PCIE_MAGIC or not 16 <= length <= len(msg):
        raise ValueError("not a PCIe control message")
    return code, status, bytes(msg[16:length])


def tcp_frame(body: bytes) -> bytes:
    """Daemon<->server and server<->client framing: u32 BE length incl. itself."""
    return struct.pack(">I", len(body) + 4) + body


def keepalive_data(counter: int, size: int) -> list[int]:
    """get_keep_alive payload pattern (devices with has_keepalive only)."""
    data = []
    for i in range(size // 2):
        data += [counter & 0xFF, i % 255]
    return data[:size]


def crc32_check(report: bytes) -> bool:
    """Unused by the 1.8.20 server path, kept for reference: some boot-mode
    reports carry zlib.crc32(body) in the length field."""
    return Report.parse(report).length in (0, zlib.crc32(report[16:]))


# --------------------------------------------------------------------- tests

# Real Galaxy 32 code-10 payloads (first bytes; rest zero-filled), 2026-12-14.
SAMPLE_73 = bytes.fromhex(
    "73000000400100 00ffffff3f00000000"
    "0820020030 00bb80000064080604000000005802000000".replace(" ", "")
)
SAMPLE_1F75_PREFIX = bytes.fromhex(
    "751f000040010000680000000000000083000000680000000000000000000000")


def _schema_paths():
    import pathlib
    root = pathlib.Path(__file__).resolve().parent.parent / "notes" / "samples"
    return root / "rpc_schema_full.json", root / "client_initialize_format.json"


def selftest() -> None:
    schema_path, init_path = _schema_paths()
    full = json.load(open(schema_path))
    init = json.load(open(init_path))[1][0]
    s = Schema({"requests": full["requests"], "cyclic_reports": init["cyclic_reports"]})

    def check(got: bytes, want_hex: str, what: str):
        assert got.hex() == want_hex, f"{what}: {got.hex()} != {want_hex}"
        print(f"ok  {what:42s} {want_hex}")

    # Expected bytes come from running Antelope's own reports.pyc under CPython 3.8.
    check(s.encode("set_mixer", 0, 1, 2, 3, 0, 0, 4),
          "70000000170000000000000000000000d4050001020304", "set_mixer(0,1,2,3,0,0,4)")
    check(s.encode("set_mixer", 0, 2, sender=2, level=6, pan=62, mute=1, solo=0, send=96),
          "70000000170000000000000000000000d4050002067e60", "set_mixer logged call")
    check(s.encode("set_volume", 0, 300), "7000000014000000000000000000000087002c01", "set_volume(0,300)")
    check(s.encode("set_mute", 1, 1), "70000000130000000000000000000000480101", "set_mute(1,1)")
    check(s.encode("set_samp_rate", 4), "700000001200000000000000000000000304", "set_samp_rate(4)")
    routing = [[1, 0], [1, 1]] + [[3, i] for i in range(2, 32)]
    check(s.encode("set_routing", 6, routing),
          "70000000530000000000000000000000d34106" + "".join(f"{a:02x}{b:02x}" for a, b in routing),
          "set_routing(6, [...32 pairs])")
    check(s.encode("get_routing", ext3=2), "74000000100000000300000002000000", "get_routing ext3=2")
    check(s.encode("get_mixer"), "74000000100000000400000000000000", "get_mixer")

    env = s.decode_cyclic(SAMPLE_73)
    c = env["contents"]
    assert env["header"] == {"cmd": 0x73, "seq": 0x140, "ext2": 0x3FFFFFFF, "ext3": 0}
    assert (c["power_on"], c["base_index"], c["sync_freq_mid"], c["sync_freq_low"],
            c["brightness"], c["adat_avail_channels"]) == (1, 2, 0xBB, 0x80, 100, 8), c
    print("ok  0x73 sample header + fields", {k: c[k] for k in (
        "power_on", "locked", "adat_present", "base_index", "sync_source", "level",
        "sync_freq_mid", "sync_freq_low", "brightness", "adat_avail_channels")},
        c["volumes_and_mutes"][:3])

    r = Reassembler()
    whole = r.feed(SAMPLE_1F75_PREFIX.ljust(320, b"\0"))
    assert whole is not None and Report.parse(whole).report_id == 0x83
    assert s.classify(whole) == "cyclic"
    print("ok  0x1f75 segment -> 0x83 report, length", Report.parse(whole).length)

    msg = pcie_wrap(s.encode("set_mute", 1, 1))
    assert pcie_unwrap(msg) == (10, 0, s.encode("set_mute", 1, 1))
    segs = list(split_segments(bytes(range(256)) * 3))
    assert len(segs) == 3 and all(len(x) <= 320 for x in segs)
    print("ok  pcie wrap/unwrap, segmentation")


def main(argv: list[str]) -> int:
    if not argv or argv[0] == "selftest":
        selftest()
        return 0
    if argv[0] == "encode":
        fmt = json.load(open(argv[1]))
        fmt = fmt[1][0] if isinstance(fmt, list) else fmt
        s = Schema(fmt)
        args = json.loads(argv[3]) if len(argv) > 3 else []
        kwargs = json.loads(argv[4]) if len(argv) > 4 else {}
        print(s.encode(argv[2], *args, **kwargs).hex())
        return 0
    if argv[0] == "decode-cyclic":
        fmt = json.load(open(argv[1]))
        fmt = fmt[1][0] if isinstance(fmt, list) else fmt
        print(json.dumps(Schema(fmt).decode_cyclic(bytes.fromhex(argv[2])), indent=1))
        return 0
    print(__doc__)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
