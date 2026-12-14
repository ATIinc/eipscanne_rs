//! The five safety CRCs. Each takes the register's starting value (`preset`) and the bytes, so
//! a CRC can be continued over several fields by passing the previous result as the preset.

const CRC_S1_POLYNOMIAL: u8 = 0x37;
const CRC_S2_POLYNOMIAL: u8 = 0x3B;
const CRC_S3_POLYNOMIAL: u16 = 0x080F;
/// CRC-S4 is the Ethernet CRC-32, processed least significant bit first
const CRC_S4_REFLECTED_POLYNOMIAL: u32 = 0xEDB8_8320;
const CRC_S5_POLYNOMIAL: u32 = 0x5D_6DCB;
const CRC_S5_MASK: u32 = 0xFF_FFFF;

/// 8-bit CRC of the 1 or 2 byte actual data and of the time stamp
pub fn crc_s1(preset: u8, bytes: &[u8]) -> u8 {
    crc8(CRC_S1_POLYNOMIAL, preset, bytes)
}

/// 8-bit CRC of the 1 or 2 byte complement data
pub fn crc_s2(preset: u8, bytes: &[u8]) -> u8 {
    crc8(CRC_S2_POLYNOMIAL, preset, bytes)
}

/// 16-bit CRC of the 3 to 250 byte data and of the Time Coordination message
pub fn crc_s3(preset: u16, bytes: &[u8]) -> u16 {
    bytes.iter().fold(preset, |mut crc, &byte| {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ CRC_S3_POLYNOMIAL
            } else {
                crc << 1
            };
        }
        crc
    })
}

/// 32-bit CRC of the connection parameters and the configuration
pub fn crc_s4(preset: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(preset, |mut crc, &byte| {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ CRC_S4_REFLECTED_POLYNOMIAL
            } else {
                crc >> 1
            };
        }
        crc
    })
}

/// 24-bit CRC of the extended format; the top byte of the result is always 0
pub fn crc_s5(preset: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(preset & CRC_S5_MASK, |mut crc, &byte| {
        crc ^= u32::from(byte) << 16;
        for _ in 0..8 {
            crc = if crc & 0x80_0000 != 0 {
                (crc << 1) ^ CRC_S5_POLYNOMIAL
            } else {
                crc << 1
            };
        }
        crc & CRC_S5_MASK
    })
}

fn crc8(polynomial: u8, preset: u8, bytes: &[u8]) -> u8 {
    bytes.iter().fold(preset, |mut crc, &byte| {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ polynomial
            } else {
                crc << 1
            };
        }
        crc
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHECK_INPUT: &[u8] = b"123456789";

    #[test]
    fn test_check_values() {
        assert_eq!(crc_s1(0xFF, CHECK_INPUT), 0x4C);
        assert_eq!(crc_s2(0xFF, CHECK_INPUT), 0xBF);
        assert_eq!(crc_s3(0xFFFF, CHECK_INPUT), 0x9516);
        assert_eq!(crc_s4(0xFFFF_FFFF, CHECK_INPUT), 0x340B_C6D9);
    }

    #[test]
    fn test_crc_continues_over_split_input() {
        let (first, second) = CHECK_INPUT.split_at(4);
        assert_eq!(crc_s3(crc_s3(0xFFFF, first), second), 0x9516);
        assert_eq!(
            crc_s5(crc_s5(0xFF_FFFF, first), second),
            crc_s5(0xFF_FFFF, CHECK_INPUT)
        );
    }
}
