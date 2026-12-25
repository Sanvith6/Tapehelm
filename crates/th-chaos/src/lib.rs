//! `th-chaos`: Deterministic PRNG, offline L2 stress scenarios, fault injector,
//! single-writer sequencer, and `Strategy` runner wiring `th-core`, `th-wal`, `th-book`, and `th-risk`.

pub mod prng;
pub mod scenarios;
pub mod sequencer;
pub mod strategy;

pub use prng::SplitMix64;
pub use scenarios::{ChaosScenario, ChaosStep, FaultEvent, DEFAULT_SYMBOL, DEFAULT_TOKEN};
pub use sequencer::{OrderOutcome, Sequencer, SequencerError, SequencerStats};
pub use strategy::{BarAggregator, OhlcBar, Strategy, StrategyRunReport, BAR_INTERVAL_NS};
