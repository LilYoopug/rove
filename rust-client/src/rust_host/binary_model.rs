//! Roblox binary model files (`<roblox!`), checked before `rbx_binary` reads
//! them.
//!
//! game:GetObjects hands that reader whatever bytes a script wrote with
//! writefile. The reader believes what a file says about itself:
//!
//! - it makes room for a stated count or length before it has read that many
//!   bytes (metadata entries, instances, parent links, strings, sequence
//!   keypoints, content tables, and the same inside an attribute value). A
//!   file of sixty bytes can ask for sixty gigabytes, and where that cannot be
//!   had the process ends at once: a failed reservation is not a panic, so
//!   nothing can catch it;
//! - it asserts that a chunk unpacks to its stated length and that the
//!   reserved word of its header is zero;
//! - it indexes its table of instances with a parent link, and takes each
//!   child and each content entry with `unwrap`;
//! - what it builds is then written out by code that calls itself once for
//!   every level of the tree. A model of fifty thousand instances, each the
//!   child of the one before, overflows the stack of the thread scripts run
//!   on, and that too ends the process.
//!
//! [`unpacked`] walks the whole file the way the reader will and refuses one
//! that would lead it into any of those. It returns the same model with every
//! chunk already unpacked, and that copy is what the reader is given: its
//! chunks are as long as they say and their reserved words are zero, because
//! they were written here.
//!
//! What the reader answers with an error of its own (a class that was never
//! declared, a value that is not valid for its type, text that is not UTF-8)
//! is left to it.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

/// How large a model may be.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    /// Instances, and classes.
    pub nodes: usize,
    /// All chunks together, unpacked.
    pub bytes: usize,
    /// Property values: every property a file gives a class holds one value
    /// for each of that class's instances.
    pub values: usize,
    /// Instances inside one another: a root is 1 deep, its children 2.
    pub depth: usize,
}

/// Why a file is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// Cut short, or its contents contradict what it says about itself.
    Damaged,
    /// More instances or classes than [`Limits::nodes`].
    TooManyInstances,
    /// More unpacked bytes than [`Limits::bytes`].
    TooLarge,
    /// More property values than [`Limits::values`].
    TooManyValues,
    /// Instances nested deeper than [`Limits::depth`], or in a ring.
    TooDeep,
}

/// Magic 8, signature 6, version 2, class count 4, instance count 4, reserved 8.
const HEADER: usize = 32;
/// A packed chunk that starts with this is Zstandard; any other is LZ4.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// Metadata entries in one file. Roblox writes one or two; the reader makes
/// room for the stated number before it reads any.
const MAX_METADATA: usize = 4096;

// The value types (the byte after a property's name) that are read with a
// stated length or count, or through a table that can run out.
const STRING: u8 = 0x01;
const REF: u8 = 0x13;
const NUMBER_SEQUENCE: u8 = 0x15;
const COLOR_SEQUENCE: u8 = 0x16;
const FONT: u8 = 0x20;
const CONTENT: u8 = 0x22;

/// The value types the reader knows. It ignores a property of any other.
fn known_value_type(kind: u8) -> bool {
    matches!(kind, 0x01..=0x0e | 0x10 | 0x12..=0x1c | 0x1e..=0x22)
}

/// What is left of a chunk, or of the file.
struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn left(&self) -> usize {
        self.0.len()
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Fault> {
        if count > self.0.len() {
            return Err(Fault::Damaged);
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8, Fault> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, Fault> {
        let word = self.take(4)?;
        Ok(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
    }

    /// A count of things that each take at least `width` of the bytes that
    /// follow. The reader makes room for that many before it reads them.
    fn count(&mut self, width: usize) -> Result<usize, Fault> {
        let count = self.u32()? as usize;
        if count > self.left() / width {
            return Err(Fault::Damaged);
        }
        Ok(count)
    }

    /// `count` 32-bit numbers.
    fn words(&mut self, count: usize) -> Result<&'a [u8], Fault> {
        self.take(count.checked_mul(4).ok_or(Fault::Damaged)?)
    }

    /// A string: its length, then its bytes. The reader makes room for the
    /// stated length before it reads them.
    fn string(&mut self) -> Result<&'a [u8], Fault> {
        let length = self.u32()? as usize;
        self.take(length)
    }
}

/// `count` 32-bit numbers as a chunk stores them: the first byte of each, then
/// the second of each, and so on, each number with its sign in the lowest bit.
fn interleaved(bytes: &[u8], count: usize) -> impl Iterator<Item = i32> + '_ {
    (0..count).map(move |index| {
        let stored = i32::from_be_bytes([
            bytes[index],
            bytes[index + count],
            bytes[index + 2 * count],
            bytes[index + 3 * count],
        ]);
        ((stored as u32) >> 1) as i32 ^ -(stored & 1)
    })
}

