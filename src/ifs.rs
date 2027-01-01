//! Call of Duty Online `.ifs` archives (3.19 and later), read through the game's own `IFS2.dll`.
//!
//! Since version 1.2.1.12 the game keeps its fastfiles and loose files (images, models, sounds) in `.ifs` archives under
//! `IIPS/IIPSDownload`. This program does not read that format itself and ships none of the game's code: it starts the
//! small 32-bit helper in `tools/ifs_helper`, which loads the installation's own `IIPS/IFS2.dll` and asks it for file
//! lists and file contents, the same calls Maurice Heumann's MIT-licensed `ifs-tool` makes. The helper is built with
//! `cargo build --release --target i686-pc-windows-msvc` inside `tools/ifs_helper` and found next to the program, in that
//! build folder, or through the `CODOL_IFS_HELPER` environment variable. Without the helper (or on a build without an
//! `IIPS` folder) nothing changes: the archives are simply not listed.
//!
//! What the DLL hands back is the archive's content as stored. Zones (`ff_*.ifs`) come back plain. The loose files
//! (`main\...` images, models, sounds) carry a second layer that the game removes itself, and so does this program: each
//! file is `body + u32 trailer`; the body is cut into 0x8000-byte chunks, each decrypted with AES-192 in counter mode
//! (big-endian counter, a fresh IV per chunk made of the file name's CRC, the trailer, the chunk offset and its length,
//! all little-endian u32), and the result is zlib-compressed. The AES key is the game's own, recovered at run time from the
//! executable in the installation (an RSA blob decrypted with the client key the fastfile reader already uses); nothing
//! key-related is stored in this repository. The layer was worked out from the client's own code and checked on every
//! image and model of the archives.

/// The AES-192 key of the loose-file layer.
pub struct LooseKey {
    cipher: Aes192,
}

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    })
}

/// CRC-32 table update over the base name seeded with the complement of its length (not zlib's CRC).
fn name_crc(base: &str) -> u32 {
    let t = crc_table();
    let mut v = !(base.len() as u32);
    for b in base.bytes() {
        v = t[((v ^ b as u32) & 0xFF) as usize] ^ (v >> 8);
    }
    !v
}

/// AES in counter mode with the counter incremented as a big-endian 128-bit integer (in-place XOR).
fn ctr_be_in_place(cipher: &Aes192, iv: [u8; 16], buf: &mut [u8]) {
    let mut counter = u128::from_be_bytes(iv);
    for chunk in buf.chunks_mut(16) {
        let mut block = Block::<Aes192>::from(counter.to_be_bytes());
        cipher.encrypt_block(&mut block);
        for (dst, &ks) in chunk.iter_mut().zip(block.iter()) {
            *dst ^= ks;
        }
        counter = counter.wrapping_add(1);
    }
}

/// AES in counter mode with the counter incremented as a big-endian 128-bit integer.
fn ctr_be(cipher: &Aes192, iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    ctr_be_in_place(cipher, iv, &mut out);
    out
}

impl LooseKey {
    /// A key given directly (24 bytes); used by tests.
    pub fn from_aes_key(key: &[u8]) -> Result<LooseKey> {
        Ok(LooseKey {
            cipher: Aes192::new_from_slice(key)
                .map_err(|_| anyhow::anyhow!("an AES-192 key is 24 bytes"))?,
        })
    }

    /// Recovers the key from an executable of the installation: the client RSA key is found by hash, the 256-byte blob
    /// sits a fixed distance before it in the builds seen (or is searched for near it), and decrypts to the AES key.
    pub fn from_exe(path: &Path) -> Result<LooseKey> {
        let rsa = ArchiveKey::load(path)?;
        let data = std::fs::read(path)?;
        let at = fastfile::der_offset(&data).context("no client key in the executable")?;
        let try_at = |o: usize| -> Option<Aes192> {
            let blob = data.get(o..o + 256)?;
            let key = rsa.key.decrypt(Oaep::<Sha256>::new(), blob).ok()?;
            (key.len() == 24)
                .then(|| Aes192::new_from_slice(&key).ok())
                .flatten()
        };
        let guess = at.checked_sub(0x2DA8).and_then(try_at);
        let cipher = guess
            .or_else(|| (at.saturating_sub(0x8000)..at).step_by(4).find_map(try_at))
            .context("the loose-file key blob was not found near the client key")?;
        Ok(LooseKey { cipher })
    }

    /// Finds an executable in the installation folder that carries the key.
    pub fn find(root: &Path) -> Option<LooseKey> {
        let mut exes: Vec<PathBuf> = std::fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
            .collect();
        exes.sort_by_key(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(u64::MAX));
        exes.iter().find_map(|p| LooseKey::from_exe(p).ok())
    }

