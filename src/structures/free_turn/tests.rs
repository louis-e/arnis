use super::*;
use crate::structures::schematic::{read_cells, test_schem};

/// The filled cells by place, as state strings with their states in order.
fn by_place(cells: &Cells) -> HashMap<Cell, String> {
    let states: Vec<String> = cells
        .states
        .iter()
        .map(|s| State::read(s).to_string())
        .collect();
    let voxels = cells.voxels.iter();
    voxels
        .map(|&(x, y, z, s)| {
            let [ox, oy, oz] = cells.origin;
            let at = (i32::from(x) - ox, i32::from(y) - oy, i32::from(z) - oz);
            (at, states[usize::from(s)].clone())
        })
        .collect()
}

/// Lines of `file.schem x y z degrees other.schem x y z` from the file the variable names.
fn cases() -> Vec<(Cells, f64, String, [i32; 3])> {
    let list = std::env::var("ARNIS_TURN_CASES").expect("ARNIS_TURN_CASES names the cases");
    let list = std::fs::read_to_string(list).unwrap();
    let origin = |w: &[&str]| [0, 1, 2].map(|i| w[i].parse().unwrap());
    list.lines()
        .map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let cells = read_cells(&std::fs::read(w[0]).unwrap(), origin(&w[1..4]));
            let to = w.get(6..9).map_or([0; 3], origin);
            (cells, w[4].parse().unwrap(), w[5].to_string(), to)
        })
        .collect()
}

#[test]
#[ignore = "reads drawings and what they must become from files"]
fn the_move_agrees_with_its_reference() {
    let mut differ = 0;
    for (cells, degrees, expected, origin) in cases() {
        let started = std::time::Instant::now();
        let got = moved(cells, degrees);
        let took = started.elapsed();
        let want = read_cells(&std::fs::read(&expected).unwrap(), origin);
        assert_eq!(
            (got.size, got.origin),
            (want.size, want.origin),
            "{expected}"
        );
        let (got, want) = (by_place(&got), by_place(&want));
        let mut off: Vec<_> = want
            .iter()
            .filter(|(at, s)| got.get(*at) != Some(*s))
            .map(|(at, s)| (*at, Some(s), got.get(at)))
            .chain(
                got.iter()
                    .filter(|(at, _)| !want.contains_key(*at))
                    .map(|(at, s)| (*at, None, Some(s))),
            )
            .collect();
        off.sort_unstable();
        println!(
            "{expected}: {} cells, {} differ, {took:?}",
            want.len(),
            off.len()
        );
        for (at, want, got) in off.iter().take(6) {
            println!("  {at:?}: {want:?}, here {got:?}");
        }
        differ += off.len();
    }
    assert_eq!(differ, 0);
}

#[test]
#[ignore = "writes turned drawings to files"]
fn write_turned_drawings() {
    for (cells, degrees, out, _) in cases() {
        let started = std::time::Instant::now();
        let got = turned(cells, degrees);
        let [ox, oy, oz] = got.origin;
        println!(
            "{out} {ox} {oy} {oz} {:?} {:?}",
            got.size,
            started.elapsed()
        );
        let filled: Vec<([i16; 3], &str)> = got
            .voxels
            .iter()
            .map(|&(x, y, z, s)| ([x, y, z], got.states[usize::from(s)].as_str()))
            .collect();
        std::fs::write(out, test_schem(got.size.map(|s| s as i16), &filled)).unwrap();
    }
}
