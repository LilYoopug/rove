//! Compressed connection messages: capability bit 22
//! (`FFlagAddCompressionInConnectionInternalSend`).
//!
//! When both the client's ff00 capability offer and the server's own mask have
//! bit 22, either side may send any app message LZ4-compressed as
//!
//! ```text
//! A9 | LEB128(uncompressed length) | LZ4 block
//! ```
//!
//! The plaintext is the whole original message, its own id byte included. One
//! message at a time: no frame, no dictionary, no state between messages. The
//! receiver decompresses and routes the result as if it had arrived raw.
//!
//! Reverse-engineered from real Mac 0.751.0.7511608 and checked live on
//! 0.751.0.7511587 (30 Dec 2026):
//! * receive: `LZ4_decompress_safe` into exactly the stated length (the client
//!   disconnects on any decompress error);
//! * send (ConnectionInternal send paths, physics included): a message is
//!   compressed unless its id is 0x1b or one of [`NEVER_COMPRESSED`], or it is
//!   too long (see [`compress_message`]), and the result is kept only if it is
//!   no longer than the original (ratio >= 1.0, equal length counts).
//!   `LZ4_compress_default` from the reference C library: all 400 compressed
//!   sends logged from the real client re-encode byte for byte with lz4
//!   1.10.0, which is what `csrc/rbx_lz4.c` compiles.
//!
//! The two optional sub-features of the same block are off in today's real
//! mask and the server's: bit 25 (`DFFlagPartiallyCompressPhysicsPackets`,
//! keeps a 9-byte 0x1b header raw) and bit 35
//! (`DFFlagAddHashToCompressedPayload`, a 2-byte FNV trailer). Neither is
//! implemented; [`enabled`] refuses a mask that would need them.

use std::os::raw::{c_char, c_int};

extern "C" {
    fn rbx_lz4_compress_bound(input_size: c_int) -> c_int;
    fn rbx_lz4_compress_default(
        src: *const c_char,
        dst: *mut c_char,
        src_size: c_int,
        dst_capacity: c_int,
    ) -> c_int;
    fn rbx_lz4_decompress_safe(
        src: *const c_char,
        dst: *mut c_char,
        compressed_size: c_int,
        dst_capacity: c_int,
    ) -> c_int;
}

/// Capability bit 22: LZ4-compressed connection messages.
pub const CAPABILITY_COMPRESSION: u64 = 1 << 22;
/// Capability bit 25: partial (0x1b header kept raw) physics compression.
pub const CAPABILITY_PARTIAL_PHYSICS_COMPRESSION: u64 = 1 << 25;
/// Capability bit 35: 2-byte FNV hash trailer on compressed payloads.
pub const CAPABILITY_COMPRESSED_HASH: u64 = 1 << 35;

/// The id byte of a compressed message.
pub const COMPRESSED_ID: u8 = 0xA9;
/// The timestamped-physics wrapper id; never compressed (bit 25 is off).
const TIMESTAMP_ID: u8 = 0x1b;
/// Ids the real client never compresses (`sub_1046664A8`).
pub const NEVER_COMPRESSED: [u8; 9] = [0x8a, 0x8d, 0x90, 0x95, 0x97, 0x9c, 0xa8, 0xa9, 0xaa];

/// `DFIntUncompressedPacketSizeUpperLimitForCompression` (live value 10000):
/// the client compresses and accepts plaintexts up to this minus one.
pub const UNCOMPRESSED_SIZE_LIMIT: usize = 10_000;
/// The client's absolute bound on a stated length (0x7E000000, LZ4's max input).
const LZ4_MAX_INPUT: usize = 0x7E00_0000;
/// The most a received compressed message may state, whatever the caller
/// passes: the buffer is allocated before LZ4 runs, so a 6-byte message must
/// not be able to ask for megabytes. The real client refuses anything above
/// 9999 (live flag 10000), and the server's send rule never produces more;
/// 64 KiB leaves room for Roblox raising that flag without ending sessions.
pub const RECEIVE_LIMIT: usize = 64 * 1024;

/// Whether a negotiated mask (offer AND server mask) switches compression on.
/// A mask that also carries bit 25 or 35 asks for framing Rove does not
/// implement, so it does not count (Rove never offers either bit).
pub const fn enabled(negotiated: u64) -> bool {
    negotiated & CAPABILITY_COMPRESSION != 0
        && negotiated & (CAPABILITY_PARTIAL_PHYSICS_COMPRESSION | CAPABILITY_COMPRESSED_HASH) == 0
}

