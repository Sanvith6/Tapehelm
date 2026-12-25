//! CLI version flag integration tests for `tapehelm`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::process::Command;

#[test]
fn version_flags_and_subcommand_exit_zero() {
    for flag in ["--version", "-V", "version"] {
        let out = Command::new(env!("CARGO_BIN_EXE_tapehelm"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "flag={flag}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            format!("tapehelm {}", env!("CARGO_PKG_VERSION")),
            "flag={flag}"
        );
        assert!(out.stderr.is_empty(), "flag={flag}");
    }
}
