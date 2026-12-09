//! A market laid out on its free ground: huts in back-to-back rows with their counters on
//! the aisles, cross passages every few huts, and a centrepiece kept clear in the middle.

use crate::element_processing::area_layout::mix;

/// Depth of every hut from counter to back wall; back-to-back rows meet at their backs.
pub(crate) const STALL_DEPTH: i32 = 4;

/// What a hut sells, which decides its size, colours and goods.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StallKind {
    MulledWine,
    Sweets,
    Crafts,
    Grill,
    Candles,
}

impl StallKind {
    pub fn width(self) -> i32 {
        match self {
            StallKind::MulledWine => 7,
            StallKind::Grill => 6,
            _ => 5,
        }
    }

    /// A German market's mix: about one hut in four pours or grills.
    fn pick(h: u64) -> Self {
        match h % 20 {
            0..=3 => StallKind::MulledWine,
            4..=8 => StallKind::Sweets,
            9..=13 => StallKind::Crafts,
            14..=16 => StallKind::Grill,
            _ => StallKind::Candles,
        }
    }
}

/// One hut: local (u, v) is at `origin + u * right + v * back`, the counter on v = 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stall {
    pub kind: StallKind,
    pub origin: (i32, i32),
    pub right: (i32, i32),
    pub back: (i32, i32),
    pub width: i32,
    pub seed: u64,
}

impl Stall {
    pub fn cell(&self, u: i32, v: i32) -> (i32, i32) {
        (
            self.origin.0 + u * self.right.0 + v * self.back.0,
            self.origin.1 + u * self.right.1 + v * self.back.1,
        )
    }

    /// World bounds of the hut and the eave over its counter.
    pub fn bounds(&self) -> (i32, i32, i32, i32) {
        let corners = [
            self.cell(0, -1),
            self.cell(self.width - 1, -1),
            self.cell(0, STALL_DEPTH - 1),
            self.cell(self.width - 1, STALL_DEPTH - 1),
        ];
        corners.iter().fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(a, b, c, d), &(x, z)| (a.min(x), b.min(z), c.max(x), d.max(z)),
        )
    }
}

/// The ground a market may use, as a grid over its bounds.
pub(crate) struct Room {
    min_x: i32,
    min_z: i32,
    w: i32,
    h: i32,
    free: Vec<bool>,
}

impl Room {
    /// A room over bounds; reversed bounds, as folding no cells leaves, make an empty one.
    pub fn new((min_x, min_z, max_x, max_z): (i32, i32, i32, i32)) -> Self {
        let span = |lo: i32, hi: i32| (i64::from(hi) - i64::from(lo) + 1).clamp(0, 1 << 20) as i32;
        let (w, h) = (span(min_x, max_x), span(min_z, max_z));
        Self {
            min_x,
            min_z,
            w,
            h,
            free: vec![false; w as usize * h as usize],
        }
    }

    fn index(&self, x: i32, z: i32) -> Option<usize> {
        let dx = i64::from(x) - i64::from(self.min_x);
        let dz = i64::from(z) - i64::from(self.min_z);
        (dx >= 0 && dz >= 0 && dx < i64::from(self.w) && dz < i64::from(self.h))
            .then(|| (dz * i64::from(self.w) + dx) as usize)
    }

    pub fn set(&mut self, x: i32, z: i32, free: bool) {
        if let Some(i) = self.index(x, z) {
            self.free[i] = free;
        }
    }

    pub fn free(&self, x: i32, z: i32) -> bool {
        self.index(x, z).is_some_and(|i| self.free[i])
    }

    pub fn count(&self) -> usize {
        self.free.iter().filter(|&&f| f).count()
    }

    pub fn cells(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        (0..self.h).flat_map(move |dz| {
            (0..self.w).filter_map(move |dx| {
                self.free[(dz * self.w + dx) as usize].then_some((self.min_x + dx, self.min_z + dz))
            })
        })
    }

    /// Takes a ring of cells off the edge, so huts keep a step from walls and kerbs.
    pub fn erode(&mut self) {
        let edge: Vec<(i32, i32)> = self
            .cells()
            .filter(|&(x, z)| {
                [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|(dx, dz)| !self.free(x + dx, z + dz))
            })
            .collect();
        for (x, z) in edge {
            self.set(x, z, false);
        }
    }

