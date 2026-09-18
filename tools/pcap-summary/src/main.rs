//! pcap-summary
//!
//! Reads a pcap file and prints a one-line summary per (src_ip:port → dst_ip:port,
//! protocol) flow: packet count, total bytes, average packet size, duration, and
//! packet rate. The goal is to instantly spot Antelope's "~3×/sec multicast"
//! pattern in a noisy capture.

use std::collections::BTreeMap;
use std::env;
use std::fs::File;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};
use etherparse::{NetSlice, SlicedPacket, TransportSlice};
use pcap_file::pcap::PcapReader;

#[derive(Default)]
struct FlowStats {
    packets: u64,
    bytes: u64,
    first_ts_us: u64,
    last_ts_us: u64,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct FlowKey {
    proto: &'static str,
    src: String,
    dst: String,
}

fn main() -> Result<()> {
    let path: PathBuf = env::args_os()
        .nth(1)
        .ok_or_else(|| anyhow!("usage: pcap-summary <file.pcap>"))?
        .into();

    let file = File::open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    let mut reader = PcapReader::new(file).context("parsing pcap header")?;

    let mut flows: BTreeMap<FlowKey, FlowStats> = BTreeMap::new();
    let mut total_packets: u64 = 0;

    while let Some(pkt) = reader.next_packet() {
        let pkt = pkt.context("reading packet")?;
        total_packets += 1;
        let ts_us = pkt.timestamp.as_micros() as u64;
        let len = pkt.data.len() as u64;

        let sliced = match SlicedPacket::from_ethernet(&pkt.data) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let (src_ip, dst_ip) = match sliced.net.as_ref() {
            Some(NetSlice::Ipv4(s)) => {
                let h = s.header();
                (h.source_addr().to_string(), h.destination_addr().to_string())
            }
            Some(NetSlice::Ipv6(s)) => {
                let h = s.header();
                (h.source_addr().to_string(), h.destination_addr().to_string())
            }
            _ => continue,
        };

        let (proto, src_port, dst_port) = match sliced.transport.as_ref() {
            Some(TransportSlice::Udp(u)) => ("udp", u.source_port(), u.destination_port()),
            Some(TransportSlice::Tcp(t)) => ("tcp", t.source_port(), t.destination_port()),
            _ => continue,
        };

        let key = FlowKey {
            proto,
            src: format!("{src_ip}:{src_port}"),
            dst: format!("{dst_ip}:{dst_port}"),
        };
        let entry = flows.entry(key).or_default();
        if entry.packets == 0 {
            entry.first_ts_us = ts_us;
        }
        entry.last_ts_us = ts_us;
        entry.packets += 1;
        entry.bytes += len;
    }

    println!("file:    {}", path.display());
    println!("packets: {total_packets}");
    println!("flows:   {}", flows.len());
    println!();
    println!("{:<5} {:<24} {:<24} {:>8} {:>10} {:>8} {:>8}",
        "proto", "src", "dst", "pkts", "bytes", "avg", "pkt/s");

    for (k, s) in flows {
        let dur_s = (s.last_ts_us.saturating_sub(s.first_ts_us)) as f64 / 1_000_000.0;
        let rate = if dur_s > 0.0 { s.packets as f64 / dur_s } else { 0.0 };
        let avg = if s.packets > 0 { s.bytes / s.packets } else { 0 };
        println!("{:<5} {:<24} {:<24} {:>8} {:>10} {:>8} {:>8.2}",
            k.proto, k.src, k.dst, s.packets, s.bytes, avg, rate);
    }

    Ok(())
}
