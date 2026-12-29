//! Per-session code preparation on the VM owner thread. No historical payloads.
use crate::{
    bytecode_format,
    engine_world_view::SharedProjectedWorldView,
    program_check::{unpack_container, PublicTrust},
};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::Path,
};
const MAX_CODE: usize = crate::bytecode_format::MAX_BYTES;
// One budget for the whole session catalog, initial frame and later updates
// alike, counted as raw bytecode and source (the VM keeps bytecode zstd
// compressed in world::CatalogEntry, so it holds less). The catalog travels
// beside the world delta and the snapshot, so their JSON bounds don't count it
// (World::apply_delta_in_place, Vm::new). A place's scripts arrive in a few big
// receipts, so no update has a bound of its own: one used to (24 MiB of JSON),
// and the scripts past it never ran. Blox Fruits needed about 66 MB for 8265
// scripts on 29 Dec, past the old 64 MiB; twice that leaves room.
pub(crate) const MAX_CATALOG: usize = 128 * 1024 * 1024;
const BLOCKED_RESERVE: usize = 16384 * 64;

struct ByteCount(usize);

impl io::Write for ByteCount {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0 += buf.len();
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_byte_len(v: &Value) -> usize {
    let mut counter = ByteCount(0);
    serde_json::to_writer(&mut counter, v).expect("Value serialization to ByteCount is infallible");
    counter.0
}

/// Compute `(stored_size, raw_json_size)` in a single JSON serialization pass:
/// the VM keeps bytecode as raw bytes, so its hex text counts half toward stored size.
fn entry_sizes(v: &Value) -> (usize, usize) {
    let raw_json = json_byte_len(v);
    let hex = v.get("bytecode_hex").and_then(Value::as_str).map_or(0, str::len);
    (raw_json.saturating_sub(hex / 2), raw_json)
}

/// Bytes an entry occupies once admitted: the VM keeps bytecode as raw bytes,
/// so its hex text counts half.
pub(crate) fn stored_len(v: &Value) -> usize {
    entry_sizes(v).0
}

struct HashWriter(Sha256);

impl io::Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.0.update(buf);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_sha256<T: Serialize>(value: &T) -> Result<[u8; 32], serde_json::Error> {
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, value)?;
    Ok(writer.0.finalize().into())
}

