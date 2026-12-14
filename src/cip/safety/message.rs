//! The two messages of a base format safety connection: the data message the producer sends
//! every EPI, and the Time Coordination message the consumer sends back.

use std::io::Cursor;

use bilge::prelude::{BuilderBits, DebugBits, FromBits, bitsize, u2, u3};
use binrw::{BinRead, BinWrite, binrw};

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
#[binrw]
#[brw(little)]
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
#[binrw]
#[brw(little)]
#[br(import(producer_identifier: SafetyId, data_len: usize))]
#[bw(import(producer_identifier: SafetyId))]
#[derive(Debug, PartialEq, Clone)]
pub struct DataMessage {
    #[br(count = data_len)]
    pub data: Vec<u8>,
    pub mode: ModeByte,
    #[br(temp, args(data_len))]
    #[br(assert(crcs.matches(producer_identifier, mode, &data), Error::Crc))]
    #[br(assert(crcs.complements(&data), Error::Complement))]
    #[bw(calc = DataCrcs::new(producer_identifier, *mode, data))]
    crcs: DataCrcs,
    /// When the data was sampled, in 128 µs counts of the consumer's clock
    pub time_stamp: u16,
    #[br(temp)]
    #[br(assert(time_stamp_crc_s1 == time_stamp_crc(producer_identifier, mode, time_stamp), Error::Crc))]
    #[br(assert(mode.is_consistent(), Error::Complement))]
    #[bw(calc = time_stamp_crc(producer_identifier, *mode, *time_stamp))]
    time_stamp_crc_s1: u8,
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
        let mut bytes = Cursor::new(Vec::new());
        self.write_args(&mut bytes, (producer_identifier,))
            .expect("a Vec takes every byte");
        Ok(bytes.into_inner())
    }

    /// Reads a message from `bytes`, checking every CRC (seeded with `producer_identifier`), the
    /// mode byte's redundant bits and the complement of the data
    pub fn decode(producer_identifier: SafetyId, bytes: &[u8]) -> Result<Self> {
        let data_len = match bytes.len() {
            7 | 8 => bytes.len() - 6,
            len if len >= 14 && len % 2 == 0 && (len - 8) / 2 <= MAX_DATA_LEN => (len - 8) / 2,
            len => return Err(Error::Size(len)),
        };
        DataMessage::read_args(&mut Cursor::new(bytes), (producer_identifier, data_len))
            .map_err(failed_check)
    }
}

// ^^^^^^^^ End of DataMessage impl ^^^^^^^^

/// The CRCs of a data message; past 2 bytes of data, the complement of the data between them
#[binrw]
#[brw(little)]
#[br(import(data_len: usize))]
#[derive(Debug, PartialEq, Clone)]
enum DataCrcs {
    #[br(pre_assert(data_len <= 2))]
    Short { actual_crc: u8, complement_crc: u8 },
    Long {
        actual_crc: u16,
        #[br(count = data_len)]
        complement: Vec<u8>,
        complement_crc: u16,
    },
}

// ======= Start of DataCrcs impl ========

impl DataCrcs {
    fn new(producer_identifier: SafetyId, mode: ModeByte, data: &[u8]) -> Self {
        let complement: Vec<u8> = data.iter().map(|byte| !byte).collect();
        if data.len() <= 2 {
            DataCrcs::Short {
                actual_crc: short_actual_crc(producer_identifier, mode, data),
                complement_crc: short_complement_crc(producer_identifier, mode, &complement),
            }
        } else {
            DataCrcs::Long {
                actual_crc: long_crc(producer_identifier, mode, data),
                complement_crc: long_crc(producer_identifier, mode.complement(), &complement),
                complement,
            }
        }
    }

    /// Every CRC matches what it covers: the data, or the complement the message carries
    fn matches(&self, producer_identifier: SafetyId, mode: ModeByte, data: &[u8]) -> bool {
        match self {
            DataCrcs::Short { .. } => *self == DataCrcs::new(producer_identifier, mode, data),
            DataCrcs::Long {
                actual_crc,
                complement,
                complement_crc,
            } => {
                *actual_crc == long_crc(producer_identifier, mode, data)
                    && *complement_crc
                        == long_crc(producer_identifier, mode.complement(), complement)
            }
        }
    }

