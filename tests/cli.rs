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
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(log.contains("Chudnovsky"));
    let stamp = log.split_whitespace().next().unwrap().strip_suffix('s').unwrap();
    assert!(stamp.starts_with(|c: char| c.is_ascii_digit()));
    assert_eq!(success(result), b"3.141\n".to_vec());
}

#[test]
fn malformed_input_fails_before_creating_a_file() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        ["-1", "-o", "out"],
        ["1.0000001m", "-o", "out"],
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

#[test]
fn offsets_with_and_without_prerecorded_digits() {
    let dir = tempfile::tempdir().unwrap();
    let prefix = dir.path().join("prefix.txt");
    let known = include_str!("../reference/pi-1000.txt");
    for start in [1, 4, 14, 31, 41, 509, 969] {
        let pos = start + 2;
        fs::write(&prefix, format!("{}\r\n", &known[..pos])).unwrap();
        for with_prefix in [true, false] {
            let mut cmd = pi();
            cmd.args([
                "30",
                "--start",
                &start.to_string(),
                "--verify",
                "--stdout",
                "--cpu",
            ]);
            if with_prefix {
                cmd.arg("--prefix").arg(&prefix);
            }
            let result = success(cmd.output().unwrap());
            assert_eq!(result, format!("{}\n", &known[pos..pos + 30]).as_bytes());
        }
    }
    for bad in ["3.14158", "3.14160", "3.14!59"] {
        fs::write(&prefix, bad).unwrap();
        let r = pi()
            .args(["15", "--stdout", "--prefix"])
            .arg(&prefix)
            .output()
            .unwrap();
        assert!(!r.status.success());
        assert!(r.stdout.is_empty());
    }
}

#[test]
fn restart_extend_and_detect_damaged_state() {
    let dir = tempfile::tempdir().unwrap();
    let invoke = |n: &str| {
        pi().args([n, "--cpu", "--stdout", "--work-dir"])
            .arg(dir.path())
            .env("PIFORGE_MAP_MIB", "1")
            .output()
            .unwrap()
    };
    let a = success(invoke("10k"));
    let b = invoke("200k");
    assert!(String::from_utf8_lossy(&b.stderr).contains("Reusing"));
    let data = success(b);
    assert_eq!(&a[..10_002], &data[..10_002]);
    assert_eq!(success(invoke("200k")), data);
    let state = dir.path().join(".piforge-v2/Chudnovsky.pfc");
    let mut bytes = fs::read(&state).unwrap();
    bytes[100] ^= 1;
    fs::write(state, bytes).unwrap();
    let bad = invoke("200k");
    assert!(!bad.status.success());
    assert!(bad.stdout.is_empty());
}

#[test]
fn no_gpu_substitution_and_no_giant_plan_allocation() {
    let r = pi()
        .args(["100", "--start", "3.14T", "--plan"])
        .output()
        .unwrap();
    assert!(String::from_utf8(success(r))
        .unwrap()
        .contains("3140000000100"));
    let r = pi()
        .args(["1m", "--cuda", "--gpu-name", "no-such-device", "--stdout"])
        .output()
        .unwrap();
    assert!(!r.status.success());
    assert!(r.stdout.is_empty());
}

#[test]
fn large_cpu_range_with_leading_zero() {
    let full = success(pi().args(["100031", "--cpu", "--stdout"]).output().unwrap());
    let range = success(
        pi().args(["100k", "--start", "31", "--cpu", "--stdout"])
            .output().unwrap(),
    );
    assert_eq!(range.len(), 100_001);
    assert_eq!(range[0], b'0');
    assert_eq!(&range[..], &full[33..]);
}

#[test]
fn desktop_progress_separates_formatting_from_publication() {
    let dir = tempfile::tempdir().unwrap();
    let run = || pi().env("PIFORGE_DESKTOP", "1")
        .args(["100k", "--cpu", "--verify", "--work-dir", "data", "--start", "31", "-o", "digits.txt"])
        .current_dir(dir.path()).output().unwrap();
    let out = run();
    let info = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{info}");
    let times: Vec<u64> = info.lines()
        .filter_map(|line| line.strip_prefix("@PF1\ttiming\tend\t"))
        .map(|fields| fields.split('\t').next().unwrap().parse().unwrap())
        .collect();
    assert!(times.len() >= 10 && times.iter().sum::<u64>() > 0, "{info}");
    let mut records = info.lines().filter(|l| l.starts_with("@PF1\t"));
    for expected in ["series\tbegin", "decimal\tend\t100000\t100000", "computed\tend",
                     "second\tbegin", "decimal\tend\t100000\t100000", "write\tbegin",
                     "published\tend\t100000\t100000"] {
        assert!(records.any(|l| l.starts_with(&format!("@PF1\t{expected}"))), "{expected}: {info}");
    }
    let refused = run();
    assert!(!refused.status.success());
    assert!(!String::from_utf8_lossy(&refused.stderr).contains("published"));
}

