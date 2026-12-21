//! The ground map: what kind of land lies under the surfaces of the drawn grids, as a small
//! texture over their x-z plane that the G-buffer pass samples. It colours grass and leaves
//! by the land they grow on and lays ground cover (flowers, fallen leaves, straw) on the
//! tops of grass blocks, so that a heath, a forest floor and a lush meadow differ although
//! they are made of one grass block (contract §8: "generated far surfaces tinted from macro
//! maps"; until macro maps exist, the application builds the map from its generator).
//!
//! The map may carry the **relief** of the land under the same texels (contract §6: the macro
//! maps hold a normal): the smoothed normal of the ground and how far a place lies above or
//! below its surroundings. The lighting pass shades natural ground from a distance with that
//! normal instead of the normals of its one-metre faces, so that a mountain shows its sunlit
//! and its averted flanks and a hillside its slope, not a contour line per step, and darkens
//! gullies and hollows a little.
//!
//! cp-render knows no generator: the map is plain data, four channels per texel and layer.

use cp_core::det;
use wgpu::util::DeviceExt;

use super::scene::VoxelError;

/// A ground map over a square of the grid plane.
///
/// Texel `(i, j)` (x fastest) covers the grid x from `origin[0] + i · texel_metres` and z from
/// `origin[1] + j · texel_metres`, one `texel_metres` square; the shader filters the texels
/// bilinearly between their centres and clamps at the border. The channels of `texels`,
/// `0..=255`:
///
/// | channel | meaning |
/// |---|---|
/// | r | dryness of the region: 0 lush lowland, 128 neither, 255 dry heath |
/// | g | canopy: the share of the ground under the crowns of trees (0 open land, 255 a forest's core) |
/// | b | how alpine the place is: 0 below, 255 near the snow line |
/// | a | 255 where the map holds data; 0 means "no map" and the shader keeps its defaults |
///
/// The channels of `relief` (empty for a map without relief; see
/// [`GroundMap::relief_texel`]):
///
/// | channel | meaning |
/// |---|---|
/// | r, g | x and z of the smoothed unit normal of the ground (grid axes, y up), `128 + 127 · n` |
/// | b | cavity: height above (> 128) or below (< 128) the mean of the surroundings, [`GroundMap::CAVITY_METRES`] at 255 and 1 |
/// | a | 255 where the relief holds data, 0 elsewhere |
///
/// The G-buffer pass reads the map by the grid coordinates of its fragments; the lighting
/// pass by render-space positions and the camera's position in its reference frame, so the
/// map must lie in the x-z plane of the camera's frame (a body's grid seen from its own frame,
/// pose [`super::GridPose::IDENTITY`], as in every scene of E2).
#[derive(Clone, Debug, PartialEq)]
pub struct GroundMap {
    /// Grid x and z (m) of the corner of texel `(0, 0)`.
    pub origin: [f64; 2],
    /// Edge of a texel (m), finite and > 0.
    pub texel_metres: f64,
    /// Texels per side, `1..=GroundMap::MAX_SIZE`.
    pub size: u32,
    /// `size * size` texels, x fastest.
    pub texels: Vec<[u8; 4]>,
    /// The relief under the same texels, `size * size` of them, or empty.
    pub relief: Vec<[u8; 4]>,
}

impl GroundMap {
    /// Largest side of a map in texels.
    pub const MAX_SIZE: u32 = 4096;

    /// The texel of a place without data: neither dry nor lush, no wood, not alpine, and an
    /// alpha of 0, so the shader uses its defaults.
    pub const NO_DATA: [u8; 4] = [128, 0, 0, 0];

    /// The relief texel of a place without relief: level, neither above nor below its
    /// surroundings, alpha 0.
    pub const NO_RELIEF: [u8; 4] = [128, 128, 128, 0];

    /// The cavity (m) that the relief's blue channel reaches at 255 (above the surroundings)
    /// and 1 (below them).
    pub const CAVITY_METRES: f64 = 12.0;

