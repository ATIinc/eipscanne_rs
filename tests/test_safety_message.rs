use bilge::prelude::u2;

use eipscanne_rs::cip::io_data::RunOrIdle;
use eipscanne_rs::cip::safety::Error;
use eipscanne_rs::cip::safety::identity::SafetyId;
use eipscanne_rs::cip::safety::message::{DataMessage, ModeByte, TimeCoordination};

const PRODUCER_IDENTIFIER: SafetyId = SafetyId {
    vendor_id: 808,
    device_serial_number: 0x0123_4567,
    connection_serial_number: 7,
};

#[test]
fn test_mode_byte_redundant_bits() {
    // Run (bit 7), N_TBD (bit 2) set, N_Run_Idle (bit 4) clear, ping count 1
    assert_eq!(
        0x85,
        u8::from(ModeByte::new_checked(RunOrIdle::Run, u2::new(1)))
    );
    // Idle: N_Run_Idle (bit 4) set
    assert_eq!(
        0x14,
        u8::from(ModeByte::new_checked(RunOrIdle::Idle, u2::new(0)))
    );
}

#[test]
fn test_short_data_message_layout_and_round_trip() {
    let message = DataMessage {
        data: vec![0x0a, 0x14],
        mode: ModeByte::new_checked(RunOrIdle::Run, u2::new(0)),
        time_stamp: 0x1234,
    };
    let bytes = message.encode(PRODUCER_IDENTIFIER).unwrap();

    // data, mode, CRC-S1, CRC-S2, time stamp, CRC-S1
    assert_eq!(bytes.len(), DataMessage::len(2));
    assert_eq!(&bytes[..3], &[0x0a, 0x14, 0x84]);
    assert_eq!(&bytes[5..7], &[0x34, 0x12]);
    assert_eq!(
        DataMessage::decode(PRODUCER_IDENTIFIER, &bytes).unwrap(),
        message
    );
}

#[test]
fn test_long_data_message_layout_and_round_trip() {
    let message = DataMessage {
        data: vec![0x00, 0x0a, 0x14, 0x1e],
        mode: ModeByte::new_checked(RunOrIdle::Idle, u2::new(3)),
        time_stamp: 0,
    };
    let bytes = message.encode(PRODUCER_IDENTIFIER).unwrap();

    // data, mode, CRC-S3, complement, CRC-S3, time stamp, CRC-S1
    assert_eq!(bytes.len(), DataMessage::len(4));
    assert_eq!(&bytes[7..11], &[0xff, 0xf5, 0xeb, 0xe1]);
    assert_eq!(
        DataMessage::decode(PRODUCER_IDENTIFIER, &bytes).unwrap(),
        message
    );
}

#[test]
fn test_data_message_refuses_corruption() {
    let message = DataMessage {
        data: vec![1, 2, 3],
        mode: ModeByte::new_checked(RunOrIdle::Run, u2::new(0)),
        time_stamp: 99,
    };
    let bytes = message.encode(PRODUCER_IDENTIFIER).unwrap();

    for index in 0..bytes.len() {
        let mut corrupted = bytes.clone();
        corrupted[index] ^= 0x01;
        assert!(
            DataMessage::decode(PRODUCER_IDENTIFIER, &corrupted).is_err(),
            "byte {index} flipped"
        );
    }

    // Another connection's PID seeds other CRCs
    let other = SafetyId {
        connection_serial_number: 8,
        ..PRODUCER_IDENTIFIER
    };
    assert_eq!(DataMessage::decode(other, &bytes), Err(Error::Crc));
    assert_eq!(
        DataMessage::decode(PRODUCER_IDENTIFIER, &bytes[..9]),
        Err(Error::Size(9))
    );
}

#[test]
fn test_time_coordination_layout_and_round_trip() {
    let time_coordination = TimeCoordination {
        ping_count_reply: u2::new(0),
        consumer_time_value: 0xbeef,
    };
    let bytes = time_coordination.encode(PRODUCER_IDENTIFIER);

    // Ping response and even parity (0x88), time, second ack byte, CRC-S3
    assert_eq!(&bytes[..4], &[0x88, 0xef, 0xbe, 0xdd]);
    assert_eq!(
        TimeCoordination::decode(PRODUCER_IDENTIFIER, &bytes).unwrap(),
        Some(time_coordination)
    );

    let mut corrupted = bytes;
    corrupted[3] ^= 0x01;
    assert_eq!(
        TimeCoordination::decode(PRODUCER_IDENTIFIER, &corrupted),
        Err(Error::Complement)
    );
}
