//! Byte-level encoding of the base format (docs/FORMAT.md §1): varints,
//! length-prefixed strings, bounded reads.

use super::StoreError;

/// Appends a LEB128 varint.
pub fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Appends a length-prefixed string.
pub fn put_str(out: &mut Vec<u8>, s: &str) {
    put_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// Cursor over a byte slice with checked reads.
pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    /// Starts at the beginning of `data`.
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// True when all bytes were read.
    pub const fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// Reads `n` bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], StoreError> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.data.len())
            .ok_or_else(|| StoreError::corrupt("truncated record"))?;
        let s = self.data.get(self.pos..end).unwrap_or_default();
        self.pos = end;
        Ok(s)
    }

    /// Reads one byte.
    pub fn u8(&mut self) -> Result<u8, StoreError> {
        Ok(self.bytes(1)?.first().copied().unwrap_or(0))
    }

    /// Reads a little-endian `u16`.
    pub fn u16(&mut self) -> Result<u16, StoreError> {
        let b = self.bytes(2)?;
        Ok(u16::from_le_bytes([
            b.first().copied().unwrap_or(0),
            b.get(1).copied().unwrap_or(0),
        ]))
    }

    /// Reads a little-endian `u32`.
    pub fn u32(&mut self) -> Result<u32, StoreError> {
        let mut a = [0_u8; 4];
        a.copy_from_slice(self.bytes(4)?);
        Ok(u32::from_le_bytes(a))
    }

    /// Reads a little-endian `u64`.
    pub fn u64(&mut self) -> Result<u64, StoreError> {
        let mut a = [0_u8; 8];
        a.copy_from_slice(self.bytes(8)?);
        Ok(u64::from_le_bytes(a))
    }

    /// Reads a LEB128 varint (at most 10 bytes, 64 bits).
    pub fn varint(&mut self) -> Result<u64, StoreError> {
        let mut v = 0_u64;
        for i in 0..10_u32 {
            let b = self.u8()?;
            let chunk = u64::from(b & 0x7F);
            let shift = i.saturating_mul(7);
            if shift == 63 && chunk > 1 {
                return Err(StoreError::corrupt("varint overflow"));
            }
            v |= chunk << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(StoreError::corrupt("varint too long"))
    }

    /// Reads a varint used as a length, bounded by the remaining bytes.
    pub fn len(&mut self) -> Result<usize, StoreError> {
        let n = usize::try_from(self.varint()?).unwrap_or(usize::MAX);
        if n > self.data.len().saturating_sub(self.pos) {
            return Err(StoreError::corrupt("length beyond record"));
        }
        Ok(n)
    }

    /// Reads a length-prefixed UTF-8 string.
    pub fn str(&mut self) -> Result<String, StoreError> {
        let n = self.len()?;
        String::from_utf8(self.bytes(n)?.to_vec()).map_err(|_| StoreError::corrupt("invalid UTF-8"))
    }
}

/// XXH3-64 checksum (seed 0).
#[must_use]
pub fn checksum(bytes: &[u8]) -> u64 {
    twox_hash::XxHash3_64::oneshot(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints_round_trip_and_reject_overflow() {
        for v in [0, 1, 127, 128, 300, u64::from(u32::MAX), 1 << 40, u64::MAX] {
            let mut b = Vec::new();
            put_varint(&mut b, v);
            assert_eq!(Cursor::new(&b).varint().unwrap(), v);
        }
        let too_big = [0xFF_u8; 9]
            .iter()
            .copied()
            .chain([0x02])
            .collect::<Vec<_>>();
        assert!(Cursor::new(&too_big).varint().is_err());
        assert!(Cursor::new(&[0x80; 11]).varint().is_err());
        assert!(Cursor::new(&[0x80]).varint().is_err());
        let mut s = Vec::new();
        put_str(&mut s, "Çağrı");
        assert_eq!(Cursor::new(&s).str().unwrap(), "Çağrı");
        assert!(Cursor::new(&[5, b'a']).str().is_err());
    }
}
