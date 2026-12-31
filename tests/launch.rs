//! Check the launcher before GPUI or a live connection can start.
use std::process::{Command, Output};

fn launch(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fleet"))
        .args(args)
        .output()
        .expect("run the GPUI Graph launcher")
}

#[test]
fn help_identifies_both_features_and_the_offline_journey() {
    let out = launch(&["--help"]);
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    for label in [
        "GPUI Graph",
        "Compute",
        "--git <repository>",
        "--zed-example",
        "--verify-git",
        "--verify ",
    ] {
        assert!(help.contains(label), "missing {label} in {help}");
    }
}

#[test]
fn conflicting_entry_points_fail_before_reading_a_source() {
    for (args, message) in [
        (&["--git", "private", "--zed-example"][..], "Git entry"),
        (&["--verify-git", "--connect", "machines.json"], "synthetic"),
        (&["--record-git", "dir", "--verify"], "walkthrough"),
        (&["--git"][..], "--git needs a value"),
    ] {
        let out = launch(args);
        assert_eq!(out.status.code(), Some(2));
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains(message), "{args:?} produced {error}");
    }
}
