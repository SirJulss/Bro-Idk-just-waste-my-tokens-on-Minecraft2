//! E5 atmosphere over the rounded level sets of the environment body.

mod froxel;
pub use froxel::FroxelFrame;
mod medium;
pub use medium::{Medium, Profile, SkyIrradiance, Transport};
mod pass;
pub use pass::{AtmosphereInputs, AtmospherePass};
mod weather;
pub use weather::{CLOSED, WIDTH_STEP, Weather};
#[cfg(test)]
mod tests;
