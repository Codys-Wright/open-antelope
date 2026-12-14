#!/usr/bin/env python3
"""gen_codec_vectors.py: test vectors for the Rust codec, made by
tools/antelope_codec.py (the reference codec, itself checked byte-for-byte
against Antelope's reports.pyc; see notes/2026-12-14_device-protocol.md).

Writes manager-server/tests/fixtures/codec_vectors.json:

  calls    every real client call in notes/samples/client_rpc_log_*.json
           -> the report the server writes (hex)
  sets     seeded random kwargs for every request with params -> report hex
  replies  a seeded random 0x140-byte reply for every request with returns
           -> decoded contents
  cyclic   seeded random 0x73 / 0x83 reports -> decoded contents

Usage: tools/gen_codec_vectors.py   (deterministic; re-run after changing
the codec or the samples)
"""
import glob
import json
import math
import pathlib
import random
import string
import struct
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))
import antelope_codec as ac  # noqa: E402

SAMPLES = ROOT / "notes" / "samples"
OUT = ROOT / "manager-server" / "tests" / "fixtures" / "codec_vectors.json"


def sanitize(v):
    if isinstance(v, float):
        return v if math.isfinite(v) else None
    if isinstance(v, list):
        return [sanitize(x) for x in v]
    if isinstance(v, dict):
        return {k: sanitize(x) for k, x in v.items()}
    return v


def rand_value(rng, t: ac.Type, bitlen=None):
    if t.is_struct:
        return {s.name: rand_value(rng, s.type, s.bitlen) for s in t.fields}
    if t.is_array:
        if t.elem.scalar == "char":
            n = rng.randrange(0, t.count)
            return "".join(rng.choice(string.ascii_letters + string.digits) for _ in range(n))
        n = t.count if rng.random() < 0.8 else rng.randrange(0, t.count + 1)
        return [rand_value(rng, t.elem) for _ in range(n)]
    size, signed, kind = ac._SCALARS[t.scalar]
    if kind == "f":
        x = rng.uniform(-1000, 1000)
        return struct.unpack("<f", struct.pack("<f", x))[0] if size == 4 else x
    bits = bitlen if bitlen is not None else size * 8
    if signed:
        return rng.randrange(-(1 << (bits - 1)), 1 << (bits - 1))
    return rng.randrange(0, 1 << bits)


def main():
    init = json.load(open(SAMPLES / "client_initialize_format.json"))[1][0]
    s = ac.Schema(init)
    rng = random.Random(20261214)
    out = {"calls": [], "sets": [], "replies": [], "cyclic": []}

    for path in sorted(glob.glob(str(SAMPLES / "client_rpc_log_*.json"))):
        for e in json.load(open(path)):
            m = e["method"]
            if m not in s.requests:
                continue
            report = s.encode(m, *e["args"], **e["kwargs"])
            out["calls"].append({"method": m, "args": e["args"], "kwargs": e["kwargs"], "hex": report.hex()})

    for name in sorted(s.requests):
        r = s.requests[name]
        if r.payload_type is not None:
            for _ in range(3):
                kw = {}
                for slot in r.payload_type.fields:
                    kw[slot.name] = rand_value(rng, slot.type, slot.bitlen)
                if rng.random() < 0.3:
                    kw["ext3"] = rng.randrange(0, 20)
                kw["sender"] = 2  # ignored, like the real server
                out["sets"].append({"method": name, "kwargs": kw, "hex": r.encode(**kw).hex()})
        if r.returns_type is not None:
            # Replies are 0x140 bytes; bigger layouts (get_afx_order, 512)
            # arrive as 0x1f75 segments and are reassembled first.
            n = max(0x140 - 16, r.returns_type.size)
            body = bytes(rng.randrange(256) for _ in range(n))
            reply = ac.HEADER.pack(r.report_id + 1, 0x140, r.ext2, r.ext3) + body
            out["replies"].append({"method": name, "hex": reply.hex(),
                                   "contents": sanitize(r.decode_reply(reply))})

    for cid in sorted(s.cyclic):
        for _ in range(4):
            body = bytes(rng.randrange(256) for _ in range(0x140 - 16))
            rep = ac.HEADER.pack(cid, 0x140, 0x3FFFFFFF, 0) + body
            env = s.decode_cyclic(rep)
            out["cyclic"].append({"hex": rep.hex(), "header": env["header"], "contents": sanitize(env["contents"])})

    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(json.dumps(out, separators=(",", ":")))
    print(f"wrote {OUT}: {len(out['calls'])} calls, {len(out['sets'])} sets, "
          f"{len(out['replies'])} replies, {len(out['cyclic'])} cyclic")


if __name__ == "__main__":
    main()
