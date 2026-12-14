//! CIP Safety: safety data over a standard connection, checked end to end.
//!
//! A safety connection is opened by a Forward_Open whose connection path ends in a
//! [`segment::SafetyNetworkSegment`], and closed by a plain Forward_Close. Its I/O is transport
//! class 0. Each connection carries safety data in one direction only; the other direction
//! carries the Time Coordination messages the consumer sends back, so a device's safety inputs
//! and outputs are two connections.
//!
//! Every safety packet repeats its data as a complement, carries CRCs seeded with the producer's
//! [`identity::SafetyId`] and a time stamp in 128 µs counts on the consumer's clock. The
//! consumer refuses data whose CRCs, complement or sequence is wrong, or which is older than the
//! connection allows.
//!
//! Nothing here does I/O or reads a clock: the caller passes its 128 µs clock count in and sends
//! the bytes that come out.
//!
//! Supported: the base format, single-cast point-to-point connections, and opens without
//! configuration data, with or without the configuration (SCID) check.
//!
//! Not implemented:
//! * the extended format: rollover count, initial time stamp and rollover value in the open and
//!   its reply, Max_Fault_Number, CRC-S5 data and Time Coordination messages. Connections with an
//!   EPI of 100 ms or more need it.
//! * multicast connections: consumer numbers, Time Correction messages and their connection.
//! * opens that carry configuration data (a data segment before the Safety network segment).
//! * the router format of the Safety network segment.

pub mod consumer;
pub mod crc;
pub mod identity;
pub mod message;
pub mod producer;
pub mod reply;
pub mod segment;

/// Why a safety packet was refused or a safety connection faulted. Every error means the
/// connection must be closed.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Error {
    /// A message of this many bytes, or this much safety data, does not fit the format
    Size(usize),
    /// A CRC does not match: corrupted, or from another connection
    Crc,
    /// A redundant copy or complement does not match the value it repeats
    Complement,
    /// The time stamp went backwards or jumped further than the data may age
    Sequence,
    /// The data is older than the connection allows
    Age,
    /// The other end did not answer in time
    Timeout,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Size(len) => write!(f, "{len} bytes do not fit a safety message"),
            Error::Crc => write!(f, "safety CRC mismatch"),
            Error::Complement => write!(f, "safety complement mismatch"),
            Error::Sequence => write!(f, "safety time stamp out of sequence"),
            Error::Age => write!(f, "safety data too old"),
            Error::Timeout => write!(f, "no Time Coordination in time"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
