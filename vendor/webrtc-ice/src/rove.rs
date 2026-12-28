//! Rove: libwebrtc's shape for outgoing ICE connectivity checks (captured from the real
//! 0.751 client, 28 Dec 2026): attribute order USERNAME, GOOG-NETWORK-INFO,
//! ICE-CONTROLLING/CONTROLLED, USE-CANDIDATE, PRIORITY, MESSAGE-INTEGRITY, FINGERPRINT;
//! GOOG-NETWORK-INFO = network id 1, cost 50; PRIORITY of a check from a UDP TURN relay
//! candidate = 0x6E7E1FFF (peer-reflexive type preference 110 over the relay candidate's
//! 0x7E1FFF local part). Agents whose local ufrag is registered here also keep
//! USE-CANDIDATE on keepalive checks of the selected pair (the real client does on both
//! connections: 132-byte checks every ~2.6 s).
use std::collections::HashSet;
use std::sync::Mutex;

use stun::attributes::AttrType;
use stun::message::{Message, Setter};

pub const ATTR_GOOG_NETWORK_INFO: AttrType = AttrType(0xC057);

pub struct GoogNetworkInfo {
    pub network_id: u16,
    pub network_cost: u16,
}

impl Setter for GoogNetworkInfo {
    fn add_to(&self, m: &mut Message) -> Result<(), stun::Error> {
        let v = ((self.network_id as u32) << 16 | self.network_cost as u32).to_be_bytes();
        m.add(ATTR_GOOG_NETWORK_INFO, &v);
        Ok(())
    }
}

pub const NETWORK_INFO: GoogNetworkInfo = GoogNetworkInfo { network_id: 1, network_cost: 50 };

static UC_KEEPALIVE: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn set_use_candidate_on_keepalive(local_ufrag: &str) {
    UC_KEEPALIVE.lock().unwrap().get_or_insert_with(HashSet::new).insert(local_ufrag.to_owned());
}

pub fn use_candidate_on_keepalive(local_ufrag: &str) -> bool {
    UC_KEEPALIVE.lock().unwrap().as_ref().is_some_and(|s| s.contains(local_ufrag))
}

/// The PRIORITY a libwebrtc check carries for this local candidate.
pub fn check_priority(local_type_relay: bool, local_priority: u32) -> u32 {
    if local_type_relay {
        (110 << 24) | 0x7E_1FFF
    } else {
        (110 << 24) | (local_priority & 0x00FF_FFFF)
    }
}
