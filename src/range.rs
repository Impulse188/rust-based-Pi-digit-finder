//! Exact decimal offsets and streaming comparison against a supplied prefix.
//! A prefix is an input for checking, never an arithmetic checkpoint.
use crate::audit::Residues;
use malachite_base::num::arithmetic::traits::Pow;
use malachite_nz::natural::Natural;
use std::fs::{File, Metadata};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const BUFFER: usize = 1024 * 1024;
const INVALID: &str = "use a whole digit count, such as 1_000, 250k, 1.5M, 1B or 3.14T";
const OVERFLOW: &str = "digit count exceeds 18446744073709551615";

/// Interpret decimal SI suffixes using integer operations only. The result
/// must be an exact number of digits, even for fractional mantissas.
pub fn parse_count(input: &str) -> Result<u64, String> {
    let value = input.trim();
    let scale = match value.as_bytes().last() {
        Some(b'k' | b'K') => 3,
        Some(b'm' | b'M') => 6,
        Some(b'b' | b'B') => 9,
        Some(b't' | b'T') => 12,
        _ => 0,
    };
    let body = if scale == 0 {
        value
    } else {
        &value[..value.len() - 1]
    };
    let mut digits = 0u64;
    let mut remaining = scale;
    let mut after_point = false;
    let mut previous_digit = false;
    for byte in body.bytes() {
        match byte {
            b'0'..=b'9' => {
                previous_digit = true;
                if after_point {
                    if remaining == 0 {
                        if byte != b'0' {
                            return Err("the requested count includes a fraction of a digit".into());
                        }
                        continue;
                    }
                    remaining -= 1;
                }
                digits = digits
                    .checked_mul(10)
                    .and_then(|n| n.checked_add(u64::from(byte - b'0')))
                    .ok_or(OVERFLOW)?;
            }
            b'_' if previous_digit => previous_digit = false,
            b'.' if previous_digit && !after_point && scale != 0 => {
                after_point = true;
                previous_digit = false;
            }
            _ => return Err(INVALID.into()),
        }
    }
    if !previous_digit {
        return Err(INVALID.into());
    }
    for _ in 0..remaining {
        digits = digits.checked_mul(10).ok_or(OVERFLOW)?;
    }
    Ok(digits)
}

pub struct Prefix {
    reader: BufReader<File>,
    path: PathBuf,
    original: Metadata,
    count: u64,
    compared: u64,
    ending: &'static [u8],
}

fn read_error(err: io::Error) -> String {
    format!("cannot read prefix file: {err}")
}