    /// A map that holds nothing (one texel of [`GroundMap::NO_DATA`], no relief).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            origin: [0.0, 0.0],
            texel_metres: 1.0,
            size: 1,
            texels: vec![Self::NO_DATA],
            relief: Vec::new(),
        }
    }

    /// The relief texel of a place whose smoothed ground normal (grid axes, y up, need not be
    /// normalised; a normal facing down counts as level) is `normal` and which lies `cavity`
    /// metres above (positive) or below (negative) the mean of its surroundings, clamped to
    /// [`GroundMap::CAVITY_METRES`].
    #[must_use]
    pub fn relief_texel(normal: [f64; 3], cavity: f64) -> [u8; 4] {
        let length = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
        let (x, z) = if normal[1] > 0.0 && length.is_finite() && length > 0.0 {
            (normal[0] / length, normal[2] / length)
        } else {
            (0.0, 0.0)
        };
        let byte = |value: f64| (128.0 + 127.0 * det::clamp(value, -1.0, 1.0)).round() as u8;
        let cavity = if cavity.is_finite() {
            cavity / Self::CAVITY_METRES
        } else {
            0.0
        };
        [byte(x), byte(z), byte(cavity), 255]
    }

    /// Checks the documented ranges.
    ///
    /// # Errors
    /// [`VoxelError::InvalidGroundMap`] for a size out of range, a texel count that does not
    /// match it, or a texel size or origin that is not finite and positive.
    pub fn validate(&self) -> Result<(), VoxelError> {
        let invalid = |reason| Err(VoxelError::InvalidGroundMap { reason });
        if self.size == 0 || self.size > Self::MAX_SIZE {
            return invalid("the side must be 1 to 4096 texels");
        }
        let count = (self.size as usize) * (self.size as usize);
        if self.texels.len() != count {
            return invalid("the map must hold size * size texels");
        }
        if !self.relief.is_empty() && self.relief.len() != count {
            return invalid("the relief must be empty or hold size * size texels");
        }
        if !(self.texel_metres.is_finite() && self.texel_metres > 0.0) {
            return invalid("the texel edge must be finite and positive");
        }
        if !self.origin.iter().all(|value| value.is_finite()) {
            return invalid("the origin must be finite");
        }
        Ok(())
    }

    /// The four values of the frame uniform: origin x and z (m) and `1 / (size · texel)`
    /// (the scale from metres to texture coordinates), and the side in texels.
    pub(crate) fn uniform(&self) -> [f32; 4] {
        let extent = f64::from(self.size) * self.texel_metres;
        [
            self.origin[0] as f32,
            self.origin[1] as f32,
            (1.0 / extent) as f32,
            self.size as f32,
        ]
    }
}

/// The ground maps of a cube body (docs/STREAMING.md §6.8): one square map per face, with the
/// channels of [`GroundMap::texels`], texel `(i, j)` (i fastest) covering the face-local
/// chart coordinates `a = q_u` and `b = q_v` (metres relative to the cube centre along the
/// face's tangent axes `u = (n + 1) % 3`, `v = (n + 2) % 3`, contract §2.3) from
/// `−half_edge_m + i · texel_m` and `−half_edge_m + j · texel_m`, one `texel_m` square.
/// Items with a [`super::UpMode::Face`] or [`super::UpMode::PerCell`] mode sample the layer of
/// their up face at `uv = ((a + R) / (size · texel), (b + R) / (size · texel))`; the lighting
/// pass draws no ground-map patterns while face maps are bound.
/// A painted map with complete coverage can encode its canopy in alpha
/// (238 spruce, 246 oak, 248 birch, 250 autumn). All mean full map weight.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceGroundMaps {
    /// Half the edge of the cube, `R` (m), finite and > 0.
    pub half_edge_m: f64,
    /// Edge of a texel (m), finite and > 0 (64 m for Heimat).
    pub texel_m: f64,
    /// Texels per side, `1..=GroundMap::MAX_SIZE` (640 for Heimat).
    pub size: u32,
    /// Per face in [`cp_core::face::Face::index`] order: `size * size` texels.
    pub texels: [Vec<[u8; 4]>; 6],
    /// Per face: the relief under the same texels, or empty. E3 validates it but draws faces
    /// without it (§6.8 makes relief on faces optional); nothing is uploaded.
    pub relief: [Vec<[u8; 4]>; 6],
}