#[test]
fn list_gpus_and_reject_unavailable_slots() {
    let out = success(pi().arg("--list-gpus").output().unwrap());
    for line in String::from_utf8(out).unwrap().lines() {
        let parts: Vec<_> = line.split('\t').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts[0].starts_with("cuda:") || parts[0].starts_with("opencl:"));
        assert!(parts[1].ends_with(" MiB"));
        assert!(!parts[2].is_empty());
    }
    for id in ["cuda:4294967295", "opencl:4294967295"] {
        let r = pi().args(["10", "--gpu-device", id, "--stdout"]).output().unwrap();
        assert!(!r.status.success());
        assert!(r.stdout.is_empty());
    }
}

#[test]
fn constants_match_directed_mpfr() {
    for row in include_str!("../reference/constants.txt").lines() {
        let fields: Vec<_> = row.split_whitespace().collect();
        let bytes = success(pi().args([fields[1], "--constant", fields[0], "--stdout", "--quiet"])
                             .output().unwrap());
        assert_eq!(format!("{:x}", Sha256::digest(bytes)), fields[2], "{row}");
    }
}

#[test]
fn constant_options_and_segmented_output() {
    for name in ["e", "ln2", "ln10"] {
        let dir = tempfile::tempdir().unwrap();
        let run = |args: &[&str]| pi().current_dir(dir.path())
            .args(["--constant", name]).args(args).output().unwrap();
        success(run(&["100025"]));
        let full = fs::read(dir.path().join(format!("{name}-100025.txt"))).unwrap();
        let tail = success(run(&["25","--start","100k","--stdout"]));
        assert_eq!(&full[100002..], &tail[..]);
        for bad in ["12 --gpu", "10 --prefix x", "4 --work-dir d", "1 --verify",
                    "4 --check x", "10 --constant pi", "1 --start 100m"] {
            assert!(!run(&bad.split_whitespace().collect::<Vec<_>>()).status.success(), "{bad}");
        }
    }
}

#[test]
fn hybrid_spills_and_checks_the_same_digits_without_checkpoints() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| pi().current_dir(dir.path())
        .env("PIFORGE_RAM_MIB", "0").env("PIFORGE_MAP_MIB", "1")
        .args(args).output().unwrap();
    let plan = success(run(&["10B", "--plan", "--hybrid"]));
    assert!(String::from_utf8(plan).unwrap().contains("160.00 GB"));
    assert!(!dir.path().join("pi-work").exists());
    let r = run(&["1m", "--hybrid", "--cpu", "--work-dir", ".", "--stdout"]);
    let log = String::from_utf8_lossy(&r.stderr).to_string();
    let digits = success(r);
    assert_eq!(format!("{:x}", Sha256::digest(digits)),
        "b50ea720602439dcb8a56265b75fadfa4d0a0fbd46d9705693dde14b8a053fb0");
    assert!(log.contains("SSD mappings ") && !log.contains("SSD mappings 0,"), "{log}");
    assert!(!dir.path().join(".piforge-v2").exists());
    let entries: Vec<_> = fs::read_dir(dir.path().join(".piforge-hybrid")).unwrap()
        .map(|e| e.unwrap().file_name()).collect();
    assert_eq!(entries.len(),1);
    assert_eq!(entries[0], "job.lock");
}

#[test]
fn desktop_reports_real_spill_and_worker_count_before_exit() {
    let dir = tempfile::tempdir().unwrap();
    let out = pi().current_dir(dir.path())
        .env("PIFORGE_DESKTOP", "1").env("PIFORGE_RAM_MIB", "0").env("PIFORGE_MAP_MIB", "1")
        .args(["1m", "--cpu", "--speed-test", "--work-dir", ".", "-j", "2"]).output().unwrap();
    let log = String::from_utf8_lossy(&out.stderr);
    assert!(log.contains("@PF1\tarithmetic\tbegin\t2\t"));
    assert!(log.lines().any(|line| {
        let fields: Vec<_> = line.split('\t').collect();
        fields.len() == 7 && fields[..3] == ["@PF1", "resources", "tick"]
            && fields[3].parse::<u64>().unwrap() >= 1 << 20 && fields[4..] == ["0", "0", "0"]
    }), "{log}");
    assert!(success(out).starts_with(b"PASS  Native"));
}

#[test]
fn native_speed_test_keeps_no_digit_file_and_checks_every_block() {
    for size in ["100000", "1300003"] {
        let tmp = tempfile::tempdir().unwrap();
        let out = pi().current_dir(tmp.path()).args([size, "--cpu", "--speed-test", "-j", "2"]).output().unwrap();
        let row = String::from_utf8(success(out)).unwrap();
        assert_eq!(row.lines().count(), 1);
        assert!(row.starts_with(&format!("PASS  Native π  |  {size} places  |  ")));
        assert!(row.trim_end().ends_with("  |  0 GPU products"));
        assert_eq!(tmp.path().read_dir().unwrap().count(), 0);
    }
}