    /// Takes the cells within `r` of (x, z).
    pub fn take_disc(&mut self, (x, z): (i32, i32), r: i32) {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx * dx + dz * dz <= r * r + r {
                    self.set(x + dx, z + dz, false);
                }
            }
        }
    }

    /// Steps from each free cell to the nearest taken one, counting diagonals as one.
    fn clearance(&self) -> Vec<u16> {
        let mut dist = vec![u16::MAX; self.free.len()];
        let mut queue = std::collections::VecDeque::new();
        for z in 0..self.h {
            for x in 0..self.w {
                let i = (z * self.w + x) as usize;
                let edge = x == 0 || z == 0 || x == self.w - 1 || z == self.h - 1;
                if !self.free[i] {
                    dist[i] = 0;
                    queue.push_back((x, z));
                } else if edge {
                    dist[i] = 1;
                    queue.push_back((x, z));
                }
            }
        }
        while let Some((x, z)) = queue.pop_front() {
            let d = dist[(z * self.w + x) as usize];
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let (nx, nz) = (x + dx, z + dz);
                    if nx < 0 || nz < 0 || nx >= self.w || nz >= self.h {
                        continue;
                    }
                    let j = (nz * self.w + nx) as usize;
                    if dist[j] > d + 1 {
                        dist[j] = d + 1;
                        queue.push_back((nx, nz));
                    }
                }
            }
        }
        dist
    }

    /// The free cell furthest from anything taken, with its clearance, kept `away` from a point.
    pub fn roomiest(
        &self,
        near: (f64, f64),
        away: Option<((i32, i32), i32)>,
    ) -> Option<((i32, i32), i32)> {
        let dist = self.clearance();
        let mut best: Option<((i32, i32), i32, f64)> = None;
        for (i, &d) in dist.iter().enumerate() {
            if d == 0 {
                continue;
            }
            let (x, z) = (
                self.min_x + i as i32 % self.w,
                self.min_z + i as i32 / self.w,
            );
            if away.is_some_and(|((ax, az), r)| (x - ax).pow(2) + (z - az).pow(2) < r * r) {
                continue;
            }
            let off = (x as f64 - near.0).hypot(z as f64 - near.1);
            let d = i32::from(d);
            if best.is_none_or(|(_, bd, bo)| d > bd || (d == bd && off < bo)) {
                best = Some(((x, z), d, off));
            }
        }
        best.map(|(c, d, _)| (c, d))
    }

    pub fn centroid(&self) -> (f64, f64) {
        let (mut n, mut sx, mut sz) = (0.0, 0.0, 0.0);
        for (x, z) in self.cells() {
            n += 1.0;
            sx += x as f64;
            sz += z as f64;
        }
        if n == 0.0 {
            return (self.min_x as f64, self.min_z as f64);
        }
        (sx / n, sz / n)
    }

    /// Whether the free cells run longer along x than along z.
    pub fn runs_along_x(&self) -> bool {
        let (cx, cz) = self.centroid();
        let (mut xx, mut zz) = (0.0, 0.0);
        for (x, z) in self.cells() {
            xx += (x as f64 - cx).powi(2);
            zz += (z as f64 - cz).powi(2);
        }
        xx >= zz
    }
}

/// How the rows run: along world x or z, and the aisle between rows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Rows {
    pub along_x: bool,
    pub aisle: i32,
    /// Huts in a run before a passage cuts across the row.
    pub run: i32,
    pub seed: u64,
}

impl Rows {
    fn period(&self) -> i32 {
        self.aisle + 2 * STALL_DEPTH
    }

    /// World cell of row coordinates: u along the rows, v across them.
    fn world(&self, u: i32, v: i32) -> (i32, i32) {
        if self.along_x {
            (u, v)
        } else {
            (v, u)
        }
    }