    /// Removes the protection layer from a loose file as the archive hands it out. `base` is the file's name without folders.
    pub fn decode(&self, base: &str, stored: &[u8]) -> Result<Vec<u8>> {
        if stored.len() < 8 {
            bail!("{base}: too short for a protected file");
        }
        let (body, trailer) = stored.split_at(stored.len() - 4);
        let trailer = u32::from_le_bytes(trailer.try_into().unwrap());
        let crc = name_crc(base);
        let mut plain = body.to_vec();
        for (i, chunk) in plain.chunks_mut(0x8000).enumerate() {
            let mut iv = [0u8; 16];
            for (k, v) in [crc, trailer, (i * 0x8000) as u32, chunk.len() as u32]
                .into_iter()
                .enumerate()
            {
                iv[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
            }
            ctr_be_in_place(&self.cipher, iv, chunk);
        }
        let mut out = Vec::with_capacity(plain.len().saturating_mul(2));
        flate2::read::ZlibDecoder::new(&plain[..])
            .read_to_end(&mut out)
            .with_context(|| format!("{base}: inflating"))?;
        Ok(out)
    }

    /// The first `n` bytes of a loose file (enough for an image header), without decoding the whole file.
    pub fn decode_head(&self, base: &str, stored: &[u8], n: usize) -> Result<Vec<u8>> {
        let first = self.chunks_first(base, stored)?;
        let mut out = vec![0u8; n];
        let mut got = 0;
        let mut dec = flate2::read::ZlibDecoder::new(&first[..]);
        while got < n {
            match dec.read(&mut out[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(_) if got > 0 => break,
                Err(e) => return Err(e).with_context(|| format!("{base}: inflating")),
            }
        }
        out.truncate(got);
        Ok(out)
    }

    fn chunks_first(&self, base: &str, stored: &[u8]) -> Result<Vec<u8>> {
        if stored.len() < 8 {
            bail!("{base}: too short for a protected file");
        }
        let (body, trailer) = stored.split_at(stored.len() - 4);
        let trailer = u32::from_le_bytes(trailer.try_into().unwrap());
        let c = &body[..body.len().min(0x8000)];
        let mut iv = [0u8; 16];
        for (k, v) in [name_crc(base), trailer, 0, c.len() as u32]
            .into_iter()
            .enumerate()
        {
            iv[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        Ok(ctr_be(&self.cipher, iv, c))
    }
}

use crate::ifs_cache::{self, ArchiveRec, Cache, Fingerprint};
use crate::modelsource::{ModelListing, ModelProvider};
use crate::source::{Listing, Provider};
use crate::zone::fastfile::{self, ArchiveKey};
use aes::Aes192;
use aes::cipher::{Block, BlockCipherEncrypt, KeyInit};
use anyhow::{Context, Result, bail};
use rsa::Oaep;
use sha2::Sha256;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The last `_V<major>[.<minor>]` in an `.ifs` archive name (`ff_init_common_mp_V111.ifs` -> `(111, 0)`). Zone archives
/// are versioned this way and the highest version of a zone wins.
pub fn ifs_version(name: &str) -> Option<(u32, u32)> {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let bytes = stem.as_bytes();
    let mut found = None;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] != b'_' && bytes[i] != b'.' || !bytes[i + 1].eq_ignore_ascii_case(&b'V') {
            i += 1;
            continue;
        }
        let start = i + 2;
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end == start {
            i += 1;
            continue;
        }
        let Ok(major) = stem[start..end].parse::<u32>() else {
            i = end;
            continue;
        };
        let mut minor = 0u32;
        let mut after = end;
        if after < bytes.len() && bytes[after] == b'.' {
            let mstart = after + 1;
            let mut mend = mstart;
            while mend < bytes.len() && bytes[mend].is_ascii_digit() {
                mend += 1;
            }
            if mend > mstart {
                if let Ok(m) = stem[mstart..mend].parse::<u32>() {
                    minor = m;
                    after = mend;
                }
            }
        }
        found = Some((major, minor));
        i = after.max(i + 1);
    }
    found
}

/// The zone name of a member path (`client_shipretail\chinese\common_mp.ff` -> `common_mp`), lowercased.
fn zone_name_of(member: &str) -> Option<String> {
    let base = member.rsplit(['\\', '/']).next().unwrap_or(member);
    let lower = base.to_ascii_lowercase();
    let zone = lower.strip_suffix(".ff")?;
    (!zone.is_empty()).then(|| zone.to_string())
}

/// A safe zone key: no folders, no drive, no `..`, `.ff` stripped, lowercased.
fn zone_key(name: &str) -> Option<String> {
    let lower = name.trim().to_ascii_lowercase();
    let key = lower.strip_suffix(".ff").unwrap_or(&lower).to_string();
    let ok = !key.is_empty() && !key.contains(['/', '\\', ':']) && !key.contains("..");
    ok.then_some(key)
}

fn archive_version(archives: &[PathBuf], index: usize) -> (u32, u32) {
    archives.get(index).and_then(|p| p.file_name()).and_then(|n| n.to_str()).and_then(ifs_version).unwrap_or((0, 0))
}

/// Zone name -> `(archive index, member)` for the whole archive set, choosing the highest-version archive per zone;
/// ties go by archive file name, then member path, so the choice is deterministic.
fn build_zone_index(entries: &[(usize, String)], archives: &[PathBuf]) -> std::collections::BTreeMap<String, (usize, String)> {
    let mut map: std::collections::BTreeMap<String, (usize, String)> = std::collections::BTreeMap::new();
    for (archive, member) in entries {
        let Some(zone) = zone_name_of(member) else { continue };
        let better = match map.get(&zone) {
            None => true,
            Some((kept_archive, kept_member)) => {
                let (new_v, kept_v) = (archive_version(archives, *archive), archive_version(archives, *kept_archive));
                new_v > kept_v
                    || (new_v == kept_v
                        && (archives.get(*archive).and_then(|p| p.file_name()), member) < (archives.get(*kept_archive).and_then(|p| p.file_name()), kept_member))
            }
        };
        if better {
            map.insert(zone, (*archive, member.clone()));
        }
    }
    map
}

/// Rows of `codol-zones/index.tsv`: which archive a materialised zone came from and the archive's fingerprint.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ZoneRecord {
    archive: String,
    resident: u64,
    fingerprint: Fingerprint,
}

fn parse_zone_index(text: &str) -> std::collections::BTreeMap<String, ZoneRecord> {
    let mut out = std::collections::BTreeMap::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        let (Some(name), Some(archive), Some(resident), Some(fp)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let Ok(resident) = resident.parse::<u64>() else { continue };
        let mut f = fp.split(':');
        let (Some(size), Some(secs), Some(nanos)) = (f.next(), f.next(), f.next()) else { continue };
        let (Ok(size), Ok(secs), Ok(nanos)) = (size.parse::<u64>(), secs.parse::<i64>(), nanos.parse::<u32>()) else { continue };
        out.insert(name.to_string(), ZoneRecord { archive: archive.to_string(), resident, fingerprint: Fingerprint { size, secs, nanos } });
    }
    out
}

fn zone_index_text(rows: &std::collections::BTreeMap<String, ZoneRecord>) -> String {
    let mut out = String::new();
    for (name, rec) in rows {
        let f = rec.fingerprint;
        out.push_str(&format!("{name}\t{}\t{}\t{}:{}:{}\n", rec.archive, rec.resident, f.size, f.secs, f.nanos));
    }
    out
}

fn zone_record_current(rec: &ZoneRecord, archive: &str, fingerprint: Fingerprint, resident: u64) -> bool {
    rec.archive == archive && rec.fingerprint == fingerprint && rec.resident == resident
}

fn write_zone_index(path: &Path, rows: &std::collections::BTreeMap<String, ZoneRecord>) -> std::io::Result<()> {
    let tmp = path.with_extension("tsv.tmp");
    std::fs::write(&tmp, zone_index_text(rows))?;
    std::fs::rename(tmp, path)
}

/// `<cache>/codol-zones`: materialised `.ff` zones and their index.
pub(crate) fn zone_cache_dir() -> Option<PathBuf> {
    crate::config::env_var_os("CACHE")
        .map(PathBuf::from)
        .or_else(crate::config::cache_dir)
        .map(|d| d.join("codol-zones"))
}

/// Counts and total size of extracted `.ff` scratch files in `<cache>/codol-zones`.
#[must_use]
pub fn scratch_stats() -> (usize, u64) {
    let Some(dir) = zone_cache_dir() else { return (0, 0) };
    let Ok(rd) = std::fs::read_dir(dir) else { return (0, 0) };
    let (mut files, mut bytes) = (0usize, 0u64);
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff"))
            && let Ok(m) = e.metadata()
            && m.is_file()
        {
            files += 1;
            bytes = bytes.saturating_add(m.len());
        }
    }
    (files, bytes)
}

