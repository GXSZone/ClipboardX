#![forbid(unsafe_code)]

//! Pure-functional window shell state machine, deterministic focus stack, capability-driven
//! shell policies, multi-monitor magnetic capsule geometry, hover triangle aim corridor,
//! and order-preserving list selection navigation.

pub mod dock_geometry;
pub mod focus_stack;
pub mod fsm;
pub mod hover_corridor;
pub mod list_nav;
pub mod policy;
mod popup_geometry;

pub use dock_geometry::*;
pub use focus_stack::*;
pub use fsm::*;
pub use hover_corridor::*;
pub use list_nav::*;
pub use policy::*;
