//! Who is at either end of a safety connection, and which configuration the target runs.

use binrw::binrw;

use crate::cip::safety::crc::{CRC_S1, CRC_S3};
use crate::cip::types::{CipDateAndTime, CipUdint, CipUint};

/// Unique Node Identifier (UNID): a node across every network of a safety system
#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct UniqueNodeIdentifier {
    /// Safety Network Number (SNN): the network, the same for every node on it
    pub safety_network_number: CipDateAndTime,
    /// The node on that network: its IPv4 address on EtherNet/IP
    pub node_address: CipUdint,
}

/// Safety Configuration Identifier (SCID): the configuration the target must be running. All
/// zeros makes the target skip the check.
#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct SafetyConfigurationIdentifier {
    /// Safety Configuration CRC (SCCRC)
    pub configuration_crc: CipUdint,
    /// Safety Configuration Time Stamp (SCTS): when the configuration was made
    pub configuration_time_stamp: CipDateAndTime,
}

/// Producer Identifier (PID) or Consumer Identifier (CID): the end that produces the data or the
/// Time Coordination messages. Never sent with the data, it seeds their CRCs, so a packet from
/// another connection fails its CRC check.
#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct SafetyId {
    pub vendor_id: CipUint,
    pub device_serial_number: CipUdint,
    pub connection_serial_number: CipUint,
}

// ======= Start of SafetyId impl ========

impl SafetyId {
    /// The identifier's bytes as they are sent, which the CRC seeds are computed over
    fn to_le_bytes(self) -> [u8; 8] {
        let mut bytes = [0; 8];
        bytes[0..2].copy_from_slice(&self.vendor_id.to_le_bytes());
        bytes[2..6].copy_from_slice(&self.device_serial_number.to_le_bytes());
        bytes[6..8].copy_from_slice(&self.connection_serial_number.to_le_bytes());
        bytes
    }

    /// Seed of the 8-bit CRCs (CRC-S1 and CRC-S2)
    pub fn crc_s1_seed(self) -> u8 {
        let mut digest = CRC_S1.digest_with_initial(0);
        digest.update(&self.to_le_bytes());
        digest.finalize()
    }

    /// Seed of the 16-bit CRCs (CRC-S3)
    pub fn crc_s3_seed(self) -> u16 {
        let mut digest = CRC_S3.digest_with_initial(0);
        digest.update(&self.to_le_bytes());
        digest.finalize()
    }
}

// ^^^^^^^^ End of SafetyId impl ^^^^^^^^
