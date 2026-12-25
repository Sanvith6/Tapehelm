//! `th-risk`: Fail-closed synchronous pre-trade risk kernel for Tapehelm.

pub mod kernel;

pub use kernel::{
    PortfolioSnapshot, RiskConfig, RiskKernel, NS_PER_DAY, NS_PER_MIN, NS_PER_SEC,
};