impl Prefix {
    /// Inspect both ends and retain a single read-only handle. The full digit
    /// scan runs separately to keep a request for the count constant-time.
    pub fn open(path: &Path, expected: Option<u64>) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let original = file.metadata().map_err(read_error)?;
        if !original.is_file() {
            return Err("prefix must be a regular file".into());
        }
        let len = original.len();
        let tail_len = len.min(3);
        let mut buf = [0u8; 3];
        let tail = &mut buf[..tail_len as usize];
        file.seek(SeekFrom::Start(len - tail_len))
            .map_err(read_error)?;
        file.read_exact(tail).map_err(read_error)?;
        let ending: &'static [u8] = if tail.ends_with(b"\r\n") {
            b"\r\n"
        } else if tail.ends_with(b"\n") {
            b"\n"
        } else {
            b""
        };
        let body = len - ending.len() as u64;
        let last = &tail[..tail.len() - ending.len()];
        if body == 0 || body == 2 || !last.last().is_some_and(u8::is_ascii_digit) {
            return Err("expected 3 or 3. followed by digits and an optional LF or CRLF".into());
        }
        let count = body.saturating_sub(2);
        if let Some(required) = expected {
            if count != required {
                return Err(format!(
                    "prefix contains {count} decimal places, expected {required}"
                ));
            }
        }
        let mut prefix = Self {
            reader: BufReader::with_capacity(BUFFER, file),
            path: path.to_owned(),
            original,
            count,
            compared: 0,
            ending,
        };
        prefix.rewind()?;
        Ok(prefix)
    }

    pub fn digits(&self) -> u64 {
        self.count
    }

    fn check_source(&self) -> Result<(), String> {
        let current = self.reader.get_ref().metadata().map_err(read_error)?;
        let named = self.path.metadata().map_err(read_error)?;
        for info in [&current, &named] {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if (info.dev(), info.ino()) != (self.original.dev(), self.original.ino()) {
                    return Err("prefix file was replaced during the run".into());
                }
            }
            if info.len() != self.original.len()
                || info.modified().ok() != self.original.modified().ok()
                || !info.is_file()
            {
                return Err("prefix file changed during the run".into());
            }
        }
        Ok(())
    }

    /// Return to the first fractional digit, discarding buffered bytes.
    pub fn rewind(&mut self) -> Result<(), String> {
        self.check_source()?;
        self.reader.rewind().map_err(read_error)?;
        let header: &[u8] = if self.count == 0 { b"3" } else { b"3." };
        let mut actual = [0u8; 2];
        self.reader
            .read_exact(&mut actual[..header.len()])
            .map_err(read_error)?;
        if &actual[..header.len()] != header {
            return Err(
                "prefix must start with 3 and use a decimal point before the digits".into(),
            );
        }
        self.compared = 0;
        Ok(())
    }

    // Parse the known leading quotient as a balanced tree. At most one
    // 256 KiB text block is in memory. Its resulting integer can be SSD-backed.
    pub fn integer(&mut self) -> Result<Natural, String> {
        self.rewind()?;
        let count = self.count;
        let mut check = Residues::new(3);
        let value = self.read_number(count, true, &mut check)?;
        self.finish()?;
        if Residues::big(&value) != check {
            return Err("prefix conversion failed".into());
        }
        Ok(value)
    }

    fn read_number(
        &mut self,
        n: u64,
        first: bool,
        check: &mut Residues,
    ) -> Result<Natural, String> {
        if n > 262144 {
            let right = n / 2;
            let a = self.read_number(n - right, first, check)?;
            let b = self.read_number(right, false, check)?;
            return Ok(a * Natural::from(10u8).pow(right) + b);
        }
        let skip = usize::from(first);
        let mut buf = vec![b'3'; skip + n as usize];
        self.reader
            .read_exact(&mut buf[skip..])
            .map_err(read_error)?;
        for &d in &buf[skip..] {
            if !d.is_ascii_digit() {
                return Err(format!(
                    "invalid prefix digit at place {}",
                    self.compared + 1
                ));
            }
            *check = *check * Residues::new(10) + Residues::new((d - b'0') as u64);
            self.compared += 1;
        }
        let s = std::str::from_utf8(&buf).map_err(|e| e.to_string())?;
        s.parse::<Natural>()
            .map_err(|_| "invalid decimal prefix".into())
    }

    /// Check the syntax only. Leave the stream ready for compare_chunk.
    #[cfg(test)]
    pub fn validate(&mut self) -> Result<(), String> {
        self.rewind()?;
        self.scan(self.count, None)?;
        self.finish()?;
        self.rewind()
    }

    /// Consume the next block of raw fractional digits from the calculation.
    #[cfg(test)]
    pub fn compare_chunk(&mut self, expected: &[u8]) -> Result<(), String> {
        if expected.len() as u64 > self.count - self.compared {
            return Err(format!("prefix ends after {} decimal places", self.count));
        }
        self.scan(expected.len() as u64, Some(expected))
    }

    #[cfg(test)]
    fn scan(&mut self, mut left: u64, mut expected: Option<&[u8]>) -> Result<(), String> {
        while left != 0 {
            let bytes = self.reader.fill_buf().map_err(read_error)?;
            if bytes.is_empty() {
                return Err(format!(
                    "prefix ended after {} decimal places",
                    self.compared
                ));
            }
            let take = left.min(bytes.len() as u64) as usize;
            let got = &bytes[..take];
            if let Some(next) = expected {
                let (want, rest) = next.split_at(take);
                if got != want {
                    let i = got.iter().zip(want).position(|(x, y)| x != y).unwrap();
                    let place = self.compared + i as u64 + 1;
                    return Err(format!("prefix mismatch at decimal place {place}"));
                }
                expected = Some(rest);
            }
            // Reduction lets the compiler vectorize the common valid case.
            let invalid = got.iter().fold(false, |bad, b| bad | !b.is_ascii_digit());
            if invalid {
                let i = got.iter().position(|b| !b.is_ascii_digit()).unwrap();
                let place = self.compared + i as u64 + 1;
                return Err(format!("invalid prefix character at decimal place {place}"));
            }
            self.reader.consume(take);
            self.compared += take as u64;
            left -= take as u64;
        }
        Ok(())
    }

    /// Require the entire prefix and exactly the terminator inspected at open.
    pub fn finish(&mut self) -> Result<(), String> {
        if self.compared != self.count {
            return Err(format!(
                "compared only {} of {} prefix digits",
                self.compared, self.count
            ));
        }
        let mut tail = [0u8; 2];
        let got = &mut tail[..self.ending.len()];
        self.reader.read_exact(got).map_err(read_error)?;
        if &*got != self.ending || !self.reader.fill_buf().map_err(read_error)?.is_empty() {
            return Err("prefix length or line ending changed during the run".into());
        }
        self.check_source()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn exact_counts_including_u64_boundary() {
        for (text, count) in [
            ("0", 0),
            ("7_001", 7_001),
            ("1.5m", 1_500_000),
            ("0.001K", 1),
            ("0.0010000k", 1),
            (" 1B ", 1_000_000_000),
            ("1.000_000_001b", 1_000_000_001),
            ("3.14T", 3_140_000_000_000),
            ("3.140_000_000_001t", 3_140_000_000_001),
            ("18446744073709551615", u64::MAX),
            ("18_446_744.073_709_551_615T", u64::MAX),
        ] {
            assert_eq!(parse_count(text).unwrap(), count, "{text}");
        }
    }

    #[test]
    fn invalid_inexact_and_overflowing_counts_fail() {
        for text in [
            "",
            "+1",
            "-1",
            "1.0",
            "k",
            "0.0001k",
            "0.0000000000001T",
            "1.5.2k",
            "1..k",
            ".5k",
            "1.k",
            "1._5k",
            "1_.5k",
            "1__2",
            "_1k",
            "1_k",
            "1_",
            "1.0_k",
            "1 2",
            "1  k",
            "1e6",
            "1,000",
            "1.3MB",
            "１T",
            "1⁹",
            "18446744073709551616",
            "18446744073709551615K",
            "18446744.073709551616T",
        ] {
            assert!(parse_count(text).is_err(), "{text}");
        }
    }

    #[test]
    fn permits_all_supported_endings_and_empty_fraction() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        for ending in ["", "\n", "\r\n"] {
            for (body, raw) in [("3", ""), ("3.1", "1"), ("3.14159", "14159")] {
                fs::write(&path, format!("{body}{ending}")).unwrap();
                let mut prefix = Prefix::open(&path, None).unwrap();
                assert_eq!(prefix.digits(), raw.len() as u64);
                prefix.validate().unwrap();
                for digit in raw.as_bytes().chunks(1) {
                    prefix.compare_chunk(digit).unwrap();
                }
                prefix.finish().unwrap();
                prefix.rewind().unwrap();
                prefix.compare_chunk(raw.as_bytes()).unwrap();
                prefix.finish().unwrap();
            }
        }
    }

    #[test]
    fn syntax_check_is_distinct_from_digit_comparison() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        for invalid in [
            "", "\n", "3.", "3.\r\n", " 3.1", "4", "1.23", "3,14", "3.14 ", "3.1 4", "3.1.4",
            "3.1\n4", "3.1\n\n", "3.1\r", "3.１",
        ] {
            fs::write(&path, invalid).unwrap();
            let check = Prefix::open(&path, None).and_then(|mut p| p.validate());
            assert!(check.is_err(), "{invalid:?}");
        }
        fs::write(&path, b"3.14158\n").unwrap();
        assert!(Prefix::open(&path, Some(4)).is_err());
        let mut p = Prefix::open(&path, Some(5)).unwrap();
        p.validate().unwrap();
        p.compare_chunk(b"141").unwrap();
        assert!(p.finish().is_err());
        assert!(p.compare_chunk(b"589").is_err());
        assert!(p.compare_chunk(b"59").unwrap_err().contains("place 5"));
    }

    #[test]
    fn chunking_crosses_read_buffers_and_reports_global_offset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        let mut bytes = vec![b'5'; BUFFER * 2 + 81];
        bytes[..2].copy_from_slice(b"3.");
        fs::write(&path, &bytes).unwrap();
        let mut p = Prefix::open(&path, None).unwrap();
        for block in bytes[2..].chunks(19753) {
            p.compare_chunk(block).unwrap();
        }
        p.finish().unwrap();
        p.rewind().unwrap();
        bytes[BUFFER + 2] = b'0';
        let err = p.compare_chunk(&bytes[2..]).unwrap_err();
        assert_eq!(
            err,
            format!("prefix mismatch at decimal place {}", BUFFER + 1)
        );
    }

    #[test]
    fn catches_truncation_even_after_prefetch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.txt");
        fs::write(&path, b"3.14159").unwrap();
        let mut p = Prefix::open(&path, Some(5)).unwrap();
        p.compare_chunk(b"14159").unwrap();
        fs::write(&path, b"3.14").unwrap();
        assert!(p.finish().is_err());
        assert!(p.rewind().is_err());
    }
}
