use std::io::Cursor;
use std::net::Ipv4Addr;

use binrw::{BinRead, BinWrite};
use jiff::civil::{self, DateTime};

use hex_assert::prelude::*;

use eipscanne_rs::cip::object_ids::ASSEMBLY_CLASS_ID;
use eipscanne_rs::cip::path::{CipPath, LogicalPathSegment, LogicalSegmentType, PathSegment};
use eipscanne_rs::cip::safety::identity::{SafetyConfigurationIdentifier, UniqueNodeIdentifier};
use eipscanne_rs::cip::safety::segment::SafetyNetworkSegment;
use eipscanne_rs::cip::types::CipByte;

/// SNN 4D43_0404_A178 as Safety Designer shows it
const SAFETY_NETWORK_NUMBER: DateTime = civil::date(2026, 2, 25).at(18, 43, 32, 344_000_000);

fn segment() -> SafetyNetworkSegment {
    let safety_network_number = SAFETY_NETWORK_NUMBER.try_into().unwrap();
    SafetyNetworkSegment {
        safety_configuration_identifier: SafetyConfigurationIdentifier {
            configuration_crc: 0x53E6_936A,
            configuration_time_stamp: civil::date(2026, 12, 10)
                .at(21, 6, 50, 170_000_000)
                .try_into()
                .unwrap(),
        },
        target_unique_node_identifier: UniqueNodeIdentifier {
            safety_network_number,
            node_address: u32::from(Ipv4Addr::new(172, 31, 19, 210)),
        },
        originator_unique_node_identifier: UniqueNodeIdentifier {
            safety_network_number,
            node_address: u32::from(Ipv4Addr::new(172, 31, 19, 1)),
        },
        ping_interval_expected_packet_interval_multiplier: 100,
        time_coordination_message_min_multiplier: 0,
        network_time_expectation_multiplier: 0x0271,
        timeout_multiplier: 2,
        max_consumer_number: 1,
        connection_parameters_crc: 0x1234_5678,
    }
}

#[rustfmt::skip]
fn segment_bytes() -> Vec<CipByte> {
    vec![
        0x50, 0x1b, 0x00, 0x00,                         // segment, 27 words, target format, pad
        0x6a, 0x93, 0xe6, 0x53,                         // SCCRC
        0xba, 0xd2, 0x87, 0x04, 0x63, 0x4e,             // SCTS: time of day, date
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00,             // time correction EPI and parameters
        0x78, 0xa1, 0x04, 0x04, 0x43, 0x4d,             // TUNID: SNN
        0xd2, 0x13, 0x1f, 0xac,                         //        172.31.19.210
        0x78, 0xa1, 0x04, 0x04, 0x43, 0x4d,             // OUNID: SNN
        0x01, 0x13, 0x1f, 0xac,                         //        172.31.19.1
        0x64, 0x00,                                     // ping interval EPI multiplier
        0x00, 0x00,                                     // time coordination min multiplier
        0x71, 0x02,                                     // network time expectation multiplier
        0x02,                                           // timeout multiplier
        0x01,                                           // max consumer number
        0x78, 0x56, 0x34, 0x12,                         // CPCRC
        0xff, 0xff, 0xff, 0xff,                         // no time correction connection
    ]
}

#[test]
fn test_serialize_safety_network_segment() {
    let mut writer = Cursor::new(Vec::new());
    segment().write(&mut writer).unwrap();
    let written = writer.into_inner();

    assert_eq_hex!(segment_bytes(), written);
}

#[test]
fn test_deserialize_safety_network_segment() {
    let read = SafetyNetworkSegment::read(&mut Cursor::new(segment_bytes())).unwrap();

    assert_eq!(read, segment());
}

#[test]
fn test_cip_path_ending_in_safety_network_segment() {
    let path = CipPath::from_segments(vec![
        PathSegment::Logical(LogicalPathSegment::new_u8(
            LogicalSegmentType::ClassId,
            ASSEMBLY_CLASS_ID,
        )),
        PathSegment::Logical(LogicalPathSegment::new_u8(
            LogicalSegmentType::InstanceId,
            0x97,
        )),
        PathSegment::SafetyNetwork(segment()),
    ]);
    let mut expected = vec![0x20, ASSEMBLY_CLASS_ID, 0x24, 0x97];
    expected.extend(segment_bytes());

    let mut writer = Cursor::new(Vec::new());
    path.write(&mut writer).unwrap();
    let written = writer.into_inner();
    assert_eq!(path.word_len(), 30);
    assert_eq_hex!(expected, written);

    let read = CipPath::read_args(&mut Cursor::new(&expected), (30,)).unwrap();
    assert_eq!(read, path);
}

#[test]
fn test_multicast_safety_network_segment_is_refused() {
    let mut bytes = segment_bytes();
    // A time correction connection ID: multicast
    bytes[52..56].copy_from_slice(&[0x01, 0x00, 0x00, 0x00]);

    assert!(SafetyNetworkSegment::read(&mut Cursor::new(bytes)).is_err());
}