fn hash(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

fn hex(b: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(b.len() * 2);
    for &byte in b {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}
fn bytes(v: &Value) -> Option<Vec<u8>> {
    let h = v.get("$bytes_hex")?.as_str()?;
    if h.len() > MAX_CODE * 2 || h.len() % 2 != 0 {
        return None;
    }
    h.as_bytes()
        .chunks_exact(2)
        .map(|p| Some(((p[0] as char).to_digit(16)? * 16 + (p[1] as char).to_digit(16)?) as u8))
        .collect()
}
fn candidates(v: &Value, out: &mut Vec<Vec<u8>>, depth: usize) {
    if depth > 3 || out.len() >= 8 {
        return;
    }
    if let Some(b) = bytes(v) {
        if !b.is_empty() {
            out.push(b);
        }
        return;
    }
    if let Some(a) = v.as_array() {
        let blocks: Vec<_> = a
            .iter()
            .filter_map(bytes)
            .filter(|b| !b.is_empty())
            .collect();
        if blocks.len() == 2 && blocks.iter().map(Vec::len).sum::<usize>() <= MAX_CODE {
            out.push(blocks.concat());
        }
        for item in a {
            candidates(item, out, depth + 1);
        }
    }
}
fn prepared(
    original: &[u8],
    raw: &[u8],
    field: &str,
    trust: Option<&PublicTrust>,
    small: bool,
) -> Result<Value, String> {
    let short = small && original.len() < 256;
    if !short {
        trust
            .ok_or("public_trust_unavailable")?
            .verify_script(original)
            .map_err(|e| e.to_string())?;
    }
    let normalized = bytecode_format::normalize(original, Some(203)).map_err(|e| e.to_string())?;
    let m = &normalized.metadata;
    if short
        && (!(m["bytecode_version"] == 13 || m["bytecode_version"] == 14)
            || m["type_version"] != 3
            || m["trailer_bytes"] != 0
            || m["prototype_extension_bytes"] != 0
            || normalized.bytes.len() != original.len())
    {
        return Err("invalid_short_script_bytecode".into());
    }
    let original_hash = hash(original);
    let input_hash = if std::ptr::eq(raw.as_ptr(), original.as_ptr()) && raw.len() == original.len()
    {
        original_hash.clone()
    } else {
        hash(raw)
    };
    let normalized_hash = hash(&normalized.bytes);
    let mut entry = json!({
        "signature_verified": !short,
        "provenance": if short { "session_small_bytecode" } else { "verified_bytecode" },
        "origin": field,
        "input_field": field,
        "bytecode_version": m["bytecode_version"],
        "type_version": m["type_version"]
    });
    entry["bytecode_hex"] = Value::String(hex(&normalized.bytes));
    // The original bytes aren't stored: they're the normalized bytes with the
    // opcodes re-encoded by this multiplier (see `bytecode_format::encode_original`).
    entry["opcode_decode_multiplier"] = m["opcode_decode_multiplier"].clone();
    entry["input_sha256"] = Value::String(input_hash);
    entry["original_sha256"] = Value::String(original_hash.clone());
    entry["normalized_sha256"] = Value::String(normalized_hash);
    entry["digest"] = Value::String(original_hash);
    if short {
        entry["admission"] = json!("pinned_session_rsb_luau13_14_no_trailer_under_256");
    }
    Ok(entry)
}
fn prepare(props: &Value, trust: Option<&PublicTrust>, allow_small: bool) -> Value {
    let source = &props["Source"];
    let text = if let Some(s) = source.as_str() {
        if s.len() > MAX_CODE {
            return json!({"reason":"source_size_limit"});
        }
        Some(s.to_owned())
    } else {
        bytes(source).and_then(|v| {
            let s = String::from_utf8(v).ok()?;
            s.chars()
                .all(|c| c >= ' ' || matches!(c, '\n' | '\r' | '\t'))
                .then_some(s)
        })
    };
    if let Some(s) = text {
        if s.len() > MAX_CODE {
            return json!({"reason":"source_size_limit"});
        }
        let source_hash = hash(s.as_bytes());
        let mut entry = json!({
            "provenance": "source",
            "origin": "Source",
            "input_field": "Source",
        });
        entry["source"] = Value::String(s);
        entry["input_sha256"] = Value::String(source_hash.clone());
        entry["source_sha256"] = Value::String(source_hash);
        return entry;
    }
    let mut failure = json!({"reason":"code_unavailable"});
    let mut count = 0;
    for field in ["Source", "Bytecode", "ScriptBytecode"] {
        let mut list = Vec::new();
        candidates(&props[field], &mut list, 0);
        for raw in list {
            if count >= 8 {
                break;
            }
            count += 1;
            let mut unpacked_failure = None;
            if let Ok(unpacked) = unpack_container(&raw) {
                match prepared(&unpacked, &raw, field, trust, allow_small) {
                    Ok(v) => return v,
                    Err(e) => unpacked_failure = Some(e),
                }
            }
            match prepared(&raw, &raw, field, trust, false) {
                Ok(v) => return v,
                // A container that unpacked is refused for what its program
                // failed, not for its packed bytes read as a program (that
                // read as an "unrecognized-signature-envelope").
                Err(e) => failure = json!({"reason":unpacked_failure.unwrap_or(e),"origin":field,"input_sha256":hash(&raw)}),
            }
        }
    }
    failure
}

/// What the catalog remembers about one script after handing its entry to
/// the VM: enough to skip unchanged scripts, account for size, and report.
/// The entries themselves live only in the VM's world (one copy).
struct Kept {
    digest: [u8; 32],
    size: usize,
    reason: Option<String>,
}

/// Marks a catalog update that carries only changed (`upsert`) and removed
/// (`remove`) scripts instead of the whole catalog.
pub(crate) const DELTA_MARKER: &str = "$catalog_delta";

pub(crate) struct Catalog {
    trust: Option<PublicTrust>,
    allow_small: bool,
    kept: HashMap<String, Kept>,
    /// Scripts held back because the budget was full, with the bytes each
    /// needs: prepared again once removals make room for them.
    waiting: HashMap<String, usize>,
    bytes: usize,
    preparations: u64,
}
impl Catalog {
    pub fn new(root: &Path, allow_small: bool) -> Self {
        Self {
            trust: PublicTrust::from_files(
                &root.join("inputs/bytecode-signature-v1-public.bin"),
                &root.join("inputs/bytecode-signature-v1-public.json"),
            )
            .ok(),
            allow_small,
            kept: HashMap::new(),
            waiting: HashMap::new(),
            bytes: 0,
            preparations: 0,
        }
    }
    /// Initial frames return the whole catalog (a fresh VM needs it); later
    /// frames return only what changed, as `{"$catalog_delta":true,
    /// "upsert":{id:entry}, "remove":[id]}`, or `None` when nothing did.
    // Only the current frame's raw nodes are read. No WorldView survives this call.
    pub fn update(
        &mut self,
        view: &SharedProjectedWorldView,
        header: &Value,
        initial: bool,
    ) -> Result<Option<Value>, String> {
        let mut ids = BTreeSet::new();
        if initial {
            // A new VM starts empty: describe every script again.
            self.kept = HashMap::new();
            self.waiting = HashMap::new();
            self.bytes = 0;
            view.for_each_node(|n| {
                if matches!(n.class_name(), "Script" | "LocalScript" | "ModuleScript") {
                    ids.insert(n.id().to_owned());
                }
            });
        } else if let Some(actions) = header["actions"].as_array() {
            for a in actions {
                let id = a["id"].as_str().or_else(|| a["node"]["id"].as_str());
                if let Some(id) = id {
                    if !ids.contains(id)
                        && (matches!(a["kind"].as_str(), Some("create" | "remove"))
                            || ["Source", "Bytecode", "ScriptBytecode", "Name"]
                                .iter()
                                .any(|f| a["fields"].get(*f).is_some()))
                        && (self.kept.contains_key(id)
                            || view.lookup_node(id).is_some_and(|n| {
                                matches!(n.class_name(), "Script" | "LocalScript" | "ModuleScript")
                            }))
                    {
                        ids.insert(id.to_owned());
                    }
                }
            }
        }
        // Held-back scripts get another try when the budget has room for them
        // (removals in this update are counted when they come up below).
        let mut retry = BTreeSet::new();
        if !initial && !self.waiting.is_empty() {
            let freed: usize = ids
                .iter()
                .filter(|id| view.lookup_node(id).is_none())
                .filter_map(|id| self.kept.get(id).map(|k| k.size))
                .sum();
            let room = (MAX_CATALOG - BLOCKED_RESERVE).saturating_sub(self.bytes.saturating_sub(freed));
            // Most frames have no room: then skip copying and sorting the ids.
            let smallest = self.waiting.values().copied().min().unwrap_or(usize::MAX);
            let mut waiting: Vec<_> = if smallest <= room {
                self.waiting.iter().map(|(id, need)| (id.clone(), *need)).collect()
            } else {
                Vec::new()
            };
            waiting.sort();
            let mut claimed = 0usize;
            for (id, need) in waiting {
                if claimed + need <= room {
                    claimed += need;
                    retry.insert(id.clone());
                    ids.insert(id);
                }
            }
        }
        let mut upsert = Map::new();
        let mut removed = Vec::new();
        // Removals first, so the room they free is there for the held-back
        // scripts retried in this same update, whatever their ids sort as.
        let (gone, present): (Vec<_>, Vec<_>) = ids.into_iter().partition(|id| {
            view.lookup_node(id)
                .filter(|n| matches!(n.class_name(), "Script" | "LocalScript" | "ModuleScript"))
                .is_none()
        });
        for id in gone.into_iter().chain(present) {
            let node = view
                .lookup_node(&id)
                .filter(|n| matches!(n.class_name(), "Script" | "LocalScript" | "ModuleScript"));
            let Some(node) = node else {
                self.waiting.remove(&id);
                if let Some(k) = self.kept.remove(&id) {
                    self.bytes -= k.size;
                    removed.push(Value::String(id));
                }
                continue;
            };
            let raw = node.raw();
            let mut props_map = Map::new();
            for field in ["Source", "Bytecode", "ScriptBytecode"] {
                props_map.insert(field.into(), raw.property(field).unwrap_or(Value::Null));
            }
            let props = Value::Object(props_map);
            let digest = json_sha256(&(raw.created_sequence(), &props, node.name().ok()))
                .map_err(|e| e.to_string())?;
            if self.kept.get(&id).map(|k| k.digest) == Some(digest) && !retry.contains(&id) {
                continue;
            }
            if !self.kept.contains_key(&id) && self.kept.len() >= 16384 {
                return Err("script catalog exceeds 16384 entries".into());
            }
            let mut entry = prepare(&props, self.trust.as_ref(), self.allow_small);
            self.preparations += 1;
            entry["class_name"] = json!(node.class_name());
            let old = self.kept.remove(&id).map_or(0, |k| k.size);
            self.bytes -= old;
            let mut size = stored_len(&entry);
            self.waiting.remove(&id);
            if self.bytes + size > MAX_CATALOG - BLOCKED_RESERVE {
                self.waiting.insert(id.clone(), size);
                entry = json!({"reason":"catalog_size_limit","class_name":node.class_name()});
                size = stored_len(&entry);
            }
            self.bytes += size;
            let reason = entry["reason"].as_str().map(str::to_owned);
            self.kept.insert(id.clone(), Kept { digest, size, reason });
            upsert.insert(id, entry);
        }
        if !removed.is_empty() {
            if self.waiting.is_empty() {
                self.waiting = HashMap::new();
            }
            if self.kept.is_empty() {
                self.kept = HashMap::new();
            } else if self.kept.capacity() > 64 && self.kept.capacity() > self.kept.len().saturating_mul(4) {
                self.kept.shrink_to(self.kept.len().saturating_mul(2).max(32));
            }
        }
        if initial {
            return Ok(Some(Value::Object(upsert)));
        }
        if upsert.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        Ok(Some(json!({DELTA_MARKER: true, "upsert": upsert, "remove": removed})))
    }
    pub fn report(&self) -> Value {
        let mut reasons = Map::new();
        let mut admitted = 0;
        for k in self.kept.values() {
            if let Some(r) = k.reason.as_deref() {
                let n = reasons.get(r).and_then(Value::as_u64).unwrap_or(0);
                reasons.insert(r.into(), json!(n + 1));
            } else {
                admitted += 1;
            }
        }
        json!({"entries":self.kept.len(),"admitted":admitted,"bytes":self.bytes,"preparations":self.preparations,"blocked":reasons,"waiting":self.waiting.len()})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_plain_source_and_binary_text_are_bounded() {
        for v in [json!("return 42"), json!({"$bytes_hex":hex(b"return 42")})] {
            assert_eq!(
                prepare(&json!({"Source":v}), None, false)["source"],
                "return 42"
            );
        }
        assert_eq!(
            prepare(&json!({"Source":"x".repeat(MAX_CODE+1)}), None, false)["reason"],
            "source_size_limit"
        );
    }
    #[test]
    fn catalog_untrusted_bytes_never_get_an_admission_label() {
        let e = prepare(
            &json!({"Source":[{"$bytes_hex":"0e0300"},{"$bytes_hex":"0000"}]}),
            None,
            true,
        );
        assert!(e.get("bytecode_hex").is_none());
        assert!(e.get("signature_verified").is_none());
    }
    #[test]
    fn a_container_is_refused_for_its_program_not_for_its_packed_bytes() {
        // Blox Fruits' big signed modules were reported as an
        // "unrecognized-signature-envelope": the packed container read as a
        // program, after its unpacked program (V1, valid) was refused for size.
        let (program, trust) = crate::program_check::test_support::signed(140_000);
        let mut raw = b"RSB1\0\0\0\0".to_vec();
        raw.extend(&program);
        let key = crate::login::ticket_hash(&raw, 42).to_le_bytes();
        let blob: Vec<u8> = raw
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ key[i % 4].wrapping_add((i * 41) as u8))
            .collect();
        assert_eq!(unpack_container(&blob).unwrap(), program);
        let entry = prepare(&json!({"Bytecode":{"$bytes_hex":hex(&blob)}}), Some(&trust), false);
        // The signature passed; this fixture is no Luau program, so the
        // bytecode reader refuses it next, and that is what is reported.
        let reason = entry["reason"].as_str().unwrap();
        assert_ne!(reason, "unrecognized-signature-envelope", "{entry}");
        assert_ne!(reason, "signed-program-size-outside-bounds", "{entry}");
        assert_eq!(prepared(&program, &blob, "Bytecode", Some(&trust), false).unwrap_err(), reason);
    }
    #[test]
    fn streaming_json_byte_len_and_sha256_match_serialized_vec() {
        for sample in [
            json!({}),
            json!([1, {"Source": "print('hi\n')", "Bytecode": null, "ScriptBytecode": null}, "Main"]),
            json!({"unicode": "αβγ\u{1f680}", "nested": [true, false, -42.5, "escaped\"\\/\t"]}),
        ] {
            let encoded = serde_json::to_vec(&sample).unwrap();
            assert_eq!(json_byte_len(&sample), encoded.len());
            let streamed = json_sha256(&sample).unwrap();
            assert_eq!(hex(&streamed), hash(&encoded));
        }
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    fn view(store: &WorldStore) -> SharedProjectedWorldView {
        let schema = Schema {
            version: 3,
            flags: 0,
            enums: vec![],
            classes: vec![],
            properties: vec![],
            events: vec![],
            strings: vec![],
            names: vec![],
            lr_types: vec![],
            parent_property_id: 0,
            decoded_bytes: 0,
        };
        SharedWorldView::projected(
            store.view(),
            ProjectionContext::new(&schema, HashMap::new()).unwrap(),
        )
    }
    #[test]
    fn catalog_current_receipts_update_remove_and_cache_without_retaining_world() {
        let mut store=WorldStore::from_snapshot(&json!({"version":1,"nodes":[{"id":"m","class_name":"ModuleScript","properties":{"Source":"return 42"}}]})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        let first = catalog
            .update(&view(&store), &json!({}), true)
            .unwrap()
            .unwrap();
        assert_eq!(first["m"]["source"], "return 42");
        let unrelated = json!({"version":1,"delta":true,"sequence":1,"actions":[{"kind":"set","sequence":1,"id":"m","fields":{"Name":"Renamed"}}]});
        store.apply_delta(&unrelated).unwrap();
        catalog.update(&view(&store), &unrelated, false).unwrap();
        let count = catalog.preparations;
        assert!(catalog
            .update(&view(&store), &unrelated, false)
            .unwrap()
            .is_none());
        assert_eq!(catalog.preparations, count);
        let change = json!({"version":1,"delta":true,"sequence":2,"actions":[{"kind":"set","sequence":2,"id":"m","fields":{"Source":"return 99"}}]});
        store.apply_delta(&change).unwrap();
        assert_eq!(
            catalog
                .update(&view(&store), &change, false)
                .unwrap()
                .unwrap()["upsert"]["m"]["source"],
            "return 99"
        );
        let remove = json!({"version":1,"delta":true,"sequence":3,"actions":[{"kind":"remove","sequence":3,"id":"m"}]});
        store.apply_delta(&remove).unwrap();
        assert_eq!(
            catalog.update(&view(&store), &remove, false).unwrap(),
            Some(json!({DELTA_MARKER: true, "upsert": {}, "remove": ["m"]}))
        );
        assert_eq!(catalog.bytes, 0);
        assert_eq!(catalog.kept.capacity(), 0);
    }
    #[test]
    fn mass_script_despawn_shrinks_digest_map_capacity_and_ignores_non_script_churn() {
        let nodes: Vec<_> = (0..256)
            .map(|i| json!({"id":format!("s{i}"),"class_name":"ModuleScript","name":format!("S{i}"),"properties":{"Source":format!("return {i}")}}))
            .collect();
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"nodes":nodes})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        catalog.update(&view(&store), &json!({}), true).unwrap();
        assert_eq!(catalog.kept.len(), 256);
        let peak_cap = catalog.kept.capacity();
        assert!(peak_cap >= 256);

        let mut seq = 0u64;
        let remove_actions: Vec<_> = (8..256)
            .map(|i| {
                seq += 1;
                json!({"kind":"remove","sequence":seq,"id":format!("s{i}")})
            })
            .collect();
        let remove_delta = json!({"version":1,"delta":true,"sequence":seq,"actions":remove_actions});
        store.apply_delta(&remove_delta).unwrap();
        catalog.update(&view(&store), &remove_delta, false).unwrap();
        assert_eq!(catalog.kept.len(), 8);
        assert!(
            catalog.kept.capacity() < peak_cap / 2,
            "expected digest capacity to shrink from {peak_cap}, got {}",
            catalog.kept.capacity()
        );

        let part_delta = json!({"version":1,"delta":true,"sequence":seq + 1,"actions":[
            {"kind":"create","sequence":seq + 1,"node":{"id":"p1","class_name":"Part","name":"Part","properties":{}}}
        ]});
        store.apply_delta(&part_delta).unwrap();
        let non_script_remove = json!({"version":1,"delta":true,"sequence":seq + 2,"actions":[
            {"kind":"remove","sequence":seq + 2,"id":"p1"}
        ]});
        store.apply_delta(&non_script_remove).unwrap();
        assert!(catalog.update(&view(&store), &part_delta, false).unwrap().is_none());
        assert!(catalog.update(&view(&store), &non_script_remove, false).unwrap().is_none());
    }
    #[test]
    fn catalog_admitted_source_runs_in_official_vm() {
        let store=WorldStore::from_snapshot(&json!({"version":1,"nodes":[{"id":"m","class_name":"ModuleScript","name":"Probe","parent":"workspace","properties":{"Source":"return {answer=42}"}},{"id":"workspace","class_name":"Workspace","name":"Workspace","properties":{}}]})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        let mut snapshot = store.to_snapshot();
        snapshot["services"] = json!({"Workspace":"workspace"});
        snapshot["script_sources"] = catalog
            .update(&view(&store), &json!({}), true)
            .unwrap()
            .unwrap();
        let mut vm = crate::runtime_owner::Runtime::new(snapshot, 32).unwrap();
        let result = vm
            .execute_control("return require(workspace.Probe).answer".into(), 2000)
            .unwrap();
        crate::runtime_owner::successful(&result).unwrap();
        assert_eq!(result["values"][0].as_f64(), Some(42.0), "{result}");
    }
    fn modules(prefix: &str, range: std::ops::Range<usize>, chunk: &str) -> Vec<Value> {
        range
            .map(|i| json!({"id":format!("{prefix}{i}"),"class_name":"ModuleScript","name":format!("{prefix}{i}"),
                "parent":"workspace","properties":{"Source":format!("return {i} --{chunk}")}}))
            .collect()
    }
    fn creates(nodes: Vec<Value>, seq: &mut u64) -> Value {
        let actions: Vec<_> = nodes
            .into_iter()
            .map(|node| {
                *seq += 1;
                json!({"kind":"create","sequence":*seq,"node":node})
            })
            .collect();
        json!({"version":1,"delta":true,"sequence":*seq,"actions":actions})
    }
    #[test]
    fn a_catalog_over_16_mib_admits_its_late_entries_and_a_late_module_still_runs() {
        // Blox Fruits ships about 51 MB of scripts. The first frame used to stop
        // at 16 MiB and every later receipt at 24 MiB of JSON; the scripts past
        // either bound never ran. Now one 128 MiB budget covers them all.
        let chunk = "a".repeat(1024 * 1024);
        let mut nodes = vec![json!({"id":"workspace","class_name":"Workspace","name":"Workspace","properties":{}})];
        nodes.extend(modules("m", 0..20, &chunk));
        let store = WorldStore::from_snapshot(&json!({"version":1,"nodes":nodes})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        let first = catalog.update(&view(&store), &json!({}), true).unwrap().unwrap();
        let report = catalog.report();
        assert_eq!(report["admitted"], 20, "{report}");
        assert_eq!(report["blocked"], json!({}));
        assert!(report["bytes"].as_u64().unwrap() > 16 * 1024 * 1024);
        // The VM takes the whole first catalog (its 8 MiB snapshot bound is
        // for the world, not the scripts) and the last module runs.
        // A live VM reads the nodes from the shared world; this one gets them
        // in its snapshot, without their Source (the catalog carries the code).
        let mut snapshot = store.to_snapshot();
        for node in snapshot["nodes"].as_array_mut().unwrap() {
            node["properties"] = json!({});
        }
        snapshot["services"] = json!({"Workspace":"workspace"});
        snapshot["script_sources"] = first;
        let mut vm = crate::runtime_owner::Runtime::new(snapshot, 64).unwrap();
        let result = vm.execute_control("return require(workspace.m19)".into(), 5000).unwrap();
        crate::runtime_owner::successful(&result).unwrap();
        assert_eq!(result["values"][0].as_f64(), Some(19.0), "{result}");
    }
    #[test]
    fn one_receipt_over_24_mib_of_json_admits_every_script_in_it() {
        let chunk = "a".repeat(1024 * 1024);
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[]})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        catalog.update(&view(&store), &json!({}), true).unwrap();
        let mut seq = 0;
        let delta = creates(modules("d", 0..30, &chunk), &mut seq);
        store.apply_delta(&delta).unwrap();
        let out = catalog.update(&view(&store), &delta, false).unwrap().unwrap();
        assert!(json_byte_len(&out) > 24 * 1024 * 1024);
        assert_eq!(out["upsert"].as_object().unwrap().len(), 30);
        let report = catalog.report();
        assert_eq!(report["admitted"], 30, "{report}");
        assert_eq!(report["blocked"], json!({}));
    }
    #[test]
    fn the_vm_world_takes_a_receipt_whose_catalog_is_past_the_world_delta_bound() {
        // The 32 MiB world delta bound is for the world's own changes; the
        // catalog beside it (here 34 MiB of entries) has its own budget.
        let chunk = "a".repeat(1024 * 1024);
        let snapshot = json!({"version":1,"sequence":0,"services":{"Workspace":"workspace"},"nodes":[
            {"id":"game","class_name":"DataModel","name":"game","parent":null,"properties":{}},
            {"id":"workspace","class_name":"Workspace","name":"Workspace","parent":"game","properties":{}}]});
        let mut world = crate::rust_host::world::World::from_snapshot(&snapshot, None).unwrap();
        let mut upsert = Map::new();
        let mut actions = Vec::new();
        for i in 0..34u64 {
            actions.push(json!({"kind":"create","sequence":i + 1,"node":{"id":format!("m{i}"),"class_name":"ModuleScript",
                "name":format!("M{i}"),"parent":"workspace","properties":{}}}));
            upsert.insert(format!("m{i}"), json!({"source":format!("return {i} --{chunk}"),"class_name":"ModuleScript"}));
        }
        let mut delta = json!({"version":1,"delta":true,"sequence":34,"actions":actions});
        delta["script_sources"] = json!({DELTA_MARKER: true, "upsert": upsert, "remove": []});
        assert!(json_byte_len(&delta) > 32 * 1024 * 1024);
        world.apply_delta(&delta, None).unwrap();
        assert_eq!(world.script_catalog.len(), 34);
        // The world's own changes keep their bound.
        let mut big = json!({"version":1,"delta":true,"sequence":35,"actions":[
            {"kind":"set","sequence":35,"id":"m0","fields":{"Name":"x".repeat(33 * 1024 * 1024)}}]});
        big["script_sources"] = json!({DELTA_MARKER: true, "upsert": {}, "remove": []});
        assert!(world.apply_delta(&big, None).is_err());
    }
    #[test]
    fn scripts_held_back_for_the_budget_are_admitted_once_removals_make_room() {
        // Scripts just under the 8 MiB script bound: 15 fill the 128 MiB budget.
        let chunk = "a".repeat(8 * 1024 * 1024 - 64);
        let mut store = WorldStore::from_snapshot(&json!({"version":1,"nodes":[]})).unwrap();
        let mut catalog = Catalog::new(Path::new("/nonexistent"), false);
        catalog.update(&view(&store), &json!({}), true).unwrap();
        let mut seq = 0;
        let delta = creates(modules("z", 0..15, &chunk), &mut seq);
        store.apply_delta(&delta).unwrap();
        catalog.update(&view(&store), &delta, false).unwrap().unwrap();
        assert_eq!(catalog.report()["blocked"], json!({}));
        // Two more don't fit. Their ids sort before the ones removed below,
        // so the removals must be counted before they are retried.
        let delta = creates(modules("a", 0..2, &chunk), &mut seq);
        store.apply_delta(&delta).unwrap();
        catalog.update(&view(&store), &delta, false).unwrap().unwrap();
        let report = catalog.report();
        let held = report["blocked"]["catalog_size_limit"].as_u64().unwrap();
        assert_eq!(held, 2, "{report}");
        assert_eq!(report["waiting"], held);
        assert!(report["bytes"].as_u64().unwrap() <= MAX_CATALOG as u64);
        // An unrelated update with no room retries nothing.
        let count = catalog.preparations;
        seq += 1;
        let rename = json!({"version":1,"delta":true,"sequence":seq,"actions":[{"kind":"set","sequence":seq,"id":"z0","fields":{"Name":"Z0"}}]});
        store.apply_delta(&rename).unwrap();
        catalog.update(&view(&store), &rename, false).unwrap();
        assert_eq!(catalog.preparations, count + 1);
        // Removing scripts makes room: the held-back ones come in, unchanged.
        let removals: Vec<_> = (0..held as usize)
            .map(|i| {
                seq += 1;
                json!({"kind":"remove","sequence":seq,"id":format!("z{i}")})
            })
            .collect();
        let remove = json!({"version":1,"delta":true,"sequence":seq,"actions":removals});
        store.apply_delta(&remove).unwrap();
        let out = catalog.update(&view(&store), &remove, false).unwrap().unwrap();
        let upsert = out["upsert"].as_object().unwrap();
        assert_eq!(upsert.len() as u64, held, "{}", out["remove"]);
        assert!(upsert.values().all(|e| e.get("source").is_some()));
        let report = catalog.report();
        assert_eq!(report["blocked"], json!({}), "{report}");
        assert_eq!(report["waiting"], 0);
    }
}
