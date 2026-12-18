//! Binary snapshots of exact [lo, hi) series states. The caller holds
//! the work-directory lock and checks the arithmetic before accepting a sum.
//! v1: 56-byte header, SHA-256(header), P/Q/T little-endian limbs, then
//! SHA-256(header || limbs). All file lengths and limb counts are exact.
use crate::engine::{Formula, Triple};
use malachite_nz::natural::Natural;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use tempfile::NamedTempFile;

const MAGIC: &[u8; 8] = b"PIFORGE\0";
const VERSION: u32 = 1;
const HEADER: usize = 56;
const HASH_BYTES: usize = 32;
const WORD_BYTES: usize = 8;
const CHUNK: usize = 1 << 20;

fn tag(f: Formula) -> u32 {
    match f {
        Formula::Chudnovsky => 1,
        Formula::Ramanujan => 2,
    }
}

fn digest(bytes: &[u8]) -> [u8; HASH_BYTES] {
    Sha256::digest(bytes).into()
}

struct Header {
    raw: [u8; HEADER],
    lo: u64,
    hi: u64,
    words: [usize; 3],
    bytes: u64,
}

impl Header {
    fn new(f: Formula, lo: u64, hi: u64, words: [usize; 3]) -> Result<Self, String> {
        if lo >= hi {
            return Err("empty series".into());
        }
        // Each q(k) uses < 246 bits even for u64 indices. P is smaller
        // and the entire T/Q, even for a nonzero start, is bounded by
        // twice its initial coefficient, < 2^96. Limit allocations using
        // the range length, not the possibly very large starting offset.
        let max_words = 4 * u128::from(hi - lo);
        let mut size = (HEADER + 2 * HASH_BYTES) as u128;
        let mut raw = [0u8; HEADER];
        raw[..8].copy_from_slice(MAGIC);
        raw[8..12].copy_from_slice(&VERSION.to_le_bytes());
        raw[12..16].copy_from_slice(&tag(f).to_le_bytes());
        raw[16..24].copy_from_slice(&lo.to_le_bytes());
        raw[24..32].copy_from_slice(&hi.to_le_bytes());
        for (i, (field, count)) in raw[32..]
            .chunks_exact_mut(WORD_BYTES)
            .zip(words)
            .enumerate()
        {
            if count == 0
                || count > (isize::MAX as usize) / WORD_BYTES
                || count as u128 > max_words + if i == 2 { 2 } else { 0 }
            {
                return Err("invalid integer length".into());
            }
            field.copy_from_slice(&(count as u64).to_le_bytes());
            size += WORD_BYTES as u128 * count as u128;
        }
        let bytes = u64::try_from(size).map_err(|_| "snapshot size overflow")?;
        Ok(Self {
            raw,
            lo,
            hi,
            words,
            bytes,
        })
    }

    fn read(file: &mut File, f: Formula) -> Result<Self, String> {
        let mut raw = [0u8; HEADER];
        let mut digest_bytes = [0u8; HASH_BYTES];
        file.read_exact(&mut raw).map_err(|e| e.to_string())?;
        file.read_exact(&mut digest_bytes)
            .map_err(|e| e.to_string())?;
        if &raw[..8] != MAGIC || raw[8..12] != VERSION.to_le_bytes() {
            return Err("unrecognized checkpoint format or version".into());
        }
        if digest(&raw) != digest_bytes {
            return Err("header checksum mismatch".into());
        }
        if raw[12..16] != tag(f).to_le_bytes() {
            return Err("checkpoint is for a different formula".into());
        }
        let lo = u64::from_le_bytes(raw[16..24].try_into().unwrap());
        let hi = u64::from_le_bytes(raw[24..32].try_into().unwrap());
        let mut words = [0; 3];
        for (count, field) in words.iter_mut().zip(raw[32..].chunks_exact(WORD_BYTES)) {
            *count = usize::try_from(u64::from_le_bytes(field.try_into().unwrap()))
                .map_err(|_| "integer length exceeds this platform")?;
        }
        let header = Self::new(f, lo, hi, words)?;
        if file.metadata().map_err(|e| e.to_string())?.len() != header.bytes {
            return Err("file length disagrees with checkpoint header".into());
        }
        Ok(header)
    }
}

fn open(path: &Path, f: Formula) -> Result<(File, Header), String> {
    if !fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("expected a regular checkpoint file".into());
    }
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let header = Header::read(&mut file, f)?;
    Ok((file, header))
}