/// Evicts oldest extracted `.ff` scratch files in `<cache>/codol-zones` until total bytes <= `max_bytes`.
/// Keeps `index.tsv` in sync so evicted zones are re-extracted cleanly if needed later.
pub fn prune_zone_scratch(max_bytes: u64) -> u64 {
    let Some(dir) = zone_cache_dir() else { return 0 };
    let Ok(rd) = std::fs::read_dir(&dir) else { return 0 };
    let mut entries: Vec<(PathBuf, String, u64, std::time::SystemTime)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ff")) {
                return None;
            }
            let stem = p.file_stem()?.to_string_lossy().to_ascii_lowercase();
            let m = e.metadata().ok()?;
            m.is_file().then(|| (p, stem, m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)))
        })
        .collect();
    let mut total: u64 = entries.iter().map(|(_, _, sz, _)| *sz).sum();
    if total <= max_bytes {
        return 0;
    }
    entries.sort_by_key(|(_, _, _, t)| *t);
    let mut freed = 0u64;
    let mut removed = Vec::new();
    for (p, stem, sz, _) in entries {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total = total.saturating_sub(sz);
            freed = freed.saturating_add(sz);
            removed.push(stem);
        }
    }
    if !removed.is_empty() {
        let index_path = dir.join("index.tsv");
        if let Ok(text) = std::fs::read_to_string(&index_path) {
            let mut rows = parse_zone_index(&text);
            for k in removed {
                rows.remove(&k);
            }
            let _ = write_zone_index(&index_path, &rows);
        }
    }
    freed
}

/// Removes all extracted `.ff` scratch files in `<cache>/codol-zones`.
pub fn clear_zone_scratch() -> u64 {
    prune_zone_scratch(0)
}

/// Loose files win over archive members with the same file name; the result is sorted and de-duplicated.
pub(crate) fn merge_loose_and_ifs(loose: Vec<PathBuf>, mut from_ifs: Vec<PathBuf>) -> Vec<PathBuf> {
    let seen: std::collections::BTreeSet<String> = loose
        .iter()
        .filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .collect();
    from_ifs.retain(|p| p.file_name().map(|n| !seen.contains(&n.to_string_lossy().to_ascii_lowercase())).unwrap_or(false));
    let mut out = loose;
    out.extend(from_ifs);
    out.sort();
    out.dedup();
    out
}

/// Archives opened by one helper process before it is replaced: the DLL keeps memory for every archive it opens, and the
/// 32-bit process runs out of address space (and the DLL throws) after a few hundred.
const OPENS_PER_PROCESS: usize = 40;

/// How long the helper may stay silent in the middle of a reply. `IFS2.dll` can block for good, for example while the running
/// game's updater (IIPS) rewrites the archives; without a limit the image scan would wait forever.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Timeouts after which the helper is not asked again in this session: what is not in the cache then stays unread.
const MAX_STRIKES: usize = 2;

struct Helper {
    exe: PathBuf,
    dll: PathBuf,
    child: Child,
    stdin: ChildStdin,
    /// The helper's output, read on a thread of its own so that a reply can time out; `pending` holds what is not consumed yet.
    output: Receiver<Vec<u8>>,
    pending: Vec<u8>,
    open: Option<usize>,
    opens: usize,
    /// Replies that timed out (kept across respawns), and the archives that were open when they did.
    strikes: usize,
    stuck: std::collections::HashSet<usize>,
}

impl Helper {
    fn spawn(helper: &Path, dll: &Path) -> Result<Helper> {
        let mut cmd = Command::new(helper);
        cmd.arg(dll).stdin(Stdio::piped()).stdout(Stdio::piped());
        match std::env::var_os("CODOL_IFS_DEBUG").and_then(|p| std::fs::File::create(p).ok()) {
            Some(f) => cmd.stderr(Stdio::from(f)),
            None => cmd.stderr(Stdio::null()),
        };
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // no console window
        }
        let mut child = cmd
            .spawn()
            .with_context(|| format!("starting {}", helper.display()))?;
        let stdin = child.stdin.take().context("helper has no stdin")?;
        let mut stdout = child.stdout.take().context("helper has no stdout")?;
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let mut h = Helper {
            exe: helper.to_path_buf(),
            dll: dll.to_path_buf(),
            child,
            stdin,
            output,
            pending: Vec::new(),
            open: None,
            opens: 0,
            strikes: 0,
            stuck: Default::default(),
        };
        let hello = h.line()?;
        if !hello.starts_with("OK") {
            bail!("IFS helper: {}", hello.trim());
        }
        Ok(h)
    }

    /// Replaces the process with a fresh one (nothing is open afterwards); the strikes and stuck archives carry over.
    fn respawn(&mut self) -> Result<()> {
        let (strikes, stuck) = (self.strikes, std::mem::take(&mut self.stuck));
        *self = Helper::spawn(&self.exe.clone(), &self.dll.clone())?;
        (self.strikes, self.stuck) = (strikes, stuck);
        Ok(())
    }

    /// False once the helper timed out too often: it is not asked again.
    fn usable(&self) -> bool {
        self.strikes < MAX_STRIKES
    }

    /// Waits for more output, at most [`REPLY_TIMEOUT`]; on a timeout the process is killed and the open archive marked stuck.
    fn fill(&mut self) -> Result<()> {
        match self.output.recv_timeout(REPLY_TIMEOUT) {
            Ok(chunk) => {
                self.pending.extend_from_slice(&chunk);
                Ok(())
            }
            Err(RecvTimeoutError::Timeout) => {
                let _ = self.child.kill();
                self.strikes += 1;
                if let Some(a) = self.open.take() {
                    self.stuck.insert(a);
                }
                let note = if self.usable() {
                    ""
                } else {
                    "; it is not asked again until atlas restarts (is the game or its updater using the archives?)"
                };
                crate::log::log(format!(
                    "IFS: the helper did not answer for {} s{note}",
                    REPLY_TIMEOUT.as_secs()
                ));
                bail!("the IFS helper did not answer")
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.open = None;
                bail!("the IFS helper stopped")
            }
        }
    }

    fn line(&mut self) -> Result<String> {
        loop {
            if let Some(i) = self.pending.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.pending.drain(..=i).collect();
                return Ok(String::from_utf8_lossy(&line).trim_end().to_string());
            }
            self.fill()?;
        }
    }

    fn bytes(&mut self, n: usize) -> Result<Vec<u8>> {
        while self.pending.len() < n {
            self.fill()?;
        }
        Ok(self.pending.drain(..n).collect())
    }

    fn ensure_open(&mut self, index: usize, path: &Path) -> Result<()> {
        if !self.usable() {
            bail!("the IFS helper stopped answering earlier");
        }
        if self.stuck.contains(&index) {
            bail!(
                "{}: the IFS helper hung on this archive earlier",
                path.display()
            );
        }
        if self.open == Some(index) && self.child.try_wait().ok().flatten().is_none() {
            return Ok(());
        }
        if self.opens >= OPENS_PER_PROCESS || self.child.try_wait().ok().flatten().is_some() {
            self.respawn()?;
        }
        writeln!(self.stdin, "OPEN {}", path.display())?;
        self.stdin.flush()?;
        // marked open while waiting, so that a timeout knows which archive hung
        self.open = Some(index);
        let r = match self.line() {
            Ok(r) => r,
            Err(e) => {
                self.open = None;
                return Err(e);
            }
        };
        if r != "OK" {
            self.open = None;
            bail!("{}: {r}", path.display());
        }
        self.opens += 1;
        Ok(())
    }

    fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        if writeln!(self.stdin, "READ {name}")
            .and_then(|_| self.stdin.flush())
            .is_err()
        {
            self.open = None;
            bail!("the IFS helper stopped");
        }
        let r = self.line()?;
        let Some(n) = r.strip_prefix("OK ").and_then(|n| n.parse::<usize>().ok()) else {
            bail!("{name}: {r}")
        };
        self.bytes(n)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = writeln!(self.stdin, "QUIT");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
    }
}