impl FaceGroundMaps {
    /// Checks the documented ranges.
    ///
    /// # Errors
    /// [`VoxelError::InvalidGroundMap`] for a size out of range, a layer whose texel count
    /// does not match it, or an edge or texel size that is not finite and positive.
    pub fn validate(&self) -> Result<(), VoxelError> {
        let invalid = |reason| Err(VoxelError::InvalidGroundMap { reason });
        if self.size == 0 || self.size > GroundMap::MAX_SIZE {
            return invalid("the side must be 1 to 4096 texels");
        }
        let count = (self.size as usize) * (self.size as usize);
        if self.texels.iter().any(|layer| layer.len() != count) {
            return invalid("every face map must hold size * size texels");
        }
        if self
            .relief
            .iter()
            .any(|layer| !layer.is_empty() && layer.len() != count)
        {
            return invalid("a face relief must be empty or hold size * size texels");
        }
        if !(self.texel_m.is_finite() && self.texel_m > 0.0) {
            return invalid("the texel edge must be finite and positive");
        }
        if !(self.half_edge_m.is_finite() && self.half_edge_m > 0.0) {
            return invalid("the half edge must be finite and positive");
        }
        Ok(())
    }

    /// The four values of the frame uniform in face mode: `R` (m), `1 / (size · texel)`
    /// (1/m), the texel edge (m) and the side in texels.
    pub(crate) fn uniform(&self) -> [f32; 4] {
        let extent = f64::from(self.size) * self.texel_m;
        [
            self.half_edge_m as f32,
            (1.0 / extent) as f32,
            self.texel_m as f32,
            self.size as f32,
        ]
    }
}

/// The ground map on the GPU: two `Rgba8Unorm` texture arrays of one mip level (the land, one
/// layer for a plane map and six for face maps, and the relief of a plane map; a 1 x 1 texel of
/// [`GroundMap::NO_RELIEF`] without relief) and their array views.
#[derive(Debug)]
pub(crate) struct GroundTexture {
    pub(crate) sets: Option<wgpu::Buffer>,
    pub(crate) view: wgpu::TextureView,
    pub(crate) relief_view: wgpu::TextureView,
    pub(crate) uniform: [f32; 4],
    /// The map's origin in the grid (m), for the lighting pass's view of it (plane maps).
    pub(crate) origin: [f64; 2],
    /// Whether the map carries relief the lighting pass reads.
    pub(crate) relief: bool,
    /// 0 for a plane map, 1 for face maps (`GpuFrame::mode[3]`).
    pub(crate) mode: u32,
    /// Bytes of both textures.
    pub(crate) bytes: u64,
}

/// Format of the ground map textures.
pub(crate) const GROUND_MAP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Creates a square `Rgba8Unorm` texture array of `size` texels with one layer per entry of
/// `layers` and returns its array view and its bytes.
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    size: u32,
    layers: &[(u32, &[[u8; 4]])],
) -> (wgpu::TextureView, u64) {
    let extent = wgpu::Extent3d {
        width: size,
        height: size,
        depth_or_array_layers: layers.len() as u32,
    };
    upload_regions(
        device,
        queue,
        label,
        extent,
        layers.iter().enumerate().map(|(z, &(side, pixels))| {
            (
                wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: z as u32,
                },
                side,
                pixels,
            )
        }),
    )
}

fn upload_regions<'a>(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: &str,
    extent: wgpu::Extent3d,
    regions: impl Iterator<Item = (wgpu::Origin3d, u32, &'a [[u8; 4]])>,
) -> (wgpu::TextureView, u64) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: GROUND_MAP_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (origin, side, texels) in regions {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin,
                aspect: wgpu::TextureAspect::All,
            },
            texels.as_flattened(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * side),
                rows_per_image: Some(side),
            },
            wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    (
        view,
        u64::from(extent.width)
            * u64::from(extent.height)
            * 4
            * u64::from(extent.depth_or_array_layers),
    )
}

/// First-fit decreasing shelves. Six parallel layers store the same rectangle
/// for all faces. A new group of six starts at the device's height limit.
fn atlas_layout(maps: &[FaceGroundMaps], max_height: u32) -> (wgpu::Extent3d, Vec<wgpu::Origin3d>) {
    let mut order: Vec<_> = (0..maps.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(maps[i].size));
    let width = maps[order[0]].size;
    let mut shelves: Vec<(wgpu::Origin3d, u32)> = Vec::new();
    let mut origins = vec![wgpu::Origin3d::ZERO; maps.len()];
    let (mut bottom, mut height, mut layer) = (0, 0, 0);
    for i in order {
        let side = maps[i].size;
        let origin = if let Some((next, _)) = shelves
            .iter_mut()
            .find(|(next, h)| *h >= side && next.x + side <= width)
        {
            let at = *next;
            next.x += side;
            at
        } else {
            if bottom + side > max_height {
                bottom = 0;
                layer += 6;
            }
            let at = wgpu::Origin3d {
                x: 0,
                y: bottom,
                z: layer,
            };
            shelves.push((wgpu::Origin3d { x: side, ..at }, side));
            bottom += side;
            height = height.max(bottom);
            at
        };
        origins[i] = origin;
    }
    (
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: layer + 6,
        },
        origins,
    )
}

