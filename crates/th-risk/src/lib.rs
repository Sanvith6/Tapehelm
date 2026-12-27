//! `th-risk`: Fail-closed synchronous pre-trade risk kernel and agent command firewall for Tapehelm.

pub mod guard;
pub mod kernel;

pub use guard::{
    check_sebi_algo_preflight, inspect_file_path, inspect_shell_command,
    is_mutating_kite_positionals, is_sensitive_credential_path, should_intercept_kite_args,
    validate_readonly_kite_passthrough, GuardDecision,
};
pub use kernel::{
    PortfolioSnapshot, RiskConfig, RiskKernel, NS_PER_DAY, NS_PER_MIN, NS_PER_SEC,
};
