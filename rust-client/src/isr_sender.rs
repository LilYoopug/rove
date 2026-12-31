//! Outgoing instance-state records using the session's received ISR schema.
//! Unknown remote/local clock offset is represented explicitly, never guessed.
use crate::{owned_part_poses::PartFrame, physics_codec::{encode_position, encode_velocity}};
use rove_client_core::{schema::Schema, world::WorldView};
use std::sync::OnceLock;

pub(crate) const APPLICATION: u8 = 4;
pub(crate) const CHANNEL: u8 = 5;
pub(crate) const WIRE_ID: u32 = 10;
const MAX_DATAGRAM: usize = 1100;
/// Legacy PV flags (`read_pv`): position present, rotation selector 0 (the
/// smallest-three quaternion follows), linear and angular velocity present.
const LEGACY_PV_FULL: u8 = 0;

struct StackGuid {
    buf: [u8; 24],
    len: usize,
}

impl StackGuid {
    fn new(id: u64) -> Self {
        use std::io::Write;
        let mut buf = [0u8; 24];
        let mut cursor = &mut buf[..];
        write!(cursor, "{}:{}", id >> 32, id as u32).expect("u32:u32 fits in 24 bytes");
        let len = 24 - cursor.len();
        Self { buf, len }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).expect("ASCII guid")
    }
}

pub(crate) fn trace_enabled() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("ROVE_ISR_SEND_TRACE").is_some())
}

pub(crate) fn record_into(
    output: &mut Vec<u8>,
    schema: &Schema,
    view: &WorldView,
    frame: &PartFrame,
    adaptive: bool,
) -> Result<(), &'static str> {
    record_into_with(output, schema, view, frame, adaptive, false)
}

/// `simulated_root`: the frame is a character root this client simulates. A
/// real client's simulated root is never exactly the identity rotation (the
/// Humanoid's balance leaves f32 noise), so it always takes the lattice
/// rotation mode (2, five bytes, all zero when upright); Rove's predicted
/// root is exact, and choose_rot_mode would pick mode 0.
pub(crate) fn record_into_with(
    output: &mut Vec<u8>,
    schema: &Schema,
    view: &WorldView,
    frame: &PartFrame,
    adaptive: bool,
    simulated_root: bool,
) -> Result<(), &'static str> {
    output.clear();
    let guid = StackGuid::new(frame.id);
    let id = guid.as_str();
    let name = view.class_name(id).ok_or("isr-part-unavailable")?;
    if trace_enabled() {
        eprintln!(
            "ISR-SEND part={} name={} scope_owner={:?}",
            id,
            name,
            view.get_property(id, "NetworkOwnerV3")
        );
    }
    let class_index = schema
        .classes
        .iter()
        .position(|class| class.name == name)
        .ok_or("isr-class-unavailable")?;
    let class = &schema.classes[class_index];
    if class.id != class_index
        || class_index > u16::MAX as usize
        || class.isr_properties.is_empty()
        || class.isr_properties.len() > 256
    {
        return Err("isr-property-table-invalid");
    }
    let mut selected = None;
    for (bit, &index) in class.isr_properties.iter().enumerate() {
        let property = schema
            .properties
            .get(index as usize)
            .ok_or("isr-property-index-invalid")?;
        if property.name == "ReplicationPV" {
            if property.type_id != 57 || selected.replace(bit).is_some() {
                return Err("isr-pv-schema-ambiguous");
            }
        }
    }
    let bit = selected.ok_or("isr-pv-schema-unavailable")?;
    // The record body is the ReplicationPV value itself, as the server reads
    // it (`decode_isr_property`, type 57) and the real client writes it: its
    // AdaptivePV records are the bare AdaptivePV, 13,377 of them in the
    // captured 0.751 sends (Part, MeshPart, ...). A legacy PV starts with its
    // flags byte (`read_pv`): 0 means a position, the smallest-three quaternion
    // and both velocities follow. A leading byte before an AdaptivePV shifted
    // every field, and the server ended the session on it
    // (DisconnectReceivePacketError, 260: Jailbreak's focus part, 26 Dec 2026).
    let pv_body = if adaptive {
        let matrix = [
            frame.rotation[0], frame.rotation[1], frame.rotation[2],
            frame.rotation[3], frame.rotation[4], frame.rotation[5],
            frame.rotation[6], frame.rotation[7], frame.rotation[8],
        ];
        // The real ReplicationPV AdaptivePV writer (`sub_104A14E90`) sends the
        // angular velocity too, under the same 2^-12 zero cutoff as the other
        // vectors (applied in write_adaptive_pv). The GameNetPVHeader* cutoffs
        // (1e-6, 1e-2, never angular) belong to the LOD writer's header
        // (`sub_105162FB8`), not to this format.
        let mut rot_mode = rove_client_core::instance_state::choose_rot_mode(matrix);
        if simulated_root && rot_mode == 0 {
            rot_mode = 2;
        }
        rove_client_core::instance_state::write_adaptive_pv(
            frame.position,
            frame.linear,
            frame.angular,
            matrix,
            rot_mode,
        )?
    } else {
        let pos = encode_position(frame.position).map_err(|_| "isr-position-invalid")?;
        let rot = crate::physics_sender::encode_rotation(frame.rotation)?;
        let lin = encode_velocity(frame.linear).map_err(|_| "isr-velocity-invalid")?;
        let ang = encode_velocity(frame.angular).map_err(|_| "isr-velocity-invalid")?;
        let mut body = Vec::with_capacity(1 + pos.len() + rot.len() + lin.len() + ang.len());
        body.push(LEGACY_PV_FULL);
        body.extend_from_slice(&pos);
        body.extend_from_slice(&rot);
        body.extend_from_slice(&lin);
        body.extend_from_slice(&ang);
        body
    };
    let body_len = pv_body.len();
    let mask_words = class.isr_properties.len().div_ceil(64);
    output.reserve(9 + 6 + mask_words * 8 + body_len);
    if let Err(err) =
        crate::physics_sender::reference(output, (frame.id >> 32) as u32, frame.id as u32)
    {
        output.clear();
        return Err(err);
    }
    output.extend_from_slice(&(class_index as u16).to_le_bytes());
    output.extend_from_slice(&(class.isr_properties.len() as u16).to_le_bytes());
    for word in 0..mask_words {
        let mask = if word == bit / 64 { 1u64 << (bit % 64) } else { 0 };
        output.extend_from_slice(&mask.to_le_bytes());
    }
    output.extend_from_slice(&(body_len as u16).to_le_bytes());
    output.extend_from_slice(&pv_body);
    Ok(())
}