    /// The complement the message carries inverts every byte of the data
    fn complements(&self, data: &[u8]) -> bool {
        match self {
            DataCrcs::Short { .. } => true,
            DataCrcs::Long { complement, .. } => data
                .iter()
                .zip(complement)
                .all(|(byte, inverse)| *inverse == !byte),
        }
    }
}

// ^^^^^^^^ End of DataCrcs impl ^^^^^^^^

/// The first byte of a Time Coordination message
#[bitsize(8)]
#[binrw]
#[brw(little)]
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
    /// An ack byte with its parity bit set to make the parity even
    fn new_checked(ping_count_reply: u2, ping_response: bool) -> Self {
        let mut ack = AckByte::builder()
            .ping_count_reply(ping_count_reply)
            .ping_response(ping_response)
            .parity_even(false)
            .build();
        ack.set_parity_even(!ack.is_parity_even());
        ack
    }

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
#[binrw]
#[brw(little)]
#[derive(FromBits, PartialEq, DebugBits, Copy, Clone)]
struct AckCheckByte {
    pairs: [BitPair; 4],
}

/// The consumer's answer to a ping count change: its clock when it answered, so the producer
/// can stamp its data in the consumer's time
#[binrw]
#[brw(little, import(consumer_identifier: SafetyId))]
#[derive(Debug, PartialEq, Clone, Copy)]
pub struct TimeCoordination {
    #[br(temp)]
    #[bw(calc = AckByte::new_checked(*ping_count_reply, *ping_response))]
    ack: AckByte,
    /// The ping count this answers
    #[br(calc = ack.ping_count_reply())]
    #[bw(ignore)]
    pub ping_count_reply: u2,
    #[br(calc = ack.ping_response())]
    #[bw(ignore)]
    ping_response: bool,
    /// The consumer's clock when it sent this, in 128 µs counts
    pub consumer_time_value: u16,
    #[br(temp)]
    #[bw(calc = ack.check_byte())]
    ack_check: AckCheckByte,
    #[br(temp)]
    #[br(assert(crc == time_coordination_crc(consumer_identifier, ack, consumer_time_value), Error::Crc))]
    #[br(assert(ack.is_parity_even() && ack_check == ack.check_byte(), Error::Complement))]
    #[bw(calc = time_coordination_crc(consumer_identifier, ack, *consumer_time_value))]
    crc: u16,
}

// ======= Start of TimeCoordination impl ========

impl TimeCoordination {
    /// The answer to the ping count `ping_count_reply`, sent at `consumer_time_value`
    pub fn new(ping_count_reply: u2, consumer_time_value: u16) -> Self {
        TimeCoordination {
            ping_count_reply,
            ping_response: true,
            consumer_time_value,
        }
    }

    /// The message's bytes, its CRC seeded with `consumer_identifier`
    pub fn encode(&self, consumer_identifier: SafetyId) -> [u8; TIME_COORDINATION_LEN] {
        let mut bytes = Cursor::new([0; TIME_COORDINATION_LEN]);
        self.write_args(&mut bytes, (consumer_identifier,))
            .expect("a Time Coordination message is TIME_COORDINATION_LEN bytes");
        bytes.into_inner()
    }

    /// Reads a message from `bytes`, checking its CRC (seeded with `consumer_identifier`), parity
    /// and second ack byte. `None` when it carries no ping response.
    pub fn decode(consumer_identifier: SafetyId, bytes: &[u8]) -> Result<Option<Self>> {
        if bytes.len() != TIME_COORDINATION_LEN {
            return Err(Error::Size(bytes.len()));
        }
        let time_coordination =
            TimeCoordination::read_args(&mut Cursor::new(bytes), (consumer_identifier,))
                .map_err(failed_check)?;
        Ok(time_coordination.ping_response.then_some(time_coordination))
    }
}

// ^^^^^^^^ End of TimeCoordination impl ^^^^^^^^

/// The check a message of the right length failed
fn failed_check(error: binrw::Error) -> Error {
    *error
        .custom_err::<Error>()
        .expect("the length is checked before reading, so only a check can fail")
}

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
