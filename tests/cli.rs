use std::process::Command;

use serde_json::Value;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_hf-torrent"))
}

#[test]
fn inspect_outputs_offline_json_for_both_desktop_samples() {
    for (name, hash, count) in [
        ("opt-125m", "2ae3c812091737d99c461f9604ddf21200f62800", 1),
        (
            "opt-125m-pytorch-flax",
            "9f2cd52b44f9fb78fdb8413c9d40bb63aa0c3b1a",
            2,
        ),
    ] {
        let result = cli()
            .args(["inspect", "--json", &format!("samples/{name}.torrent")])
            .output()
            .unwrap();
        assert!(result.status.success());
        assert!(result.stderr.is_empty());
        let model: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(model["repo"], "facebook/opt-125m");
        assert_eq!(model["info_hash"], hash);
        assert_eq!(model["files"].as_array().unwrap().len(), count);
        assert_eq!(model["files"][count - 1]["size"], 250540281);
    }
}

#[test]
fn invalid_options_and_conflicting_imports_fail_before_network_or_cache_access() {
    let root = tempfile::tempdir().unwrap();
    for (args, error) in [
        (["--peer", "127.0.0.1:0"], "nonzero"),
        (["--tracker", "file:///bad"], "Invalid tracker"),
        (["--revision", "main"], "pins the revision"),
        (["--include", "*.bin"], "pins the revision"),
        (["--mode", "invalid"], "invalid value"),
        (["--seed-seconds", "0"], "invalid value"),
    ] {
        let result = cli()
            .args(["--json", "download", "missing.torrent", "-o"])
            .arg(root.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(message.contains(error), "{message}");
    }
    let result = cli()
        .args([
            "download",
            "missing.torrent",
            "--mode",
            "peers",
            "--no-discovery",
        ])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Supply --peer"));
    assert_eq!(root.path().read_dir().unwrap().count(), 0);
}
