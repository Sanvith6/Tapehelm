//! `th-chaos`: Deterministic PRNG, offline L2 stress scenarios, fault injector,
//! and single-writer sequencer wiring `th-core`, `th-wal`, `th-book`, and `th-risk`.

pub mod prng;
pub mod scenarios;
pub mod sequencer;

pub use prng::SplitMix64;
pub use scenarios::{ChaosScenario, ChaosStep, FaultEvent, DEFAULT_SYMBOL, DEFAULT_TOKEN};
pub use sequencer::{OrderOutcome, Sequencer, SequencerError, SequencerStats};