    /// A hut over u in [u0, u0 + w) with its counter on row `front`, facing lower v or higher.
    fn stall(&self, kind: StallKind, u0: i32, front: i32, faces_low: bool, seed: u64) -> Stall {
        let w = kind.width();
        let back = match (self.along_x, faces_low) {
            (true, true) => (0, 1),
            (true, false) => (0, -1),
            (false, true) => (1, 0),
            (false, false) => (-1, 0),
        };
        let right = (-back.1, back.0);
        // Local u runs along `right`, so u = 0 sits at whichever end that leaves it.
        let runs_up = if self.along_x {
            right.0 > 0
        } else {
            right.1 > 0
        };
        let u_origin = if runs_up { u0 } else { u0 + w - 1 };
        Stall {
            kind,
            origin: self.world(u_origin, front),
            right,
            back,
            width: w,
            seed,
        }
    }
}

/// Lays huts out over the room's free cells, trying each shift and keeping the fullest.
pub(crate) fn lay_out_stalls(room: &mut Room, rows: Rows) -> Vec<Stall> {
    let p = rows.period();
    let mut best: Option<(i64, Vec<Stall>)> = None;
    for shift_v in 0..p {
        for shift_u in [0, 2, 4] {
            let stalls = rows_at(room, rows, shift_v, shift_u);
            let score = stalls
                .iter()
                .map(|s| {
                    let backed = (0..s.width)
                        .filter(|&u| {
                            let (x, z) = s.cell(u, STALL_DEPTH);
                            !room.free(x, z)
                        })
                        .count() as i64;
                    i64::from(s.width) * 4 + backed
                })
                .sum::<i64>();
            if best.as_ref().is_none_or(|(b, _)| score > *b) {
                best = Some((score, stalls));
            }
        }
    }
    let stalls = best.map(|(_, s)| s).unwrap_or_default();
    for s in &stalls {
        for u in 0..s.width {
            for v in -1..STALL_DEPTH {
                let (x, z) = s.cell(u, v);
                room.set(x, z, false);
            }
        }
    }
    stalls
}

