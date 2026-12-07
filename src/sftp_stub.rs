//! Compile-only SFTP facade used by `--no-default-features --features ui-check`.
//! Production builds use `src/sftp.rs` through the default `sftp` feature.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, bail};
use tokio_util::sync::CancellationToken;

use crate::{config::ConnectionConfig, snapshot::Snapshot};

#[derive(Debug, Clone)]
pub struct HostKeyInfo {
    pub algorithm: String,
    pub fingerprint_sha256: String,
}

pub type HostKeyPrompt = Arc<dyn Fn(HostKeyInfo) -> bool + Send + Sync>;
pub type ProgressCallback = Arc<dyn Fn(TransferProgress) + Send + Sync>;

#[derive(Debug, Clone)]
pub enum TransferProgress {
    Scanning {
        directories: usize,
        files: usize,
        current_path: String,
    },
    Downloading {
        index: usize,
        total: usize,
        current_path: String,
        bytes: u64,
    },
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub relative_path_raw: Vec<u8>,
    pub display_path: String,
}

#[derive(Debug, Clone)]
pub struct DownloadFailure {
    pub display_path: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct DownloadResult {
    pub destination: PathBuf,
    pub succeeded: usize,
    pub failures: Vec<DownloadFailure>,
}

pub async fn test_connection(_: &ConnectionConfig, _: HostKeyPrompt) -> Result<()> {
    bail!("ui-check构建不包含SFTP实现")
}

pub async fn scan(
    _: &ConnectionConfig,
    _: Option<String>,
    _: HostKeyPrompt,
    _: CancellationToken,
    _: ProgressCallback,
) -> Result<Snapshot> {
    bail!("ui-check构建不包含SFTP实现")
}

pub async fn download(
    _: &ConnectionConfig,
    _: Vec<DownloadRequest>,
    _: &Path,
    _: HostKeyPrompt,
    _: CancellationToken,
    _: ProgressCallback,
) -> Result<DownloadResult> {
    bail!("ui-check构建不包含SFTP实现")
}
