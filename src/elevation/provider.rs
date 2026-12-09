use crate::coordinate_system::geographic::LLBBox;

/// Raw elevation grid in meters, before any Minecraft-specific processing.
/// NaN values indicate missing data that will be filled by post-processing.
pub struct RawElevationGrid {
    /// Height values in meters above sea level. NaN for missing data.
    pub heights_meters: Vec<Vec<f64>>,
    /// The source resolution behind the heights, where the provider knows it per place.
    pub source_pixels: Option<SourcePixels>,
    /// The heights go on under the sea as its floor, where other sources stop at its surface:
    /// how far around one of the source's pixels its sampling reaches, in metres.
    pub sea_floor: Option<f64>,
}

/// The source pixel size in metres behind every grid cell, as runs along each row: what
/// the provider really had there, which the resampled heights no longer show. A cell
/// with no data reads infinity. Coverage changes only at tile edges, so a row holds a
/// handful of runs whatever the grid's size.
pub struct SourcePixels {
    rows: Vec<SourceRow>,
    /// Where the heights are known to come from a surface model, which sees roofs and
    /// treetops as ground; `None` where the provider cannot tell.
    surface: Option<Lattice>,
}

/// A flag on every `step`-th grid cell: point (i, j) stands for cell (i * step, j * step),
/// the last row and column clamped to the grid's edge. Source coverage changes along
/// survey borders, so a lattice of a few metres resolves it well enough.
struct Lattice {
    step: usize,
    cols: usize,
    rows: usize,
    values: Vec<bool>,
}

impl Lattice {
    fn at(&self, i: usize, j: usize) -> bool {
        self.values[j.min(self.rows - 1) * self.cols + i.min(self.cols - 1)]
    }

    /// Lattice point nearest to grid index `g`.
    fn nearest(&self, g: usize) -> usize {
        (g + self.step / 2) / self.step
    }
}

/// One grid row of `SourcePixels`: (first column, metres) per run, in column order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceRow(Vec<(u32, f32)>);

impl SourceRow {
    /// Notes the source pixel behind column `gx`, the column after the last one noted.
    #[inline]
    pub fn push(&mut self, gx: usize, metres: f32) {
        if self.0.last().is_none_or(|&(_, m)| m != metres) {
            self.0.push((gx as u32, metres));
        }
    }

    /// The runs as (first column, metres).
    pub fn runs(&self) -> &[(u32, f32)] {
        &self.0
    }
}

impl SourcePixels {
    pub fn new(rows: Vec<SourceRow>) -> Self {
        Self {
            rows,
            surface: None,
        }
    }

    /// Lattice points across and down for a grid of `w` x `h` cells at every `step`-th cell.
    pub fn lattice_dims(w: usize, h: usize, step: usize) -> (usize, usize) {
        let step = step.max(1);
        (
            w.saturating_sub(1).div_ceil(step) + 1,
            h.saturating_sub(1).div_ceil(step) + 1,
        )
    }

    /// Marks where the heights come from a surface model of `surface_m` pixels, as `values`
    /// on the lattice of every `step`-th cell of a grid `width` cells across
    /// (`lattice_dims`, row by row), and counts the pixels behind those cells at least that
    /// coarse: the provider may have read the surface model resampled into a finer level.
    pub fn mark_surface_model(
        &mut self,
        width: usize,
        step: usize,
        values: Vec<bool>,
        surface_m: f32,
    ) {
        let step = step.max(1);
        let (cols, rows) = Self::lattice_dims(width, self.rows.len(), step);
        if width == 0 || values.len() != cols * rows {
            return;
        }
        let lattice = Lattice {
            step,
            cols,
            rows,
            values,
        };
        for (gz, row) in self.rows.iter_mut().enumerate() {
            let j = lattice.nearest(gz);
            if !(0..cols).any(|i| lattice.at(i, j)) {
                continue;
            }
            let runs = std::mem::take(&mut row.0);
            for (k, &(start, metres)) in runs.iter().enumerate() {
                let end = runs.get(k + 1).map_or(width, |&(s, _)| s as usize);
                let mut x = start as usize;
                while x < end {
                    let i = lattice.nearest(x);
                    // The cells lattice point i stands for end where point i + 1's begin.
                    let next = ((i + 1) * step).saturating_sub(step / 2).clamp(x + 1, end);
                    let m = if lattice.at(i, j) {
                        metres.max(surface_m)
                    } else {
                        metres
                    };
                    row.push(x, m);
                    x = next;
                }
            }
        }
        self.surface = Some(lattice);
    }

