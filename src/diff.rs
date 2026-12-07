use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{BufWriter, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::snapshot::{FileEntry, Snapshot, SnapshotCompleteness};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    PossiblyAdded,
    Deleted,
    Modified,
    Unchanged,
    Unknown,
}

impl DiffStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Added => "新增",
            Self::PossiblyAdded => "疑似新增",
            Self::Deleted => "删除",
            Self::Modified => "修改",
            Self::Unchanged => "未变化",
            Self::Unknown => "未知",
        }
    }

    pub fn is_change(self) -> bool {
        !matches!(self, Self::Unchanged)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiffEntry {
    pub status: DiffStatus,
    pub path_display: String,
    pub path_raw: Vec<u8>,
    pub baseline_size: Option<u64>,
    pub current_size: Option<u64>,
    pub baseline_modified_unix: Option<u32>,
    pub current_modified_unix: Option<u32>,
    pub downloadable: bool,
    pub note: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffCounts {
    pub added: usize,
    pub possibly_added: usize,
    pub deleted: usize,
    pub modified: usize,
    pub unchanged: usize,
    pub unknown: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffReport {
    pub baseline_scan_id: String,
    pub current_scan_id: String,
    pub entries: Vec<DiffEntry>,
    pub counts: DiffCounts,
    pub warning: Option<String>,
}

pub fn compare(baseline: &Snapshot, current: &Snapshot) -> DiffReport {
    let old: BTreeMap<&[u8], &FileEntry> = baseline
        .files
        .iter()
        .map(|entry| (entry.relative_path_raw.as_slice(), entry))
        .collect();
    let new: BTreeMap<&[u8], &FileEntry> = current
        .files
        .iter()
        .map(|entry| (entry.relative_path_raw.as_slice(), entry))
        .collect();
    let mut entries = Vec::with_capacity(old.len().max(new.len()));

    for (path, current_entry) in &new {
        let item = match old.get(path) {
            Some(baseline_entry) => {
                let changed = baseline_entry.size != current_entry.size
                    || baseline_entry.modified_unix != current_entry.modified_unix;
                DiffEntry {
                    status: if changed {
                        DiffStatus::Modified
                    } else {
                        DiffStatus::Unchanged
                    },
                    path_display: current_entry.relative_path_display.clone(),
                    path_raw: path.to_vec(),
                    baseline_size: baseline_entry.size,
                    current_size: current_entry.size,
                    baseline_modified_unix: baseline_entry.modified_unix,
                    current_modified_unix: current_entry.modified_unix,
                    downloadable: true,
                    note: String::new(),
                }
            }
            None => {
                let uncertain = baseline.meta.completeness == SnapshotCompleteness::Incomplete;
                DiffEntry {
                    status: if uncertain {
                        DiffStatus::PossiblyAdded
                    } else {
                        DiffStatus::Added
                    },
                    path_display: current_entry.relative_path_display.clone(),
                    path_raw: path.to_vec(),
                    baseline_size: None,
                    current_size: current_entry.size,
                    baseline_modified_unix: None,
                    current_modified_unix: current_entry.modified_unix,
                    downloadable: true,
                    note: if uncertain {
                        "基准快照不完整，无法确认当时是否存在".into()
                    } else {
                        String::new()
                    },
                }
            }
        };
        entries.push(item);
    }

    for (path, baseline_entry) in &old {
        if new.contains_key(path) {
            continue;
        }
        let uncertain = current.meta.completeness == SnapshotCompleteness::Incomplete;
        entries.push(DiffEntry {
            status: if uncertain {
                DiffStatus::Unknown
            } else {
                DiffStatus::Deleted
            },
            path_display: baseline_entry.relative_path_display.clone(),
            path_raw: path.to_vec(),
            baseline_size: baseline_entry.size,
            current_size: None,
            baseline_modified_unix: baseline_entry.modified_unix,
            current_modified_unix: None,
            downloadable: false,
            note: if uncertain {
                "当前扫描不完整，无法确认文件是否已删除".into()
            } else {
                String::new()
            },
        });
    }

    entries.sort_by(|a, b| a.path_raw.cmp(&b.path_raw));
    let counts = count(&entries);
    let warning = match (baseline.meta.completeness, current.meta.completeness) {
        (SnapshotCompleteness::Complete, SnapshotCompleteness::Complete) => None,
        (SnapshotCompleteness::Incomplete, SnapshotCompleteness::Complete) => {
            Some("基准快照不完整，“疑似新增”项目需要人工确认。".into())
        }
        (SnapshotCompleteness::Complete, SnapshotCompleteness::Incomplete) => {
            Some("当前快照不完整，缺失项目不会被判定为删除。".into())
        }
        (SnapshotCompleteness::Incomplete, SnapshotCompleteness::Incomplete) => {
            Some("基准和当前快照都不完整，比较结果仅供参考。".into())
        }
    };
    DiffReport {
        baseline_scan_id: baseline.meta.scan_id.clone(),
        current_scan_id: current.meta.scan_id.clone(),
        entries,
        counts,
        warning,
    }
}

fn count(entries: &[DiffEntry]) -> DiffCounts {
    let mut counts = DiffCounts::default();
    for entry in entries {
        match entry.status {
            DiffStatus::Added => counts.added += 1,
            DiffStatus::PossiblyAdded => counts.possibly_added += 1,
            DiffStatus::Deleted => counts.deleted += 1,
            DiffStatus::Modified => counts.modified += 1,
            DiffStatus::Unchanged => counts.unchanged += 1,
            DiffStatus::Unknown => counts.unknown += 1,
        }
    }
    counts
}

#[derive(Serialize)]
struct ReportRow<'a> {
    status: &'static str,
    path_display: &'a str,
    path_raw_base64: String,
    baseline_size: String,
    current_size: String,
    baseline_modified_unix: String,
    current_modified_unix: String,
    downloadable: bool,
    note: &'a str,
}

pub fn write_report(report_dir: &Path, report: &DiffReport) -> Result<PathBuf> {
    fs::create_dir_all(report_dir)
        .with_context(|| format!("无法创建报告目录：{}", report_dir.display()))?;
    let path = report_dir.join(format!(
        "{}_vs_{}.csv",
        report.current_scan_id, report.baseline_scan_id
    ));
    let temp = path.with_extension("csv.tmp");
    let mut output = BufWriter::new(File::create(&temp)?);
    output.write_all(b"\xEF\xBB\xBF")?;
    {
        let mut writer = csv::Writer::from_writer(&mut output);
        for entry in &report.entries {
            writer.serialize(ReportRow {
                status: entry.status.label(),
                path_display: &entry.path_display,
                path_raw_base64: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    &entry.path_raw,
                ),
                baseline_size: entry
                    .baseline_size
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                current_size: entry
                    .current_size
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                baseline_modified_unix: entry
                    .baseline_modified_unix
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                current_modified_unix: entry
                    .current_modified_unix
                    .map(|v| v.to_string())
                    .unwrap_or_default(),
                downloadable: entry.downloadable,
                note: &entry.note,
            })?;
        }
        writer.flush()?;
    }
    output.flush()?;
    drop(output);
    if path.exists() {
        fs::remove_file(&path)?;
    }
    fs::rename(temp, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        path_encoding::RemoteEncoding,
        snapshot::{ScanError, SnapshotMeta},
    };
    use chrono::Utc;

    fn snapshot(id: &str, complete: bool, files: Vec<(&[u8], u64, u32)>) -> Snapshot {
        let now = Utc::now();
        Snapshot {
            meta: SnapshotMeta {
                scan_id: id.into(),
                started_at_utc: now,
                finished_at_utc: now,
                host: "h".into(),
                port: 22,
                username: "u".into(),
                remote_root_display: "/".into(),
                remote_root_raw: b"/".to_vec(),
                encoding: RemoteEncoding::Utf8,
                compatibility_key: "key".into(),
                baseline_scan_id: None,
                completeness: if complete {
                    SnapshotCompleteness::Complete
                } else {
                    SnapshotCompleteness::Incomplete
                },
            },
            files: files
                .into_iter()
                .map(|(path, size, mtime)| FileEntry {
                    relative_path_display: String::from_utf8_lossy(path).into_owned(),
                    relative_path_raw: path.to_vec(),
                    size: Some(size),
                    modified_unix: Some(mtime),
                    display_decode_error: false,
                })
                .collect(),
            errors: Vec::<ScanError>::new(),
            skipped_symlinks: 0,
        }
    }

    #[test]
    fn classifies_standard_changes() {
        let old = snapshot(
            "old",
            true,
            vec![(b"same", 1, 1), (b"changed", 2, 2), (b"gone", 3, 3)],
        );
        let new = snapshot(
            "new",
            true,
            vec![(b"same", 1, 1), (b"changed", 4, 2), (b"new", 5, 5)],
        );
        let report = compare(&old, &new);
        assert_eq!(report.counts.added, 1);
        assert_eq!(report.counts.deleted, 1);
        assert_eq!(report.counts.modified, 1);
        assert_eq!(report.counts.unchanged, 1);
    }

    #[test]
    fn incomplete_current_never_claims_deletion() {
        let old = snapshot("old", true, vec![(b"gone", 1, 1)]);
        let new = snapshot("new", false, vec![]);
        let report = compare(&old, &new);
        assert_eq!(report.counts.deleted, 0);
        assert_eq!(report.counts.unknown, 1);
    }
}
