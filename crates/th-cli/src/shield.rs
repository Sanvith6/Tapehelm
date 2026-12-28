//! Persistent, reversible transparent `kite` PATH shim (`tapehelm shield on | off | status`).
//!
//! Persists state atomically to `~/.tapehelm/shield.json` so `KiteAdapter::from_env` and
//! `tapehelm kite` always resolve the real `kite` binary without recursing into the shim.

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use th_kite::{find_real_kite_on_path, is_tapehelm_shim_path};

#[cfg(not(windows))]
const PROFILE_START: &str = "# >>> tapehelm shield >>>";
#[cfg(not(windows))]
const PROFILE_END: &str = "# <<< tapehelm shield <<<";

/// Persisted `~/.tapehelm/shield.json` configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShieldState {
    /// Whether the transparent `kite` PATH shim is enabled.
    pub enabled: bool,
    /// Absolute path to the real `kite` CLI binary.
    pub real_kite_path: String,
    /// Directory containing the `kite` / `kite.cmd` shim (`~/.tapehelm/shield/bin`).
    pub shim_dir: String,
    /// Full path to the generated shim file.
    pub shim_path: String,
    /// UTC epoch milliseconds when shield was installed.
    pub installed_at_epoch_ms: i64,
}

fn resolve_home(home_override: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(h) = home_override {
        return Ok(h.to_path_buf());
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| "could not resolve home directory (HOME/USERPROFILE unset)".to_owned())
}

fn shield_json_path(home: &Path) -> PathBuf {
    home.join(".tapehelm").join("shield.json")
}

fn shield_bin_dir(home: &Path) -> PathBuf {
    home.join(".tapehelm").join("shield").join("bin")
}

fn shim_file_path(shim_dir: &Path) -> PathBuf {
    if cfg!(windows) {
        shim_dir.join("kite.cmd")
    } else {
        shim_dir.join("kite")
    }
}

fn save_shield_atomic(path: &Path, state: &ShieldState) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid shield.json path '{}'", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    let encoded = serde_json::to_string_pretty(state)
        .map_err(|e| format!("failed to serialize shield.json: {e}"))?;
    let tmp = parent.join(format!(
        ".shield.{}.{}.tmp",
        std::process::id(),
        th_risk::guard_mode::now_epoch_ms()
    ));
    std::fs::write(&tmp, format!("{encoded}\n"))
        .map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed to atomically replace {}: {e}", path.display()));
    }
    Ok(())
}

fn load_shield_state(home: &Path) -> Option<ShieldState> {
    let raw = std::fs::read_to_string(shield_json_path(home)).ok()?;
    serde_json::from_str::<ShieldState>(&raw).ok()
}

/// Entrypoint for `tapehelm shield on | off | status`.
pub fn cmd_shield(args: &[String]) -> ExitCode {
    let Some(sub) = args.first().map(String::as_str) else {
        eprintln!("error: usage: tapehelm shield <on|off|status> [--kite-bin <path>] [--no-path-edit] [--home <dir>] [--json]");
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let mut kite_bin_override: Option<PathBuf> = None;
    let mut no_path_edit = false;
    let mut home_override: Option<PathBuf> = None;
    let mut json_mode = false;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--kite-bin" => {
                let Some(v) = rest.get(i + 1) else {
                    eprintln!("error: missing path after --kite-bin");
                    return ExitCode::from(2);
                };
                kite_bin_override = Some(PathBuf::from(v));
                i += 1;
            }
            "--no-path-edit" => no_path_edit = true,
            "--home" => {
                let Some(v) = rest.get(i + 1) else {
                    eprintln!("error: missing directory after --home");
                    return ExitCode::from(2);
                };
                home_override = Some(PathBuf::from(v));
                i += 1;
            }
            "--json" => json_mode = true,
            other => {
                eprintln!("error: unknown shield flag '{other}'");
                return ExitCode::from(2);
            }
        }
        i += 1;
    }

    let res = match sub {
        "on" => run_shield_on(
            kite_bin_override.as_deref(),
            no_path_edit,
            home_override.as_deref(),
            json_mode,
        ),
        "off" => run_shield_off(no_path_edit, home_override.as_deref(), json_mode),
        "status" => run_shield_status(home_override.as_deref(), json_mode),
        other => Err(format!(
            "unknown shield subcommand '{other}' (expected on|off|status)"
        )),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            if json_mode {
                println!("{}", json!({ "ok": false, "error": msg }));
            } else {
                eprintln!("error: {msg}");
            }
            ExitCode::from(1)
        }
    }
}