/// Referents are stored as the difference from the one before. The reader adds
/// them up with a plain `+`, which stops a build that checks for overflow.
fn referents(bytes: &[u8], count: usize) -> impl Iterator<Item = Result<i32, Fault>> + '_ {
    let mut last = 0i32;
    interleaved(bytes, count).map(move |step| {
        last = last.checked_add(step).ok_or(Fault::Damaged)?;
        Ok(last)
    })
}

/// One LZ4 block, unpacked to exactly `length` bytes or not at all.
fn lz4_block(packed: &[u8], length: usize) -> Option<Vec<u8>> {
    // A length of 15 goes on in the bytes that follow, until one is not 255.
    fn extended(packed: &[u8], at: &mut usize, mut length: usize) -> Option<usize> {
        if length == 15 {
            loop {
                let more = *packed.get(*at)?;
                *at += 1;
                length = length.checked_add(usize::from(more))?;
                if more != 255 {
                    break;
                }
            }
        }
        Some(length)
    }
    let mut out = Vec::with_capacity(length);
    let mut at = 0usize;
    loop {
        let token = *packed.get(at)?;
        at += 1;
        let literals = extended(packed, &mut at, usize::from(token >> 4))?;
        if literals > length - out.len() {
            return None;
        }
        out.extend_from_slice(packed.get(at..at.checked_add(literals)?)?);
        at += literals;
        // The last sequence is literals alone.
        if at == packed.len() {
            return (out.len() == length).then_some(out);
        }
        let offset = usize::from(*packed.get(at)?) | usize::from(*packed.get(at + 1)?) << 8;
        at += 2;
        let matched = extended(packed, &mut at, usize::from(token & 15))?.checked_add(4)?;
        if offset == 0 || offset > out.len() || matched > length - out.len() {
            return None;
        }
        // A match may run into the bytes it is writing, so it is copied one
        // byte at a time.
        let from = out.len() - offset;
        for index in from..from + matched {
            let byte = out[index];
            out.push(byte);
        }
    }
}

/// A packed chunk's data. The reader asserts that it unpacks to the stated
/// length, and looks at its first four bytes to tell Zstandard from LZ4.
fn unpack(packed: &[u8], length: usize) -> Result<Vec<u8>, Fault> {
    if packed.len() < 4 {
        return Err(Fault::Damaged);
    }
    let data = if packed[..4] == ZSTD_MAGIC {
        zstd::bulk::decompress(packed, length).map_err(|_| Fault::Damaged)?
    } else {
        lz4_block(packed, length).ok_or(Fault::Damaged)?
    };
    if data.len() != length {
        return Err(Fault::Damaged);
    }
    Ok(data)
}

/// What an INST chunk declared.
struct Class {
    instances: usize,
    /// The one class whose `Properties` hold attributes.
    style_rule: bool,
}

impl Class {
    /// Whether the reader reads this string property as attributes: a second
    /// format inside the string, with lengths and counts of its own.
    fn holds_attributes(&self, property: &[u8]) -> bool {
        matches!(property, b"Attributes" | b"AttributesSerialize")
            || (self.style_rule && matches!(property, b"Properties" | b"PropertiesSerialize"))
    }
}

/// The most an attributes value may make its reader reserve beyond what the
/// value holds. Below this a wrong length costs nothing: that reader runs out
/// of bytes, and the model reader then keeps the value as plain bytes.
const ATTRIBUTE_SLACK: usize = 1024 * 1024;

