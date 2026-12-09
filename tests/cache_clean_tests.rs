use std::fs;
use std::process::Command;
use tempfile::tempdir;

const VALID_MANIFEST: &str = r#"{
    "test_name": "example",
    "initial_route": "/",
    "recorded_at": "2026-01-01T00:00:00Z",
    "steps": []
}"#;

fn run_clean(cache_dir: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_openreview"))
        .args(["e2e", "cache", "clean", "--cache-dir"])
        .arg(cache_dir)
        .output()
        .expect("run cache clean")
}

#[test]
fn clean_removes_only_owned_replay_artifacts() {
    let dir = tempdir().unwrap();
    let cache = dir.path();
    fs::write(cache.join("example.replay.json"), VALID_MANIFEST).unwrap();
    // Leftover atomic-write temp file for a replay manifest.
    fs::write(cache.join("example.replay.tmp.1234"), "{\"partial").unwrap();
    // Unrelated and unvalidated entries must survive.
    fs::write(cache.join("notes.txt"), "important notes").unwrap();
    fs::write(cache.join("bogus.replay.json"), "not a manifest").unwrap();
    fs::create_dir(cache.join("nested")).unwrap();
    fs::write(cache.join("nested").join("keep.txt"), "nested data").unwrap();

    let output = run_clean(cache);
    assert!(
        output.status.success(),
        "clean failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(!cache.join("example.replay.json").exists());
    assert!(!cache.join("example.replay.tmp.1234").exists());
    assert_eq!(
        fs::read_to_string(cache.join("notes.txt")).unwrap(),
        "important notes"
    );
    assert_eq!(
        fs::read_to_string(cache.join("bogus.replay.json")).unwrap(),
        "not a manifest"
    );
    assert_eq!(
        fs::read_to_string(cache.join("nested").join("keep.txt")).unwrap(),
        "nested data"
    );
    assert!(cache.is_dir(), "cache directory itself must be preserved");
}

#[cfg(unix)]
#[test]
fn clean_does_not_follow_symlinks() {
    let dir = tempdir().unwrap();
    let cache = dir.path().join("cache");
    fs::create_dir(&cache).unwrap();
    let outside = dir.path().join("outside.txt");
    fs::write(&outside, "outside data").unwrap();
    std::os::unix::fs::symlink(&outside, cache.join("linked.replay.json")).unwrap();
    fs::write(cache.join("example.replay.json"), VALID_MANIFEST).unwrap();

    let output = run_clean(&cache);
    assert!(
        output.status.success(),
        "clean failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert_eq!(fs::read_to_string(&outside).unwrap(), "outside data");
    assert!(
        cache.join("linked.replay.json").symlink_metadata().is_ok(),
        "symlink entry itself must be preserved"
    );
    assert!(!cache.join("example.replay.json").exists());
}

#[test]
fn clean_missing_cache_dir_is_safe() {
    let dir = tempdir().unwrap();
    let missing = dir.path().join("no-such-cache");
    let output = run_clean(&missing);
    assert!(
        output.status.success(),
        "clean of missing dir failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn clean_rejects_a_regular_file_as_cache_dir() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    fs::write(&file, "precious").unwrap();
    let output = run_clean(&file);
    assert!(!output.status.success(), "clean must reject a file path");
    assert_eq!(fs::read_to_string(&file).unwrap(), "precious");
}
