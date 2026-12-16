//! Integration test: the shipped binary's CLI surface.

use std::process::{Command, Stdio};

fn bin() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_desknamer"));
    // isolate config/autostart from the real user
    let dir = std::env::temp_dir().join(format!("desknamer-cli-it-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    cmd.env("DESKNAMER_CONFIG", dir.join("config.json"))
        .env("HOME", &dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

fn run(args: &[&str]) -> (String, String, i32) {
    let out = bin().args(args).output().expect("spawn desknamer");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code().unwrap_or(-1),
    )
}

#[test]
fn version_and_help() {
    let (stdout, _, code) = run(&["version"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("DeskNamer 1.0.0"), "got: {}", stdout);

    let (stdout, _, code) = run(&["help"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("simulate"));
}

#[test]
fn status_with_simulated_backend() {
    let (stdout, stderr, code) = run(&["status", "--backend", "simulate"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("backend=simulated"), "got: {}", stdout);
    assert!(stdout.contains("Desktop 1"), "got: {}", stdout);
}

#[test]
fn autostart_roundtrip() {
    let (stdout, _, code) = run(&["autostart", "status"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("disabled"), "got: {}", stdout);

    let (stdout, _, code) = run(&["autostart", "enable"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("enabled"), "got: {}", stdout);

    let (stdout, _, code) = run(&["autostart", "status"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("enabled"), "got: {}", stdout);

    let (_, _, code) = run(&["autostart", "disable"]);
    assert_eq!(code, 0);
    let (stdout, _, _) = run(&["autostart", "status"]);
    assert!(stdout.contains("disabled"));
}

#[test]
fn unknown_command_exits_with_guidance() {
    let (_, stderr, code) = run(&["frobnicate"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("unknown command"), "got: {}", stderr);
    assert!(stderr.contains("USAGE"), "should print help");
}

#[test]
fn doctor_runs_with_simulated_backend() {
    let (stdout, stderr, code) = run(&["doctor", "--backend", "simulate"]);
    assert_eq!(code, 0, "stderr: {}", stderr);
    assert!(stdout.contains("backend:"), "got: {}", stdout);
    assert!(stdout.contains("simulated"), "got: {}", stdout);
    assert!(stdout.contains("config:"), "got: {}", stdout);
    assert!(stdout.contains("panel:"), "got: {}", stdout);
    assert!(stdout.contains("autostart:"), "got: {}", stdout);
}