/// An attributes value, walked the way `rbx_types` reads it. That reader makes
/// room for a string's stated length, and for a sequence's stated number of
/// keypoints, before it reads them. Everything else it answers with an error.
fn attributes(value: &[u8]) -> Result<(), Fault> {
    /// `Err(None)` is where that reader stops on its own: out of bytes, or at
    /// a type it does not know.
    type Step<T> = Result<T, Option<Fault>>;
    fn short<T>(read: Result<T, Fault>) -> Step<T> {
        read.map_err(|_| None)
    }
    /// Room is made for `stated` things of `each` bytes; `held` are there.
    fn reserved(stated: usize, held: usize, each: usize) -> Step<()> {
        if stated > held && stated.saturating_mul(each) > ATTRIBUTE_SLACK {
            return Err(Some(Fault::Damaged));
        }
        Ok(())
    }
    fn string(value: &mut Bytes) -> Step<()> {
        let length = short(value.u32())? as usize;
        reserved(length, value.left(), 1)?;
        short(value.take(length))?;
        Ok(())
    }
    fn walk(value: &mut Bytes) -> Step<()> {
        for _ in 0..short(value.u32())? {
            // The name, the type, then the value.
            string(value)?;
            let fixed = match short(value.u8())? {
                // A string.
                0x02 => {
                    string(value)?;
                    0
                }
                // An enum item: the name of its enum, then its number.
                0x15 => {
                    string(value)?;
                    4
                }
                // A font: a weight (2 bytes) and a style (1), then its family
                // and its cached face.
                0x21 => {
                    short(value.take(3))?;
                    string(value)?;
                    string(value)?;
                    0
                }
                // A number sequence (12 bytes a keypoint) or a colour sequence
                // (20). Up to 16 bytes are reserved for each stated keypoint.
                kind @ (0x17 | 0x19) => {
                    let width = if kind == 0x17 { 12 } else { 20 };
                    let keypoints = short(value.u32())? as usize;
                    reserved(keypoints, value.left() / width, 16)?;
                    keypoints.saturating_mul(width)
                }
                // A CFrame: a position, then the number of a rotation, or 0
                // and the nine numbers of one.
                0x14 => {
                    short(value.take(12))?;
                    if short(value.u8())? == 0 { 36 } else { 0 }
                }
                // A boolean.
                0x03 => 1,
                // An int, a float, a BrickColor.
                0x04 | 0x05 | 0x0e => 4,
                // A double, a UDim, a Vector2, a NumberRange.
                0x06 | 0x09 | 0x10 | 0x1b => 8,
                // A Color3, a Vector3.
                0x0f | 0x11 => 12,
                // A UDim2, a Rect.
                0x0a | 0x1c => 16,
                _ => return Err(None),
            };
            short(value.take(fixed))?;
        }
        Ok(())
    }
    match walk(&mut Bytes(value)) {
        Err(Some(fault)) => Err(fault),
        _ => Ok(()),
    }
}

/// What the file has declared so far, as the reader will know it.
struct Walk<'limits> {
    limits: &'limits Limits,
    /// By the number each INST chunk gave its class.
    classes: HashMap<u32, Class>,
    /// Every instance an INST chunk declared.
    declared: HashSet<i32>,
    /// The parent a PRNT chunk gave each instance; -1 makes it a root.
    parents: HashMap<i32, i32>,
    instances: usize,
    values: usize,
}

