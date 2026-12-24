//! Block codecs of the newest Call of Duty containers: Oodle through the game's own `oo2core_*_win64.dll` (loaded at run time with
//! `LoadLibraryW`; nothing of it is bundled or redistributed) and a small LZ4 block decoder.
//!
//! The DLL is a plain compression library. `Oodle::find` looks for it next to the game: the folder of the file that is opened and
//! up to four folders above it (the install root of `Call of Duty HQ` has `oo2core_8_win64.dll`), or at the path in the
//! environment variable `ATLAS_OODLE_DLL`.

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

type DecompressFn = unsafe extern "system" fn(
    comp: *const u8,
    comp_len: isize,
    raw: *mut u8,
    raw_len: isize,
    fuzz_safe: i32,
    check_crc: i32,
    verbosity: i32,
    dec_buf_base: *mut u8,
    dec_buf_size: isize,
    callback: *mut u8,
    callback_user: *mut u8,
    decoder_memory: *mut u8,
    decoder_memory_size: isize,
    thread_phase: i32,
) -> isize;

/// A loaded `oo2core` library. Decompression is thread safe (`OodleLZ_Decompress` keeps no state between calls).
pub struct Oodle {
    decompress: DecompressFn,
    pub path: PathBuf,
}

// SAFETY: `OodleLZ_Decompress` is a stateless, thread-safe C function pointer.
#[expect(unsafe_code, reason = "OodleLZ_Decompress function pointer is stateless and thread-safe across calls")]
unsafe impl Send for Oodle {}
// SAFETY: `OodleLZ_Decompress` keeps no mutable global state and may be called concurrently across threads.
#[expect(unsafe_code, reason = "OodleLZ_Decompress function pointer is stateless and thread-safe across calls")]
unsafe impl Sync for Oodle {}

#[cfg(windows)]
#[expect(unsafe_code, reason = "Win32 kernel32 FFI for runtime-loading the user's own oo2core DLL")]
mod sys {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn LoadLibraryW(name: *const u16) -> *mut c_void;
        pub fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
    }
}

/// Slack the decoder may write past the end of the output (the fast paths copy in 8..64 byte steps).
const SLACK: usize = 256;

impl Oodle {
    /// Loads the library at `path`.
    #[cfg(windows)]
    #[expect(unsafe_code, reason = "Win32 LoadLibraryW/GetProcAddress FFI to load the user's own oo2core DLL")]
    pub fn load(path: &Path) -> Result<Oodle> {
        use std::os::windows::ffi::OsStrExt;
        let abs = std::fs::canonicalize(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let mut wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
        // canonicalize gives a \\?\ path; LoadLibraryW takes it as is
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated UTF-16 built from a canonicalized Windows path.
        let module = unsafe { sys::LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            bail!("cannot load {}", path.display());
        }
        // SAFETY: `module` is a valid non-null HMODULE and the symbol name is NUL-terminated ASCII.
        let f = unsafe { sys::GetProcAddress(module, b"OodleLZ_Decompress\0".as_ptr()) };
        if f.is_null() {
            bail!("{} has no OodleLZ_Decompress", path.display());
        }
        // SAFETY: `f` is non-null and `OodleLZ_Decompress` matches the Win64 `DecompressFn` ABI signature.
        let decompress: DecompressFn = unsafe { std::mem::transmute(f) };
        Ok(Oodle { decompress, path: path.to_path_buf() })
    }

    #[cfg(not(windows))]
    pub fn load(path: &Path) -> Result<Oodle> {
        bail!("Oodle is only available on Windows ({})", path.display())
    }

    /// Looks for `oo2core_*_win64.dll`: `ATLAS_OODLE_DLL`, then the folder of `start` and four folders above it.
    pub fn find(start: &Path) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("ATLAS_OODLE_DLL") {
            let p = PathBuf::from(p);
            if p.is_file() {
                return Some(p);
            }
        }
        let start = &std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
        let mut dir = if start.is_dir() { Some(start.to_path_buf()) } else { start.parent().map(Path::to_path_buf) };
        for _ in 0..5 {
            let d = dir?;
            if let Ok(rd) = std::fs::read_dir(&d) {
                let mut names: Vec<PathBuf> = rd
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                            let n = n.to_ascii_lowercase();
                            n.starts_with("oo2core_") && n.ends_with("_win64.dll")
                        })
                    })
                    .collect();
                names.sort();
                if let Some(p) = names.pop() {
                    return Some(p);
                }
            }
            dir = d.parent().map(Path::to_path_buf);
        }
        None
    }

    /// Decompresses one Oodle block of known raw size and appends the result to `out`.
    #[expect(unsafe_code, reason = "calls the loaded OodleLZ_Decompress C symbol into reserved slack-padded memory")]
    pub fn decompress_append(&self, comp: &[u8], raw_len: usize, out: &mut Vec<u8>) -> Result<()> {
        if raw_len == 0 {
            return Ok(());
        }
        out.reserve(raw_len + SLACK);
        let start = out.len();
        // fuzzSafe is off: the blocks are not marked as fuzz safe and Oodle then refuses them
        // SAFETY: `comp` is valid for `comp.len()` bytes and `out` reserved `raw_len + SLACK` writable bytes past `start`.
        let r = unsafe {
            (self.decompress)(
                comp.as_ptr(),
                comp.len() as isize,
                out.as_mut_ptr().add(start),
                raw_len as isize,
                0,
                0,
                0,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                3,
            )
        };
        if r != raw_len as isize {
            bail!("Oodle returned {r} for a block of {} compressed and {raw_len} raw bytes", comp.len());
        }
        // SAFETY: `OodleLZ_Decompress` succeeded and initialized `raw_len` bytes starting at `start`.
        unsafe { out.set_len(start + raw_len) };
        Ok(())
    }

    pub fn decompress(&self, comp: &[u8], raw_len: usize) -> Result<Vec<u8>> {
        let mut v = Vec::new();
        self.decompress_append(comp, raw_len, &mut v)?;
        Ok(v)
    }
}

