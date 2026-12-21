//! Keep the passes of the same frame together. A percentile of each pass
//! separately can put every outlier in a different frame.

use super::{BTreeMap, PAIR_FRAMES};
use std::{collections::BTreeSet, fmt::Write as _};

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    pub index: u64,
    pub cpu_encode_ms: f64,
    pub mesh_upload_bytes: u64,
    pub meadow_jobs: u64,
}

#[derive(Default)]
pub(super) struct Trace {
    samples: Vec<Sample>,
    totals: Vec<f64>,
    passes: BTreeMap<String, Vec<f64>>,
}

impl Trace {
    // One column per pass. A missing pass costs zero on that frame. Keep
    // all string formatting and file writes outside the measured loop.
    pub(super) fn push<'a>(
        &mut self,
        sample: Sample,
        passes: impl IntoIterator<Item = (&'a str, f64)>,
    ) {
        let i = self.samples.len();
        let mut total = 0.;
        for (name, ms) in passes {
            if let Some(column) = self.passes.get_mut(name) {
                column[i] += ms;
            } else {
                let mut column = vec![0.; PAIR_FRAMES];
                column[i] = ms;
                self.passes.insert(name.into(), column);
            }
            total += ms;
        }
        self.samples.push(sample);
        self.totals.push(total);
    }

    fn order(&self) -> Vec<usize> {
        assert_eq!(self.samples.len(), PAIR_FRAMES);
        let mut order: Vec<_> = (0..PAIR_FRAMES).collect();
        order.sort_by(|&a, &b| self.totals[a].total_cmp(&self.totals[b]));
        order
    }

    pub(super) fn frames(&self) -> String {
        let mut rows =
            String::from("frame,rank,gpu_ms,cpu_encode_ms,mesh_upload_bytes,meadow_jobs");
        for name in self.passes.keys() {
            write!(rows, ",{name}_ms").unwrap();
        }
        rows.push('\n');
        let mut ranks = [0; PAIR_FRAMES];
        for (rank, i) in self.order().into_iter().enumerate() {
            ranks[i] = rank + 1;
        }
        for (i, s) in self.samples.iter().enumerate() {
            write!(
                rows,
                "{},{},{:.6},{:.6},{},{}",
                s.index,
                ranks[i],
                self.totals[i],
                s.cpu_encode_ms,
                s.mesh_upload_bytes,
                s.meadow_jobs,
            )
            .unwrap();
            for column in self.passes.values() {
                write!(rows, ",{:.6}", column[i]).unwrap();
            }
            rows.push('\n');
        }
        rows
    }
}

/// Each column refers to a single frame, selected by nearest rank on GPU
/// totals. The pass deltas sum to the P99 delta, up to rounding.
pub(super) fn p99(blocks: &Trace, live: &Trace) -> String {
    let index = (PAIR_FRAMES * 99).div_ceil(100) - 1;
    let (a, b) = (blocks.order()[index], live.order()[index]);
    let mut rows = String::from(
        "pass,leaf_blocks_frame,instances_frame,leaf_blocks_ms,instances_ms,delta_ms\n",
    );
    let names: BTreeSet<_> = blocks.passes.keys().chain(live.passes.keys()).collect();
    for pass in names {
        let x = blocks.passes.get(pass).map_or(0., |col| col[a]);
        let y = live.passes.get(pass).map_or(0., |col| col[b]);
        writeln!(
            rows,
            "{pass},{},{},{x:.6},{y:.6},{:.6}",
            blocks.samples[a].index,
            live.samples[b].index,
            y - x
        )
        .unwrap();
    }
    rows
}

#[test]
fn p99_attributes_the_actual_slow_frames_even_when_their_passes_differ() {
    let mut blocks = Trace::default();
    let mut live = Trace::default();
    for i in 0..200 {
        let frame = Sample {
            index: i + 32,
            ..Default::default()
        };
        let light = if i < 3 { 5. } else { 2. };
        blocks.push(frame, [("lighting", light)]);
        let crown = if i >= 197 { 3. } else { 1. };
        live.push(frame, [("lighting", 2.), ("plants", crown), ("plants", 1.)]);
    }
    let frames = live.frames();
    assert_eq!(frames.lines().count(), 201);
    assert!(
        frames
            .lines()
            .nth(198)
            .unwrap()
            .starts_with("229,198,6.000000,")
    );
    let tail = p99(&blocks, &live);
    assert!(tail.contains("lighting,32,229,5.000000,2.000000,-3.000000"));
    assert!(tail.contains("plants,32,229,0.000000,4.000000,4.000000"));
}