impl Walk<'_> {
    fn metadata(&mut self, mut chunk: Bytes) -> Result<(), Fault> {
        // Each entry is two strings: at least their two lengths.
        let entries = chunk.count(8)?;
        if entries > MAX_METADATA {
            return Err(Fault::Damaged);
        }
        for _ in 0..entries {
            chunk.string()?;
            chunk.string()?;
        }
        Ok(())
    }

    fn shared_strings(&mut self, mut chunk: Bytes) -> Result<(), Fault> {
        // Another version: the reader stops with an error of its own.
        if chunk.u32()? != 0 {
            return Ok(());
        }
        for _ in 0..chunk.u32()? {
            // A hash, then the string.
            chunk.take(16)?;
            chunk.string()?;
        }
        Ok(())
    }

    fn instances(&mut self, mut chunk: Bytes) -> Result<(), Fault> {
        let number = chunk.u32()?;
        let class = chunk.string()?;
        let _format = chunk.u8()?;
        let instances = chunk.u32()? as usize;
        self.instances = self.instances.saturating_add(instances);
        if self.instances > self.limits.nodes || self.classes.len() >= self.limits.nodes {
            return Err(Fault::TooManyInstances);
        }
        // The reader makes room for four bytes an instance, then reads them.
        for referent in referents(chunk.words(instances)?, instances) {
            // It stops at a referent it has seen. So does this.
            if !self.declared.insert(referent?) {
                return Err(Fault::Damaged);
            }
        }
        let class = Class { instances, style_rule: class == b"StyleRule" };
        match self.classes.insert(number, class) {
            None => Ok(()),
            Some(_) => Err(Fault::Damaged),
        }
    }

    fn property(&mut self, mut chunk: Bytes) -> Result<(), Fault> {
        let number = chunk.u32()?;
        let name = chunk.string()?;
        // A class no INST chunk declared: the reader stops with an error of
        // its own.
        let Some(class) = self.classes.get(&number) else {
            return Ok(());
        };
        // No value type, or one the reader does not know: it ignores the
        // chunk, as Roblox does.
        let Ok(kind) = chunk.u8() else {
            return Ok(());
        };
        if !known_value_type(kind) {
            return Ok(());
        }
        self.values = self.values.saturating_add(class.instances);
        if self.values > self.limits.values {
            return Err(Fault::TooManyValues);
        }
        // Names are read as strings whatever type the chunk states.
        if name == b"Name" {
            for _ in 0..class.instances {
                chunk.string()?;
            }
            return Ok(());
        }
        match kind {
            STRING => {
                let holds_attributes = class.holds_attributes(name);
                for _ in 0..class.instances {
                    let value = chunk.string()?;
                    if holds_attributes {
                        attributes(value)?;
                    }
                }
            }
            // A family, a weight (2 bytes) and a style (1), then a cached
            // face.
            FONT => {
                for _ in 0..class.instances {
                    chunk.string()?;
                    chunk.take(3)?;
                    chunk.string()?;
                }
            }
            // A number of keypoints, then three numbers for each (five in a
            // colour sequence).
            NUMBER_SEQUENCE | COLOR_SEQUENCE => {
                let width = if kind == NUMBER_SEQUENCE { 12 } else { 20 };
                for _ in 0..class.instances {
                    let keypoints = chunk.count(width)?;
                    chunk.take(keypoints * width)?;
                }
            }
            REF => {
                for referent in referents(chunk.words(class.instances)?, class.instances) {
                    referent?;
                }
            }
            CONTENT => content(&mut chunk, class.instances)?,
            // Every other type is read one value an instance, of a size the
            // type fixes: a chunk that is too short for it is an error the
            // reader reports.
            _ => {}
        }
        Ok(())
    }

    fn parents(&mut self, mut chunk: Bytes) -> Result<(), Fault> {
        // Another version: the reader stops with an error of its own.
        if chunk.u8()? != 0 {
            return Ok(());
        }
        // Two lists: the children, then the parent of each.
        let links = chunk.count(8)?;
        let (children, parents) = (chunk.words(links)?, chunk.words(links)?);
        for (child, parent) in referents(children, links).zip(referents(parents, links)) {
            // The reader looks the parent up by index (-1 is the root).
            let parent = parent?;
            if parent != -1 && !self.declared.contains(&parent) {
                return Err(Fault::Damaged);
            }
            // It later takes every child out of its table, once. No more
            // children can be declared than there may be instances.
            if self.parents.insert(child?, parent).is_some() || self.parents.len() > self.limits.nodes {
                return Err(Fault::Damaged);
            }
        }
        Ok(())
    }

    /// The end of the file: the reader now builds the tree from the links,
    /// and the tree is then written out level by level.
    fn end(&self) -> Result<(), Fault> {
        if !self.parents.keys().all(|child| self.declared.contains(child)) {
            return Err(Fault::Damaged);
        }
        // How deep each instance is, found once: a walk up from it stops at
        // the root, at an instance whose depth is known, or at one that was
        // given no place (the reader leaves out whatever hangs under it).
        let mut depths: HashMap<i32, usize> = HashMap::with_capacity(self.parents.len());
        let mut path = Vec::new();
        for &start in self.parents.keys() {
            path.clear();
            let mut at = start;
            let mut depth = loop {
                if let Some(&known) = depths.get(&at) {
                    break known;
                }
                let Some(&parent) = self.parents.get(&at) else {
                    break 0;
                };
                path.push(at);
                // Deeper than a model may be, or instances that are each
                // other's parents, round in a ring.
                if path.len() > self.limits.depth {
                    return Err(Fault::TooDeep);
                }
                if parent == -1 {
                    break 0;
                }
                at = parent;
            };
            for &instance in path.iter().rev() {
                depth += 1;
                depths.insert(instance, depth);
            }
            if depth > self.limits.depth {
                return Err(Fault::TooDeep);
            }
        }
        Ok(())
    }
}