/// Whether a received message is in the compressed form.
pub fn is_compressed(message: &[u8]) -> bool {
    message.first() == Some(&COMPRESSED_ID)
}

/// Why a compressed message was refused (the real client disconnects on each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompressionError {
    /// Not an `A9` message, or the length varint is missing or overlong.
    BadHeader,
    /// The stated length is 0 or above the accepted limit.
    BadSize,
    /// LZ4 refused the block.
    Lz4,
    /// The block decoded to a different length than stated.
    LengthMismatch,
    /// The decoded message is itself compressed.
    Nested,
}

impl std::fmt::Display for CompressionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::BadHeader => "compressed message header is malformed",
            Self::BadSize => "compressed message states an invalid length",
            Self::Lz4 => "compressed message block is corrupt",
            Self::LengthMismatch => "compressed message decoded to the wrong length",
            Self::Nested => "compressed message holds another compressed message",
        })
    }
}

impl std::error::Error for CompressionError {}

/// `sub_101677994`: 7 bits per byte, low bits first, 0x80 = more.
fn write_leb128(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A u32 LEB128 (at most 5 bytes); returns the value and its width.
fn read_leb128(data: &[u8]) -> Option<(u32, usize)> {
    let mut value: u64 = 0;
    for (index, byte) in data.iter().take(5).enumerate() {
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return u32::try_from(value).ok().map(|v| (v, index + 1));
        }
    }
    None
}

/// Decompress one received `A9` message into the original message (id byte
/// first). The stated length is bounded by `max_len` and never above
/// [`RECEIVE_LIMIT`]; pass at least [`UNCOMPRESSED_SIZE_LIMIT`] - 1 (what the
/// real client accepts). A block can expand at most 255:1, so a length the
/// block cannot reach is refused before anything is allocated.
pub fn decompress_message(message: &[u8], max_len: usize) -> Result<Vec<u8>, CompressionError> {
    if !is_compressed(message) {
        return Err(CompressionError::BadHeader);
    }
    let (stated, width) = read_leb128(&message[1..]).ok_or(CompressionError::BadHeader)?;
    let stated = stated as usize;
    let block = &message[1 + width..];
    if stated == 0
        || stated > LZ4_MAX_INPUT
        || stated > max_len.min(RECEIVE_LIMIT)
        || stated > block.len().saturating_mul(255)
    {
        return Err(CompressionError::BadSize);
    }
    let block_len = c_int::try_from(block.len()).map_err(|_| CompressionError::BadSize)?;
    let mut out = vec![0u8; stated];
    // SAFETY: `block` and `out` are valid for the lengths passed;
    // LZ4_decompress_safe never reads or writes outside them.
    let written = unsafe {
        rbx_lz4_decompress_safe(
            block.as_ptr().cast(),
            out.as_mut_ptr().cast(),
            block_len,
            stated as c_int,
        )
    };
    if written < 0 {
        return Err(CompressionError::Lz4);
    }
    if written as usize != stated {
        return Err(CompressionError::LengthMismatch);
    }
    if is_compressed(&out) {
        return Err(CompressionError::Nested);
    }
    Ok(out)
}

/// The real client's send rule (`sub_1046664A8`, minimum ratio 1.0): the
/// compressed form of `message` if it should go out compressed, else `None`
/// (send it raw).
pub fn compress_message(message: &[u8]) -> Option<Vec<u8>> {
    let (&id, _) = message.split_first()?;
    if id == TIMESTAMP_ID || NEVER_COMPRESSED.contains(&id) {
        return None;
    }
    let len = message.len();
    if len > LZ4_MAX_INPUT {
        return None;
    }
    // SAFETY: pure arithmetic on the length.
    let bound = unsafe { rbx_lz4_compress_bound(len as c_int) };
    if bound <= 0 {
        return None;
    }
    let bound = bound as usize;
    // The client's buffer is bound + 6 (id + 5-byte varint); it gives up when
    // that is at least 0x801 bytes and above the size limit - 1.
    let buffer = bound + 6;
    if buffer >= 0x801 && buffer > UNCOMPRESSED_SIZE_LIMIT - 1 {
        return None;
    }
    let mut out = Vec::with_capacity(buffer);
    out.push(COMPRESSED_ID);
    write_leb128(&mut out, len as u32);
    let header = out.len();
    out.resize(header + bound, 0);
    // SAFETY: `message` is valid for `len` bytes and `out[header..]` for
    // `bound` bytes, LZ4_compressBound(len), so the block always fits.
    let written = unsafe {
        rbx_lz4_compress_default(
            message.as_ptr().cast(),
            out[header..].as_mut_ptr().cast(),
            len as c_int,
            bound as c_int,
        )
    };
    if written <= 0 {
        return None;
    }
    out.truncate(header + written as usize);
    (out.len() <= len).then_some(out)
}

static DECOMPRESSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static COMPRESSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Process-wide counts of messages decompressed on receive and compressed on
/// send through [`incoming`] / [`outgoing`] (for session reports).
pub fn counts() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (DECOMPRESSED.load(Relaxed), COMPRESSED.load(Relaxed))
}

/// What to put on the wire for one outgoing app message: the compressed form
/// when compression is on and the rule picks it, otherwise the message itself.
pub fn outgoing(message: &[u8], compression: bool) -> std::borrow::Cow<'_, [u8]> {
    match compression.then(|| compress_message(message)).flatten() {
        Some(compressed) => {
            COMPRESSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::borrow::Cow::Owned(compressed)
        }
        None => std::borrow::Cow::Borrowed(message),
    }
}

/// What to route for one received app message: the decompressed message when
/// compression is on and it arrived compressed, otherwise the message itself.
pub fn incoming(message: Vec<u8>, compression: bool, max_len: usize) -> Result<Vec<u8>, CompressionError> {
    if compression && is_compressed(&message) {
        let out = decompress_message(&message, max_len)?;
        DECOMPRESSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(out)
    } else {
        Ok(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leb128_round_trips_and_rejects_overlong() {
        for value in [0u32, 1, 0x7f, 0x80, 536, 2168, 9999, 0x3fff, 0x4000, u32::MAX] {
            let mut buf = Vec::new();
            write_leb128(&mut buf, value);
            assert_eq!(read_leb128(&buf), Some((value, buf.len())));
        }
        let mut two = Vec::new();
        write_leb128(&mut two, 536);
        assert_eq!(two, [0x98, 0x04]);
        assert_eq!(read_leb128(&[0x80, 0x80]), None);
        assert_eq!(read_leb128(&[0xff, 0xff, 0xff, 0xff, 0x7f]), None); // > u32
        assert_eq!(read_leb128(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x01]), None);
    }

    #[test]
    fn enabled_needs_bit22_and_no_unimplemented_sub_bits() {
        assert!(enabled(0x102dd9c750f0188c & 0x1a2dd9c750f0188c));
        assert!(!enabled(0x102dd9c750b0188c));
        assert!(!enabled(CAPABILITY_COMPRESSION | CAPABILITY_COMPRESSED_HASH));
        assert!(!enabled(CAPABILITY_COMPRESSION | CAPABILITY_PARTIAL_PHYSICS_COMPRESSION));
    }

    #[test]
    fn excluded_ids_short_and_incompressible_messages_stay_raw() {
        let mut long = vec![0x8a];
        long.extend(std::iter::repeat_n(7u8, 300));
        assert!(compress_message(&long).is_none());
        for id in NEVER_COMPRESSED.iter().copied().chain([0x1b]) {
            long[0] = id;
            assert!(compress_message(&long).is_none(), "id {id:#x}");
        }
        long[0] = 0xd0;
        let compressed = compress_message(&long).expect("repetitive message compresses");
        assert_eq!(decompress_message(&compressed, 9999).unwrap(), long);
        assert!(compress_message(&[]).is_none());
        // 3 bytes grow under LZ4 (token + literals + header).
        assert!(compress_message(&[0xd0, 1, 2]).is_none());
        assert_eq!(&*outgoing(&[0xd0, 1, 2], true), &[0xd0, 1, 2]);
        assert_eq!(&*outgoing(&long, false), &long[..]);
    }

    #[test]
    fn size_limit_matches_the_client() {
        // Largest length whose bound + 6 still fits under limit - 1.
        let fits = (1..UNCOMPRESSED_SIZE_LIMIT)
            .rev()
            .find(|&n| unsafe { rbx_lz4_compress_bound(n as c_int) } as usize + 6 <= UNCOMPRESSED_SIZE_LIMIT - 1)
            .unwrap();
        let mut message = vec![0u8; fits];
        message[0] = 0xd0;
        assert!(compress_message(&message).is_some());
        message.push(0);
        assert!(compress_message(&message).is_none());
    }

    #[test]
    fn corrupt_and_mismatched_messages_are_refused() {
        let mut message = vec![0xd0];
        message.extend(std::iter::repeat_n(1u8, 200));
        let good = compress_message(&message).unwrap();
        assert_eq!(decompress_message(&good, 100), Err(CompressionError::BadSize));
        assert_eq!(decompress_message(&[0xA9], 9999), Err(CompressionError::BadHeader));
        assert_eq!(decompress_message(&[0xA9, 0x00, 0x10], 9999), Err(CompressionError::BadSize));
        assert_eq!(decompress_message(&[0xd0, 0x01], 9999), Err(CompressionError::BadHeader));
        // Stated length one more than the block holds.
        let mut longer = vec![0xA9];
        write_leb128(&mut longer, 202);
        longer.extend_from_slice(&good[3..]);
        assert!(matches!(
            decompress_message(&longer, 9999),
            Err(CompressionError::LengthMismatch | CompressionError::Lz4)
        ));
        let truncated = &good[..good.len() - 1];
        assert!(decompress_message(truncated, 9999).is_err());
        // An A9 inside an A9.
        let mut inner = vec![0xA9];
        inner.extend(std::iter::repeat_n(2u8, 100));
        let mut nested = vec![0xA9];
        write_leb128(&mut nested, inner.len() as u32);
        let bound = unsafe { rbx_lz4_compress_bound(inner.len() as c_int) } as usize;
        let start = nested.len();
        nested.resize(start + bound, 0);
        let n = unsafe {
            rbx_lz4_compress_default(inner.as_ptr().cast(), nested[start..].as_mut_ptr().cast(), inner.len() as c_int, bound as c_int)
        };
        nested.truncate(start + n as usize);
        assert_eq!(decompress_message(&nested, 9999), Err(CompressionError::Nested));
        // A tiny message stating a huge length is refused before any
        // allocation, whatever limit the caller passes.
        let mut huge = vec![0xA9];
        write_leb128(&mut huge, 0x7E00_0000);
        huge.extend_from_slice(&[0x1f, 0xd0]);
        assert_eq!(decompress_message(&huge, usize::MAX), Err(CompressionError::BadSize));
        let mut over = vec![0xA9];
        write_leb128(&mut over, (RECEIVE_LIMIT + 1) as u32);
        over.extend(std::iter::repeat_n(0xffu8, 1024));
        assert_eq!(decompress_message(&over, usize::MAX), Err(CompressionError::BadSize));
        // More than the block could ever expand to (255:1).
        let mut ratio = vec![0xA9];
        write_leb128(&mut ratio, 256);
        ratio.push(0x00);
        assert_eq!(decompress_message(&ratio, 9999), Err(CompressionError::BadSize));
        // Off: an A9 passes through untouched (the real client treats it as unknown).
        assert_eq!(incoming(good.clone(), false, 9999).unwrap(), good);
    }

    #[test]
    fn random_and_mutated_input_never_crashes_or_overruns() {
        // xorshift: deterministic garbage, truncations and bit flips of a good
        // message. Every result is either an error or exactly the stated length.
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut plain = vec![0xd0];
        plain.extend((0..1500u32).map(|i| (i % 37) as u8));
        let good = compress_message(&plain).unwrap();
        for round in 0..20_000 {
            let mut message = if round % 2 == 0 {
                let len = (next() % 600) as usize;
                let mut m: Vec<u8> = (0..len).map(|_| next() as u8).collect();
                m.insert(0, 0xA9);
                m
            } else {
                let mut m = good.clone();
                for _ in 0..1 + next() % 4 {
                    let at = (next() as usize) % m.len();
                    m[at] ^= 1 << (next() % 8);
                }
                m.truncate(1 + (next() as usize) % m.len());
                m
            };
            if round % 7 == 0 {
                message[0] = 0xA9;
            }
            if let Ok(out) = decompress_message(&message, usize::MAX) {
                let (stated, _) = read_leb128(&message[1..]).unwrap();
                assert_eq!(out.len(), stated as usize);
                assert!(out.len() <= RECEIVE_LIMIT);
            }
        }
    }

    /// Captured from a real Mac 0.751.0.7511587 session (30 Dec 2026, owner's
    /// test account; files holding the account name or user id were dropped).
    /// `recv-*`: server-to-client app-4 ch1 messages; `clientsend-*`: what the
    /// real client put on the wire after its own compression.
    mod real_vectors {
        use super::*;

        macro_rules! pair {
            ($name:literal) => {
                (
                    $name,
                    include_bytes!(concat!("../tests/vectors/bit22/", $name, ".wire")).as_slice(),
                    include_bytes!(concat!("../tests/vectors/bit22/", $name, ".plain")).as_slice(),
                )
            };
        }

        fn received() -> Vec<(&'static str, &'static [u8], &'static [u8])> {
            vec![
                pair!("recv-ch1-000"),
                pair!("recv-ch1-001"),
                pair!("recv-ch1-005"),
                pair!("recv-ch1-006"),
                pair!("recv-ch1-007"),
                pair!("recv-ch1-008"),
                pair!("recv-ch1-009"),
                pair!("recv-ch1-013"),
                pair!("recv-ch1-014"),
                pair!("recv-ch1-015"),
                pair!("recv-ch1-016"),
                pair!("recv-ch1-017"),
                pair!("recv-ch1-022"),
                pair!("recv-ch1-023"),
                pair!("recv-ch1-024"),
                pair!("recv-ch1-027"),
                pair!("recv-ch1-029"),
                pair!("recv-ch1-030"),
                pair!("recv-ch1-033"),
                pair!("recv-ch1-034"),
                pair!("recv-ch1-035"),
                pair!("recv-ch1-036"),
                pair!("recv-ch1-037"),
                pair!("recv-ch1-038"),
                pair!("recv-ch1-039"),
            ]
        }

        fn client_sends() -> Vec<(&'static str, &'static [u8], &'static [u8])> {
            vec![
                pair!("clientsend-000"),
                pair!("clientsend-001"),
                pair!("clientsend-002"),
                pair!("clientsend-003"),
            ]
        }

        #[test]
        fn every_received_server_message_decompresses_to_the_captured_plaintext() {
            let pairs = received();
            assert!(pairs.len() >= 20);
            for (name, wire, plain) in pairs {
                assert!(is_compressed(wire), "{name}");
                let out = decompress_message(wire, UNCOMPRESSED_SIZE_LIMIT - 1).unwrap_or_else(|e| panic!("{name}: {e}"));
                assert_eq!(out, plain, "{name}");
            }
            // 000 is the 0x93 flag list, 001 the 0x81 globals packet: the one
            // whose loss made every world packet fail without this codec.
            let pairs = received();
            assert_eq!(pairs[0].2[0], 0x93);
            assert_eq!(pairs[1].2[0], 0x81);
        }

        #[test]
        fn rove_compresses_the_real_clients_sends_byte_for_byte() {
            for (name, wire, plain) in client_sends() {
                assert_eq!(decompress_message(wire, UNCOMPRESSED_SIZE_LIMIT - 1).unwrap(), plain, "{name}");
                assert_eq!(compress_message(plain).as_deref(), Some(wire), "{name}");
                assert_eq!(&*outgoing(plain, true), wire, "{name}");
            }
        }

        #[test]
        fn the_ratio_one_edge_case_is_still_compressed() {
            let edge = client_sends()
                .into_iter()
                .find(|(_, wire, plain)| wire.len() == plain.len())
                .expect("captured equal-length (ratio 1.0) send");
            assert_eq!(compress_message(edge.2).as_deref(), Some(edge.1));
        }

        #[test]
        fn server_messages_re_encode_like_the_server_sent_them() {
            // The server's encoder is the reference library too: every
            // captured server message re-encodes to the same bytes.
            for (name, wire, plain) in received() {
                assert_eq!(compress_message(plain).as_deref(), Some(wire), "{name}");
            }
        }

        /// Every compressed message in a private capture (one hex message per
        /// line, `ROVE_BIT22_WIRE_HEX=path`) decompresses and re-encodes to
        /// the same bytes. Run with `--ignored`; the captures stay private.
        #[test]
        #[ignore]
        fn private_capture_round_trips_byte_for_byte() {
            let path = std::env::var("ROVE_BIT22_WIRE_HEX").expect("ROVE_BIT22_WIRE_HEX");
            let text = std::fs::read_to_string(path).unwrap();
            let mut checked = 0;
            for (line, hex) in text.lines().filter(|l| !l.is_empty()).enumerate() {
                let wire: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                let plain = decompress_message(&wire, UNCOMPRESSED_SIZE_LIMIT - 1)
                    .unwrap_or_else(|e| panic!("line {line}: {e}"));
                assert_eq!(compress_message(&plain).as_deref(), Some(&wire[..]), "line {line}");
                checked += 1;
            }
            eprintln!("private capture: {checked} compressed messages round-tripped");
        }
    }
}
