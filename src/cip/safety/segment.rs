//! The Safety network segment: the last segment of a connection path, which makes a
//! Forward_Open open a safety connection.

use std::io::Cursor;

use binrw::{BinResult, BinWrite, binrw};

use crate::cip::connection_manager::forward_open::ForwardOpenRequest;
use crate::cip::path::PathSegment;
use crate::cip::safety::crc::CRC_S4;
use crate::cip::safety::identity::{SafetyConfigurationIdentifier, UniqueNodeIdentifier};
use crate::cip::types::{CipUdint, CipUint, CipUsint};

/// The segment byte of a Safety network segment
pub const SAFETY_NETWORK_SEGMENT: u8 = 0x50;
/// Length of the segment data in 16-bit words, after the segment byte and this length
const TARGET_FORMAT_WORD_LEN: CipUsint = 0x1B;
const TARGET_FORMAT: CipUsint = 0;
/// Time Correction Connection ID of a single-cast connection: there is no time correction
const NO_TIME_CORRECTION_CONNECTION_ID: CipUdint = 0xFFFF_FFFF;

/// Safety network segment in the target format, for a single-cast connection: 56 bytes
#[binrw]
#[brw(little, magic = 0x50u8)]
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct SafetyNetworkSegment {
    #[br(temp, assert(word_len == TARGET_FORMAT_WORD_LEN))]
    #[bw(calc = TARGET_FORMAT_WORD_LEN)]
    word_len: CipUsint,

    // Followed by a pad byte
    #[br(temp, assert(format == TARGET_FORMAT))]
    #[bw(calc = TARGET_FORMAT)]
    #[brw(pad_after = 1)]
    format: CipUsint,

    /// Configuration the target must run; all zeros skips the check
    pub safety_configuration_identifier: SafetyConfigurationIdentifier,

    // Time Correction EPI and network connection parameters: multicast only
    #[br(temp, assert(time_correction_expected_packet_interval == 0))]
    #[bw(calc = 0)]
    time_correction_expected_packet_interval: CipUdint,
    #[br(temp, assert(time_correction_network_connection_parameters == 0))]
    #[bw(calc = 0)]
    time_correction_network_connection_parameters: CipUint,

    /// Target UNID (TUNID): a target refuses a connection meant for another node
    pub target_unique_node_identifier: UniqueNodeIdentifier,
    /// Originator UNID (OUNID): the target's outputs and configuration belong to one originator
    pub originator_unique_node_identifier: UniqueNodeIdentifier,

    /// Productions per ping interval: how often the producer asks for a Time Coordination
    pub ping_interval_expected_packet_interval_multiplier: CipUint,
    /// Least time a Time Coordination takes from consumer to producer, in 128 µs counts
    pub time_coordination_message_min_multiplier: CipUint,
    /// Oldest the consumer lets the data get, in 128 µs counts
    pub network_time_expectation_multiplier: CipUint,
    /// Missed productions (1 to 4) before a connection times out
    pub timeout_multiplier: CipUsint,
    /// 1 for a single-cast connection
    pub max_consumer_number: CipUsint,
    /// Connection Parameters CRC (CPCRC): CRC-S4 of the Forward_Open fields the target uses
    pub connection_parameters_crc: CipUdint,

    #[br(temp, assert(time_correction_connection_id == NO_TIME_CORRECTION_CONNECTION_ID))]
    #[bw(calc = NO_TIME_CORRECTION_CONNECTION_ID)]
    time_correction_connection_id: CipUdint,
}

/// Number of bytes a [`SafetyNetworkSegment`] occupies on the wire
pub const SAFETY_NETWORK_SEGMENT_LEN: usize = 56;
/// The segment's last fields, which the CPCRC leaves out: the CPCRC and the Time Correction
/// Connection ID
const SAFETY_NETWORK_SEGMENT_UNCOVERED_LEN: usize = 8;
/// Where the CPCRC's two ranges of a Forward_Open's request data start and end
const CONNECTION_SERIAL_NUMBER_AT: usize = 10;
const ORIGINATOR_SERIAL_NUMBER_AT: usize = 14;
const CONNECTION_TIMEOUT_MULTIPLIER_AT: usize = 18;

/// The CPCRC of `request`, whose path ends in its Safety network segment. It covers what the
/// target uses to set up the connection: the connection serial number, originator vendor ID,
/// timeout multiplier, both RPIs and network connection parameters, the transport type, the path
/// size and the path, up to the CPCRC itself. The connection IDs, timing of the request and the
/// originator serial number are left out.
pub fn connection_parameters_crc(request: &ForwardOpenRequest) -> BinResult<CipUdint> {
    let Some(PathSegment::SafetyNetwork(_)) = request.connection_path.segments.last() else {
        return Err(binrw::Error::AssertFail {
            pos: 0,
            message: "the connection path does not end in a Safety network segment".to_string(),
        });
    };
    let mut written = Cursor::new(Vec::new());
    request.write(&mut written)?;
    let bytes = written.into_inner();

    let mut digest = CRC_S4.digest();
    // Connection serial number and originator vendor ID; not the originator serial number
    digest.update(&bytes[CONNECTION_SERIAL_NUMBER_AT..ORIGINATOR_SERIAL_NUMBER_AT]);
    // Timeout multiplier through the path, less the segment's CPCRC and Time Correction ID
    digest.update(
        &bytes
            [CONNECTION_TIMEOUT_MULTIPLIER_AT..bytes.len() - SAFETY_NETWORK_SEGMENT_UNCOVERED_LEN],
    );
    Ok(digest.finalize())
}
