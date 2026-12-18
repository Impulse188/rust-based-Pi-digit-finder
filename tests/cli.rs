use sha2::{Digest, Sha256};
use std::fs;
use std::process::{Command, Output};

fn pi() -> Command {
    Command::new(env!("CARGO_BIN_EXE_piforge"))
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn check_reference(d: &str, hash: &str) {
    let output = pi()
        .args([d, "--stdout", "--verify", "--quiet", "-j", "2"])
        .output()
        .unwrap();
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let bytes = success(output);
    assert_eq!(format!("{:x}", Sha256::digest(bytes)), hash, "{d} places");
}

#[test]
fn both_formulas_match_mpfr_vectors() {
    for row in include_str!("../reference/testsums.txt").lines() {
        let (d, hash) = row.split_once(' ').unwrap();
        if d != "1000000" {
            check_reference(d, hash);
        }
    }
}

#[test]
#[ignore = "one million places, run with cargo test --release -- --include-ignored"]
fn million_places() {
    let row = include_str!("../reference/testsums.txt")
        .lines()
        .last()
        .unwrap();
    let (d, hash) = row.split_once(' ').unwrap();
    assert_eq!(d, "1000000");
    check_reference(d, hash);
}

#[test]
fn identical_output_across_worker_counts() {
    let calc = |n: &str| success(pi().args(["80k", "--stdout", "-j", n]).output().unwrap());
    assert_eq!(calc("1"), calc("4"));
}

#[test]
fn file_check_catches_changes_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("my digits.txt");
    let save = || pi().args(["10k", "-o"]).arg(&path).output().unwrap();
    let check = || pi().args(["10000", "--check"]).arg(&path).output().unwrap();
    success(save());
    let original = fs::read(&path).unwrap();
    assert_eq!(original.len(), 10_003);
    success(check());
    for i in [0, 1, 2, 5001, 10_001, 10_002] {
        let mut bad = original.clone();
        bad[i] = if bad[i] == b'1' { b'0' } else { b'1' };
        fs::write(&path, &bad).unwrap();
        assert!(!check().status.success(), "changed byte {i}");
        assert!(!save().status.success());
        assert_eq!(fs::read(&path).unwrap(), bad);
    }
    fs::write(&path, &original[..10_002]).unwrap();
    assert!(!check().status.success());
    let mut extra = original.clone();
    extra.push(b'\n');
    fs::write(&path, extra).unwrap();
    assert!(!check().status.success());
}

#[test]
fn clean_stdout_progress_on_stderr() {
    let result = pi().args(["3", "--stdout"]).output().unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("Chudnovsky"));
    assert_eq!(success(result), b"3.141\n".to_vec());
}

#[test]
fn malformed_input_fails_before_creating_a_file() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        ["-1", "-o", "out"],
        ["1.2m", "-o", "out"],
        ["10", "--threads", "0"],
        ["1m", "--check", "missing"],
        ["1", "--stdout", "--check"],
    ] {
        let out = pi().args(args).current_dir(dir.path()).output().unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!out.stderr.is_empty());
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}
