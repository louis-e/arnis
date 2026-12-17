//! What a One World job has decided about a model: the first piece to place or miss it decides.

use super::list::HELD_LIST_ENV;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

/// How often and how far apart a decision being written is read again.
const READS: u32 = 20;
const READ_GAP: Duration = Duration::from_millis(10);

#[derive(Serialize, Deserialize)]
struct Decision {
    id: String,
    placed: bool,
    why: String,
    /// The layer a building entry's drawing stands on, so every piece places it alike.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<i32>,
}

/// The decisions of the job this run is a piece of; of none, when it is no piece.
#[derive(Default)]
pub struct Decisions {
    dir: Option<PathBuf>,
}

impl Decisions {
    /// Kept beside the lists the job's coordinator took.
    pub fn of_this_run() -> Decisions {
        let lists = [HELD_LIST_ENV, crate::models_3d::entries::HELD_ENV];
        let mut held = lists.iter().filter_map(std::env::var_os);
        let held = held.find(|v| !v.is_empty());
        Decisions::of_run(held, crate::net::prewarm())
    }

    /// A run that only fills the caches claims nothing, so what it places decides nothing.
    fn of_run(held: Option<OsString>, prewarm: bool) -> Decisions {
        let held = held.filter(|v| !v.is_empty() && !prewarm);
        let job = held.and_then(|p| PathBuf::from(p).parent().map(PathBuf::from));
        Decisions {
            dir: job.map(|j| j.join("catalogue_models")),
        }
    }

    #[cfg(test)]
    pub fn in_dir(dir: &std::path::Path) -> Decisions {
        Decisions {
            dir: Some(dir.to_path_buf()),
        }
    }

    fn path(&self, id: &str) -> Option<PathBuf> {
        use sha2::{Digest, Sha256};
        let sum = Sha256::digest(id.as_bytes());
        let name: String = sum.iter().take(12).map(|b| format!("{b:02x}")).collect();
        Some(self.dir.as_ref()?.join(format!("{name}.json")))
    }

    /// Whether the job places the model, if a piece has decided.
    pub fn get(&self, id: &str) -> Option<bool> {
        self.read(id).map(|d| d.placed)
    }

    /// `get`, with the layer the job places it on where the deciding piece gave one.
    pub fn get_with_base(&self, id: &str) -> Option<(bool, Option<i32>)> {
        self.read(id).map(|d| (d.placed, d.base))
    }

    fn read(&self, id: &str) -> Option<Decision> {
        let path = self.path(id)?;
        // A file not yet whole is a decision being written where there are no links.
        for _ in 0..READS {
            let raw = std::fs::read(&path).ok()?;
            if let Ok(d) = serde_json::from_slice::<Decision>(&raw) {
                return (d.id == id).then_some(d);
            }
            std::thread::sleep(READ_GAP);
        }
        None
    }

    /// Makes `placed` the job's decision unless there is one, and returns the one that stands.
    pub fn settle(&self, id: &str, placed: bool, why: &str) -> bool {
        self.settle_by(id, placed, why, true)
    }

    /// `settle` with the layer it is placed on; returns the decision and layer that stand.
    pub fn settle_with_base(
        &self,
        id: &str,
        placed: bool,
        why: &str,
        base: Option<i32>,
    ) -> (bool, Option<i32>) {
        self.settle_full(id, placed, why, base, true)
    }

    /// `settle`, by a hard link when `links`: the disk may have none.
    fn settle_by(&self, id: &str, placed: bool, why: &str, links: bool) -> bool {
        self.settle_full(id, placed, why, None, links).0
    }

