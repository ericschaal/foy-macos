//! Pure planning and verification for Unity shader compilation.
//!
//! The caller imports a Unity inventory, translates each distinct job once,
//! and checks the packed results at the same asset, object and table position.

mod model;
mod plan;
mod product;
mod verify;

pub use model::{
    Asset, Digest, InlineSampler, InstanceArray, Inventory, Job, Kind, Relocation, ShaderObject,
    Stage, is_asset,
};
pub use plan::{GRAPHICS_FLAGS, JobId, Placements, Plan, PlanError, Tools};
pub use product::{
    BufferSlots, ComputeBinding, GraphicsReflection, Product, ProductError, Reflection,
};
pub use verify::{Evidence, Mismatch, Readback, compare};
