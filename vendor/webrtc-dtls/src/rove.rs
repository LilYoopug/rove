//! Rove: the ClientHello libwebrtc 0.751 (OpenSSL) sends, captured from the real Mac
//! client on 28 Dec 2026: record version DTLS 1.0, 15 cipher suites, and these
//! extensions in this order with these bodies. The server (Janus/OpenSSL) picked
//! ECDHE-ECDSA-AES128-GCM-SHA256, P-256 and SRTP AEAD_AES_128_GCM, all of which this
//! stack implements; the other offered suites/groups are only advertised.
use crate::extension::Extension;

pub const LIBWEBRTC_CIPHER_SUITES: [u16; 15] = [
    0xcca9, 0xcca8, 0xccaa, 0xc02b, 0xc02f, 0x009e, 0xc00a, 0xc014, 0x0039, 0xc009, 0xc013, 0x0033, 0x009c, 0x0035, 0x002f,
];

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

pub fn libwebrtc_extensions() -> Vec<Extension> {
    vec![
        Extension::Raw(0xff01, hex("00")),
        Extension::Raw(0x000b, hex("03000102")),
        Extension::Raw(0x000a, hex("000a001d0017001e00180019")),
        Extension::Raw(0x000e, hex("000600010008000700")),
        Extension::Raw(0x0016, vec![]),
        Extension::Raw(0x0017, vec![]),
        Extension::Raw(0x000d, hex("0028040305030603080708080809080a080b080408050806040105010601030303010302040205020602")),
    ]
}
