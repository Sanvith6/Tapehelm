//! `th-core`: Zero-float fixed-point primitives, zero-allocation L2 tick types,
//! canonical event model, and broker-agnostic traits for Tapehelm.

pub mod primitives;
pub mod traits;
pub mod types;

pub use primitives::{CoreError, Price, Qty, PRICE_DECIMALS, PRICE_SCALE};
pub use traits::{BrokerAdapter, BrokerHealth, Clock, SimulatedClock, SystemClock};
pub use types::{
    DepthLevel, Event, ExecutionMode, FillEvent, InstrumentToken, L2Tick, OrderIntent, OrderType,
    Product, RiskVerdict, Side, Exchange,
};
