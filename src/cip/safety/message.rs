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

    /// Every bit inverted: the mode byte the complement data's CRC covers
    fn complement(self) -> Self {
        ModeByte::from(!u8::from(self))
    }

    /// The bits the data CRCs cover
    fn data_crc_byte(self) -> u8 {
        ModeByte::builder()
            .ping_count(u2::new(0))
            .n_tbd(false)
            .tbd_2_copy(false)
            .n_run_idle(false)
            .tbd(self.tbd())
            .tbd_2(self.tbd_2())
            .run_or_idle(self.run_or_idle())
            .build()
            .into()
    }

    /// The bits the time stamp CRC covers
    fn time_stamp_crc_byte(self) -> u8 {
        ModeByte::builder()
            .ping_count(self.ping_count())
            .n_tbd(self.n_tbd())
            .tbd_2_copy(self.tbd_2_copy())
            .n_run_idle(self.n_run_idle())
            .tbd(false)
            .tbd_2(false)
            .run_or_idle(RunOrIdle::Idle)
            .build()
            .into()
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
        let mode = self.mode;
        let complement: Vec<u8> = self.data.iter().map(|byte| !byte).collect();

        let mut bytes = self.data.clone();
        bytes.push(u8::from(mode));
        if data_len <= 2 {
            bytes.push(short_actual_crc(producer_identifier, mode, &self.data));
            bytes.push(short_complement_crc(producer_identifier, mode, &complement));
        } else {
            bytes.extend(long_crc(producer_identifier, mode, &self.data).to_le_bytes());
            bytes.extend(&complement);
            bytes.extend(
                long_crc(producer_identifier, mode.complement(), &complement).to_le_bytes(),
            );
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
        let mode = ModeByte::from(bytes[data_len]);

        let time_stamp_at = if data_len <= 2 {
            let complement: Vec<u8> = data.iter().map(|byte| !byte).collect();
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
                    != long_crc(producer_identifier, mode.complement(), complement)
            {
                return Err(Error::Crc);
            }
            if data
                .iter()
                .zip(complement)
                .any(|(byte, inverse)| *inverse != !byte)
            {
                return Err(Error::Complement);
            }
            2 * data_len + 5
        };
        let time_stamp = read_u16(bytes, time_stamp_at);
        if bytes[time_stamp_at + 2] != time_stamp_crc(producer_identifier, mode, time_stamp) {
            return Err(Error::Crc);
        }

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

// ======= Start of AckByte impl ========

impl AckByte {
    /// The byte has an even number of ones
    fn is_parity_even(self) -> bool {
        u8::from(self).count_ones() % 2 == 0
    }

    /// The check byte: the even bits inverted, the odd bits copied
    fn check_byte(self) -> AckCheckByte {
        let pairs = AckCheckByte::from(u8::from(self)).pairs();
        AckCheckByte::new(pairs.map(|pair| BitPair::new(!pair.even(), pair.odd())))
    }
}

// ^^^^^^^^ End of AckByte impl ^^^^^^^^

/// Two neighbouring bits of a byte, the even one first
#[bitsize(2)]
#[derive(FromBits, PartialEq, DebugBits, Copy, Clone)]
struct BitPair {
    even: bool,
    odd: bool,
}

/// The second ack byte of a Time Coordination message, checking the first
#[bitsize(8)]
#[derive(FromBits, PartialEq, DebugBits, Copy, Clone)]
struct AckCheckByte {
    pairs: [BitPair; 4],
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
        let mut ack = AckByte::builder()
            .ping_count_reply(self.ping_count_reply)
            .ping_response(true)
            .parity_even(false)
            .build();
        ack.set_parity_even(!ack.is_parity_even());
        let [time_low, time_high] = self.consumer_time_value.to_le_bytes();
        let [crc_low, crc_high] =
            time_coordination_crc(consumer_identifier, ack, self.consumer_time_value).to_le_bytes();
        [
            u8::from(ack),
            time_low,
            time_high,
            u8::from(ack.check_byte()),
            crc_low,
            crc_high,
        ]
    }

    /// Reads a message from `bytes`, checking its CRC (seeded with `consumer_identifier`), parity
    /// and second ack byte. `None` when it carries no ping response.
    pub fn decode(consumer_identifier: SafetyId, bytes: &[u8]) -> Result<Option<Self>> {
        let &[ack, time_low, time_high, ack_2, crc_low, crc_high] = bytes else {
            return Err(Error::Size(bytes.len()));
        };
        let ack = AckByte::from(ack);
        let consumer_time_value = u16::from_le_bytes([time_low, time_high]);
        if u16::from_le_bytes([crc_low, crc_high])
            != time_coordination_crc(consumer_identifier, ack, consumer_time_value)
        {
            return Err(Error::Crc);
        }
        if !ack.is_parity_even() || AckCheckByte::from(ack_2) != ack.check_byte() {
            return Err(Error::Complement);
        }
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

fn short_actual_crc(producer_identifier: SafetyId, mode: ModeByte, data: &[u8]) -> u8 {
    let mut digest = CRC_S1.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[mode.data_crc_byte()]);
    digest.update(data);
    digest.finalize()
}

/// Seeded with the CRC-S1 seed, like the actual CRC
fn short_complement_crc(producer_identifier: SafetyId, mode: ModeByte, complement: &[u8]) -> u8 {
    let mut digest = CRC_S2.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[mode.complement().data_crc_byte()]);
    digest.update(complement);
    digest.finalize()
}

/// The actual data's CRC with the mode byte, the complement's with the mode byte inverted
fn long_crc(producer_identifier: SafetyId, mode: ModeByte, data: &[u8]) -> u16 {
    let mut digest = CRC_S3.digest_with_initial(producer_identifier.crc_s3_seed());
    digest.update(&[mode.data_crc_byte()]);
    digest.update(data);
    digest.finalize()
}

fn time_stamp_crc(producer_identifier: SafetyId, mode: ModeByte, time_stamp: u16) -> u8 {
    let mut digest = CRC_S1.digest_with_initial(producer_identifier.crc_s1_seed());
    digest.update(&[mode.time_stamp_crc_byte()]);
    digest.update(&time_stamp.to_le_bytes());
    digest.finalize()
}

fn time_coordination_crc(
    consumer_identifier: SafetyId,
    ack: AckByte,
    consumer_time_value: u16,
) -> u16 {
    let mut digest = CRC_S3.digest_with_initial(consumer_identifier.crc_s3_seed());
    digest.update(&[u8::from(ack)]);
    digest.update(&consumer_time_value.to_le_bytes());
    digest.finalize()
}

fn read_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}
