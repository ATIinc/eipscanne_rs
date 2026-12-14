//! What a target adds to its Forward_Open reply when it opens a safety connection.

use binrw::binrw;

use crate::cip::safety::identity::SafetyId;
use crate::cip::types::CipUint;

/// The Application Reply of a safety Forward_Open reply: 10 bytes
#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct SafetyApplicationReply {
    /// 0xFFFF for a single-cast connection
    pub consumer_number: CipUint,
    /// The target's end of the connection: the PID of the data it produces, or the CID of the
    /// Time Coordination messages it sends back
    pub target_id: SafetyId,
}
