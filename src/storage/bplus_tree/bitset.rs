/// A fixed-size bitset of N bits used for prefix and redundant byte compression in B+Tree leaves.
/// Binary serialization matches C++ `std::bitset<N>` layout (LSB-first within each byte).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitSet<const N: usize> {
    bits: u64,
}

impl<const N: usize> BitSet<N> {
    pub const BYTES: usize = N.div_ceil(8);

    const MASK: u64 = if N >= 64 { u64::MAX } else { (1u64 << N) - 1 };

    pub const fn empty() -> Self {
        assert!(N <= 64, "BitSet supports N <= 64");
        Self { bits: 0 }
    }

    pub const fn all_set() -> Self {
        assert!(N <= 64, "BitSet supports N <= 64");
        Self { bits: Self::MASK }
    }

    #[inline]
    pub const fn raw_bits(&self) -> u64 {
        self.bits
    }

    #[inline]
    pub const fn from_raw_bits(bits: u64) -> Self {
        Self {
            bits: bits & Self::MASK,
        }
    }

    #[inline]
    pub fn get(&self, index: usize) -> bool {
        debug_assert!(index < N, "Bit index out of bounds");
        (self.bits & (1u64 << index)) != 0
    }

    #[inline]
    pub fn set(&mut self, index: usize, value: bool) {
        debug_assert!(index < N, "Bit index out of bounds");
        if value {
            self.bits |= 1u64 << index;
        } else {
            self.bits &= !(1u64 << index);
        }
    }

    #[inline]
    pub fn count_ones(&self) -> usize {
        (self.bits & Self::MASK).count_ones() as usize
    }

    pub fn to_bytes(&self, out: &mut [u8]) {
        assert!(out.len() >= Self::BYTES);
        for (i, byte) in out[..Self::BYTES].iter_mut().enumerate() {
            *byte = ((self.bits >> (i * 8)) & 0xFF) as u8;
        }
    }

    pub fn from_bytes(bytes: &[u8]) -> Self {
        assert!(bytes.len() >= Self::BYTES);
        let mut bits = 0u64;
        for (i, &byte) in bytes[..Self::BYTES].iter().enumerate() {
            bits |= (byte as u64) << (i * 8);
        }
        Self {
            bits: bits & Self::MASK,
        }
    }
}

impl<const N: usize> Default for BitSet<N> {
    fn default() -> Self {
        Self::empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bitset_basics() {
        let mut bs = BitSet::<10>::empty();
        assert_eq!(bs.count_ones(), 0);
        assert_eq!(BitSet::<10>::BYTES, 2);

        bs.set(0, true);
        bs.set(9, true);
        assert!(bs.get(0));
        assert!(!bs.get(1));
        assert!(bs.get(9));
        assert_eq!(bs.count_ones(), 2);

        let mut bytes = [0u8; 2];
        bs.to_bytes(&mut bytes);
        // bit 0 is in byte 0 (0x01), bit 9 is in byte 1 (bit 1 of byte 1 = 0x02)
        assert_eq!(bytes[0], 0x01);
        assert_eq!(bytes[1], 0x02);

        let decoded = BitSet::<10>::from_bytes(&bytes);
        assert_eq!(bs, decoded);
    }

    #[test]
    fn test_all_set() {
        let bs = BitSet::<15>::all_set();
        assert_eq!(bs.count_ones(), 15);
        for i in 0..15 {
            assert!(bs.get(i));
        }

        let mut bytes = [0u8; 2];
        bs.to_bytes(&mut bytes);
        // 15 bits: 8 in first byte (0xFF), 7 in second byte (0x7F)
        assert_eq!(bytes[0], 0xFF);
        assert_eq!(bytes[1], 0x7F);

        let decoded = BitSet::<15>::from_bytes(&bytes);
        assert_eq!(bs, decoded);
    }
}
