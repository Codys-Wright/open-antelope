#!/usr/bin/env bash
# capture.sh — capture Antelope Manager Server traffic into captures/.
#
# Works on macOS (the host running the official server) and on Linux. Uses
# tcpdump because it's universally available; if you have Wireshark/tshark
# installed and prefer it, just point Wireshark at the resulting .pcap.
#
# Usage:
#   sudo ./tools/capture.sh [-i IFACE] [-d SECONDS] [-n NAME]
#
# Options:
#   -i IFACE    Interface to capture on. Default: auto-detect (en0 on macOS,
#               first non-loopback up iface on Linux).
#   -d SECONDS  Stop after N seconds. Default: 60. Use 0 to run until Ctrl-C.
#   -n NAME     Scenario name appended to the filename. Default: "session".
#
# The BPF filter is intentionally broad on the first pass: we want every
# multicast UDP packet plus all TCP that touches the local subnet. We will
# narrow it once the protocol is known.

set -euo pipefail

iface=""
duration=60
name="session"

while getopts ":i:d:n:h" opt; do
    case "$opt" in
        i) iface="$OPTARG" ;;
        d) duration="$OPTARG" ;;
        n) name="$OPTARG" ;;
        h)
            sed -n '2,18p' "$0"
            exit 0
            ;;
        *)
            echo "Unknown option: -$OPTARG" >&2
            exit 2
            ;;
    esac
done

if [[ -z "$iface" ]]; then
    case "$(uname -s)" in
        Darwin)
            iface="en0"
            ;;
        Linux)
            iface="$(ip -o link show up \
                | awk -F': ' '$2 != "lo" {print $2; exit}')"
            ;;
        *)
            echo "Unsupported OS: $(uname -s)" >&2
            exit 2
            ;;
    esac
fi

if [[ -z "$iface" ]]; then
    echo "Could not auto-detect an interface. Pass one with -i." >&2
    exit 2
fi

repo_root="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$repo_root/captures"

ts="$(date +%Y%m%d-%H%M%S)"
out="$repo_root/captures/${ts}_${name}.pcap"

# Broad first-pass filter:
#   - all UDP multicast (224.0.0.0/4)
#   - all TCP except SSH/HTTPS noise to the public internet
# Refine once we know the actual ports.
filter='(udp and (dst net 224.0.0.0/4 or src net 224.0.0.0/4)) or (tcp and not port 22 and not port 443)'

echo "iface=$iface duration=${duration}s out=$out"
echo "filter: $filter"

if [[ "$duration" -gt 0 ]]; then
    exec tcpdump -i "$iface" -nn -s 0 -w "$out" -G "$duration" -W 1 "$filter"
else
    exec tcpdump -i "$iface" -nn -s 0 -w "$out" "$filter"
fi