/// This is a scheduling hint only. load() validates the payload against
/// the stored checksum, and the caller independently verifies the arithmetic.
pub fn inspect(path: &Path, f: Formula) -> Result<u64, String> {
    open(path, f)
        .and_then(|(_, h)| {
            if h.lo == 0 {
                Ok(h.hi)
            } else {
                Err("expected a prefix snapshot".into())
            }
        })
        .map_err(|e| format!("checkpoint {}: {e}", path.display()))
}

fn read_integer(
    file: &mut File,
    hash: &mut Sha256,
    buf: &mut [u8],
    count: usize,
) -> Result<Natural, String> {
    let mut limbs = Vec::new();
    limbs.try_reserve_exact(count).map_err(|e| e.to_string())?;
    while limbs.len() < count {
        let n = ((count - limbs.len()) * WORD_BYTES).min(buf.len());
        file.read_exact(&mut buf[..n]).map_err(|e| e.to_string())?;
        hash.update(&buf[..n]);
        limbs.extend(
            buf[..n]
                .chunks_exact(WORD_BYTES)
                .map(|word| u64::from_le_bytes(word.try_into().unwrap())),
        );
    }
    if limbs.last() == Some(&0) {
        return Err("zero or noncanonical integer in checkpoint".into());
    }
    Ok(Natural::from_owned_limbs_asc(limbs))
}

pub fn load(path: &Path, f: Formula, max_terms: u64) -> Result<(u64, Triple), String> {
    load_checked(path, f, 0, max_terms, false)
}

pub fn load_range(path: &Path, f: Formula, lo: u64, hi: u64) -> Result<Triple, String> {
    load_checked(path, f, lo, hi, true).map(|(_, sum)| sum)
}

fn load_checked(
    path: &Path,
    f: Formula,
    lo: u64,
    hi: u64,
    exact: bool,
) -> Result<(u64, Triple), String> {
    let read = || -> Result<(u64, Triple), String> {
        let (mut file, header) = open(path, f)?;
        if header.lo != lo || header.hi > hi || (exact && header.hi != hi) {
            return Err(format!(
                "snapshot range [{}, {}) is incompatible with [{lo}, {hi})",
                header.lo, header.hi
            ));
        }
        let mut hash = Sha256::new();
        hash.update(header.raw);
        let mut buf = vec![0u8; CHUNK];
        let [np, nq, nt] = header.words;
        let p = read_integer(&mut file, &mut hash, &mut buf, np)?;
        let q = read_integer(&mut file, &mut hash, &mut buf, nq)?;
        let t = read_integer(&mut file, &mut hash, &mut buf, nt)?;
        let mut trailer = [0; HASH_BYTES];
        file.read_exact(&mut trailer).map_err(|e| e.to_string())?;
        let expected: [u8; HASH_BYTES] = hash.finalize().into();
        if trailer != expected || file.read(&mut buf[..1]).map_err(|e| e.to_string())? != 0 {
            return Err("checkpoint checksum or length mismatch".into());
        }
        Ok((header.hi, Triple { p, q, t }))
    };
    read().map_err(|e| format!("cannot load checkpoint {}: {e}", path.display()))
}