pub(crate) fn record(schema: &Schema, view: &WorldView, frame: &PartFrame, adaptive: bool) -> Result<Vec<u8>, &'static str> {
    let mut output = Vec::new();
    record_into(&mut output, schema, view, frame, adaptive)?;
    Ok(output)
}

pub(crate) fn root_record(schema: &Schema, view: &WorldView, frame: &PartFrame, adaptive: bool) -> Result<Vec<u8>, &'static str> {
    let mut output = Vec::new();
    record_into_with(&mut output, schema, view, frame, adaptive, true)?;
    Ok(output)
}

fn env_flag(name: &str, cell: &'static OnceLock<bool>) -> bool {
    *cell.get_or_init(|| std::env::var_os(name).is_some_and(|v| v != "0"))
}

/// Experiment (fisch3 suspect 1): the co-sent root goes out like the real
/// client's standing root: lattice rotation mode and the Humanoid's residual
/// (0, 2^-11, 0) linear velocity (header 0x50, 19 bytes), not a resting 0x60.
pub(crate) fn exp_root_moving() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    env_flag("ROVE_EXP_ROOT_MOVING", &CELL)
}

/// Experiment (fisch3 suspect 2): no channel-6 character frames while the
/// root goes out in the owned-part stream.
pub(crate) fn exp_no_ch6_while_co_sending() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    env_flag("ROVE_EXP_NO_CH6", &CELL)
}

/// Experiment: every own-character frame goes out as an id-161 root record
/// (at the owned-part cadence, sleeping like any assembly), never on channel 6.
/// The real Fisch client (c4) sends its character only this way, walking and
/// teleporting included.
pub(crate) fn exp_character_isr() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    env_flag("ROVE_EXP_CHAR_ISR", &CELL)
}

/// Experiment: a floating part this client simulates goes out like the real
/// floating bobber: lattice rotation mode and a residual vertical velocity
/// (+-0.001..0.003, about one record in seven exactly still: header 0x70).
pub(crate) fn exp_float_residual() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    env_flag("ROVE_EXP_FLOAT_RESIDUAL", &CELL)
}

/// The residual vertical velocity of the n-th record of a floating part whose
/// simulated velocity is below the zero cutoff, in 2^-11 units like the real
/// bobber's (c4: -0.002 x7, 0 x5, 0.003 x4, 0.002 x3, 0.001 x3, -0.003 x3).
pub(crate) fn float_residual_linear(linear: [f64; 3], n: u64) -> [f64; 3] {
    const CYCLE: [i8; 7] = [4, 6, 2, -4, -6, -2, 0];
    let cutoff = rove_client_core::instance_state::ADAPTIVE_PV_ZERO_CUTOFF;
    if linear.iter().all(|v| v.abs() <= cutoff) {
        [0.0, f64::from(CYCLE[(n % 7) as usize]) * 2.0 * cutoff, 0.0]
    } else {
        linear
    }
}

