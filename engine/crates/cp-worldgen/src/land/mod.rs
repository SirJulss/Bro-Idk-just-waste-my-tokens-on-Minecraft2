//! Data-driven cube terrain. Simulation and conservative render sources have distinct identities.
mod coast;
mod cover;
mod definition;
mod field;
mod forms;
mod loader;
mod queries;
mod selection;
mod source;
mod spans;
mod surface;
mod trees;
pub mod water;

pub use definition::LandDef;
pub use forms::{
    Blades, ColumnGrid, MacroForm, Metric, Rim, Round, RoundClass, Shelf, Step, Steps, Valley,
};
pub use loader::LandLoadError;
pub use selection::{FaceClimate, Landform, NoiseDef};
pub use source::LandSource;
pub use spans::BoxSpan;
pub use surface::{Column, ColumnWater, Pool, Skin};
pub use trees::grown::{Forest, GrownTree};

#[cfg(test)]
mod checks;
#[cfg(test)]
mod forecast;
#[cfg(test)]
mod geography;
#[cfg(test)]
mod perspective;
#[cfg(test)]
mod pictures;
#[cfg(test)]
mod scan;
#[cfg(test)]
mod seams;
#[cfg(test)]
mod skyline;
#[cfg(test)]
mod timing;
#[cfg(test)]
mod trials;