    /// Whether the provider said where its heights come from a surface model.
    pub fn knows_surface_model(&self) -> bool {
        self.surface.is_some()
    }

    /// Whether any of the heights are known to come from a surface model.
    pub fn any_surface_model(&self) -> bool {
        self.surface
            .as_ref()
            .is_some_and(|l| l.values.contains(&true))
    }

    /// Share of cell (`gx`, `gz`) that comes from a surface model, interpolated between the
    /// lattice points around it; 0 where that is not known.
    pub fn surface_share(&self, gx: usize, gz: usize) -> f64 {
        let Some(l) = self.surface.as_ref() else {
            return 0.0;
        };
        let (fx, fy) = (gx as f64 / l.step as f64, gz as f64 / l.step as f64);
        let (i, j) = (fx.floor() as usize, fy.floor() as usize);
        let (tx, ty) = (fx - i as f64, fy - j as f64);
        let v = |i: usize, j: usize| f64::from(u8::from(l.at(i, j)));
        let top = v(i, j) * (1.0 - tx) + v(i + 1, j) * tx;
        let bottom = v(i, j + 1) * (1.0 - tx) + v(i + 1, j + 1) * tx;
        top * (1.0 - ty) + bottom * ty
    }

    /// Grid rows covered.
    pub fn height(&self) -> usize {
        self.rows.len()
    }

    /// Runs of grid row `gz`.
    pub fn row(&self, gz: usize) -> &SourceRow {
        &self.rows[gz]
    }

    /// Source pixel size behind cell (`gx`, `gz`), in metres; infinity where there was none.
    #[cfg(test)]
    pub fn at(&self, gx: usize, gz: usize) -> f32 {
        let Some(row) = self.rows.get(gz) else {
            return f32::INFINITY;
        };
        let runs = row.runs();
        let i = runs.partition_point(|&(start, _)| start as usize <= gx);
        i.checked_sub(1).map_or(f32::INFINITY, |i| runs[i].1)
    }
}

/// Trait for elevation data providers.
///
/// Each provider handles its own CRS conversion, format decoding, and fetch protocol.
/// The contract: receive an EPSG:4326 bbox and grid dimensions, return elevation in meters.
pub trait ElevationProvider: Send + Sync {
    /// Human-readable name for logging and cache directory naming.
    fn name(&self) -> &'static str;

    /// Approximate native resolution in meters per pixel.
    fn native_resolution_m(&self) -> f64;

    /// Fetch raw elevation data for the given EPSG:4326 bbox,
    /// sampled onto a grid of the given dimensions.
    fn fetch_raw(
        &self,
        bbox: &LLBBox,
        grid_width: usize,
        grid_height: usize,
    ) -> Result<RawElevationGrid, Box<dyn std::error::Error>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_row_keeps_one_run_per_stretch() {
        let mut row = SourceRow::default();
        for (gx, m) in [0.8, 0.8, 0.8, 30.0, 30.0, f32::INFINITY, 0.8]
            .into_iter()
            .enumerate()
        {
            row.push(gx, m);
        }
        assert_eq!(
            row.runs(),
            &[(0, 0.8), (3, 30.0), (5, f32::INFINITY), (6, 0.8)]
        );
    }

    #[test]
    fn glo30_resampled_into_a_fine_tile_counts_at_its_own_pixel() {
        // 20 x 3 cells read at 1 m, GLO-30 alone east of lattice column 2 (cells 6 on, by a
        // step of 4), and a run of 40 m pixels that stays as coarse as it was.
        let mut row = SourceRow::default();
        for x in 0..20 {
            row.push(x, if x >= 16 { 40.0 } else { 1.0 });
        }
        let mut source = SourcePixels::new(vec![row; 3]);
        let (cols, rows) = SourcePixels::lattice_dims(20, 3, 4);
        assert_eq!((cols, rows), (6, 2));
        let values = (0..rows)
            .flat_map(|_| (0..cols).map(|i| i >= 2))
            .collect::<Vec<_>>();
        assert!(!source.any_surface_model());
        source.mark_surface_model(20, 4, values, 30.0);
        assert!(source.any_surface_model());
        assert_eq!(source.row(1).runs(), &[(0, 1.0), (6, 30.0), (16, 40.0)]);
        assert_eq!(source.at(5, 2), 1.0);
        assert_eq!(source.at(6, 2), 30.0);
        // Interpolated between lattice points, whole from point 2 on.
        assert_eq!(source.surface_share(4, 0), 0.0);
        assert_eq!(source.surface_share(6, 0), 0.5);
        assert_eq!(source.surface_share(8, 0), 1.0);
        assert_eq!(source.surface_share(19, 2), 1.0);
    }
}
