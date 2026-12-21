//! Greedy patch of whole-cell planes touched by a local subdivision. Both
//! sides of every changed interface are rebuilt, including the halo. A plane
//! has only one emitting state at a given location, so a single row mask
//! with a key per occupied bit suffices, even at air/fluid/solid joins.

use super::*;
use crate::padded_index;

/// One replacement in the padded parent, followed by its eight child states.
/// Child order is x + 2z + 4y. Coordinates -1 and 32 describe halo parents.
pub type Refinement = ([i8; 3], [BlockStateId; 8]);

#[derive(Debug, Default)]
pub(super) struct Scratch {
    // At most 34³ parent cells, so an index and the sentinel fit in u16.
    lookup: Vec<u16>,
    planes: [Plane; 32],
}

#[derive(Debug, Default)]
struct Plane {
    coarse: Vec<(u32, PackedQuad)>,
    changed: Vec<[i8; 3]>,
}

fn index([x, y, z]: [i8; 3]) -> usize {
    padded_index(x.into(), y.into(), z.into())
}

impl Mesher {
    /// Mesh the parent as one chunk, replacing only the given cells by
    /// half cells. Pass the same replacements in neighbouring halos.
    ///
    /// # Errors
    /// As for [`Self::mesh_into`]. Also rejects duplicate or out-of-range
    /// parent coordinates and changes outside L4. An error leaves `out` empty.
    pub fn mesh_refined_into(
        &mut self,
        input: &MeshInput<'_>,
        changes: &[Refinement],
        out: &mut ChunkMesh,
    ) -> Result<(), MeshError> {
        if !changes.is_empty() && input.level != 4 {
            out.clear();
            return Err(MeshError::RefinementLevel { level: input.level });
        }
        self.mesh_into(input, out)?;
        if changes.is_empty() {
            return Ok(());
        }
        let scratch = self.refined.get_or_insert_with(Default::default);
        self.ranges.clear();
        if let Err(e) = scratch.patch(input, changes, out, &mut self.states, &mut self.ranges) {
            out.clear();
            return Err(e);
        }
        self.ranges.write(out);
        Ok(())
    }
}

impl Scratch {
    fn patch(
        &mut self,
        input: &MeshInput<'_>,
        changes: &[Refinement],
        coarse: &ChunkMesh,
        states: &mut StateTable,
        ranges: &mut RangeBuffers,
    ) -> Result<(), MeshError> {
        self.lookup.clear();
        self.lookup.resize(PADDED_VOLUME, u16::MAX);
        for (i, &(p, children)) in changes.iter().enumerate() {
            if !p.iter().all(|c| (-1..=32).contains(c)) || self.lookup[index(p)] != u16::MAX {
                return Err(MeshError::InvalidRefinement { cell: p });
            }
            self.lookup[index(p)] = i as u16;
            for child in children {
                states.info(input, child, index(p))?;
            }
        }
        let grid = Grid {
            lookup: &self.lookup,
            changes,
            input,
            states,
        };
        let mut tile = Tile {
            rows: [0; 64],
            keys: [[0; 64]; 64],
        };
        for face in Face::ALL {
            for plane in &mut self.planes {
                plane.coarse.clear();
                plane.changed.clear();
            }
            let n = face.axis();
            let sign = if face.is_negative() { -1 } else { 1 };
            for &(p, _) in changes {
                // In this direction only the cell and its predecessor look
                // at the change. Ignore halo edges and corners altogether.
                if !(0..32).contains(&p[face.u_axis()]) || !(0..32).contains(&p[face.v_axis()]) {
                    continue;
                }
                if (0..32).contains(&p[n]) {
                    self.planes[p[n] as usize].changed.push(p);
                }
                let mut prev = p;
                prev[n] -= sign;
                if (0..32).contains(&prev[n]) && self.lookup[index(prev)] == u16::MAX {
                    self.planes[prev[n] as usize].changed.push(prev);
                }
            }
            for layer in Layer::ALL {
                for (wall, quads) in [
                    (0, coarse.regular_quads(layer, face)),
                    (KEY_WALL, coarse.wall_quads(layer, face)),
                ] {
                    let tag = wall | ((layer as u32) << KEY_LAYER_SHIFT);
                    for &q in quads {
                        self.planes[q.cell()[n] as usize].coarse.push((tag, q));
                    }
                }
            }
            for (s, plane) in self.planes.iter().enumerate() {
                if plane.changed.is_empty() {
                    for &(tag, q) in &plane.coarse {
                        ranges.add_quad(tag, q);
                    }
                    continue;
                }
                for half in 0..2 {
                    let outside = half == usize::from(!face.is_negative());
                    tile.rows.fill(0);
                    if outside {
                        for &(tag, q) in &plane.coarse {
                            tile.paint(tag, q);
                        }
                    }
                    for &p in &plane.changed {
                        // An unsplit cell has no face at its midpoint,
                        // even when its material is transparent.
                        if !outside && self.lookup[index(p)] == u16::MAX {
                            continue;
                        }
                        grid.rebuild(face, p, half as i8, &mut tile)?;
                    }
                    tile.emit(face, (s * 2 + half) as u8, ranges);
                }
            }
        }
        Ok(())
    }
}