impl GroundTexture {
    fn set_uniforms(
        device: &wgpu::Device,
        maps: &[FaceGroundMaps],
        origins: &[wgpu::Origin3d],
    ) -> wgpu::Buffer {
        let mut sets = [[[0f32; 4]; 2]; 16];
        for ((row, map), at) in sets.iter_mut().zip(maps).zip(origins) {
            *row = [
                map.uniform(),
                [at.x as f32, at.y as f32, at.z as f32, maps.len() as f32],
            ];
        }
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("body ground map extents"),
            contents: bytemuck::bytes_of(&sets),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    }

    /// Creates the textures of `map` (already validated) and uploads them.
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        map: &GroundMap,
        universe: bool,
    ) -> Self {
        let (view, land_bytes) = upload(
            device,
            queue,
            "voxel ground map",
            map.size,
            &[(map.size, &map.texels)],
        );
        let relief = !map.relief.is_empty();
        let (relief_view, relief_bytes) = if relief {
            upload(
                device,
                queue,
                "voxel ground relief",
                map.size,
                &[(map.size, &map.relief)],
            )
        } else {
            no_relief(device, queue)
        };
        Self {
            view,
            relief_view,
            uniform: map.uniform(),
            sets: universe.then(|| Self::set_uniforms(device, &[], &[])),
            origin: map.origin,
            relief,
            mode: 0,
            bytes: land_bytes + relief_bytes,
        }
    }

    /// Creates the textures of the face maps `maps` (already validated) and uploads them.
    pub(crate) fn faces(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        maps: &[FaceGroundMaps],
        universe: bool,
    ) -> Self {
        let (extent, origins) = atlas_layout(maps, device.limits().max_texture_dimension_2d);
        let regions = maps.iter().zip(&origins).flat_map(|(map, &origin)| {
            map.texels.iter().enumerate().map(move |(face, pixels)| {
                (
                    wgpu::Origin3d {
                        z: origin.z + face as u32,
                        ..origin
                    },
                    map.size,
                    pixels.as_slice(),
                )
            })
        });
        let (view, land_bytes) =
            upload_regions(device, queue, "voxel face ground maps", extent, regions);
        let (relief_view, relief_bytes) = no_relief(device, queue);
        Self {
            view,
            relief_view,
            uniform: maps[0].uniform(),
            sets: universe.then(|| Self::set_uniforms(device, maps, &origins)),
            origin: [0.0, 0.0],
            relief: false,
            mode: 1,
            bytes: land_bytes + relief_bytes,
        }
    }

    /// The lighting pass's view of the map for a camera at `camera` (m, in its reference
    /// frame, whose x-z plane a plane map lies in): render-space x and z of the map's corner,
    /// 1 when the map carries relief (0 otherwise), and zero.
    pub(crate) fn view_uniform(&self, camera: [f64; 3]) -> [f32; 4] {
        [
            (self.origin[0] - camera[0]) as f32,
            (self.origin[1] - camera[2]) as f32,
            if self.relief { 1.0 } else { 0.0 },
            0.0,
        ]
    }
}

