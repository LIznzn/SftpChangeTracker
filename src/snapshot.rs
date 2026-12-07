use std::{
    fs::{self, File},
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};

use crate::{config::ConnectionConfig, path_encoding::RemoteEncoding};

const CSV_BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotCompleteness {
    Complete,
    Incomplete,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotMeta {
    pub scan_id: String,
    pub started_at_utc: DateTime<Utc>,
    pub finished_at_utc: DateTime<Utc>,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub remote_root_display: String,
    pub remote_root_raw: Vec<u8>,
    pub encoding: RemoteEncoding,
    pub compatibility_key: String,
    pub baseline_scan_id: Option<String>,
    pub completeness: SnapshotCompleteness,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    pub relative_path_display: String,
    pub relative_path_raw: Vec<u8>,
    pub size: Option<u64>,
    pub modified_unix: Option<u32>,
    pub display_decode_error: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScanError {
    pub path_display: String,
    pub path_raw: Vec<u8>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Snapshot {
    pub meta: SnapshotMeta,
    pub files: Vec<FileEntry>,
    pub errors: Vec<ScanError>,
    pub skipped_symlinks: usize,
}

impl Snapshot {
    pub fn new_meta(
        config: &ConnectionConfig,
        started_at_utc: DateTime<Utc>,
        baseline_scan_id: Option<String>,
    ) -> Result<SnapshotMeta> {
        Ok(SnapshotMeta {
            scan_id: make_scan_id(started_at_utc),
            started_at_utc,
            finished_at_utc: started_at_utc,
            host: config.host.trim().to_owned(),
            port: config.port,
            username: config.username.clone(),
            remote_root_display: config.remote_root.clone(),
            remote_root_raw: config.encoding.encode(&config.remote_root)?,
            encoding: config.encoding,
            compatibility_key: config.compatibility_key()?,
            baseline_scan_id,
            completeness: SnapshotCompleteness::Complete,
        })
    }
}

pub fn make_scan_id(time: DateTime<Utc>) -> String {
    time.format("%Y%m%dT%H%M%S%.3fZ")
        .to_string()
        .replace('.', "")
}

#[derive(Debug, Serialize, Deserialize)]
struct CsvRow {
    record_type: String,
    scan_id: String,
    started_at_utc: String,
    finished_at_utc: String,
    host: String,
    port: String,
    username: String,
    remote_root_display: String,
    remote_root_raw_base64: String,
    encoding: String,
    compatibility_key: String,
    baseline_scan_id: String,
    completeness: String,
    skipped_symlinks: String,
    path_display: String,
    path_raw_base64: String,
    size_bytes: String,
    modified_unix: String,
    display_decode_error: String,
    error_message: String,
}

impl CsvRow {
    fn empty(record_type: &str) -> Self {
        Self {
            record_type: record_type.into(),
            scan_id: String::new(),
            started_at_utc: String::new(),
            finished_at_utc: String::new(),
            host: String::new(),
            port: String::new(),
            username: String::new(),
            remote_root_display: String::new(),
            remote_root_raw_base64: String::new(),
            encoding: String::new(),
            compatibility_key: String::new(),
            baseline_scan_id: String::new(),
            completeness: String::new(),
            skipped_symlinks: String::new(),
            path_display: String::new(),
            path_raw_base64: String::new(),
            size_bytes: String::new(),
            modified_unix: String::new(),
            display_decode_error: String::new(),
            error_message: String::new(),
        }
    }
}

pub fn snapshot_path(snapshot_dir: &Path, scan_id: &str) -> PathBuf {
    snapshot_dir.join(format!("{scan_id}.csv"))
}

pub fn write_snapshot(snapshot_dir: &Path, snapshot: &Snapshot) -> Result<PathBuf> {
    fs::create_dir_all(snapshot_dir)
        .with_context(|| format!("无法创建快照目录：{}", snapshot_dir.display()))?;
    let final_path = snapshot_path(snapshot_dir, &snapshot.meta.scan_id);
    let temp_path = final_path.with_extension("csv.tmp");
    let mut output = BufWriter::new(
        File::create(&temp_path)
            .with_context(|| format!("无法创建快照：{}", temp_path.display()))?,
    );
    output.write_all(CSV_BOM)?;

    {
        let mut writer = csv::WriterBuilder::new()
            .has_headers(true)
            .from_writer(&mut output);
        let meta = &snapshot.meta;
        let mut row = CsvRow::empty("META");
        row.scan_id = meta.scan_id.clone();
        row.started_at_utc = meta.started_at_utc.to_rfc3339();
        row.finished_at_utc = meta.finished_at_utc.to_rfc3339();
        row.host = meta.host.clone();
        row.port = meta.port.to_string();
        row.username = meta.username.clone();
        row.remote_root_display = meta.remote_root_display.clone();
        row.remote_root_raw_base64 = STANDARD.encode(&meta.remote_root_raw);
        row.encoding = match meta.encoding {
            RemoteEncoding::Utf8 => "utf8",
            RemoteEncoding::Gbk => "gbk",
        }
        .into();
        row.compatibility_key = meta.compatibility_key.clone();
        row.baseline_scan_id = meta.baseline_scan_id.clone().unwrap_or_default();
        row.completeness = match meta.completeness {
            SnapshotCompleteness::Complete => "complete",
            SnapshotCompleteness::Incomplete => "incomplete",
        }
        .into();
        row.skipped_symlinks = snapshot.skipped_symlinks.to_string();
        writer.serialize(row)?;

        for file in &snapshot.files {
            let mut row = CsvRow::empty("FILE");
            row.path_display = file.relative_path_display.clone();
            row.path_raw_base64 = STANDARD.encode(&file.relative_path_raw);
            row.size_bytes = file.size.map(|value| value.to_string()).unwrap_or_default();
            row.modified_unix = file
                .modified_unix
                .map(|value| value.to_string())
                .unwrap_or_default();
            row.display_decode_error = file.display_decode_error.to_string();
            writer.serialize(row)?;
        }

        for error in &snapshot.errors {
            let mut row = CsvRow::empty("ERROR");
            row.path_display = error.path_display.clone();
            row.path_raw_base64 = STANDARD.encode(&error.path_raw);
            row.error_message = error.message.clone();
            writer.serialize(row)?;
        }
        writer.flush()?;
    }
    output.flush()?;
    drop(output);

    if final_path.exists() {
        bail!("快照编号冲突：{}", snapshot.meta.scan_id);
    }
    fs::rename(&temp_path, &final_path)
        .with_context(|| format!("无法完成快照写入：{}", final_path.display()))?;
    Ok(final_path)
}

pub fn read_snapshot(path: &Path) -> Result<Snapshot> {
    let mut bytes = Vec::new();
    BufReader::new(File::open(path).with_context(|| format!("无法打开快照：{}", path.display()))?)
        .read_to_end(&mut bytes)?;
    let bytes = bytes.strip_prefix(CSV_BOM).unwrap_or(&bytes);
    let mut reader = csv::ReaderBuilder::new().from_reader(bytes);
    let mut meta = None;
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_symlinks = 0;

    for result in reader.deserialize::<CsvRow>() {
        let row = result.with_context(|| format!("快照CSV格式错误：{}", path.display()))?;
        match row.record_type.as_str() {
            "META" => {
                let encoding = match row.encoding.as_str() {
                    "utf8" => RemoteEncoding::Utf8,
                    "gbk" => RemoteEncoding::Gbk,
                    other => bail!("未知路径编码：{other}"),
                };
                let completeness = match row.completeness.as_str() {
                    "complete" => SnapshotCompleteness::Complete,
                    "incomplete" => SnapshotCompleteness::Incomplete,
                    other => bail!("未知快照完整状态：{other}"),
                };
                skipped_symlinks = parse_or_default(&row.skipped_symlinks)?;
                meta = Some(SnapshotMeta {
                    scan_id: row.scan_id,
                    started_at_utc: row.started_at_utc.parse().context("无效的开始时间")?,
                    finished_at_utc: row.finished_at_utc.parse().context("无效的结束时间")?,
                    host: row.host,
                    port: row.port.parse().context("无效的端口")?,
                    username: row.username,
                    remote_root_display: row.remote_root_display,
                    remote_root_raw: STANDARD
                        .decode(row.remote_root_raw_base64)
                        .context("无效的根目录Base64")?,
                    encoding,
                    compatibility_key: row.compatibility_key,
                    baseline_scan_id: (!row.baseline_scan_id.is_empty())
                        .then_some(row.baseline_scan_id),
                    completeness,
                });
            }
            "FILE" => files.push(FileEntry {
                relative_path_display: row.path_display,
                relative_path_raw: STANDARD
                    .decode(row.path_raw_base64)
                    .context("无效的路径Base64")?,
                size: parse_optional(&row.size_bytes)?,
                modified_unix: parse_optional(&row.modified_unix)?,
                display_decode_error: row.display_decode_error.parse().unwrap_or(false),
            }),
            "ERROR" => errors.push(ScanError {
                path_display: row.path_display,
                path_raw: STANDARD
                    .decode(row.path_raw_base64)
                    .context("无效的错误路径Base64")?,
                message: row.error_message,
            }),
            other => bail!("未知快照记录类型：{other}"),
        }
    }
    files.sort_by(|a, b| a.relative_path_raw.cmp(&b.relative_path_raw));
    Ok(Snapshot {
        meta: meta.context("快照缺少META记录")?,
        files,
        errors,
        skipped_symlinks,
    })
}

fn parse_optional<T: std::str::FromStr>(text: &str) -> Result<Option<T>>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    if text.is_empty() {
        Ok(None)
    } else {
        Ok(Some(text.parse()?))
    }
}

fn parse_or_default<T: std::str::FromStr + Default>(text: &str) -> Result<T>
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    if text.is_empty() {
        Ok(T::default())
    } else {
        Ok(text.parse()?)
    }
}

pub fn list_snapshots(snapshot_dir: &Path) -> Result<Vec<SnapshotMeta>> {
    if !snapshot_dir.exists() {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(snapshot_dir)
        .with_context(|| format!("无法读取快照目录：{}", snapshot_dir.display()))?
    {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|value| value.eq_ignore_ascii_case("csv"))
        {
            result.push(read_snapshot(&path)?.meta);
        }
    }
    result.sort_by_key(|meta| std::cmp::Reverse(meta.finished_at_utc));
    Ok(result)
}

pub fn display_time_local(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> Snapshot {
        let now = Utc::now();
        Snapshot {
            meta: SnapshotMeta {
                scan_id: "test-scan".into(),
                started_at_utc: now,
                finished_at_utc: now,
                host: "host".into(),
                port: 22,
                username: "user".into(),
                remote_root_display: "/数据".into(),
                remote_root_raw: b"/raw\xff".to_vec(),
                encoding: RemoteEncoding::Gbk,
                compatibility_key: "key".into(),
                baseline_scan_id: None,
                completeness: SnapshotCompleteness::Complete,
            },
            files: vec![FileEntry {
                relative_path_display: "带,逗号\n的文件.txt".into(),
                relative_path_raw: b"raw\xffname".to_vec(),
                size: Some(42),
                modified_unix: Some(123),
                display_decode_error: true,
            }],
            errors: vec![ScanError {
                path_display: "失败".into(),
                path_raw: b"bad".to_vec(),
                message: "拒绝".into(),
            }],
            skipped_symlinks: 2,
        }
    }

    #[test]
    fn csv_round_trip_preserves_raw_bytes() {
        let dir = std::env::temp_dir().join(format!("sftp-tracker-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let original = sample_snapshot();
        let path = write_snapshot(&dir, &original).unwrap();
        let loaded = read_snapshot(&path).unwrap();
        assert_eq!(loaded, original);
        fs::remove_dir_all(dir).unwrap();
    }
}