/// Every `.ifs` archive of an installation and what is in it.
pub struct IfsStore {
    helper: Mutex<Helper>,
    /// None when no executable of the installation carries the key (the loose files then stay unreadable).
    key: Option<LooseKey>,
    archives: Vec<PathBuf>,
    /// (archive index, entry path with backslashes as stored)
    entries: Vec<(usize, String)>,
    /// Zone name -> `(archive, member)`, newest archive first, built once from `entries`.
    zones: std::collections::BTreeMap<String, (usize, String)>,
    /// Lowercase image stem -> `(archive, member)`, preferring `hires\images\` and highest `_V` archive.
    images: std::sync::OnceLock<std::collections::HashMap<String, (usize, String)>>,
    /// Where the scan is cached, each archive's fingerprint (None when it could not be listed, so it is never cached), and
    /// the image headers read so far ("archive|entry" -> first bytes).
    cache_path: Option<PathBuf>,
    fingerprints: Vec<Option<Fingerprint>>,
    head_cache: Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

fn is_loose(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.starts_with("main\\") || l.starts_with("hires\\")
}

fn is_sound_entry(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    (l.starts_with("main\\sound\\") || l.starts_with("hires\\sound\\"))
        && matches!(
            l.rsplit('.').next(),
            Some("wav" | "mp3" | "ogg" | "flac" | "opus" | "xma")
        )
}

fn base_name(name: &str) -> &str {
    name.rsplit('\\').next().unwrap_or(name)
}

/// SHA-256 of the `IFS2.dll` builds the helper knows (the same list it checks itself).
const KNOWN_IFS2: [&str; 1] = ["5b0324e0b2ba3545a6c02626287d4fbc6a3116594744f4647333982d85508421"];

/// Whether `dll` is a build the helper accepts; None when it cannot be read.
pub fn dll_is_known(dll: &Path) -> Option<bool> {
    let bytes = std::fs::read(dll).ok()?;
    let hash: String = <Sha256 as sha2::Digest>::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Some(KNOWN_IFS2.contains(&hash.as_str()))
}

/// Where the IFS helper executable is, when it has been built.
pub fn helper_path() -> Option<PathBuf> {
    find_helper()
}

fn find_helper() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CODOL_IFS_HELPER")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let tail = Path::new("tools")
        .join("ifs_helper")
        .join("target")
        .join("i686-pc-windows-msvc")
        .join("release")
        .join("ifs-helper.exe");
    let mut candidates = vec![dir.join("ifs-helper.exe")];
    // a development build: target/release/<exe> -> the repository root is two levels up
    for up in [
        dir.parent().and_then(Path::parent),
        std::env::current_dir().ok().as_deref(),
    ] {
        if let Some(root) = up {
            candidates.push(root.join(&tail));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

impl IfsStore {
    /// Like [`open`](Self::open) but once per installation: the catalogues of images and models share one helper.
    pub fn shared(root: &Path) -> Option<Arc<IfsStore>> {
        static CACHE: std::sync::OnceLock<
            Mutex<std::collections::HashMap<PathBuf, Option<Arc<IfsStore>>>>,
        > = std::sync::OnceLock::new();
        let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
        cache
            .entry(key)
            .or_insert_with(|| IfsStore::open(root))
            .clone()
    }

    /// Opens the archives of the installation at `root`, or None when it has none or the helper is not available.
    pub fn open(root: &Path) -> Option<Arc<IfsStore>> {
        let dll = root.join("IIPS").join("IFS2.dll");
        let dir = root.join("IIPS").join("IIPSDownload");
        if !dll.is_file() || !dir.is_dir() {
            return None;
        }
        let mut archives: Vec<PathBuf> = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ifs")))
            .collect();
        if archives.is_empty() {
            return None;
        }
        archives.sort();
        let Some(helper_exe) = find_helper() else {
            crate::log::log(format!(
                "{} has .ifs archives; build tools/ifs_helper (cargo build --release --target i686-pc-windows-msvc) to read them",
                root.display()
            ));
            return None;
        };
        let mut helper = match Helper::spawn(&helper_exe, &dll) {
            Ok(h) => h,
            Err(e) => {
                crate::log::log(format!("IFS archives not readable: {e:#}"));
                return None;
            }
        };
        let mut entries = Vec::new();
        let cache_path = ifs_cache::cache_file(root);
        let cache = cache_path.as_deref().map(Cache::load).unwrap_or_default();
        let mut fingerprints = Vec::with_capacity(archives.len());
        let mut head_cache = std::collections::HashMap::new();
        let (mut cached, mut scanned) = (0usize, 0usize);
        for (i, a) in archives.iter().enumerate() {
            let fp = ifs_cache::fingerprint(a);
            let name = a
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            // an archive that has not changed since the last scan is not opened again
            if let (Some(fp), Some(rec)) = (fp, cache.archives.get(&name))
                && rec.fingerprint == fp
            {
                entries.extend(rec.entries.iter().map(|e| (i, e.clone())));
                head_cache.extend(
                    rec.heads
                        .iter()
                        .map(|(n, h)| (format!("{i}|{n}"), h.clone())),
                );
                fingerprints.push(Some(fp));
                cached += 1;
                continue;
            }
            scanned += 1;
            fingerprints.push(None);
            if helper.ensure_open(i, a).is_err() {
                continue;
            }
            let Ok(list) = helper.read("(listfile)") else {
                continue;
            };
            fingerprints[i] = fp;
            for line in String::from_utf8_lossy(&list).lines() {
                let line = line.trim();
                // only files: directories and the archive's own .lst have no use here
                if !line.is_empty() && !line.ends_with(".lst") {
                    entries.push((i, line.to_string()));
                }
            }
        }
        let zone_count = entries.iter().filter(|(_, n)| zone_name_of(n).is_some()).count();
        crate::log::log(format!("IFS: {zone_count} zones in ff_*.ifs archives"));
        let key = LooseKey::find(root);
        if key.is_none() {
            crate::log::log(format!(
                "{}: no executable with the client key was found, so the loose files in the .ifs archives cannot be read",
                root.display()
            ));
        }
        crate::log::log(format!(
            "IFS: {} archives, {} entries ({cached} archives from the cache, {scanned} listed through the game's own IFS2.dll)",
            archives.len(),
            entries.len()
        ));
        let zones = build_zone_index(&entries, &archives);
        let store = Arc::new(IfsStore {
            helper: Mutex::new(helper),
            key,
            archives,
            entries,
            zones,
            images: std::sync::OnceLock::new(),
            cache_path,
            fingerprints,
            head_cache: Mutex::new(head_cache),
        });
        if scanned > 0 {
            store.save_cache();
        }
        Some(store)
    }

    /// Writes what the scan found (listings and image headers) to the cache file.
    pub fn save_cache(&self) {
        let Some(path) = &self.cache_path else { return };
        let mut cache = Cache::default();
        let name = |i: usize| {
            self.archives[i]
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        for (i, fp) in self.fingerprints.iter().enumerate() {
            if let Some(fp) = fp {
                cache.archives.insert(
                    name(i),
                    ArchiveRec {
                        fingerprint: *fp,
                        ..Default::default()
                    },
                );
            }
        }
        for (i, e) in &self.entries {
            if let Some(rec) = cache.archives.get_mut(&name(*i)) {
                rec.entries.push(e.clone());
            }
        }
        for (key, head) in self.head_cache.lock().unwrap().iter() {
            let Ok((i, entry)) = split_key(key) else {
                continue;
            };
            if let Some(rec) = cache.archives.get_mut(&name(i)) {
                rec.heads.push((entry.to_string(), head.clone()));
            }
        }
        match cache.save(path) {
            Ok(()) => crate::log::log(format!("IFS: scan cached in {}", path.display())),
            Err(e) => crate::log::log(format!("IFS: the scan could not be cached ({e})")),
        }
    }

    pub fn archive_count(&self) -> usize {
        self.archives.len()
    }

    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// The stored bytes of an entry (loose files still protected).
    fn read_stored(&self, archive: usize, name: &str) -> Result<Vec<u8>> {
        let mut h = self.helper.lock().unwrap();
        h.ensure_open(archive, &self.archives[archive])?;
        match h.read(name) {
            Ok(v) => Ok(v),
            // the process may have died on the way: start a fresh one and try once more (after a timeout ensure_open refuses
            // the archive, or the helper altogether)
            Err(_) => {
                if h.usable() && !h.stuck.contains(&archive) {
                    h.respawn()?;
                }
                h.ensure_open(archive, &self.archives[archive])?;
                h.read(name)
            }
        }
    }

    /// An entry's content; loose files (`main\\...`, `hires\\...`) have the protection layer removed.
    pub fn read(&self, archive: usize, name: &str) -> Result<Vec<u8>> {
        let stored = self.read_stored(archive, name)?;
        match (&self.key, is_loose(name)) {
            (Some(k), true) => k.decode(base_name(name), &stored),
            _ => Ok(stored),
        }
    }

    /// The first bytes of an entry (headers), cheaper than a full read for loose files.
    pub fn read_head(&self, archive: usize, name: &str, n: usize) -> Result<Vec<u8>> {
        let stored = self.read_stored(archive, name)?;
        match (&self.key, is_loose(name)) {
            (Some(k), true) => k.decode_head(base_name(name), &stored, n),
            _ => Ok(stored[..n.min(stored.len())].to_vec()),
        }
    }

    fn under(&self, prefix: &str) -> Vec<(usize, String)> {
        self.entries
            .iter()
            .filter(|(_, n)| n.to_ascii_lowercase().starts_with(prefix))
            .cloned()
            .collect()
    }

    fn image_index(&self) -> &std::collections::HashMap<String, (usize, String)> {
        self.images.get_or_init(|| {
            if self.key.is_none() {
                return std::collections::HashMap::new();
            }
            build_image_index(&self.entries, &self.archives)
        })
    }

    /// O(1) lookup of a loose `.iwi` image (`hires\images\` preferred over `main\images\`, newest `_V` archive wins).
    pub fn resolve_image(&self, name: &str) -> Option<(usize, String)> {
        let clean = name.trim().strip_prefix(',').unwrap_or(name.trim()).to_ascii_lowercase();
        let stem = clean.strip_suffix(".iwi").unwrap_or(&clean);
        self.image_index().get(stem).cloned()
    }

    /// Reads the raw stored bytes of a named `.iwi` image from its `.ifs` archive (IPC only; no CPU decryption/wavelet decode).
    pub fn read_stored_image(&self, name: &str) -> Result<(usize, String, Vec<u8>)> {
        if self.key.is_none() {
            bail!("no client key available to decrypt IFS loose images");
        }
        let (archive, member) = self
            .resolve_image(name)
            .with_context(|| format!("image {name:?} is not in the IFS archives"))?;
        let stored = self.read_stored(archive, &member)?;
        Ok((archive, member, stored))
    }

    /// Decrypts, inflates, and decodes raw stored `.iwi` bytes previously fetched by [`Self::read_stored_image`].
    /// Lock-free on the IFS helper so multiple worker threads can decode in parallel.
    pub fn decode_stored_image(
        &self,
        name: &str,
        archive: usize,
        member: &str,
        stored: &[u8],
    ) -> Result<crate::modeltex::TexImage> {
        let data = match (&self.key, is_loose(member)) {
            (Some(k), true) => k.decode(base_name(member), stored)?,
            _ => stored.to_vec(),
        };
        if data.len() >= 4
            && let Ok(mut hc) = self.head_cache.try_lock()
        {
            let hkey = format!("{archive}|{member}");
            hc.entry(hkey)
                .or_insert_with(|| data[..HEAD_BYTES.min(data.len())].to_vec());
        }
        crate::modeltex::decode_iwi_bytes(name, &data)
    }

    /// Decodes a named `.iwi` image directly from its `.ifs` archive without scanning the whole 80,000-image catalogue.
    pub fn tex_image(&self, name: &str) -> Result<crate::modeltex::TexImage> {
        let (archive, member, stored) = self.read_stored_image(name)?;
        self.decode_stored_image(name, archive, &member, &stored)
    }

    /// Image providers (`main\images`, `hires\images`) for the browser's catalogue.
    pub fn image_providers(self: &Arc<Self>) -> Vec<Arc<dyn Provider>> {
        if self.key.is_none() {
            return Vec::new();
        }
        ["main\\images\\", "hires\\images\\"]
            .iter()
            .filter_map(|p| {
                let entries: Vec<_> = self
                    .under(p)
                    .into_iter()
                    .filter(|(_, n)| n.to_ascii_lowercase().ends_with(".iwi"))
                    .collect();
                (!entries.is_empty()).then(|| {
                    Arc::new(IfsImages {
                        store: Arc::clone(self),
                        label: format!("ifs {}", p.trim_end_matches('\\').replace('\\', "/")),
                        entries,
                        heads: Mutex::new(std::collections::HashMap::new()),
                    }) as Arc<dyn Provider>
                })
            })
            .collect()
    }

    /// Model provider (`main\models`).
    pub fn model_providers(self: &Arc<Self>) -> Vec<Arc<dyn ModelProvider>> {
        if self.key.is_none() {
            return Vec::new();
        }
        let entries = self.under("main\\models\\");
        if entries.is_empty() {
            return Vec::new();
        }
        vec![Arc::new(IfsModels {
            store: Arc::clone(self),
            entries,
        }) as Arc<dyn ModelProvider>]
    }

    /// Whether the `.ifs` archives hold loose sound files (`main\sound\...` or `hires\sound\...`) and the loose key is available.
    pub fn has_sounds(&self) -> bool {
        self.key.is_some() && self.entries.iter().any(|(_, n)| is_sound_entry(n))
    }

    /// Loose sound entries `(archive, path)` in archive order so each archive is opened once when reading.
    pub fn sound_entries(&self) -> Vec<(usize, String)> {
        if self.key.is_none() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|(_, n)| is_sound_entry(n))
            .cloned()
            .collect()
    }

    /// Every `.ff` member of the archives: `(archive index, member path, lowercased zone name)`.
    pub fn zone_entries(&self) -> Vec<(usize, String, String)> {
        self.zones.iter().map(|(zone, (archive, member))| (*archive, member.clone(), zone.clone())).collect()
    }

    /// The archive and member of a zone, newest `_V` archive first.
    pub fn resolve_zone(&self, name: &str) -> Option<(usize, String)> {
        self.zones.get(&zone_key(name)?).cloned()
    }

    /// The stored `.ff` bytes of a zone from its archive (the container still needs the client key).
    pub fn zone_bytes(&self, name: &str) -> Option<Vec<u8>> {
        let (archive, member) = self.resolve_zone(name)?;
        self.read(archive, &member).ok()
    }

    /// A local `.ff` for a zone, extracted from `ff_*.ifs` on first use and re-extracted when the archive changes.
    /// The file lives in `<cache>/codol-zones/<name>.ff`; `index.tsv` next to it records the source archive and its
    /// fingerprint, so an unchanged zone is never read through the helper again.
    pub fn ensure_zone_file(&self, name: &str) -> Option<PathBuf> {
        let dir = zone_cache_dir()?;
        let index_path = dir.join("index.tsv");
        let mut index = std::fs::read_to_string(&index_path).map(|t| parse_zone_index(&t)).unwrap_or_default();
        let (path, changed) = self.ensure_zone_in(name, &dir, &mut index)?;
        if changed {
            if let Err(e) = write_zone_index(&index_path, &index) {
                crate::log::log(format!("IIPS: could not save the zone index: {e}"));
            }
            let own_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let _ = prune_zone_scratch(crate::zone_cache::DEFAULT_MAX_SCRATCH_BYTES.max(own_bytes));
        }
        Some(path)
    }

    /// [`ensure_zone_file`](Self::ensure_zone_file) for many zones: the index is read once and written once, so listing
    /// a whole installation does not rewrite it per zone.
    pub fn ensure_zone_files(&self, names: &[String]) -> Vec<PathBuf> {
        let Some(dir) = zone_cache_dir() else { return Vec::new() };
        let index_path = dir.join("index.tsv");
        let mut index = std::fs::read_to_string(&index_path).map(|t| parse_zone_index(&t)).unwrap_or_default();
        let mut changed = false;
        let mut out = Vec::new();
        for name in names {
            if let Some((path, fresh)) = self.ensure_zone_in(name, &dir, &mut index) {
                out.push(path);
                changed |= fresh;
            }
        }
        if changed {
            if let Err(e) = write_zone_index(&index_path, &index) {
                crate::log::log(format!("IIPS: could not save the zone index: {e}"));
            }
            let batch_bytes: u64 = out
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum();
            let _ = prune_zone_scratch(crate::zone_cache::DEFAULT_MAX_SCRATCH_BYTES.max(batch_bytes));
        }
        out
    }

    /// The shared body of the two materialisers: fast path from `index`, else read the archive member, write the file
    /// atomically and record it. Returns the cache path and whether `index` gained a row.
    fn ensure_zone_in(&self, name: &str, dir: &Path, index: &mut std::collections::BTreeMap<String, ZoneRecord>) -> Option<(PathBuf, bool)> {
        let key = zone_key(name)?;
        let (archive, member) = self.resolve_zone(&key)?;
        let archive_path = self.archives.get(archive)?;
        let archive_name = archive_path.file_name()?.to_string_lossy().into_owned();
        let fingerprint = self.fingerprints.get(archive).copied().flatten().or_else(|| ifs_cache::fingerprint(archive_path))?;
        let path = dir.join(format!("{key}.ff"));
        if let Ok(meta) = std::fs::metadata(&path)
            && let Some(rec) = index.get(&key)
            && zone_record_current(rec, &archive_name, fingerprint, meta.len())
        {
            return Some((path, false));
        }
        let data = match self.read(archive, &member) {
            Ok(d) => d,
            Err(e) => {
                crate::log::log(format!("IIPS: {key}.ff: {e:#}"));
                return None;
            }
        };
        std::fs::create_dir_all(dir).ok()?;
        let tmp = dir.join(format!("{key}.ff.tmp"));
        if std::fs::write(&tmp, &data).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        index.insert(key.clone(), ZoneRecord { archive: archive_name.clone(), resident: data.len() as u64, fingerprint });
        crate::log::log(format!("IIPS: {key}.ff from {archive_name}"));
        Some((path, true))
    }

    /// File name of archive `index`, for labels.    /// File name of archive `index`, for labels.
    pub fn archive_name(&self, index: usize) -> String {
        self.archives
            .get(index)
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("ifs#{index}"))
    }
}

struct IfsImages {
    store: Arc<IfsStore>,
    label: String,
    entries: Vec<(usize, String)>,
    /// First bytes of every image, read in archive order when the catalogue lists the provider. Header reads come
    /// from many threads in no useful order, and every switch of archive costs the helper dearly.
    heads: Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

const HEAD_BYTES: usize = 64;

fn build_image_index(
    entries: &[(usize, String)],
    archives: &[PathBuf],
) -> std::collections::HashMap<String, (usize, String)> {
    let mut map: std::collections::HashMap<String, ((bool, (u32, u32), usize), (usize, String))> =
        std::collections::HashMap::new();
    for (archive, member) in entries {
        let lower = member.to_ascii_lowercase();
        let is_hires = lower.starts_with("hires\\images\\");
        let is_main = lower.starts_with("main\\images\\");
        if !(is_hires || is_main) || !lower.ends_with(".iwi") {
            continue;
        }
        let base = lower.rsplit('\\').next().unwrap_or(&lower);
        let Some(stem) = base.strip_suffix(".iwi") else { continue };
        if stem.is_empty() {
            continue;
        }
        let rank = (is_hires, archive_version(archives, *archive), *archive);
        let replace = map.get(stem).is_none_or(|(prev_rank, _)| rank >= *prev_rank);
        if replace {
            map.insert(stem.to_string(), (rank, (*archive, member.clone())));
        }
    }
    map.into_iter().map(|(k, (_, v))| (k, v)).collect()
}

fn split_key(key: &str) -> Result<(usize, &str)> {
    let (a, n) = key.split_once('|').context("bad IFS key")?;
    Ok((a.parse()?, n))
}

impl IfsImages {
    fn populate_heads(
        &self,
        progress: Option<&crate::source::Progress>,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> bool {
        use std::sync::atomic::Ordering;
        let mut heads = self.heads.lock().unwrap();
        if !heads.is_empty() {
            return true;
        }
        let mut missing: Vec<(usize, &str, String)> = Vec::new();
        {
            let hc = self.store.head_cache.lock().unwrap();
            heads.reserve(self.entries.len());
            for (a, n) in &self.entries {
                let key = format!("{a}|{n}");
                if let Some(h) = hc.get(&key) {
                    heads.insert(key, h.clone());
                } else {
                    missing.push((*a, n.as_str(), key));
                }
            }
        }
        if missing.is_empty() {
            return true;
        }
        if let Some(p) = progress {
            p.total.fetch_add(missing.len(), Ordering::Relaxed);
        }
        // Entries are in archive order, so each archive is opened once; checkpoint periodically so progress survives cancel/exit.
        let mut fresh = 0usize;
        let mut cancelled = false;
        for (a, n, key) in missing {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                cancelled = true;
                break;
            }
            if let Ok(h) = self.store.read_head(a, n, HEAD_BYTES) {
                self.store
                    .head_cache
                    .lock()
                    .unwrap()
                    .insert(key.clone(), h.clone());
                heads.insert(key, h);
                fresh += 1;
                if fresh.is_multiple_of(2_000) {
                    self.store.save_cache();
                }
            }
            if let Some(p) = progress {
                p.done.fetch_add(1, Ordering::Relaxed);
            }
        }
        if fresh > 0 && !fresh.is_multiple_of(2_000) {
            self.store.save_cache();
        }
        if cancelled {
            heads.clear();
            return false;
        }
        true
    }

    fn build_listings(&self) -> Vec<Listing> {
        self.entries
            .iter()
            .map(|(a, n)| {
                let base = n.rsplit('\\').next().unwrap_or(n).to_ascii_lowercase();
                Listing {
                    name: base.strip_suffix(".iwi").unwrap_or(&base).to_string(),
                    key: format!("{a}|{n}"),
                    size: 0,
                }
            })
            .collect()
    }
}

impl Provider for IfsImages {
    fn label(&self) -> &str {
        &self.label
    }

    fn list(&self) -> Result<Vec<Listing>> {
        self.populate_heads(None, None);
        Ok(self.build_listings())
    }

    fn list_cancellable(
        &self,
        progress: &crate::source::Progress,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Listing>> {
        if !self.populate_heads(Some(progress), Some(cancel)) {
            return Ok(Vec::new());
        }
        Ok(self.build_listings())
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let (a, n) = split_key(key)?;
        self.store.read(a, n)
    }

    fn read_head(&self, key: &str, n: usize) -> Result<Vec<u8>> {
        if n <= HEAD_BYTES
            && let Some(h) = self.heads.lock().unwrap().get(key)
        {
            return Ok(h[..n.min(h.len())].to_vec());
        }
        let (a, name) = split_key(key)?;
        self.store.read_head(a, name, n)
    }
}

struct IfsModels {
    store: Arc<IfsStore>,
    entries: Vec<(usize, String)>,
}

impl ModelProvider for IfsModels {
    fn label(&self) -> &str {
        "ifs main/models"
    }

    fn list(&self) -> Result<Vec<ModelListing>> {
        Ok(self
            .entries
            .iter()
            .map(|(a, n)| ModelListing {
                name: n.rsplit('\\').next().unwrap_or(n).to_string(),
                key: format!("{a}|{n}"),
                size: 0,
            })
            .collect())
    }

    fn read(&self, key: &str) -> Result<Vec<u8>> {
        let (a, n) = split_key(key)?;
        self.store.read(a, n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn name_crc_is_the_length_seeded_variant_not_zlibs() {
        // values computed with an independent implementation of the same definition
        assert_eq!(name_crc("chopper_icon_bar.iwi"), 0xf6b4f0fb);
        assert_eq!(name_crc("a"), 0x9fb08ed5);
        assert_ne!(name_crc("a"), crc32_zlib(b"a"));
    }

    fn crc32_zlib(b: &[u8]) -> u32 {
        let t = crc_table();
        !b.iter().fold(!0u32, |v, &x| {
            t[((v ^ x as u32) & 0xFF) as usize] ^ (v >> 8)
        })
    }

    /// Encrypts like the archives do (the cipher is its own inverse) and checks `decode` and `decode_head` undo it.
    #[test]
    fn decode_undoes_chunked_counter_mode_and_inflates() {
        let key = LooseKey::from_aes_key(&[7u8; 24]).unwrap();
        // 100,000 bytes that compress to more than one 0x8000 chunk
        let mut x = 12345u32;
        let original: Vec<u8> = (0..100_000)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 24) as u8
            })
            .collect();
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&original).unwrap();
        let compressed = z.finish().unwrap();
        assert!(compressed.len() > 0x8000, "the test needs several chunks");
        let trailer = 0x1234_5678u32;
        let mut stored = Vec::new();
        for (i, c) in compressed.chunks(0x8000).enumerate() {
            let mut iv = [0u8; 16];
            for (k, v) in [
                name_crc("x.bin"),
                trailer,
                (i * 0x8000) as u32,
                c.len() as u32,
            ]
            .into_iter()
            .enumerate()
            {
                iv[4 * k..4 * k + 4].copy_from_slice(&v.to_le_bytes());
            }
            stored.extend(ctr_be(&key.cipher, iv, c));
        }
        stored.extend(trailer.to_le_bytes());
        assert_eq!(key.decode("x.bin", &stored).unwrap(), original);
        assert_eq!(
            key.decode_head("x.bin", &stored, 64).unwrap(),
            original[..64]
        );
        assert!(
            key.decode("other.bin", &stored).is_err(),
            "the name is part of the IV"
        );
    }

    #[test]
    fn counter_increments_as_a_big_endian_integer() {
        let key = LooseKey::from_aes_key(&[1u8; 24]).unwrap();
        let mut iv = [0u8; 16];
        iv[15] = 0xFF; // the carry must run into byte 14, not wrap within the last byte
        let two_blocks = ctr_be(&key.cipher, iv, &[0u8; 32]);
        let mut second = [0u8; 16];
        second[14] = 1;
        assert_eq!(
            &two_blocks[16..],
            &ctr_be(&key.cipher, second, &[0u8; 16])[..]
        );
    }

    #[test]
    fn archive_versions_are_read_from_the_last_v_suffix() {
        assert_eq!(ifs_version("ff_init_common_mp_V111.ifs"), Some((111, 0)));
        assert_eq!(ifs_version("ff_mp_coliseum_V7.2.ifs"), Some((7, 2)));
        assert_eq!(ifs_version("lf_init_mp_raid_V3.ifs"), Some((3, 0)));
        assert_eq!(ifs_version("ff_a_V1_V9.ifs"), Some((9, 0)), "the last suffix wins");
        assert_eq!(ifs_version("ff_plain.ifs"), None);
        assert_eq!(ifs_version("ff_bad_V.ifs"), None);
    }

    #[test]
    fn the_newest_archives_zone_wins_and_ties_are_deterministic() {
        let archives = vec![
            PathBuf::from("ff_zone_V7.ifs"),
            PathBuf::from("ff_zone_V111.ifs"),
            PathBuf::from("ff_zone_V111.2.ifs"),
            PathBuf::from("ff_zone_V111.2_patch.ifs"),
        ];
        let member = "client_shipretail\\chinese\\common_mp.ff".to_string();
        let entries: Vec<(usize, String)> = (0..archives.len()).map(|i| (i, member.clone())).collect();
        let zones = build_zone_index(&entries, &archives);
        assert_eq!(zones.get("common_mp"), Some(&(2, member.clone())), "the plain V111.2 sorts before the patch");
        assert_eq!(zones.get(&zone_key("COMMON_MP.FF").unwrap()), Some(&(2, member.clone())), "names are case-insensitive");
        assert_eq!(zone_key("../common_mp"), None, "paths are not zone names");
        assert_eq!(zones.get("missing"), None);

        // same version: the archive file name decides, then the member path
        let tie = vec![PathBuf::from("ff_b_V5.ifs"), PathBuf::from("ff_a_V5.ifs")];
        let entries = vec![(0, "client_shipretail\\english\\x.ff".to_string()), (1, "client_shipretail\\chinese\\x.ff".to_string())];
        assert_eq!(build_zone_index(&entries, &tie).get("x"), Some(&(1, "client_shipretail\\chinese\\x.ff".to_string())), "archive a wins");
        let members = vec![(0, "z\\x.ff".to_string()), (0, "a\\x.ff".to_string())];
        assert_eq!(build_zone_index(&members, &[PathBuf::from("ff_a_V5.ifs")]).get("x"), Some(&(0, "a\\x.ff".to_string())));
    }

    #[test]
    fn zone_names_survive_both_separators_and_lose_their_extension() {
        assert_eq!(zone_name_of("client_shipretail\\chinese\\Common_MP.ff").as_deref(), Some("common_mp"));
        assert_eq!(zone_name_of("client_shipretail/chinese/mp_x.ff").as_deref(), Some("mp_x"));
        assert_eq!(zone_name_of("common_mp.ff"), Some("common_mp".to_string()));
        assert_eq!(zone_name_of("common_mp.ffx"), None);
        assert_eq!(zone_key("Common_MP.ff").as_deref(), Some("common_mp"));
        assert_eq!(zone_key("a/b"), None);
        assert_eq!(zone_key(".."), None);
    }

    #[test]
    fn the_zone_index_round_trips_and_a_changed_fingerprint_invalidates() {
        let fp = Fingerprint { size: 10, secs: 20, nanos: 30 };
        let mut rows = std::collections::BTreeMap::new();
        rows.insert("common_mp".to_string(), ZoneRecord { archive: "ff_zone_V7.ifs".into(), resident: 4096, fingerprint: fp });
        let parsed = parse_zone_index(&zone_index_text(&rows));
        assert_eq!(parsed, rows);
        let rec = &parsed["common_mp"];
        assert!(zone_record_current(rec, "ff_zone_V7.ifs", fp, 4096));
        assert!(!zone_record_current(rec, "ff_zone_V8.ifs", fp, 4096));
        assert!(!zone_record_current(rec, "ff_zone_V7.ifs", Fingerprint { size: 11, ..fp }, 4096));
        assert!(!zone_record_current(rec, "ff_zone_V7.ifs", fp, 4097));
        // a damaged line is skipped, not fatal
        assert!(parse_zone_index("bad line\ncommon_mp\tff_x_V1.ifs\t1\t1:2\n").is_empty());
    }

    #[test]
    fn loose_zones_win_over_archive_members_with_the_same_name() {
        let loose = vec![PathBuf::from("game/client_shipRetail/chinese/common_mp.ff")];
        let ifs = vec![PathBuf::from("cache/codol-zones/common_mp.ff"), PathBuf::from("cache/codol-zones/mp_x.ff")];
        let merged = merge_loose_and_ifs(loose, ifs);
        assert_eq!(merged, vec![PathBuf::from("cache/codol-zones/mp_x.ff"), PathBuf::from("game/client_shipRetail/chinese/common_mp.ff")]);
    }

    #[test]
    fn hires_and_newer_archives_win_in_image_index() {
        let archives = vec![
            PathBuf::from("images_V7.ifs"),
            PathBuf::from("images_V112.ifs"),
            PathBuf::from("hires_V5.ifs"),
        ];
        let entries = vec![
            (0, "main\\images\\brick_col.iwi".to_string()),
            (1, "main\\images\\brick_col.iwi".to_string()),
            (1, "main\\images\\road_nml.iwi".to_string()),
            (2, "hires\\images\\brick_col.iwi".to_string()),
            (0, "main\\sound\\boom.wav".to_string()),
        ];
        let idx = build_image_index(&entries, &archives);
        assert_eq!(
            idx.get("brick_col"),
            Some(&(2, "hires\\images\\brick_col.iwi".to_string())),
            "hires\\images overrides main\\images even from a lower _V archive"
        );
        assert_eq!(
            idx.get("road_nml"),
            Some(&(1, "main\\images\\road_nml.iwi".to_string())),
            "newest _V archive wins within main\\images"
        );
        assert!(!idx.contains_key("boom"));
    }

    /// A helper that greets and then never answers: the reply times out instead of blocking, and after the second timeout the
    /// helper is not asked again.
    #[cfg(windows)]
    #[test]
    fn a_silent_helper_times_out() {
        let dir = std::env::temp_dir().join(format!("atlas_ifs_silent_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = dir.join("silent.cmd");
        std::fs::write(&fake, "@echo OK\r\n@ping -n 60 127.0.0.1 >nul\r\n").unwrap();
        let mut h = Helper::spawn(&fake, Path::new("IFS2.dll")).unwrap();
        let t = std::time::Instant::now();
        assert!(h.ensure_open(3, Path::new("a.ifs")).is_err());
        assert!(
            t.elapsed() >= REPLY_TIMEOUT && t.elapsed() < REPLY_TIMEOUT * 3,
            "{:?}",
            t.elapsed()
        );
        assert_eq!(h.strikes, 1);
        assert!(h.stuck.contains(&3));
        // the archive that hung is refused at once
        let t = std::time::Instant::now();
        assert!(h.ensure_open(3, Path::new("a.ifs")).is_err());
        assert!(t.elapsed() < Duration::from_secs(1));
        // another archive gets a fresh helper, which hangs too: then the helper is given up
        h.respawn().unwrap();
        assert!(h.ensure_open(4, Path::new("b.ifs")).is_err());
        assert!(!h.usable());
        let t = std::time::Instant::now();
        assert!(h.ensure_open(5, Path::new("c.ifs")).is_err());
        assert!(t.elapsed() < Duration::from_secs(1));
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
