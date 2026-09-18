#!/usr/bin/env python3
"""
decode_frames.py — read a hex-stream of length-prefixed JSON frames from
stdin (4-byte BE length + UTF-8 JSON body) and print a per-frame summary.

Used during protocol RE to eyeball seq numbers, cmd codes, and content shape
across consecutive cyclic frames.
"""
import json
import sys


def main() -> None:
    data = sys.stdin.buffer.read()
    i = 0
    n = 0
    # Framing hypothesis: the 4-byte big-endian length prefix counts itself,
    # so the JSON body is `length - 4` bytes and the next frame starts at
    # `i + length`.
    while i + 4 <= len(data):
        length = int.from_bytes(data[i : i + 4], "big")
        body_end = i + length
        if body_end > len(data):
            print(f"frame {n}: len={length} truncated (have {len(data) - i - 4} body bytes)")
            break
        body = data[i + 4 : body_end].decode("utf-8", errors="replace")
        try:
            j = json.loads(body)
            if isinstance(j, dict):
                t = j.get("type")
                h = j.get("header", {}) or {}
                c = j.get("contents")
                cmd = h.get("cmd")
                seq = h.get("seq")
                ext2 = h.get("ext2")
                ext2_hex = f"0x{ext2:08x}" if isinstance(ext2, int) else ext2
                ck = len(c) if isinstance(c, (dict, list, str)) else 0
                print(
                    f"frame {n}: len={length:5d} kind=obj type={t!r:14s} "
                    f"cmd={cmd} seq={seq} ext2={ext2_hex} content_size={ck}"
                )
            elif isinstance(j, list):
                preview = json.dumps(j)
                if len(preview) > 80:
                    preview = preview[:77] + "..."
                print(
                    f"frame {n}: len={length:5d} kind=arr arity={len(j)} "
                    f"preview={preview}"
                )
            else:
                print(f"frame {n}: len={length} kind={type(j).__name__} value={j!r}")
        except Exception as exc:
            print(f"frame {n}: len={length} parse_err={exc}")
        i += length
        n += 1


if __name__ == "__main__":
    main()