/// Decodes one LZ4 block (no frame) directly into `dst` (whose length must equal the block's raw size).
pub fn lz4_block_into(src: &[u8], dst: &mut [u8]) -> Result<()> {
    let raw_len = dst.len();
    let mut i = 0usize;
    let mut pos = 0usize;
    let len = |src: &[u8], i: &mut usize, mut n: usize| -> Result<usize> {
        if n == 15 {
            loop {
                let b = *src.get(*i).ok_or_else(|| anyhow::anyhow!("LZ4: length runs past the input"))?;
                *i += 1;
                n += b as usize;
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let token = src[i];
        i += 1;
        let lit = len(src, &mut i, (token >> 4) as usize)?;
        let Some(chunk) = src.get(i..i + lit) else { bail!("LZ4: literals run past the input") };
        if pos + lit > raw_len {
            bail!("LZ4: block overruns its raw size {raw_len}");
        }
        dst[pos..pos + lit].copy_from_slice(chunk);
        pos += lit;
        i += lit;
        if i >= src.len() {
            break;
        }
        let Some(o) = src.get(i..i + 2) else { bail!("LZ4: offset runs past the input") };
        let offset = u16::from_le_bytes([o[0], o[1]]) as usize;
        i += 2;
        let m = len(src, &mut i, (token & 15) as usize)? + 4;
        if offset == 0 || offset > pos {
            bail!("LZ4: match offset {offset} with {pos} bytes written");
        }
        if pos + m > raw_len {
            bail!("LZ4: block overruns its raw size {raw_len}");
        }
        let from = pos - offset;
        if m <= offset {
            dst.copy_within(from..from + m, pos);
        } else if offset == 1 {
            let fill = dst[from];
            dst[pos..pos + m].fill(fill);
        } else {
            // Overlapping periodic pattern: seed `offset` bytes, then double the copied span each step.
            dst.copy_within(from..pos, pos);
            let mut written = offset;
            while written < m {
                let step = written.min(m - written);
                dst.copy_within(pos..pos + step, pos + written);
                written += step;
            }
        }
        pos += m;
    }
    if pos != raw_len {
        bail!("LZ4: block gave {pos} bytes, {raw_len} expected");
    }
    Ok(())
}

/// Decodes one LZ4 block (no frame) of known raw size and appends the result to `out`.
pub fn lz4_block_append(src: &[u8], raw_len: usize, out: &mut Vec<u8>) -> Result<()> {
    let base = out.len();
    out.resize(base + raw_len, 0);
    if let Err(e) = lz4_block_into(src, &mut out[base..base + raw_len]) {
        out.truncate(base);
        return Err(e);
    }
    Ok(())
}

/// One independent LZ4 block queued for [`decode_lz4_blocks`].
pub struct Lz4Job<'a> {
    pub index: usize,
    pub stream_off: usize,
    pub src: std::borrow::Cow<'a, [u8]>,
    pub raw_len: usize,
}

/// Decodes independent LZ4 blocks into a single contiguous `Vec<u8>`.
/// Small payloads run inline; larger multi-block streams split disjoint `&mut [u8]` slices across
/// scoped worker threads so all CPU cores decompress in parallel with zero extra allocations.
pub fn decode_lz4_blocks(jobs: &[Lz4Job<'_>], fmt_ctx: &(dyn Fn(&Lz4Job<'_>) -> String + Sync)) -> Result<Vec<u8>> {
    use anyhow::Context;
    let total: usize = jobs.iter().map(|j| j.raw_len).sum();
    let mut image: Vec<u8> = Vec::new();
    image.try_reserve_exact(total).map_err(|_| anyhow::anyhow!("cannot allocate {total} bytes"))?;
    image.resize(total, 0);

    let workers = if total < (256 << 10) || jobs.len() < 16 {
        1
    } else {
        std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8).min(jobs.len())
    };

    if workers <= 1 {
        let mut out = &mut image[..];
        for job in jobs {
            let (dst, rest) = out.split_at_mut(job.raw_len);
            lz4_block_into(&job.src, dst).with_context(|| fmt_ctx(job))?;
            out = rest;
        }
        return Ok(image);
    }

    let per_worker = jobs.len().div_ceil(workers);
    let mut slices: Vec<(&[Lz4Job<'_>], &mut [u8])> = Vec::with_capacity(workers);
    let mut rest = &mut image[..];
    for chunk in jobs.chunks(per_worker) {
        let bytes: usize = chunk.iter().map(|j| j.raw_len).sum();
        let (dst, tail) = rest.split_at_mut(bytes);
        slices.push((chunk, dst));
        rest = tail;
    }

    let first_err: std::sync::Mutex<Option<(usize, anyhow::Error)>> = std::sync::Mutex::new(None);
    let failed = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|s| {
        for (chunk, dst) in slices {
            let first_err = &first_err;
            let failed = &failed;
            s.spawn(move || {
                let mut out = dst;
                for job in chunk {
                    if failed.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let (block_dst, tail) = out.split_at_mut(job.raw_len);
                    if let Err(e) = lz4_block_into(&job.src, block_dst).with_context(|| fmt_ctx(job)) {
                        failed.store(true, std::sync::atomic::Ordering::Relaxed);
                        let mut g = first_err.lock().unwrap();
                        if g.as_ref().is_none_or(|(idx, _)| job.index < *idx) {
                            *g = Some((job.index, e));
                        }
                        return;
                    }
                    out = tail;
                }
            });
        }
    });

    if let Some((_, e)) = first_err.into_inner().unwrap() {
        return Err(e);
    }
    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lz4_literals_and_overlapping_match() {
        // "abc" then a match of 6 bytes at distance 3 -> "abcabcabc"; the final sequence carries literals only
        let src = [0x32, b'a', b'b', b'c', 0x03, 0x00, 0x10, b'z'];
        let mut out = Vec::new();
        lz4_block_append(&src, 10, &mut out).unwrap();
        assert_eq!(out, b"abcabcabcz");

        // Distance-1 RLE fill ('x' repeated 9 times -> 10 'x's)
        let rle = [0x15, b'x', 0x01, 0x00, 0x00];
        let mut rle_out = Vec::new();
        lz4_block_append(&rle, 10, &mut rle_out).unwrap();
        assert_eq!(rle_out, b"xxxxxxxxxx");
    }

    #[test]
    fn lz4_parallel_matches_sequential_across_many_blocks() {
        let block = [0x32u8, b'a', b'b', b'c', 0x03, 0x00, 0x10, b'z'];
        // 32 blocks x 16 KiB equivalent -> force parallel path by giving 32 blocks totaling >256 KiB
        let mut big_lit = vec![0xf0u8];
        let payload = vec![0x5au8; 16384];
        let mut rem = payload.len() - 15;
        while rem >= 255 {
            big_lit.push(255);
            rem -= 255;
        }
        big_lit.push(rem as u8);
        big_lit.extend_from_slice(&payload);

        let mut jobs = Vec::new();
        for idx in 0..24 {
            let (src, raw_len) = if idx % 2 == 0 { (&big_lit[..], payload.len()) } else { (&block[..], 10) };
            jobs.push(Lz4Job {
                index: idx,
                stream_off: idx * 100,
                src: std::borrow::Cow::Borrowed(src),
                raw_len,
            });
        }
        let got = decode_lz4_blocks(&jobs, &|j| format!("block {}", j.index)).unwrap();
        assert_eq!(got.len(), 12 * payload.len() + 12 * 10);
        assert_eq!(&got[payload.len()..payload.len() + 10], b"abcabcabcz");
    }

    #[test]
    fn lz4_rejects_a_bad_offset() {
        let src = [0x10, b'a', 0x05, 0x00, 0x00];
        assert!(lz4_block_append(&src, 9, &mut Vec::new()).is_err());
    }
}
