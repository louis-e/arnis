//! Verdicts on model files, kept in the cache folder: a file is measured once, and every area
//! and every piece of a One World reads the same answer.

use super::index::Record;
use super::list::SEED_LIST;
use super::rules::{Verdict, RULES};
use crate::elevation::cache::write_atomic;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize, Deserialize)]
struct Kept {
    rules: u32,
    id: String,
    #[serde(flatten)]
    verdict: Verdict,
}

fn path(dir: &Path, record: &Record) -> PathBuf {
    dir.join("verdicts")
        .join(format!("{}.r{RULES}.json", record.verdict_key()))
}

/// The verdict on the record's file, if the bake or an earlier run reached one under these rules.
pub fn known(dir: &Path, record: &Record) -> Option<Verdict> {
    if let Some(v) = SEED_LIST.verdicts.get(&record.verdict_key()) {
        return Some(v.clone());
    }
    let kept: Kept = serde_json::from_slice(&std::fs::read(path(dir, record)).ok()?).ok()?;
    (kept.rules == RULES).then_some(kept.verdict)
}

pub fn keep(dir: &Path, record: &Record, verdict: &Verdict) {
    let kept = Kept {
        rules: RULES,
        id: record.id.clone(),
        verdict: verdict.clone(),
    };
    if let Ok(raw) = serde_json::to_vec(&kept) {
        write_atomic(&path(dir, record), &raw);
    }
}