    fn settle_full(
        &self,
        id: &str,
        placed: bool,
        why: &str,
        base: Option<i32>,
        links: bool,
    ) -> (bool, Option<i32>) {
        use std::io::{ErrorKind, Write};
        let Some(path) = self.path(id) else {
            return (placed, base);
        };
        let decision = Decision {
            id: id.to_string(),
            placed,
            why: why.to_string(),
            base,
        };
        let raw = serde_json::to_vec(&decision).unwrap_or_default();
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = path
            .parent()
            .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::write(&temp, &raw).is_ok();
        // A link is made whole or not at all, and never over a decision that is there.
        let linked = match written && links {
            true => std::fs::hard_link(&temp, &path).map_err(|e| e.kind()),
            false => Err(ErrorKind::Unsupported),
        };
        let _ = std::fs::remove_file(&temp);
        let first = match linked {
            Ok(()) => true,
            Err(ErrorKind::AlreadyExists) => false,
            // No links on this disk: the first to create the file decides, and then fills it.
            Err(_) => {
                let mut new = std::fs::OpenOptions::new();
                let made = new.write(true).create_new(true).open(&path);
                made.is_ok_and(|mut f| f.write_all(&raw).is_ok())
            }
        };
        if first {
            (placed, base)
        } else {
            self.get_with_base(id).unwrap_or((placed, base))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_decision_stands_and_a_run_that_is_no_piece_decides_for_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let job = Decisions::in_dir(&tmp.path().join("job"));
        assert_eq!(job.get("15/1/2/a"), None);
        assert!(job.settle("15/1/2/a", true, "placed"));
        assert!(job.settle("15/1/2/a", false, "cut"), "the first stands");
        assert_eq!(job.get("15/1/2/a"), Some(true));
        assert!(!job.settle("15/1/2/b", false, "cut"));
        assert!(!job.settle("15/1/2/b", true, "placed"));
        assert_eq!(job.get("15/1/2/b"), Some(false));
        // Nothing is left beside the decisions.
        let files = std::fs::read_dir(tmp.path().join("job")).unwrap();
        assert_eq!(files.count(), 2);
        let alone = Decisions::default();
        assert!(alone.settle("15/1/2/a", true, "placed"));
        assert!(!alone.settle("15/1/2/a", false, "cut"));
        assert_eq!(alone.get("15/1/2/a"), None);
    }

    #[test]
    fn on_a_disk_without_hard_links_the_first_to_create_the_file_decides() {
        let tmp = tempfile::tempdir().unwrap();
        let job = Decisions::in_dir(&tmp.path().join("job"));
        let settle = |id: &str, placed: bool, why: &str| job.settle_by(id, placed, why, false);
        assert!(settle("15/1/2/a", true, "placed"));
        assert!(settle("15/1/2/a", false, "cut"), "the first stands");
        assert!(!settle("15/1/2/b", false, "cut"));
        assert!(!settle("15/1/2/b", true, "placed"));
        assert_eq!(
            (job.get("15/1/2/a"), job.get("15/1/2/b")),
            (Some(true), Some(false))
        );
        assert_eq!(
            std::fs::read_dir(tmp.path().join("job")).unwrap().count(),
            2
        );
        // A decision another piece has created and not yet filled is waited for.
        let path = job.path("15/1/2/c").unwrap();
        std::fs::write(&path, b"").unwrap();
        let filling = std::thread::spawn({
            let path = path.clone();
            move || {
                std::thread::sleep(READ_GAP * 3);
                let d = r#"{"id": "15/1/2/c", "placed": true, "why": "placed"}"#;
                std::fs::write(path, d).unwrap();
            }
        });
        assert!(settle("15/1/2/c", false, "cut"), "the other piece's stands");
        filling.join().unwrap();
        // One never filled is no decision, and holds nobody up for long.
        std::fs::write(job.path("15/1/2/d").unwrap(), b"").unwrap();
        let asked = std::time::Instant::now();
        assert_eq!(job.get("15/1/2/d"), None);
        assert!(!settle("15/1/2/d", false, "cut"));
        assert!(asked.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_first_decisions_layer_stands_and_one_written_without_it_has_none() {
        let tmp = tempfile::tempdir().unwrap();
        let job = Decisions::in_dir(tmp.path());
        let settle = |id, base| job.settle_with_base(id, true, "placed", base);
        assert_eq!(settle("entry/Q1", Some(12)), (true, Some(12)));
        assert_eq!(
            settle("entry/Q1", Some(14)),
            (true, Some(12)),
            "the first stands"
        );
        assert_eq!(job.get_with_base("entry/Q1"), Some((true, Some(12))));
        let older = r#"{"id": "entry/Q2", "placed": true, "why": "placed"}"#;
        std::fs::write(job.path("entry/Q2").unwrap(), older).unwrap();
        assert_eq!(settle("entry/Q2", Some(14)), (true, None));
        // A decision without a layer is written as before.
        job.settle("15/1/2/a", true, "placed");
        let raw = std::fs::read_to_string(job.path("15/1/2/a").unwrap()).unwrap();
        assert!(!raw.contains("base"), "{raw}");
    }

    #[test]
    fn a_run_that_only_fills_the_caches_writes_no_decision() {
        let tmp = tempfile::tempdir().unwrap();
        let held = tmp.path().join("catalogue_list.json").into_os_string();
        let prewarm = Decisions::of_run(Some(held.clone()), true);
        assert!(prewarm.settle("15/1/2/a", true, "placed"));
        assert!(!prewarm.settle("15/1/2/a", false, "cut"));
        assert!(!tmp.path().join("catalogue_models").exists());
        let piece = Decisions::of_run(Some(held), false);
        assert!(piece.settle("15/1/2/a", true, "placed"));
        assert!(piece.settle("15/1/2/a", false, "cut"));
        assert!(tmp.path().join("catalogue_models").exists());
        assert!(Decisions::of_run(None, false).dir.is_none());
    }
}