/// Enables Tapehelm Shield (`tapehelm shield on`).
pub fn run_shield_on(
    kite_bin_override: Option<&Path>,
    no_path_edit: bool,
    home_override: Option<&Path>,
    json_mode: bool,
) -> Result<(), String> {
    let home = resolve_home(home_override)?;
    let shim_dir = shield_bin_dir(&home);
    let shim_path = shim_file_path(&shim_dir);

    let real_kite = match kite_bin_override {
        Some(p) => {
            if is_tapehelm_shim_path(p) {
                return Err("--kite-bin cannot point inside Tapehelm's own shield shim directory".to_owned());
            }
            if !p.is_file() {
                return Err(format!("specified --kite-bin '{}' does not exist", p.display()));
            }
            p.to_path_buf()
        }
        None => {
            if let Some(env_bin) = std::env::var_os("TAPEHELM_KITE_BIN").filter(|v| !v.is_empty()) {
                let p = PathBuf::from(env_bin);
                if p.is_file() && !is_tapehelm_shim_path(&p) {
                    p
                } else {
                    find_real_kite_on_path().ok_or_else(|| {
                        "kite binary not found on PATH. Install zerodha/kite-cli first or pass --kite-bin <path>.".to_owned()
                    })?
                }
            } else {
                find_real_kite_on_path().ok_or_else(|| {
                    "kite binary not found on PATH. Install zerodha/kite-cli first or pass --kite-bin <path>.".to_owned()
                })?
            }
        }
    };

    let tapehelm_exe = std::env::current_exe()
        .map_err(|e| format!("failed to resolve current tapehelm executable: {e}"))?;

    std::fs::create_dir_all(&shim_dir)
        .map_err(|e| format!("failed to create {}: {e}", shim_dir.display()))?;

    write_shield_shim(&shim_path, &tapehelm_exe, &real_kite)?;

    if !no_path_edit {
        prepend_user_path(&home, &shim_dir)?;
    }

    let state = ShieldState {
        enabled: true,
        real_kite_path: real_kite.display().to_string(),
        shim_dir: shim_dir.display().to_string(),
        shim_path: shim_path.display().to_string(),
        installed_at_epoch_ms: th_risk::guard_mode::now_epoch_ms(),
    };
    save_shield_atomic(&shield_json_path(&home), &state)?;

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "enabled": true,
                "real_kite_path": state.real_kite_path,
                "shim_dir": state.shim_dir,
                "shim_path": state.shim_path,
                "path_edited": !no_path_edit
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        println!("Tapehelm Shield ENABLED.");
        println!("  Real kite: {}", state.real_kite_path);
        println!("  Shim path: {}", state.shim_path);
        println!("  Verify:    kite --version (or open a new terminal and run `tapehelm shield status`)");
        println!("  Rollback:  tapehelm shield off");
    }
    Ok(())
}

/// Disables Tapehelm Shield cleanly with zero residue (`tapehelm shield off`).
pub fn run_shield_off(
    no_path_edit: bool,
    home_override: Option<&Path>,
    json_mode: bool,
) -> Result<(), String> {
    let home = resolve_home(home_override)?;
    let shim_dir = shield_bin_dir(&home);
    let shim_path = shim_file_path(&shim_dir);
    let json_path = shield_json_path(&home);

    if !no_path_edit {
        remove_user_path(&home, &shim_dir)?;
    }
    if shim_path.is_file() {
        let _ = std::fs::remove_file(&shim_path);
    }
    if json_path.is_file() {
        let _ = std::fs::remove_file(&json_path);
    }

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "enabled": false,
                "shim_removed": !shim_path.exists(),
                "path_edited": !no_path_edit
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        println!("Tapehelm Shield DISABLED. Normal `kite` PATH resolution restored.");
    }
    Ok(())
}

/// Prints current shield status (`tapehelm shield status`).
pub fn run_shield_status(home_override: Option<&Path>, json_mode: bool) -> Result<(), String> {
    let home = resolve_home(home_override)?;
    let state = load_shield_state(&home);
    let mode = th_risk::load_guard_mode().mode;
    let shim_dir = shield_bin_dir(&home);
    let shim_path = shim_file_path(&shim_dir);

    let first_kite_on_path = first_kite_executable_on_path();
    let path_resolves_to_shim = first_kite_on_path
        .as_deref()
        .is_some_and(is_tapehelm_shim_path);

    let (enabled, real_kite_path, real_kite_exists) = match &state {
        Some(st) => {
            let exists = Path::new(&st.real_kite_path).is_file();
            (st.enabled && shim_path.is_file(), Some(st.real_kite_path.clone()), exists)
        }
        None => (false, None, false),
    };

    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "enabled": enabled,
                "active_mode": mode.as_str(),
                "real_kite_path": real_kite_path,
                "real_kite_exists": real_kite_exists,
                "shim_path": shim_path.display().to_string(),
                "shim_exists": shim_path.is_file(),
                "path_resolves_to_shim": path_resolves_to_shim,
                "first_kite_on_path": first_kite_on_path.map(|p| p.display().to_string())
            }))
            .map_err(|e| e.to_string())?
        );
    } else {
        println!("Shield:               {}", if enabled { "ENABLED" } else { "DISABLED" });
        println!("Guard Mode:           {}", mode.as_str());
        println!(
            "Real kite:            {} ({})",
            real_kite_path.as_deref().unwrap_or("none"),
            if real_kite_exists { "found" } else { "missing" }
        );
        println!("Shim path:            {}", shim_path.display());
        println!("PATH resolves to shim: {path_resolves_to_shim}");
    }
    Ok(())
}

