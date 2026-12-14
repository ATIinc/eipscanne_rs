//! The two messages of a base format safety connection: the data message the producer sends
//! every EPI, and the Time Coordination message the consumer sends back.

use bilge::prelude::{BuilderBits, DebugBits, FromBits, bitsize, u2, u3};

use crate::cip::io_data::RunOrIdle;
use crate::cip::safety::crc::{CRC_S1, CRC_S2, CRC_S3};
use crate::cip::safety::identity::SafetyId;
use crate::cip::safety::{Error, Result};

/// Bytes of a Time Coordination message
pub const TIME_COORDINATION_LEN: usize = 6;
/// Bytes of safety data a data message carries at most
pub const MAX_DATA_LEN: usize = 250;

const MODE_BYTE_DATA_MASK: u8 = 0xE0;
const MODE_BYTE_TIME_STAMP_MASK: u8 = 0x1F;

/// The mode byte of a data message: run/idle and the ping count, each with a redundant copy
#[bitsize(8)]
#[derive(FromBits, PartialEq, DebugBits, Copy, Clone, BuilderBits)]
pub struct ModeByte {
    /// Changes once per ping interval; each change asks the consumer for a Time Coordination
    pub ping_count: u2,
    n_tbd: bool,
    tbd_2_copy: bool,
    n_run_idle: bool,
    tbd: bool,
    tbd_2: bool,
    pub run_or_idle: RunOrIdle,
}

// ======= Start of ModeByte impl ========

impl ModeByte {
    /// A mode byte with its redundant bits set to match
    pub fn new_checked(run_or_idle: RunOrIdle, ping_count: u2) -> Self {
        ModeByte::builder()
            .ping_count(ping_count)
            .n_tbd(true)
            .tbd_2_copy(false)
            .n_run_idle(run_or_idle == RunOrIdle::Idle)
            .tbd(false)
            .tbd_2(false)
            .run_or_idle(run_or_idle)
            .build()
    }

    /// Every redundant bit is the copy or complement it should be
    fn is_consistent(&self) -> bool {
        self.n_run_idle() == (self.run_or_idle() == RunOrIdle::Idle)
            && self.tbd_2_copy() == self.tbd_2()
            && self.n_tbd() != self.tbd()
    }
}

// ^^^^^^^^ End of ModeByte impl ^^^^^^^^

/// A data message: the safety data, its mode byte and the time it was sampled
#[derive(Debug, PartialEq, Clone)]
pub struct DataMessage {
    pub data: Vec<u8>,
    pub mode: ModeByte,
    /// When the data was sampled, in 128 µs counts of the consumer's clock
    pub time_stamp: u16,
}

// ======= Start of DataMessage impl ========

impl DataMessage {
    /// Bytes of a data message carrying `data_len` bytes of safety data: the connection size of
    /// the direction carrying the data
    pub fn len(data_len: usize) -> usize {
        match data_len {
            1 | 2 => data_len + 6,
            _ => 2 * data_len + 8,
        }
    }

    /// The message's bytes, its CRCs seeded with `producer_identifier`
    pub fn encode(&self, producer_identifier: SafetyId) -> Result<Vec<u8>> {
        let data_len = self.data.len();
        if !(1..=MAX_DATA_LEN).contains(&data_len) {
            return Err(Error::Size(data_len));
        }
        let mode = u8::from(self.mode);
        let complement: Vec<u8> = self.data.iter().map(|byte| byte ^ 0xFF).collect();

        let mut bytes = self.data.clone();
        bytes.push(mode);
        if data_len <= 2 {
            bytes.push(short_actual_crc(producer_identifier, mode, &self.data));
            bytes.push(short_complement_crc(producer_identifier, mode, &complement));
        } else {
            bytes.extend(long_crc(producer_identifier, mode, &self.data).to_le_bytes());
            bytes.extend(&complement);
            bytes.extend(long_crc(producer_identifier, mode ^ 0xFF, &complement).to_le_bytes());
        }
        bytes.extend(self.time_stamp.to_le_bytes());
        bytes.push(time_stamp_crc(producer_identifier, mode, self.time_stamp));
        Ok(bytes)
    }

    /// Reads a message from `bytes`, checking every CRC (seeded with `producer_identifier`), the
    /// mode byte's redundant bits and the complement of the data
    pub fn decode(producer_identifier: SafetyId, bytes: &[u8]) -> Result<Self> {
        let data_len = match bytes.len() {
            7 | 8 => bytes.len() - 6,
            len if len >= 14 && len % 2 == 0 && (len - 8) / 2 <= MAX_DATA_LEN => (len - 8) / 2,
            len => return Err(Error::Size(len)),
        };
        let data = &bytes[..data_len];
        let mode = bytes[data_len];

        let time_stamp_at = if data_len <= 2 {
            let complement: Vec<u8> = data.iter().map(|byte| byte ^ 0xFF).collect();
            if bytes[data_len + 1] != short_actual_crc(producer_identifier, mode, data)
                || bytes[data_len + 2]
                    != short_complement_crc(producer_identifier, mode, &complement)
            {
                return Err(Error::Crc);
            }
            data_len + 3
        } else {
            let complement = &bytes[data_len + 3..2 * data_len + 3];
            if read_u16(bytes, data_len + 1) != long_crc(producer_identifier, mode, data)
                || read_u16(bytes, 2 * data_len + 3)
                    != long_crc(producer_identifier, mode ^ 0xFF, complement)
            {
                return Err(Error::Crc);
            }
            if data
                .iter()
                .zip(complement)
                .any(|(byte, inverse)| byte ^ inverse != 0xFF)
            {
                return Err(Error::Complement);
            }
            2 * data_len + 5
        };
        let time_stamp = read_u16(bytes, time_stamp_at);
        if bytes[time_stamp_at + 2] != time_stamp_crc(producer_identifier, mode, time_stamp) {
            return Err(Error::Crc);
        }

        let mode = ModeByte::from(mode);
        if !mode.is_consistent() {
            return Err(Error::Complement);
        }
        Ok(DataMessage {
            data: data.to_vec(),
            mode,
            time_stamp,
        })
    }
}

