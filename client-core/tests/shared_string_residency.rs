//! The shared-string dictionary is insert-only for the session (the server may
//! name any digest again, and the real client keeps every shared string), so
//! its cost must not be the payload bytes. With paging on (the Rust host and
//! worker default, ROVE_PROPERTY_CACHE_MIB=1) payloads of 64 B or more live in
//! the private property file; the process heap only grows by the fixed
//! per-entry cost. This soak counts live heap bytes with a counting allocator.
use blake2::{digest::consts::U16, Blake2b, Digest};
use rove_client_core::schema::{ClassDesc, EnumDesc, PropertyDesc, Schema};
use rove_client_core::session::SessionCore;
use serde_json::{json, Value};
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

struct Counting;
static LIVE: AtomicIsize = AtomicIsize::new(0);
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            LIVE.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        LIVE.fetch_sub(layout.size() as isize, Ordering::Relaxed);
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let moved = unsafe { System.realloc(pointer, layout, size) };
        if !moved.is_null() {
            LIVE.fetch_add(size as isize - layout.size() as isize, Ordering::Relaxed);
        }
        moved
    }
}
#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn live() -> isize {
    LIVE.load(Ordering::Relaxed)
}

fn schema() -> Schema {
    Schema {
        version: 3,
        flags: 0,
        enums: Vec::<EnumDesc>::new(),
        classes: vec![ClassDesc {
            id: 0,
            name: "Part".into(),
            properties: vec![0],
            events: vec![],
            isr_properties: vec![],
            unknown_u16: 0,
        }],
        properties: vec![PropertyDesc {
            id: 0,
            class: 0,
            name: "SharedPayload".into(),
            type_id: 46,
            enum_id: None,
            lr_type: None,
        }],
        events: vec![],
        strings: vec![],
        names: vec![],
        lr_types: vec![],
        parent_property_id: 1,
        decoded_bytes: 0,
    }
}

fn varuint(mut value: usize, output: &mut Vec<u8>) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        output.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn node_key(output: &mut Vec<u8>, scope: u64, index: u32) {
    varuint(scope as usize, output);
    if scope != 0 {
        output.extend_from_slice(&index.to_le_bytes());
    }
}

fn digest(payload: &[u8]) -> [u8; 16] {
    let hash = Blake2b::<U16>::digest(payload);
    let mut result = [0; 16];
    result.copy_from_slice(&hash);
    result
}

fn shared_entry(output: &mut Vec<u8>, payload: &[u8]) -> [u8; 16] {
    let key = digest(payload);
    output.extend_from_slice(&key);
    output.push(0); // inline payload
    varuint(payload.len(), output);
    output.extend_from_slice(payload);
    key
}

fn create_packet(payload: &[u8], index: u32) -> Vec<u8> {
    let key = digest(payload);
    let mut packet = vec![131, 2]; // replication, create
    node_key(&mut packet, 1, index);
    packet.extend_from_slice(&0_u16.to_le_bytes()); // class id Part
    packet.push(0); // property-order index
    packet.extend_from_slice(&key); // shared-string value reference
    packet.push(255); // first property list end
    packet.push(255); // second property list end
    let _ = shared_entry(&mut packet, payload);
    packet.push(0); // null parent
    packet.push(0); // replication packet terminator
    packet
}

fn create_reference_packet(payload: &[u8], index: u32) -> Vec<u8> {
    let key = digest(payload);
    let mut packet = vec![131, 2]; // replication, create
    node_key(&mut packet, 1, index);
    packet.extend_from_slice(&0_u16.to_le_bytes()); // class id Part
    packet.push(0); // property-order index
    packet.extend_from_slice(&key); // reference to an already committed shared string
    packet.push(255); // first property list end
    packet.push(255); // second property list end
    packet.push(0); // null parent
    packet.push(0); // replication packet terminator
    packet
}

fn update_packet(payload: &[u8], index: u32) -> Vec<u8> {
    let key = digest(payload);
    let mut packet = vec![131, 3]; // replication, property change
    node_key(&mut packet, 1, index);
    packet.extend_from_slice(&0_u16.to_le_bytes()); // property id
    packet.push(0); // not a reset
    packet.extend_from_slice(&key); // shared-string value reference
    let _ = shared_entry(&mut packet, payload);
    packet.push(0); // replication packet terminator
    packet
}

#[allow(dead_code)]
fn binary_payload(seed: u8, length: usize) -> Vec<u8> {
    (0..length)
        .map(|index| if index % 2 == 0 { 0xff } else { seed })
        .collect() // invalid UTF-8, highly compressible, exact raw shared bytes
}

fn expected_bytes(payload: &[u8]) -> Value {
    let mut hex = String::with_capacity(payload.len() * 2);
    for byte in payload {
        use std::fmt::Write;
        write!(&mut hex, "{byte:02x}").unwrap();
    }
    json!({"$bytes_hex": hex})
}

fn empty_globals() -> [u8; 10] {
    [129, 0, 0, 0, 0, 0, 0, 0, 1, 0]
}


/// Distinct, incompressible payloads (zstd cannot shrink them), like a
/// player's house mesh or a serialized blob.
fn noise(seed: u32, length: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9) | 1;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect()
}