fn existing(path: &Path, f: Formula) -> Result<Option<[u8; HEADER]>, String> {
    match fs::symlink_metadata(path) {
        Ok(_) => open(path, f).map(|(_, h)| Some(h.raw)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save(path: &Path, f: Formula, terms: u64, sum: &Triple) -> Result<(), String> {
    save_checked(path, f, 0, terms, sum, false)
}

pub fn save_range(path: &Path, f: Formula, lo: u64, hi: u64, sum: &Triple) -> Result<(), String> {
    save_checked(path, f, lo, hi, sum, true)
}

fn save_checked(
    path: &Path,
    f: Formula,
    lo: u64,
    hi: u64,
    sum: &Triple,
    exact: bool,
) -> Result<(), String> {
    let write = || -> Result<(), String> {
        let old = existing(path, f)?;
        if let Some(previous) = old {
            let old_lo = u64::from_le_bytes(previous[16..24].try_into().unwrap());
            let old_hi = u64::from_le_bytes(previous[24..32].try_into().unwrap());
            if old_lo != lo || old_hi > hi || (exact && old_hi != hi) {
                return Err("refusing to replace a different or more advanced snapshot".into());
            }
        }
        let limbs = [&sum.p, &sum.q, &sum.t].map(|x| x.as_limbs_asc());
        let header = Header::new(f, lo, hi, limbs.map(|xs| xs.len()))?;
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut tmp = NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
        let file = tmp.as_file_mut();
        let mut hash = Sha256::new();
        hash.update(header.raw);
        file.write_all(&header.raw).map_err(|e| e.to_string())?;
        file.write_all(&digest(&header.raw))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; CHUNK];
        for xs in limbs {
            for chunk in xs.chunks(CHUNK / WORD_BYTES) {
                let bytes = &mut buf[..chunk.len() * WORD_BYTES];
                for (dst, x) in bytes.chunks_exact_mut(WORD_BYTES).zip(chunk) {
                    dst.copy_from_slice(&x.to_le_bytes());
                }
                hash.update(&*bytes);
                file.write_all(bytes).map_err(|e| e.to_string())?;
            }
        }
        file.write_all(&hash.finalize())
            .map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.len() != header.bytes {
            return Err("temporary checkpoint length mismatch".into());
        }
        if old.is_some() {
            if existing(path, f)? != old {
                return Err("checkpoint changed during save".into());
            }
            tmp.persist(path).map_err(|e| e.to_string())?;
        } else {
            tmp.persist_noclobber(path).map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    };
    write().map_err(|e| format!("cannot save checkpoint {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Formula::{Chudnovsky, Ramanujan};

    fn sample() -> Triple {
        Triple {
            p: Natural::from(1u64),
            q: Natural::from(1u64),
            t: Natural::from(13_591_409u64),
        }
    }

    #[test]
    fn streaming_snapshot_round_trip_and_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("series.bin");
        let mut s = sample();
        save(&path, Chudnovsky, 1, &s).unwrap();
        assert_eq!(inspect(&path, Chudnovsky).unwrap(), 1);
        assert!(load(&path, Chudnovsky, 0).is_err());
        assert!(load(&path, Ramanujan, 1).is_err());
        assert!(save(&path, Ramanujan, 1, &s).is_err());
        // Exercise both complete and partial chunks with synthetic words.
        let n = CHUNK / WORD_BYTES + 17;
        s.t = Natural::from_owned_limbs_asc((1..=n as u64).collect());
        save(&path, Chudnovsky, n as u64, &s).unwrap();
        assert!(save(&path, Chudnovsky, 1, &sample()).is_err());
        let (terms, got) = load(&path, Chudnovsky, n as u64).unwrap();
        assert_eq!(terms, n as u64);
        assert_eq!(s.p, got.p);
        assert_eq!(s.q, got.q);
        assert_eq!(s.t, got.t);
    }

    #[test]
    fn reject_damage_and_preserve_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("series.bin");
        save(&path, Chudnovsky, 1, &sample()).unwrap();
        let good = fs::read(&path).unwrap();
        for pos in [
            0,
            8,
            16,
            24,
            HEADER,
            HEADER + HASH_BYTES + 16,
            good.len() - 1,
        ] {
            let mut bad = good.clone();
            bad[pos] ^= 0x40;
            fs::write(&path, bad).unwrap();
            assert!(load(&path, Chudnovsky, 1).is_err());
        }
        fs::write(&path, &good[..good.len() - 1]).unwrap();
        assert!(load(&path, Chudnovsky, 1).is_err());
        let mut extra = good;
        extra.push(1);
        fs::write(&path, extra).unwrap();
        assert!(load(&path, Chudnovsky, 1).is_err());
        fs::write(&path, b"unrelated").unwrap();
        assert!(save(&path, Chudnovsky, 1, &sample()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"unrelated");
    }

    #[test]
    fn exact_range_cache_cannot_be_confused_with_prefix_or_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("block.bin");
        let lo = 3_140_000_000_000u64;
        let hi = lo + 8;
        save_range(&path, Chudnovsky, lo, hi, &sample()).unwrap();
        assert_eq!(load_range(&path, Chudnovsky, lo, hi).unwrap().t, sample().t);
        assert!(load_range(&path, Chudnovsky, lo + 1, hi).is_err());
        assert!(load_range(&path, Chudnovsky, lo, hi + 1).is_err());
        assert!(load_range(&path, Ramanujan, lo, hi).is_err());
        assert!(load(&path, Chudnovsky, hi).is_err());
        assert!(inspect(&path, Chudnovsky).is_err());
        assert!(save_range(&path, Chudnovsky, lo, hi + 1, &sample()).is_err());
        assert!(save(&path, Chudnovsky, hi, &sample()).is_err());
        assert!(Header::new(Chudnovsky, lo, lo + 1, [18, 3, 4]).is_err());
    }

    #[test]
    fn reject_invalid_metadata_before_allocation() {
        assert!(Header::new(Chudnovsky, 0, 0, [1; 3]).is_err());
        assert!(Header::new(Chudnovsky, 0, 1, [1, 0, 1]).is_err());
        assert!(Header::new(Chudnovsky, 0, 1, [5, 1, 1]).is_err());
        assert!(Header::new(Ramanujan, 0, u64::MAX, [usize::MAX; 3]).is_err());
    }
}