/// Experiment: what a floating part's records carry. `stop`: nothing after its
/// first floating record; a number: every floating record pinned at that height
/// (with the residual velocity of exp_float_residual).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WaterExp {
    Stop,
    Pin(f64),
    PinYz(f64, f64),
}

/// Experiment (fisch3 A): shift the co-sent character root's Y by this much
/// (ROVE_EXP_ROOT_DY), to send the real client's standing height.
pub(crate) fn exp_root_dy() -> f64 {
    static CELL: OnceLock<f64> = OnceLock::new();
    *CELL.get_or_init(|| std::env::var("ROVE_EXP_ROOT_DY").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(0.))
}

/// Experiment (fisch3 A): add this to the Humanoid's standing leg height (ROVE_EXP_LEG_DY).
pub(crate) fn exp_leg_dy() -> f64 {
    static CELL: OnceLock<f64> = OnceLock::new();
    *CELL.get_or_init(|| std::env::var("ROVE_EXP_LEG_DY").ok().and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && v.abs() < 1.).unwrap_or(0.))
}

/// Diagnostic (fisch3 A): ROVE_ANIM_SEND_DIAG=1 logs dropped engine-raised events.
pub(crate) fn anim_send_diag() -> bool {
    static CELL: OnceLock<bool> = OnceLock::new();
    *CELL.get_or_init(|| std::env::var_os("ROVE_ANIM_SEND_DIAG").is_some())
}

pub(crate) fn exp_water() -> Option<WaterExp> {
    static CELL: OnceLock<Option<WaterExp>> = OnceLock::new();
    *CELL.get_or_init(|| {
        let v = std::env::var("ROVE_EXP_WATER").ok()?;
        let v = v.trim();
        if v == "stop" {
            Some(WaterExp::Stop)
        } else if let Some((y, z)) = v.split_once(',') {
            let (y, z) = (y.trim().parse::<f64>().ok()?, z.trim().parse::<f64>().ok()?);
            Some(WaterExp::PinYz(y, z))
        } else {
            v.parse::<f64>().ok().filter(|y| y.is_finite()).map(WaterExp::Pin)
        }
    })
}

/// The real standing root's residual velocity: the smallest AdaptivePV value
/// above the 2^-12 zero cutoff, upward (189 of 210 co-sent root records in
/// the real Fisch capture c4).
pub(crate) fn standing_root_linear(linear: [f64; 3]) -> [f64; 3] {
    let cutoff = rove_client_core::instance_state::ADAPTIVE_PV_ZERO_CUTOFF;
    if linear.iter().all(|v| v.abs() <= cutoff) {
        [0.0, 2.0 * cutoff, 0.0]
    } else {
        linear
    }
}

#[allow(dead_code)]
pub(crate) fn packet(local_step: u32, records: &[Vec<u8>]) -> Result<Vec<u8>, &'static str> {
    packet_with_offset(local_step,records,None)
}

pub(crate) fn packet_with_offset_into<R: AsRef<[u8]>>(
    output: &mut Vec<u8>,
    local_step: u32,
    records: &[R],
    offset: Option<i32>,
) -> Result<(), &'static str> {
    output.clear();
    if offset.is_some_and(|v| !(-0x7fff_fffe..=0x7fff_fffe).contains(&v)) {
        return Err("isr-clock-reserved-offset");
    }
    let body_bytes: usize = records.iter().map(|r| r.as_ref().len()).sum();
    if records.is_empty()
        || records.len() > 8
        || records.iter().any(|r| r.as_ref().is_empty())
        || 17 + body_bytes > MAX_DATAGRAM
    {
        return Err("isr-packet-batch-invalid");
    }
    output.reserve(17 + body_bytes);
    output.push(161);
    output.extend_from_slice(&local_step.to_le_bytes());
    output.extend_from_slice(&1u32.to_le_bytes()); // one group
    output.extend_from_slice(&offset.map_or(i32::MAX, |v| -v).to_le_bytes()); // unknown until actual delivery history
    output.extend_from_slice(&(records.len() as u16).to_le_bytes());
    output.extend_from_slice(&[0, 0]); // LOD 0, current state at this group's own local step
    for record in records {
        output.extend_from_slice(record.as_ref());
    }
    Ok(())
}

pub(crate) fn packet_with_offset(local_step:u32,records:&[Vec<u8>],offset:Option<i32>)->Result<Vec<u8>, &'static str> {
    let mut output = Vec::new();
    packet_with_offset_into(&mut output, local_step, records, offset)?;
    Ok(output)
}

#[cfg(test)]
#[path = "isr_sender_tests.rs"]
mod tests;
