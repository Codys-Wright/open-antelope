//! The Rust codec against tools/antelope_codec.py (the reference codec,
//! itself byte-identical to Antelope's reports.pyc on these inputs).
//! Vectors: tests/fixtures/codec_vectors.json, made by
//! tools/gen_codec_vectors.py.

use antelope_manager_server::codec::Header;
use antelope_manager_server::samples::galaxy32_factory;
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("fixtures/codec_vectors.json")).unwrap()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Every real client call from the captured RPC logs (750 calls).
#[test]
fn real_client_calls_encode_identically() {
    let f = galaxy32_factory();
    let v = vectors();
    let calls = v["calls"].as_array().unwrap();
    assert!(calls.len() >= 700);
    for c in calls {
        let m = c["method"].as_str().unwrap();
        let r = f
            .request(m)
            .unwrap_or_else(|| panic!("{m} not in the format"));
        let got = r
            .encode(
                c["args"].as_array().unwrap(),
                c["kwargs"].as_object().unwrap(),
            )
            .unwrap();
        assert_eq!(
            hex(&got),
            c["hex"].as_str().unwrap(),
            "{m} {} {}",
            c["args"],
            c["kwargs"]
        );
    }
}

/// Random kwargs for every request with params (3 each).
#[test]
fn random_sets_encode_identically() {
    let f = galaxy32_factory();
    let v = vectors();
    let sets = v["sets"].as_array().unwrap();
    assert!(sets.len() > 300);
    for c in sets {
        let m = c["method"].as_str().unwrap();
        let got = f
            .request(m)
            .unwrap()
            .encode(&[], c["kwargs"].as_object().unwrap())
            .unwrap();
        assert_eq!(hex(&got), c["hex"].as_str().unwrap(), "{m} {}", c["kwargs"]);
    }
}

/// A random reply for every request with `returns` (99 layouts).
#[test]
fn replies_decode_identically() {
    let f = galaxy32_factory();
    let v = vectors();
    for c in v["replies"].as_array().unwrap() {
        let m = c["method"].as_str().unwrap();
        let rep = unhex(c["hex"].as_str().unwrap());
        let r = f.request(m).unwrap();
        let sent = Header {
            id: r.report_id,
            length: 16,
            ext2: r.ext2,
            ext3: r.ext3,
        };
        assert!(r.matches_reply(&sent, &Header::parse(&rep).unwrap()), "{m}");
        assert_eq!(r.decode_reply(&rep).unwrap(), c["contents"], "{m}");
    }
}

/// Random 0x73 / 0x83 reports through the client's cyclic layouts.
#[test]
fn cyclic_reports_decode_identically() {
    let f = galaxy32_factory();
    let v = vectors();
    for c in v["cyclic"].as_array().unwrap() {
        let rep = unhex(c["hex"].as_str().unwrap());
        let (h, contents) = f.decode_cyclic(&rep).unwrap();
        assert_eq!(h.to_json(), c["header"]);
        assert_eq!(Value::Object(contents), c["contents"]);
    }
}

/// The real 0x73 payload captured from the Galaxy (device note §3.4).
#[test]
fn real_0x73_payload_decodes() {
    let mut rep = unhex(
        "7300000040010000ffffff3f000000000820020030 00bb80000064080604000000005802000000"
            .replace(' ', "")
            .as_str(),
    );
    rep.resize(0x140, 0);
    let (h, c) = galaxy32_factory().decode_cyclic(&rep).unwrap();
    assert_eq!((h.id, h.length, h.ext2), (0x73, 0x140, 0x3fff_ffff));
    assert_eq!(c["power_on"], 1);
    assert_eq!(c["base_index"], 2);
    assert_eq!(
        (
            c["sync_freq_hi"].as_u64(),
            c["sync_freq_mid"].as_u64(),
            c["sync_freq_low"].as_u64()
        ),
        (Some(0), Some(0xbb), Some(0x80))
    );
    assert_eq!(c["brightness"], 100);
    assert_eq!(c["adat_avail_channels"], 8);
    assert_eq!(c["volumes_and_mutes"][0]["volume"], 6);
    assert_eq!(c["volumes_and_mutes"][0]["mute"], 1);
    assert_eq!(c["volumes_and_mutes"][2]["volume"], 600);
}