fn property(session: &SessionCore, index: u32) -> Option<Value> {
    session.world_view().unwrap().get_property(&format!("1:{index}"), "SharedPayload")
}

fn profile_u64(profile: &Value, key: &str) -> u64 {
    profile[key].as_u64().unwrap_or_else(|| panic!("profile has no {key}: {profile}"))
}

/// Heap growth of `count` distinct shared strings of `length` bytes, each set
/// on one node in turn (content churn: only the newest stays in the world, the
/// dictionary keeps all of them).
fn churn(seed_base: u32, count: u32, length: usize) -> (isize, SessionCore, Value) {
    let mut session = SessionCore::with_schema(schema(), 16, 1024 * 1024).unwrap();
    session.ingest(&empty_globals()).unwrap();
    session.ingest(&create_packet(&noise(seed_base, length), 1)).unwrap();
    // warm per-thread contexts (zstd, paged store, read cache) and table growth
    for seed in 1..=64 {
        session.ingest(&update_packet(&noise(seed_base + seed, length), 1)).unwrap();
    }
    let before = live();
    for seed in 0..count {
        session
            .ingest(&update_packet(&noise(seed_base + 1000 + seed, length), 1))
            .unwrap();
    }
    let grown = live() - before;
    let profile = session.storage_profile();
    (grown, session, profile)
}

#[test]
fn insert_only_shared_strings_grow_the_heap_by_entry_overhead_not_payload_bytes() {
    // Must run before any property store exists in this process. Run with
    // ROVE_PROPERTY_CACHE_MIB=0 to see the unpaged control fail.
    if std::env::var_os("ROVE_PROPERTY_CACHE_MIB").is_none() {
        std::env::set_var("ROVE_PROPERTY_CACHE_MIB", "1");
    }
    const COUNT: u32 = 4000;
    const LARGE: usize = 4096;
    let disk_before = rove_client_core::property_storage::statistics()["disk_backing_bytes"]
        .as_u64()
        .unwrap_or(0);
    let (large_growth, mut session, profile) = churn(0x1000_0000, COUNT, LARGE);
    let disk_after = rove_client_core::property_storage::statistics()["disk_backing_bytes"]
        .as_u64()
        .unwrap_or(0);
    let (small_growth, _small_session, small_profile) = churn(0x2000_0000, COUNT, 64);

    let count = profile_u64(&profile, "shared_string_count");
    assert_eq!(count, u64::from(COUNT) + 65, "every distinct digest is kept (no eviction)");
    let logical = profile_u64(&profile, "shared_string_payload_bytes");
    let stored = profile_u64(&profile, "shared_string_stored_bytes");
    let resident = profile_u64(&profile, "shared_string_resident_bytes");
    let estimate = profile_u64(&profile, "shared_string_resident_estimate");
    let per_entry_large = large_growth / COUNT as isize;
    let per_entry_small = small_growth / COUNT as isize;
    eprintln!(
        "shared-string soak: {COUNT} x {LARGE} B -> heap +{large_growth} B ({per_entry_large} B/entry); \
         {COUNT} x 64 B -> heap +{small_growth} B ({per_entry_small} B/entry); \
         logical {logical} B, stored {stored} B, resident payload {resident} B, \
         resident estimate {estimate} B, disk +{} B",
        disk_after - disk_before
    );
    assert!(logical >= u64::from(COUNT) * LARGE as u64);
    assert!(stored >= logical - logical / 64, "incompressible payloads stay raw");
    assert_eq!(resident, 0, "paged payloads hold no payload bytes in memory");
    assert_eq!(profile_u64(&small_profile, "shared_string_resident_bytes"), 0);
    assert!(disk_after - disk_before >= u64::from(COUNT) * LARGE as u64 - 64 * 1024);

    // Without paging each 4 KiB entry costs >= 4096 B of heap (16 MiB here).
    // With it the payload size makes no difference to heap growth.
    assert!(per_entry_large < 512, "{per_entry_large} B of heap per 4 KiB shared string");
    // The 64 B run is the floor (payload paged too, same entry count): 4 KiB
    // payloads must not cost more heap than that, give or take table growth.
    assert!(
        per_entry_large <= per_entry_small + 64,
        "heap growth follows payload size: {per_entry_large} vs {per_entry_small} B/entry"
    );
    assert!(large_growth * 20 < logical as isize, "heap grew {large_growth} B for {logical} B of shared strings");
    assert!(estimate < u64::from(COUNT + 66) * 256);

    // Round trip: the newest value is exact, and the oldest digest still
    // resolves (the server may name it again at any time).
    let newest = noise(0x1000_0000 + 1000 + COUNT - 1, LARGE);
    assert_eq!(property(&session, 1), Some(expected_bytes(&newest)));
    let oldest = noise(0x1000_0000, LARGE);
    session.ingest(&create_reference_packet(&oldest, 2)).unwrap();
    assert_eq!(property(&session, 2), Some(expected_bytes(&oldest)));
    let middle = noise(0x1000_0000 + 1000 + COUNT / 2, LARGE);
    session.ingest(&create_reference_packet(&middle, 3)).unwrap();
    assert_eq!(property(&session, 3), Some(expected_bytes(&middle)));
}