fn first_kite_executable_on_path() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let candidates: &[&str] = if cfg!(windows) {
        &["kite.cmd", "kite.exe", "kite.bat"]
    } else {
        &["kite"]
    };
    for dir in std::env::split_paths(&path_var) {
        for name in candidates {
            let full = dir.join(name);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

#[cfg(windows)]
fn write_shield_shim(shim_path: &Path, tapehelm_exe: &Path, real_kite: &Path) -> Result<(), String> {
    let content = format!(
        "@echo off\r\nset \"TAPEHELM_KITE_BIN={}\"\r\n\"{}\" kite %*\r\n",
        real_kite.display(),
        tapehelm_exe.display()
    );
    std::fs::write(shim_path, content)
        .map_err(|e| format!("failed to write {}: {e}", shim_path.display()))
}

#[cfg(not(windows))]
fn write_shield_shim(shim_path: &Path, tapehelm_exe: &Path, real_kite: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let rk = real_kite.to_string_lossy().replace('\'', "'\"'\"'");
    let th = tapehelm_exe.to_string_lossy().replace('\'', "'\"'\"'");
    let content = format!(
        "#!/bin/sh\nexport TAPEHELM_KITE_BIN='{rk}'\nexec '{th}' kite \"$@\"\n"
    );
    std::fs::write(shim_path, content)
        .map_err(|e| format!("failed to write {}: {e}", shim_path.display()))?;
    std::fs::set_permissions(shim_path, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to chmod {}: {e}", shim_path.display()))
}

#[cfg(windows)]
fn prepend_user_path(_home: &Path, shim_dir: &Path) -> Result<(), String> {
    let script = r#"
$dir = $env:TAPEHELM_SHIELD_DIR.TrimEnd('\')
$cur = [Environment]::GetEnvironmentVariable('Path', 'User')
$parts = if ($cur) { $cur -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $dir) } } else { @() }
$newPath = (@($env:TAPEHELM_SHIELD_DIR) + $parts) -join ';'
[Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
"#;
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("TAPEHELM_SHIELD_DIR", shim_dir)
        .status()
        .map_err(|e| format!("failed to update Windows User PATH: {e}"))?;
    if !status.success() {
        return Err("failed to update Windows User PATH".to_owned());
    }
    Ok(())
}

#[cfg(windows)]
fn remove_user_path(_home: &Path, shim_dir: &Path) -> Result<(), String> {
    let script = r#"
$dir = $env:TAPEHELM_SHIELD_DIR.TrimEnd('\')
$cur = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($cur) {
    $parts = $cur -split ';' | Where-Object { $_ -and ($_.TrimEnd('\') -ine $dir) }
    [Environment]::SetEnvironmentVariable('Path', ($parts -join ';'), 'User')
}
"#;
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("TAPEHELM_SHIELD_DIR", shim_dir)
        .status()
        .map_err(|e| format!("failed to clean Windows User PATH: {e}"))?;
    if !status.success() {
        return Err("failed to clean Windows User PATH".to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
fn prepend_user_path(home: &Path, shim_dir: &Path) -> Result<(), String> {
    let block = format!(
        "{PROFILE_START}\nexport PATH=\"{}:$PATH\"\n{PROFILE_END}\n",
        shim_dir.display()
    );
    let targets = [home.join(".bashrc"), home.join(".zshrc"), home.join(".profile")];
    for p in targets {
        if !p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(".zshrc") {
            continue;
        }
        let existing = std::fs::read_to_string(&p).unwrap_or_default();
        let cleaned = strip_profile_block(&existing);
        let sep = if cleaned.is_empty() || cleaned.ends_with('\n') { "" } else { "\n" };
        let updated = format!("{cleaned}{sep}{block}");
        std::fs::write(&p, updated)
            .map_err(|e| format!("failed to update {}: {e}", p.display()))?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn remove_user_path(home: &Path, _shim_dir: &Path) -> Result<(), String> {
    let targets = [home.join(".bashrc"), home.join(".zshrc"), home.join(".profile")];
    for p in targets {
        if !p.is_file() {
            continue;
        }
        let existing = std::fs::read_to_string(&p).unwrap_or_default();
        let cleaned = strip_profile_block(&existing);
        if cleaned != existing {
            std::fs::write(&p, cleaned)
                .map_err(|e| format!("failed to clean {}: {e}", p.display()))?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn strip_profile_block(content: &str) -> String {
    let mut out = String::with_capacity(content.len());
    let mut skipping = false;
    for line in content.lines() {
        if line.trim() == PROFILE_START {
            skipping = true;
            continue;
        }
        if line.trim() == PROFILE_END {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}
