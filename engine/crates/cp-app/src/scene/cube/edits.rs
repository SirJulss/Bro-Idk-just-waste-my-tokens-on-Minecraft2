//! A single, versioned terrain overlay for a dedicated pack directory.
//! Only L0 is persistent. Rebuild the edit pyramid against the same base
//! on load. The complete gameplay save format belongs to E8.

use crate::{Failure, scene::generators::CubeSource};
use cp_content::Registry;
use cp_core::{
    coords::{VOXEL_LIMIT, index_to_cell},
    ids::BlockStateId,
    math::IVec3,
};
use cp_save::PackStore;
use cp_voxel::{BaseSource, CellEdit, GeneratorIdentity, VoxelSnapshot};
use serde::{Deserialize, Serialize};

const KEY: &[u8] = b"terrain/edits/v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Overlay {
    generator: String,
    identity: String,
    cells: Vec<Change>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    cell: [i32; 3],
    state: String,
}

fn error(e: impl std::fmt::Display) -> Failure {
    Failure::new(format!("Terrain edits: {e}"))
}

// The land cover and L4 mesh envelope change the render cache's hash and
// version. Neither changes L0. Only key and seed survive both wrappers.
fn terrain_identity<'a>(
    source: &'a CubeSource,
    snapshot: &'a VoxelSnapshot,
) -> Result<&'a GeneratorIdentity, Failure> {
    let base = snapshot.base().identity();
    let plain = source.base();
    if plain.identity().key != base.key || plain.identity().seed != base.seed {
        return Err(error("generator does not match the terrain snapshot"));
    }
    Ok(match source {
        CubeSource::Land(land) => land.identity(),
        CubeSource::Hills(_) | CubeSource::Flat(_) => base,
    })
}

/// Store only authored changes, in chunk and cell order, using stable state keys.
/// Pass the plain source of the world that produced the snapshot.
pub fn save(
    store: &PackStore,
    registry: &Registry,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
) -> Result<(), Failure> {
    let id = terrain_identity(source, snapshot)?;
    let mut overlay = Overlay {
        generator: id.key.clone(),
        identity: format!("{:016x}", id.stable_hash()),
        cells: Vec::new(),
    };
    for (key, layer) in snapshot.overrides() {
        if key.level != 0 {
            continue;
        }
        for i in 0..32 * 32 * 32 {
            let state = layer.get(i);
            if state != BlockStateId::UNCHANGED {
                if state.index() >= registry.state_count() {
                    return Err(error("state absent from this pack"));
                }
                let cell = key.pos * 32 + IVec3::from_array(index_to_cell(i).map(i32::from));
                overlay.cells.push(Change {
                    cell: cell.to_array(),
                    state: registry.state_key(state).into(),
                });
            }
        }
    }
    let bytes = toml::to_string(&overlay).map_err(error)?;
    store.put(KEY, bytes.as_bytes()).map_err(error)?;
    store.flush().map_err(error)
}

/// Validate the entire record before the caller applies any change to an unedited world.
/// Pass the plain source of the world that produced the snapshot.
pub fn load(
    store: &PackStore,
    registry: &Registry,
    source: &CubeSource,
    snapshot: &VoxelSnapshot,
) -> Result<Vec<CellEdit>, Failure> {
    let bytes = store
        .get(KEY)
        .map_err(error)?
        .ok_or_else(|| error("missing terrain overlay"))?;
    let data: Overlay =
        toml::from_str(std::str::from_utf8(&bytes).map_err(error)?).map_err(error)?;
    let id = terrain_identity(source, snapshot)?;
    let current = format!("{:016x}", id.stable_hash());
    if data.generator != id.key || data.identity != current {
        let details = if data.generator == id.key {
            format!(
                "{} (saved hash {}, current hash {current})",
                id.key, data.identity
            )
        } else {
            format!("(saved {}, current {})", data.generator, id.key)
        };
        return Err(error(format!(
            "incompatible terrain generator {details}. Open this world with its original pack."
        )));
    }
    if !snapshot.overrides().is_empty() {
        return Err(error("load into a fresh world"));
    }
    data.cells
        .into_iter()
        .map(|change| {
            if change
                .cell
                .iter()
                .any(|&v| !(-VOXEL_LIMIT..VOXEL_LIMIT).contains(&v))
            {
                return Err(error("cell out of range"));
            }
            let state = registry
                .state(&change.state)
                .ok_or_else(|| error(format!("unknown state {}", change.state)))?;
            Ok(CellEdit {
                cell: IVec3::from_array(change.cell),
                state,
            })
        })
        .collect()
}
