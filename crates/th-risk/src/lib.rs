//! `th-risk`: Fail-closed synchronous pre-trade risk kernel and agent command firewall for Tapehelm.

pub mod guard;
pub mod guard_mode;
pub mod kernel;

pub use guard::{
    check_sebi_algo_preflight, has_dry_run_flag, inspect_file_path, inspect_shell_command,
    is_kite_credential_reveal_args, is_mutating_kite_positionals, is_sensitive_credential_path,
    is_sensitive_guard_config_path, should_intercept_kite_args,
    validate_readonly_kite_passthrough, GuardDecision,
};
pub use guard_mode::{
    load_guard_mode, load_guard_mode_from_path, load_guard_mode_from_path_at,
    next_nse_close_epoch_ms, parse_duration_to_ms, parse_inr_to_paise, resolve_guard_mode_path,
    save_guard_mode_atomic, save_guard_mode_atomic_to_path, validate_approval_ttl, GuardMode,
    GuardModeConfig, DEFAULT_APPROVAL_TTL_SECS, MAX_APPROVAL_TTL_SECS, MAX_RECAP_DURATION_MS,
    MIN_APPROVAL_TTL_SECS,
};
pub use kernel::{
    PortfolioSnapshot, RiskConfig, RiskKernel, NS_PER_DAY, NS_PER_MIN, NS_PER_SEC,
};