/// A Content property: where each instance's content comes from (nothing, a
/// URI or an object in the file), then the URIs, the objects and a list the
/// reader skips. It makes room for each list from its stated length, reads the
/// length of the last with `unwrap`, and takes a URI or an object with
/// `unwrap` for each instance that states one.
fn content(chunk: &mut Bytes, instances: usize) -> Result<(), Fault> {
    let sources = chunk.words(instances)?;
    let mut uris = chunk.count(4)?;
    for _ in 0..uris {
        chunk.string()?;
    }
    let mut objects = chunk.count(4)?;
    for referent in referents(chunk.words(objects)?, objects) {
        referent?;
    }
    chunk.count(4)?;
    for source in interleaved(sources, instances) {
        match source {
            0 => {}
            1 => uris = uris.checked_sub(1).ok_or(Fault::Damaged)?,
            2 => objects = objects.checked_sub(1).ok_or(Fault::Damaged)?,
            // Another source: the reader stops here with an error of its own.
            _ => break,
        }
    }
    Ok(())
}

/// The model in `bytes` with every chunk unpacked, once the whole file has
/// been found safe for `rbx_binary` to read. Anything after the END chunk is
/// left out, as the reader stops there.
pub(crate) fn unpacked(bytes: &[u8], limits: &Limits) -> Result<Vec<u8>, Fault> {
    let mut file = Bytes(bytes);
    let header = file.take(HEADER)?;
    // The reader makes room for the header's two counts. Whether the rest of
    // the header is right is its own check.
    let stated = |at: usize| u32::from_le_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
    if stated(16) as usize > limits.nodes || stated(20) as usize > limits.nodes {
        return Err(Fault::TooManyInstances);
    }
    let mut walk = Walk {
        limits,
        classes: HashMap::new(),
        declared: HashSet::new(),
        parents: HashMap::new(),
        instances: 0,
        values: 0,
    };
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(header);
    let mut total = 0usize;
    loop {
        // Name 4, packed length 4, length 4, reserved 4, then the data.
        let name = file.take(4)?;
        let (packed, length, reserved) = (file.u32()? as usize, file.u32()?, file.u32()?);
        // The reader panics at a reserved word that is not zero.
        if reserved != 0 {
            return Err(Fault::Damaged);
        }
        let stored = file.take(if packed == 0 { length as usize } else { packed })?;
        total = total.saturating_add(length as usize);
        if total > limits.bytes {
            return Err(Fault::TooLarge);
        }
        let data = if packed == 0 {
            Cow::Borrowed(stored)
        } else {
            Cow::Owned(unpack(stored, length as usize)?)
        };
        match name {
            b"META" => walk.metadata(Bytes(&data))?,
            b"SSTR" => walk.shared_strings(Bytes(&data))?,
            b"INST" => walk.instances(Bytes(&data))?,
            b"PROP" => walk.property(Bytes(&data))?,
            b"PRNT" => walk.parents(Bytes(&data))?,
            b"END\0" => walk.end()?,
            // The reader skips a chunk it does not know.
            _ => {}
        }
        out.extend_from_slice(name);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&data);
        if name == b"END\0" {
            return Ok(out);
        }
    }
}