struct Grid<'a> {
    lookup: &'a [u16],
    changes: &'a [Refinement],
    input: &'a MeshInput<'a>,
    states: &'a StateTable,
}

impl Grid<'_> {
    fn state(&self, cell: [i8; 3]) -> BlockStateId {
        let i = index(cell.map(|c| c >> 1));
        let j = self.lookup[i];
        if j == u16::MAX {
            return self.input.cells[i];
        }
        let [x, y, z] = cell.map(|c| (c & 1) as usize);
        self.changes[j as usize].1[x + 2 * z + 4 * y]
    }

    fn rebuild(&self, face: Face, p: [i8; 3], half: i8, tile: &mut Tile) -> Result<(), MeshError> {
        let [x, y, z] = p.map(|x| x as usize);
        let authored = (authored_row(self.input.authored, y, z) >> x) & 1;
        let (n, u, v) = (face.axis(), face.u_axis(), face.v_axis());
        let mut a = p.map(|x| x * 2);
        a[n] += half;
        for dv in 0..2 {
            a[v] = p[v] * 2 + dv;
            for du in 0..2 {
                a[u] = p[u] * 2 + du;
                let mut b = a;
                b[n] += if face.is_negative() { -1 } else { 1 };
                let (x, y) = (a[u] as usize, a[v] as usize);
                tile.rows[y] &= !(1 << x);
                let state = self.state(a);
                let from = &self.states.entries[state.index()];
                if from.cell.render == 0 {
                    continue;
                }
                let to = &self.states.entries[self.state(b).index()].cell;
                let hidden =
                    to.opaque != 0 || (from.cell.group != 0 && from.cell.group == to.group);
                if hidden && (0..64).contains(&b[n]) {
                    continue;
                }
                let key = from.keys[face.index()];
                if key == KEY_INVALID {
                    return Err(invalid_uv_rot(self.input, state, face));
                }
                tile.keys[y][x] =
                    key | (authored << KEY_AUTHORED_SHIFT) | if hidden { KEY_WALL } else { 0 };
                tile.rows[y] |= 1 << x;
            }
        }
        Ok(())
    }
}

struct Tile {
    rows: [u64; 64],
    keys: [[u32; 64]; 64],
}

impl Tile {
    fn paint(&mut self, tag: u32, q: PackedQuad) {
        let cell = q.cell_half();
        let x = cell[q.face().u_axis()] as usize;
        let y = cell[q.face().v_axis()] as usize;
        let w = q.width_half() as usize;
        let bits = (u64::MAX >> (64 - w)) << x;
        for row in y..y + q.height_half() as usize {
            self.rows[row] |= bits;
            self.keys[row][x..x + w].fill(tag | (q.w1 & KEY_W1_BITS));
        }
    }

    fn emit(&mut self, face: Face, n: u8, ranges: &mut RangeBuffers) {
        for y in 0..64 {
            while self.rows[y] != 0 {
                let x = self.rows[y].trailing_zeros() as usize;
                let key = self.keys[y][x];
                let run = (self.rows[y] >> x).trailing_ones() as usize;
                let mut end = x + 1;
                while end < x + run && self.keys[y][end] == key {
                    end += 1;
                }
                let w = end - x;
                let mask = (u64::MAX >> (64 - w)) << x;
                let mut row = y;
                while row < 64
                    && self.rows[row] & mask == mask
                    && self.keys[row][x..end].iter().all(|&k| k == key)
                {
                    self.rows[row] &= !mask;
                    row += 1;
                }
                let mut cell = [0; 3];
                cell[face.axis()] = n;
                cell[face.u_axis()] = x as u8;
                cell[face.v_axis()] = y as u8;
                let q = PackedQuad::new_half(
                    cell,
                    w as u8,
                    (row - y) as u8,
                    face,
                    MaterialId(key as u16),
                    ((key >> KEY_UV_ROT_SHIFT) & 3) as u8,
                    key & (1 << KEY_AUTHORED_SHIFT) != 0,
                )
                .expect("greedy rectangles and keys have been checked");
                ranges.add_quad(key, q);
            }
        }
    }
}

impl RangeBuffers {
    fn add_quad(&mut self, key: u32, quad: PackedQuad) {
        let layer = ((key >> KEY_LAYER_SHIFT) & 3) as usize;
        let wall = usize::from(key & KEY_WALL != 0);
        let slot = layer * RANGES_PER_LAYER + wall * WALL_RANGE_OFFSET + storage_slot(quad.face());
        let bounds = crate::codec::quad_bounds(quad);
        self.bounds[layer * 2 + wall].include(bounds.min, bounds.max);
        self.quads[slot].push(quad);
    }
}