// ^^^^^^^^ End of DataMessage impl ^^^^^^^^

/// The first byte of a Time Coordination message
#[bitsize(8)]
#[derive(FromBits, PartialEq, DebugBits, Copy, Clone, BuilderBits)]
struct AckByte {
    ping_count_reply: u2,
    reserved_2: bool,
    ping_response: bool,
    reserved_4: u3,
    parity_even: bool,
}

/// The consumer's answer to a ping count change: its clock when it answered, so the producer
/// can stamp its data in the consumer's time
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct TimeCoordination {
    /// The ping count this answers
    pub ping_count_reply: u2,
    /// The consumer's clock when it sent this, in 128 µs counts
    pub consumer_time_value: u16,
}

// ======= Start of TimeCoordination impl ========

impl TimeCoordination {
    /// The message's bytes, its CRC seeded with `consumer_identifier`
    pub fn encode(&self, consumer_identifier: SafetyId) -> [u8; TIME_COORDINATION_LEN] {
        let ack = AckByte::builder()
            .ping_count_reply(self.ping_count_reply)
            .ping_response(true)
            .parity_even(false)
            .build();
        let ack = with_even_parity(u8::from(ack));
        let [time_low, time_high] = self.consumer_time_value.to_le_bytes();
        let [crc_low, crc_high] =
            time_coordination_crc(consumer_identifier, ack, self.consumer_time_value).to_le_bytes();
        [ack, time_low, time_high, ack_byte_2(ack), crc_low, crc_high]
    }

    /// Reads a message from `bytes`, checking its CRC (seeded with `consumer_identifier`), parity
    /// and second ack byte. `None` when it carries no ping response.
    pub fn decode(consumer_identifier: SafetyId, bytes: &[u8]) -> Result<Option<Self>> {
        let &[ack, time_low, time_high, ack_2, crc_low, crc_high] = bytes else {
            return Err(Error::Size(bytes.len()));
        };
        let consumer_time_value = u16::from_le_bytes([time_low, time_high]);
        if u16::from_le_bytes([crc_low, crc_high])
            != time_coordination_crc(consumer_identifier, ack, consumer_time_value)
        {
            return Err(Error::Crc);
        }
        if ack != with_even_parity(ack) || ack_2 != ack_byte_2(ack) {
            return Err(Error::Complement);
        }
        let ack = AckByte::from(ack);
        if !ack.ping_response() {
            return Ok(None);
        }
        Ok(Some(TimeCoordination {
            ping_count_reply: ack.ping_count_reply(),
            consumer_time_value,
        }))
    }
}

// ^^^^^^^^ End of TimeCoordination impl ^^^^^^^^

fn short_actual_crc(producer_identifier: SafetyId, mode: u8, data: &[u8]) -> u8 {
    let mut digest = CRC_S1.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[mode & MODE_BYTE_DATA_MASK]);
    digest.update(data);
    digest.finalize()
}

/// Seeded with the CRC-S1 seed, like the actual CRC
fn short_complement_crc(producer_identifier: SafetyId, mode: u8, complement: &[u8]) -> u8 {
    let mut digest = CRC_S2.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[(mode ^ 0xFF) & MODE_BYTE_DATA_MASK]);
    digest.update(complement);
    digest.finalize()
}

/// The actual data's CRC with the mode byte, the complement's with the mode byte inverted
fn long_crc(producer_identifier: SafetyId, mode: u8, data: &[u8]) -> u16 {
    let mut digest = CRC_S3.digest_with_initial(producer_identifier.crc_s3_seed());
    digest.update(&[mode & MODE_BYTE_DATA_MASK]);
    digest.update(data);
    digest.finalize()
}

fn time_stamp_crc(producer_identifier: SafetyId, mode: u8, time_stamp: u16) -> u8 {
    let mut digest = CRC_S1.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[mode & MODE_BYTE_TIME_STAMP_MASK]);
    digest.update(&time_stamp.to_le_bytes());
    digest.finalize()
}

fn time_coordination_crc(consumer_identifier: SafetyId, ack: u8, consumer_time_value: u16) -> u16 {
    let mut digest = CRC_S3.digest_with_initial(consumer_identifier.crc_s3_seed());
    digest.update(&[ack]);
    digest.update(&consumer_time_value.to_le_bytes());
    digest.finalize()
}

/// `ack` with bit 7 set so the byte has an even number of ones
fn with_even_parity(ack: u8) -> u8 {
    let low = ack & 0x7F;
    low | (((low.count_ones() % 2) as u8) << 7)
}

/// The second ack byte: the odd bits copied, the even bits inverted
fn ack_byte_2(ack: u8) -> u8 {
    ((ack ^ 0xFF) & 0x55) | (ack & 0xAA)
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