/// The huts of one layout shift, without taking anything.
fn rows_at(room: &Room, rows: Rows, shift_v: i32, shift_u: i32) -> Vec<Stall> {
    let (u_lo, u_hi, v_lo, v_hi) = if rows.along_x {
        (
            room.min_x,
            room.min_x + room.w,
            room.min_z,
            room.min_z + room.h,
        )
    } else {
        (
            room.min_z,
            room.min_z + room.h,
            room.min_x,
            room.min_x + room.w,
        )
    };
    let free = |u: i32, v: i32| {
        let (x, z) = rows.world(u, v);
        room.free(x, z)
    };
    let p = rows.period();
    let mut out = Vec::new();
    let first = v_lo - p + shift_v;
    let mut band = first;
    while band < v_hi {
        // Aisle, a row facing it, then a row back to back facing the next aisle.
        for (row, faces_low) in [(0, true), (1, false)] {
            let v0 = band + rows.aisle + row * STALL_DEPTH;
            let front = if faces_low { v0 } else { v0 + STALL_DEPTH - 1 };
            let ahead = if faces_low { -1 } else { 1 };
            let mut u = u_lo + shift_u;
            let mut in_run = 0;
            let mut slot = 0u64;
            while u < u_hi {
                let h = mix(rows.seed ^ mix((band as u64) << 1 | row as u64) ^ slot);
                let mut placed = false;
                for kind in [StallKind::pick(h), StallKind::Crafts] {
                    let w = kind.width();
                    let body = (u..u + w).all(|uu| (v0..v0 + STALL_DEPTH).all(|vv| free(uu, vv)));
                    // The eave and a customer's step in front of the counter.
                    let open =
                        (u..u + w).all(|uu| free(uu, front + ahead) && free(uu, front + 2 * ahead));
                    if body && open {
                        out.push(rows.stall(kind, u, front, faces_low, h));
                        u += w + if h >> 20 & 3 == 0 { 0 } else { 1 };
                        in_run += 1;
                        slot += 1;
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    u += 1;
                    in_run = 0;
                } else if in_run >= rows.run {
                    u += 3;
                    in_run = 0;
                }
            }
        }
        band += p;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_room(w: i32, h: i32) -> Room {
        let mut room = Room::new((0, 0, w - 1, h - 1));
        for z in 0..h {
            for x in 0..w {
                room.set(x, z, true);
            }
        }
        room
    }

    fn rows(along_x: bool) -> Rows {
        Rows {
            along_x,
            aisle: 5,
            run: 5,
            seed: 7,
        }
    }

    fn occupied(s: &Stall) -> Vec<(i32, i32)> {
        (0..s.width)
            .flat_map(|u| (0..STALL_DEPTH).map(move |v| s.cell(u, v)))
            .collect()
    }

    #[test]
    fn huts_never_overlap_and_stay_on_free_ground() {
        for along_x in [true, false] {
            let mut room = open_room(60, 41);
            // A fountain in the middle.
            room.take_disc((30, 20), 4);
            let before: Vec<(i32, i32)> = room.cells().collect();
            let stalls = lay_out_stalls(&mut room, rows(along_x));
            assert!(stalls.len() >= 20, "{}", stalls.len());
            let mut seen = std::collections::HashSet::new();
            for s in &stalls {
                for c in occupied(s) {
                    assert!(before.contains(&c), "{c:?} off the free ground");
                    assert!(seen.insert(c), "{c:?} taken twice");
                }
            }
        }
    }

    #[test]
    fn every_counter_opens_onto_free_ground() {
        let mut room = open_room(48, 30);
        let free: Vec<(i32, i32)> = room.cells().collect();
        let stalls = lay_out_stalls(&mut room, rows(true));
        let huts: std::collections::HashSet<(i32, i32)> =
            stalls.iter().flat_map(occupied).collect();
        for s in &stalls {
            for u in 0..s.width {
                for v in [-1, -2] {
                    let c = s.cell(u, v);
                    assert!(
                        free.contains(&c) && !huts.contains(&c),
                        "{s:?} blocked at {c:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn local_axes_turn_with_the_hut() {
        for along_x in [true, false] {
            for faces_low in [true, false] {
                let s = rows(along_x).stall(StallKind::Sweets, 10, 20, faces_low, 1);
                let (r, b) = (s.right, s.back);
                // Right is a quarter turn clockwise from the view toward the back.
                assert_eq!(r, (-b.1, b.0));
                let cells = occupied(&s);
                let us: Vec<i32> = cells
                    .iter()
                    .map(|&(x, z)| if along_x { x } else { z })
                    .collect();
                assert_eq!(*us.iter().min().unwrap(), 10, "{s:?}");
                assert_eq!(*us.iter().max().unwrap(), 14, "{s:?}");
            }
        }
    }

    #[test]
    fn a_narrow_street_gets_rows_on_both_sides_facing_in() {
        // A pedestrian street 13 blocks wide.
        let mut room = open_room(80, 13);
        let stalls = lay_out_stalls(&mut room, rows(true));
        assert!(stalls.len() >= 10, "{}", stalls.len());
        let mut sides = std::collections::HashSet::new();
        for s in &stalls {
            sides.insert(s.back);
            // Backs to the house fronts, counters on the middle of the street.
            let (_, z) = s.cell(0, STALL_DEPTH);
            assert!(!(0..13).contains(&z), "{s:?} backs onto the street");
        }
        assert_eq!(sides.len(), 2);
    }

    #[test]
    fn the_roomiest_cell_is_the_middle_of_an_open_square() {
        let room = open_room(31, 21);
        let ((x, z), d) = room.roomiest(room.centroid(), None).unwrap();
        assert_eq!((x, z), (15, 10));
        assert_eq!(d, 11);
        let ((x2, z2), _) = room
            .roomiest(room.centroid(), Some(((15, 10), 12)))
            .unwrap();
        assert!((x2 - 15).pow(2) + (z2 - 10).pow(2) >= 144, "{x2},{z2}");
    }

    #[test]
    fn erosion_keeps_huts_a_step_off_the_edge() {
        let mut room = open_room(10, 10);
        room.erode();
        assert!(!room.free(0, 5) && !room.free(9, 9) && room.free(1, 1));
        assert_eq!(room.count(), 64);
    }
}
