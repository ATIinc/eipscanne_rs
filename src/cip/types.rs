use std::num::TryFromIntError;

use binrw::binrw;
use jiff::civil::{self, DateTime};

// This file contains the basic types used in the CIP protocol
pub type CipOctet = u8; // 8-bit value that indicates particular data type
pub type CipBool = u8; // Boolean data type
pub type CipByte = u8; // 8-bit unsigned integer
pub type CipWord = u16; // 16-bit unsigned integer
pub type CipDword = u32; // 32-bit unsigned integer
pub type CipUsint = u8; // 8-bit unsigned integer
pub type CipUint = u16; // 16-bit unsigned integer
pub type CipUdint = u32; // 32-bit unsigned integer
pub type CipSint = i8; // 8-bit signed integer
pub type CipInt = i16; // 16-bit signed integer
pub type CipDint = i32; // 32-bit signed integer
pub type CipReal = f32; // 32-bit IEEE 754 floating point
pub type CipLreal = f64; // 64-bit IEEE 754 floating point
pub type CipLword = u64; // 64-bit unsigned integer
pub type CipLint = i64; // 64-bit signed integer
pub type CipUlint = u64; // 64-bit unsigned integer

#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq)]
pub struct CipRevision {
    pub major_revision: CipUsint,
    pub minor_revision: CipUsint,
}

#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq)]
pub struct CipShortString {
    pub length: CipUsint,

    #[br(count = length)]
    pub value: Vec<CipUsint>,
}

// ======= Start of CipShortString impl ========

impl From<String> for CipShortString {
    fn from(string_val: String) -> Self {
        CipShortString {
            length: string_val.len() as CipUsint,
            value: string_val.as_bytes().to_vec(),
        }
    }
}

impl From<CipShortString> for String {
    fn from(short_string_val: CipShortString) -> Self {
        // TODO: Determine whether the converted string matches the length of the short_string
        String::from_utf8_lossy(&short_string_val.value).to_string()
    }
}

// ^^^^^^^ End of CipShortString impl ^^^^^^^^

/// DATE_AND_TIME: a point in time as milliseconds since midnight and days since 1972-01-01
#[binrw]
#[brw(little)]
#[derive(Debug, PartialEq, Clone, Copy, Default)]
pub struct CipDateAndTime {
    pub time_of_day: CipUdint,
    pub date: CipUint,
}

// ======= Start of CipDateAndTime impl ========

/// Day 0 of `CipDateAndTime::date`
const CIP_DATE_EPOCH: civil::Date = civil::date(1972, 1, 1);

impl TryFrom<DateTime> for CipDateAndTime {
    /// The date is before 1972-01-01 or more than 65535 days after it
    type Error = TryFromIntError;

    fn try_from(date_time: DateTime) -> Result<Self, Self::Error> {
        let time = date_time.time();
        let time_of_day = u32::from(time.hour().unsigned_abs()) * 3_600_000
            + u32::from(time.minute().unsigned_abs()) * 60_000
            + u32::from(time.second().unsigned_abs()) * 1000
            + u32::from(time.millisecond().unsigned_abs());
        let days = (date_time.date() - CIP_DATE_EPOCH).get_days();
        Ok(CipDateAndTime {
            time_of_day,
            date: CipUint::try_from(days)?,
        })
    }
}

// ^^^^^^^ End of CipDateAndTime impl ^^^^^^^^
