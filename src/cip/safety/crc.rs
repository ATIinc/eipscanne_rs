//! The five safety CRCs. Each starts from a seed (the PID or CID) rather than its `init`, so use
//! `digest_with_initial`; `init` and `check` are the values that check the parameters.

use crc::{Algorithm, CRC_32_JAMCRC, Crc};

const CRC_S1_ALGORITHM: Algorithm<u8> = Algorithm {
    width: 8,
    poly: 0x37,
    init: 0xFF,
    refin: false,
    refout: false,
    xorout: 0x00,
    check: 0x4C,
    residue: 0x00,
};

const CRC_S2_ALGORITHM: Algorithm<u8> = Algorithm {
    width: 8,
    poly: 0x3B,
    init: 0xFF,
    refin: false,
    refout: false,
    xorout: 0x00,
    check: 0xBF,
    residue: 0x00,
};

const CRC_S3_ALGORITHM: Algorithm<u16> = Algorithm {
    width: 16,
    poly: 0x080F,
    init: 0xFFFF,
    refin: false,
    refout: false,
    xorout: 0x0000,
    check: 0x9516,
    residue: 0x0000,
};

const CRC_S5_ALGORITHM: Algorithm<u32> = Algorithm {
    width: 24,
    poly: 0x5D_6DCB,
    init: 0xFF_FFFF,
    refin: false,
    refout: false,
    xorout: 0x00_0000,
    check: 0xCA_E6B7,
    residue: 0x00_0000,
};

/// 8-bit CRC of the 1 or 2 byte actual data and of the time stamp
pub const CRC_S1: Crc<u8> = Crc::<u8>::new(&CRC_S1_ALGORITHM);
/// 8-bit CRC of the 1 or 2 byte complement data
pub const CRC_S2: Crc<u8> = Crc::<u8>::new(&CRC_S2_ALGORITHM);
/// 16-bit CRC of the 3 to 250 byte data and of the Time Coordination message
pub const CRC_S3: Crc<u16> = Crc::<u16>::new(&CRC_S3_ALGORITHM);
/// 32-bit CRC of the connection parameters and the configuration: the Ethernet CRC-32 without
/// its final inversion
pub const CRC_S4: Crc<u32> = Crc::<u32>::new(&CRC_32_JAMCRC);
/// 24-bit CRC of the extended format
pub const CRC_S5: Crc<u32> = Crc::<u32>::new(&CRC_S5_ALGORITHM);

#[cfg(test)]
mod tests {
    use super::*;

    const CHECK_INPUT: &[u8] = b"123456789";

    #[test]
    fn test_check_values() {
        assert_eq!(CRC_S1.checksum(CHECK_INPUT), 0x4C);
        assert_eq!(CRC_S2.checksum(CHECK_INPUT), 0xBF);
        assert_eq!(CRC_S3.checksum(CHECK_INPUT), 0x9516);
        assert_eq!(CRC_S4.checksum(CHECK_INPUT), 0x340B_C6D9);
        assert_eq!(CRC_S5.checksum(CHECK_INPUT), 0xCA_E6B7);
    }

    #[test]
    fn test_digest_continues_from_a_seed() {
        let (first, second) = CHECK_INPUT.split_at(4);
        let mut digest = CRC_S3.digest_with_initial(CRC_S3.checksum(first));
        digest.update(second);
        assert_eq!(digest.finalize(), 0x9516);
    }
}