/// The one-texel relief of a map without relief.
fn no_relief(device: &wgpu::Device, queue: &wgpu::Queue) -> (wgpu::TextureView, u64) {
    upload(
        device,
        queue,
        "voxel ground relief",
        1,
        &[(1, &[GroundMap::NO_RELIEF])],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_are_checked_and_scaled() {
        let empty = GroundMap::empty();
        assert_eq!(empty.validate(), Ok(()));
        assert_eq!(empty.texels, [GroundMap::NO_DATA]);
        assert!(empty.relief.is_empty());
        assert_eq!(GroundMap::NO_DATA[3], 0);
        assert_eq!(GroundMap::NO_RELIEF[3], 0);
        let map = GroundMap {
            origin: [-1024.0, 512.0],
            texel_metres: 16.0,
            size: 128,
            texels: vec![[1, 2, 3, 255]; 128 * 128],
            relief: vec![[128, 128, 128, 255]; 128 * 128],
        };
        assert_eq!(map.validate(), Ok(()));
        assert_eq!(map.uniform(), [-1024.0, 512.0, 1.0 / 2048.0, 128.0]);
        let bad = [
            GroundMap {
                size: 0,
                texels: Vec::new(),
                ..map.clone()
            },
            GroundMap {
                texels: vec![[0; 4]; 3],
                ..map.clone()
            },
            GroundMap {
                relief: vec![[0; 4]; 3],
                ..map.clone()
            },
            GroundMap {
                texel_metres: 0.0,
                ..map.clone()
            },
            GroundMap {
                origin: [f64::NAN, 0.0],
                ..map.clone()
            },
        ];
        for map in bad {
            assert!(matches!(
                map.validate(),
                Err(VoxelError::InvalidGroundMap { .. })
            ));
        }
    }

    #[test]
    fn face_maps_are_checked_and_scaled() {
        let maps = FaceGroundMaps {
            half_edge_m: 20_480.0,
            texel_m: 64.0,
            size: 640,
            texels: std::array::from_fn(|_| vec![[128, 0, 0, 255]; 640 * 640]),
            relief: Default::default(),
        };
        assert_eq!(maps.validate(), Ok(()));
        // Heimat: R, 1 / (2R) for maps that span the face, the texel, the side.
        assert_eq!(maps.uniform(), [20_480.0, 1.0 / 40_960.0, 64.0, 640.0]);
        let mut bad = maps.clone();
        bad.texels[3].pop();
        assert!(bad.validate().is_err());
        let mut bad = maps.clone();
        bad.relief[2] = vec![[0; 4]; 7];
        assert!(bad.validate().is_err());
        let mut relief = maps.clone();
        relief.relief[2] = vec![GroundMap::NO_RELIEF; 640 * 640];
        assert_eq!(relief.validate(), Ok(()));
        for bad in [
            FaceGroundMaps {
                size: 0,
                ..maps.clone()
            },
            FaceGroundMaps {
                texel_m: f64::NAN,
                ..maps.clone()
            },
            FaceGroundMaps {
                half_edge_m: -1.0,
                ..maps.clone()
            },
        ] {
            assert!(matches!(
                bad.validate(),
                Err(VoxelError::InvalidGroundMap { .. })
            ));
        }
    }

    #[test]
    fn relief_texels_encode_the_normal_and_the_cavity() {
        // Level ground in the middle of its surroundings.
        assert_eq!(
            GroundMap::relief_texel([0.0, 1.0, 0.0], 0.0),
            [128, 128, 128, 255]
        );
        // A slope rising towards -x (its normal leans towards +x), in a hollow.
        let texel = GroundMap::relief_texel([1.0, 1.0, 0.0], -6.0);
        let decode = |byte: u8| (f64::from(byte) - 128.0) / 127.0;
        assert!((decode(texel[0]) - std::f64::consts::FRAC_1_SQRT_2).abs() < 0.01);
        assert_eq!(texel[1], 128);
        assert!((decode(texel[2]) * GroundMap::CAVITY_METRES + 6.0).abs() < 0.1);
        // Out of range, upside down or broken values stay inside the encoding.
        assert_eq!(GroundMap::relief_texel([0.0, 1.0, 0.0], 100.0)[2], 255);
        assert_eq!(GroundMap::relief_texel([0.0, 1.0, 0.0], -100.0)[2], 1);
        assert_eq!(
            GroundMap::relief_texel([1.0, -1.0, 0.0], f64::NAN),
            [128, 128, 128, 255]
        );
    }

    #[test]
    fn the_lighting_pass_decodes_the_cavity_with_the_same_range() {
        let source = crate::shader::ShaderLibrary::builtin()
            .file("voxel/lighting.wgsl")
            .expect("the lighting pass is in the library")
            .source;
        let line = format!(
            "const RELIEF_CAVITY_METRES: f32 = {:.1};",
            GroundMap::CAVITY_METRES
        );
        assert!(source.contains(&line), "voxel/lighting.wgsl lacks `{line}`");
    }
}
