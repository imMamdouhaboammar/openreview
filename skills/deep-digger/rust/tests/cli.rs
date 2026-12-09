use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn fixture() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../evals/fixtures/failing_input.txt")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn missing_output_parent_fails_before_oracle_invocation() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let missing_parent = std::env::temp_dir().join(format!(
        "deep-digger-missing-{}-{nonce}",
        std::process::id()
    ));
    let result = Command::new(env!("CARGO_BIN_EXE_deep-digger-min"))
        .args(["--input", &fixture(), "--output"])
        .arg(missing_parent.join("result.txt"))
        .args(["--allow-exec", "--", "nonexistent-oracle", "{input}"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("output parent directory must exist"));
}

#[test]
fn repeats_restore_candidate_after_oracle_mutation() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "deep-digger-restore-{}-{nonce}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let input = dir.join("input.txt");
    fs::write(&input, "BUG\n").unwrap();
    let seen = dir.join("seen.log");
    // Harmless oracle: records what it read, then overwrites its input file.
    let oracle = dir.join("oracle.py");
    fs::write(
        &oracle,
        "import pathlib,sys\n\
         p=pathlib.Path(sys.argv[1]);data=p.read_bytes()\n\
         open(sys.argv[2],'a').write(repr(data)+'\\n')\n\
         p.write_bytes(b'changed\\n')\n\
         sys.exit(1 if b'BUG' in data else 0)\n",
    )
    .unwrap();
    let output = dir.join("result.txt");
    let result = Command::new(env!("CARGO_BIN_EXE_deep-digger-min"))
        .args(["--input"])
        .arg(&input)
        .args(["--output"])
        .arg(&output)
        .args(["--repeats", "3", "--allow-exec", "--", "python3"])
        .arg(&oracle)
        .arg("{input}")
        .arg(&seen)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read_to_string(&output).unwrap(), "BUG\n");
    let seen = fs::read_to_string(&seen).unwrap();
    assert!(
        !seen.contains("changed"),
        "repeats observed mutated input: {seen}"
    );
    assert_eq!(
        seen.lines().take(3).collect::<Vec<_>>(),
        vec!["b'BUG\\n'", "b'BUG\\n'", "b'BUG\\n'"]
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn excessive_timeout_fails_preflight() {
    let result = Command::new(env!("CARGO_BIN_EXE_deep-digger-min"))
        .args([
            "--input",
            &fixture(),
            "--output",
            "unused-output",
            "--timeout",
            "601",
            "--allow-exec",
            "--",
            "nonexistent-oracle",
            "{input}",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("--timeout must be between"));
}

#[test]
fn invalid_granularity_fails_preflight() {
    let result = Command::new(env!("CARGO_BIN_EXE_deep-digger-min"))
        .args([
            "--input",
            &fixture(),
            "--output",
            "unused-output",
            "--granularity",
            "invalid_mode",
            "--allow-exec",
            "--",
            "nonexistent-oracle",
            "{input}",
        ])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("invalid --granularity"));
}
