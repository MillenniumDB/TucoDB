#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingId {
    values: Vec<u8>,
}

impl BindingId {
    pub fn new(size: usize) -> Self {
        Self {
            values: vec![0u8; size],
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.values
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.values
    }

    #[inline]
    pub fn read6(&self, pos: usize) -> u64 {
        let b = &self.values[pos..pos + 6];
        ((b[0] as u64) << 40)
            | ((b[1] as u64) << 32)
            | ((b[2] as u64) << 24)
            | ((b[3] as u64) << 16)
            | ((b[4] as u64) << 8)
            | (b[5] as u64)
    }

    #[inline]
    pub fn write6(&mut self, pos: usize, val: u64) {
        let b = &mut self.values[pos..pos + 6];
        b[0] = ((val >> 40) & 0xFF) as u8;
        b[1] = ((val >> 32) & 0xFF) as u8;
        b[2] = ((val >> 24) & 0xFF) as u8;
        b[3] = ((val >> 16) & 0xFF) as u8;
        b[4] = ((val >> 8) & 0xFF) as u8;
        b[5] = (val & 0xFF) as u8;
    }

    #[inline]
    pub fn read4(&self, pos: usize) -> u32 {
        let b = &self.values[pos..pos + 4];
        ((b[0] as u32) << 24) | ((b[1] as u32) << 16) | ((b[2] as u32) << 8) | (b[3] as u32)
    }

    #[inline]
    pub fn write4(&mut self, pos: usize, val: u32) {
        let b = &mut self.values[pos..pos + 4];
        b[0] = ((val >> 24) & 0xFF) as u8;
        b[1] = ((val >> 16) & 0xFF) as u8;
        b[2] = ((val >> 8) & 0xFF) as u8;
        b[3] = (val & 0xFF) as u8;
    }

    #[inline]
    pub fn read_bytes<const M: usize>(&self, pos: usize) -> [u8; M] {
        let mut out = [0u8; M];
        out.copy_from_slice(&self.values[pos..pos + M]);
        out
    }

    #[inline]
    pub fn write_bytes<const M: usize>(&mut self, pos: usize, bytes: &[u8; M]) {
        self.values[pos..pos + M].copy_from_slice(bytes);
    }

    #[inline]
    pub fn fill_zeros(&mut self, pos: usize, len: usize) {
        self.values[pos..pos + len].fill(0);
    }
}
