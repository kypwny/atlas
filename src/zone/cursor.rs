//! Shared bounds-checked, zero-panic binary cursor for zone images and binary records.
//!
//! Provides one reusable primitive layer so zone readers and walkers avoid duplicating
//! unchecked indexing (`b[o..o+4]`) or ad-hoc alignment/string helpers.

/// Byte order of a binary stream or zone format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Endian {
    Little,
    Big,
}

/// Strongly typed byte offset inside a zone image or binary record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ZoneOffset(pub usize);

impl ZoneOffset {
    #[must_use]
    pub const fn add(self, delta: usize) -> Self {
        Self(self.0.saturating_add(delta))
    }

    #[must_use]
    pub const fn align_up(self, alignment: usize) -> Self {
        Self(align_up(self.0, alignment))
    }
}

/// Aligns `offset` up to the next multiple of `alignment` (power of two expected; 0/1 is a no-op).
#[must_use]
pub const fn align_up(offset: usize, alignment: usize) -> usize {
    if alignment <= 1 {
        return offset;
    }
    let mask = alignment - 1;
    match offset.checked_add(mask) {
        Some(v) => v & !mask,
        None => offset,
    }
}

/// Reads a little-endian `u16` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes(slice.try_into().ok()?))
}

/// Reads a little-endian `u32` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(slice.try_into().ok()?))
}

/// Reads a little-endian `i32` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn le_i32(bytes: &[u8], offset: usize) -> Option<i32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(i32::from_le_bytes(slice.try_into().ok()?))
}

/// Reads a little-endian `u64` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn le_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes(slice.try_into().ok()?))
}

/// Reads a little-endian `f32` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn le_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    Some(f32::from_bits(le_u32(bytes, offset)?))
}

/// Reads a big-endian `u16` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn be_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_be_bytes(slice.try_into().ok()?))
}

/// Reads a big-endian `u32` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn be_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_be_bytes(slice.try_into().ok()?))
}

/// Reads a big-endian `u64` at `offset`, returning `None` if out of bounds.
#[must_use]
pub fn be_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_be_bytes(slice.try_into().ok()?))
}

/// Reads a NUL-terminated string starting at `offset` (lossy UTF-8), returning `None` if unterminated or OOB.
#[must_use]
pub fn read_cstr(bytes: &[u8], offset: usize) -> Option<String> {
    let tail = bytes.get(offset..)?;
    let nul = tail.iter().position(|&b| b == 0)?;
    Some(String::from_utf8_lossy(tail.get(..nul)?).into_owned())
}

/// Read-only, bounds-checked byte view parameterized by endianness.
#[derive(Clone, Copy, Debug)]
pub struct BinView<'a> {
    bytes: &'a [u8],
    endian: Endian,
}

impl<'a> BinView<'a> {
    #[must_use]
    pub const fn new(bytes: &'a [u8], endian: Endian) -> Self {
        Self { bytes, endian }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.bytes.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    #[must_use]
    pub fn slice(&self, offset: usize, len: usize) -> Option<&'a [u8]> {
        self.bytes.get(offset..offset.checked_add(len)?)
    }

    #[must_use]
    pub fn u8(&self, offset: usize) -> Option<u8> {
        self.bytes.get(offset).copied()
    }

    #[must_use]
    pub fn u16(&self, offset: usize) -> Option<u16> {
        match self.endian {
            Endian::Little => le_u16(self.bytes, offset),
            Endian::Big => be_u16(self.bytes, offset),
        }
    }

    #[must_use]
    pub fn u32(&self, offset: usize) -> Option<u32> {
        match self.endian {
            Endian::Little => le_u32(self.bytes, offset),
            Endian::Big => be_u32(self.bytes, offset),
        }
    }

    #[must_use]
    pub fn i32(&self, offset: usize) -> Option<i32> {
        self.u32(offset).map(|v| v as i32)
    }

    #[must_use]
    pub fn u64(&self, offset: usize) -> Option<u64> {
        match self.endian {
            Endian::Little => le_u64(self.bytes, offset),
            Endian::Big => be_u64(self.bytes, offset),
        }
    }

    #[must_use]
    pub fn f32(&self, offset: usize) -> Option<f32> {
        self.u32(offset).map(f32::from_bits)
    }

    #[must_use]
    pub fn cstr(&self, offset: usize) -> Option<String> {
        read_cstr(self.bytes, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_checked_reads_never_panic() {
        let data = [0x01, 0x02, 0x03];
        assert_eq!(le_u32(&data, 0), None);
        assert_eq!(le_u32(&data, usize::MAX), None);
        assert_eq!(be_u64(&data, 0), None);
        assert_eq!(le_f32(&data, 1), None);
        assert_eq!(read_cstr(&data, 0), None);
        assert_eq!(read_cstr(&data, 99), None);
    }

    #[test]
    fn reads_little_and_big_endian_values_and_cstrs() {
        let data = [0x78, 0x56, 0x34, 0x12, b'o', b'k', 0];
        let le = BinView::new(&data, Endian::Little);
        let be = BinView::new(&data, Endian::Big);
        assert_eq!(le.u32(0), Some(0x1234_5678));
        assert_eq!(be.u32(0), Some(0x7856_3412));
        assert_eq!(le.cstr(4), Some("ok".to_string()));
        assert_eq!(align_up(5, 4), 8);
        assert_eq!(align_up(8, 4), 8);
        assert_eq!(align_up(usize::MAX, 4), usize::MAX);
    }
}
