//! What a One World job has decided about a model: the first piece to place or miss it decides.

use super::list::HELD_LIST_ENV;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize)]
struct Decision {
    id: String,
    placed: bool,
    why: String,
}

/// The decisions of the job this run is a piece of; of none, when it is no piece.
#[derive(Default)]
pub struct Decisions {
    dir: Option<PathBuf>,
}

impl Decisions {
    /// Kept beside the list the job's coordinator took.
    pub fn of_this_run() -> Decisions {
        let held = std::env::var_os(HELD_LIST_ENV).filter(|v| !v.is_empty());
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
        let raw = std::fs::read(self.path(id)?).ok()?;
        let d: Decision = serde_json::from_slice(&raw).ok()?;
        (d.id == id).then_some(d.placed)
    }

    /// Makes `placed` the job's decision unless there is one, and returns the one that stands.
    pub fn settle(&self, id: &str, placed: bool, why: &str) -> bool {
        let Some(path) = self.path(id) else {
            return placed;
        };
        let decision = Decision {
            id: id.to_string(),
            placed,
            why: why.to_string(),
        };
        let temp = path.with_extension(format!("{}.tmp", std::process::id()));
        let written = path
            .parent()
            .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && serde_json::to_vec(&decision).is_ok_and(|raw| std::fs::write(&temp, raw).is_ok());
        // A link is made whole or not at all, and never over a decision that is there.
        let first = written && std::fs::hard_link(&temp, &path).is_ok();
        let _ = std::fs::remove_file(&temp);
        if first {
            placed
        } else {
            self.get(id).unwrap_or(placed)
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
}
