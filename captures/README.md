# captures/

Wireshark/tcpdump capture files (`.pcap` / `.pcapng`) live here. They are
gitignored by default — they can be large and may contain MAC addresses,
IPs, or device serials you don't want to publish.

If you want to commit a *small, sanitized* sample for protocol documentation,
delete the relevant entry from `.gitignore` for that one file, or rename it
to something the ignore rules don't match.

Naming convention:

    YYYYMMDD-HHMMSS_<scenario>.pcap

Examples:

    20260505-093000_idle-discovery.pcap
    20260505-094500_launcher-connect.pcap
    20260505-100000_control-panel-fader-move.pcap

Always note in `notes/` what was happening during the capture: which app was
opened, what UI action was taken, what the device state was. Captures without
context are nearly worthless during decoding.
