//! New files are published only after checking every byte on a readback.
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use tempfile::NamedTempFile;

pub fn ensure_new(path: &Path) -> Result<(), String> {
    if path.try_exists().map_err(|e| e.to_string())? {
        return Err(format!(
            "{} exists. Use --check or choose another output file.",
            path.display()
        ));
    }
    let parent = directory(path);
    if !parent.is_dir() {
        return Err(format!(
            "output folder does not exist: {}",
            parent.display()
        ));
    }
    Ok(())
}

fn directory(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn open_check(path: &Path, digits: u64) -> Result<File, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let info = file.metadata().map_err(|e| e.to_string())?;
    if !info.is_file() {
        return Err("expected a regular file".into());
    }
    let bytes = if digits == 0 { 2 } else { digits + 3 };
    if info.len() != bytes {
        return Err(format!(
            "wrong file length for {digits} places: expected {bytes} bytes including one LF, found {}",
            info.len()
        ));
    }
    Ok(file)
}

pub fn compare(mut input: impl Read, expected: &[u8]) -> Result<(), String> {
    let mut buf = vec![0u8; expected.len().clamp(1, 1024 * 1024)];
    let mut offset = 0;
    for block in expected.chunks(buf.len()) {
        let actual = &mut buf[..block.len()];
        input.read_exact(actual).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                "result ended too early".to_owned()
            } else {
                e.to_string()
            }
        })?;
        // The matching case uses the platform's vectorized slice comparison.
        // Search for an individual mismatch only in a block that failed.
        if actual != block {
            let i = actual.iter().zip(block).position(|(a, b)| a != b)
                .ok_or("inconsistent block comparison")?;
            let pos = offset + i;
            if pos >= 2 && pos + 1 < expected.len() {
                return Err(format!("mismatch at decimal place {}", pos - 1));
            }
            return Err(format!(
                "mismatch at byte {} (integer part, point or newline)",
                pos + 1
            ));
        }
        offset += block.len();
    }
    if input.read(&mut buf[..1]).map_err(|e| e.to_string())? != 0 {
        return Err("unexpected data after the result".into());
    }
    Ok(())
}

pub fn save(path: &Path, text: &str) -> Result<(), String> {
    let mut temp = NamedTempFile::new_in(directory(path)).map_err(|e| e.to_string())?;
    let f = temp.as_file_mut();
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    f.rewind().map_err(|e| e.to_string())?;
    compare(f, text.as_bytes()).map_err(|e| format!("output readback failed: {e}"))?;
    temp.persist_noclobber(path)
        .map_err(|e| format!("cannot save {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_mismatch_across_blocks() {
        let mut data = vec![b'1'; 1_150_000];
        let original = data.clone();
        data[1_048_576] = b'9';
        assert_eq!(
            compare(&data[..], &original).unwrap_err(),
            "mismatch at decimal place 1048575"
        );
        assert!(compare(&data[..], &data[..100]).is_err());
        assert!(compare(&data[..100], &data[..]).is_err());
    }

    #[test]
    fn publish_never_replaces_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pi.txt");
        save(&path, "3.14\n").unwrap();
        assert!(save(&path, "corrupt\n").is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "3.14\n");
    }
}
