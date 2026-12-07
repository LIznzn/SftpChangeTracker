use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use russh::{client, keys::HashAlg};
use russh_sftp::{
    client::{
        SftpSession,
        fs::{DirEntry, Metadata},
    },
    protocol::SftpString,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::{
    config::ConnectionConfig,
    path_encoding::{join_remote, relative_path},
    snapshot::{FileEntry, ScanError, Snapshot, SnapshotCompleteness},
};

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

#[derive(Clone)]
struct ClientHandler {
    accept_all: bool,
    prompt: HostKeyPrompt,
}

impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        if self.accept_all {
            return Ok(true);
        }
        let key = server_public_key.public_key();
        let info = HostKeyInfo {
            algorithm: key.algorithm().to_string(),
            fingerprint_sha256: key.fingerprint(HashAlg::Sha256).to_string(),
        };
        Ok((self.prompt)(info))
    }
}

struct Connection {
    _ssh: client::Handle<ClientHandler>,
    sftp: SftpSession,
}

enum ResolvedEntry {
    Directory(Vec<DirEntry>),
    File(Metadata),
    Symlink,
}

async fn connect(config: &ConnectionConfig, prompt: HostKeyPrompt) -> Result<Connection> {
    config.validate()?;
    let mut preferred = russh::Preferred::default();
    if config.allow_legacy_ssh {
        let mut kex = preferred.kex.to_vec();
        kex.extend([russh::kex::DH_G14_SHA1, russh::kex::DH_G1_SHA1]);
        preferred.kex = Cow::Owned(kex);

        let mut cipher = preferred.cipher.to_vec();
        cipher.extend([
            russh::cipher::AES_256_CBC,
            russh::cipher::AES_192_CBC,
            russh::cipher::AES_128_CBC,
        ]);
        preferred.cipher = Cow::Owned(cipher);

        let mut mac = preferred.mac.to_vec();
        mac.extend([russh::mac::HMAC_SHA1_ETM, russh::mac::HMAC_SHA1]);
        preferred.mac = Cow::Owned(mac);
    }
    let ssh_config = client::Config {
        preferred,
        inactivity_timeout: Some(Duration::from_secs(30)),
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        ..Default::default()
    };

    let handler = ClientHandler {
        accept_all: config.ignore_host_key,
        prompt,
    };
    let mut ssh = tokio::time::timeout(
        Duration::from_secs(30),
        client::connect(
            Arc::new(ssh_config),
            (config.host.trim(), config.port),
            handler,
        ),
    )
    .await
    .context("建立TCP/SSH连接超时（30秒）")?
    .with_context(|| format!("无法连接到 {}:{}", config.host.trim(), config.port))?;

    let auth = tokio::time::timeout(
        Duration::from_secs(30),
        ssh.authenticate_password(config.username.clone(), config.password.clone()),
    )
    .await
    .context("等待密码认证响应超时（30秒）")?
    .context("密码认证请求失败")?;
    if !auth.success() {
        bail!("服务器拒绝了用户名或密码");
    }

    let channel = tokio::time::timeout(Duration::from_secs(30), ssh.channel_open_session())
        .await
        .context("等待SSH会话响应超时（30秒）")?
        .context("无法打开SSH会话")?;
    tokio::time::timeout(
        Duration::from_secs(30),
        channel.request_subsystem(true, "sftp"),
    )
    .await
    .context("等待SFTP子系统响应超时（30秒）")?
    .context("服务器拒绝SFTP子系统")?;
    let sftp = tokio::time::timeout(
        Duration::from_secs(30),
        SftpSession::new(channel.into_stream()),
    )
    .await
    .context("初始化SFTP会话超时（30秒）")?
    .context("无法初始化SFTP会话")?;
    sftp.set_timeout(30);
    Ok(Connection { _ssh: ssh, sftp })
}

pub async fn test_connection(config: &ConnectionConfig, prompt: HostKeyPrompt) -> Result<()> {
    let connection = connect(config, prompt).await?;
    let root = config.encoding.encode(&config.remote_root)?;
    let metadata = connection
        .sftp
        .metadata(SftpString::from(root.clone()))
        .await
        .with_context(|| format!("无法读取远程目录：{}", config.remote_root))?;
    if !metadata.is_dir() {
        anyhow::ensure!(metadata.file_type().is_other(), "配置的远程路径不是目录");
        connection
            .sftp
            .read_dir(SftpString::from(root))
            .await
            .with_context(|| {
                format!(
                    "服务器未返回远程路径类型，且目录探测失败：{}",
                    config.remote_root
                )
            })?;
    }
    connection.sftp.close().await.ok();
    Ok(())
}

pub async fn scan(
    config: &ConnectionConfig,
    baseline_scan_id: Option<String>,
    prompt: HostKeyPrompt,
    cancel: CancellationToken,
    progress: ProgressCallback,
) -> Result<Snapshot> {
    let started = Utc::now();
    let mut meta = Snapshot::new_meta(config, started, baseline_scan_id)?;
    let root = meta.remote_root_raw.clone();
    let connection = connect(config, prompt).await?;
    let mut stack: Vec<(Vec<u8>, Option<Vec<DirEntry>>)> = vec![(root.clone(), None)];
    let mut files = Vec::new();
    let mut errors = Vec::new();
    let mut directories = 0usize;
    let mut skipped_symlinks = 0usize;

    while let Some((directory, prefetched_entries)) = stack.pop() {
        if cancel.is_cancelled() {
            bail!("扫描已取消");
        }
        directories += 1;
        let (current_display, _) = config.encoding.decode(&directory);
        progress(TransferProgress::Scanning {
            directories,
            files: files.len(),
            current_path: current_display.clone(),
        });

        let entries = if let Some(entries) = prefetched_entries {
            entries
        } else {
            match connection
                .sftp
                .read_dir(SftpString::from(directory.clone()))
                .await
            {
                Ok(entries) => entries.collect(),
                Err(error) => {
                    let relative = relative_path(&root, &directory);
                    let (display, _) = config.encoding.decode(&relative);
                    errors.push(ScanError {
                        path_display: if display.is_empty() {
                            config.remote_root.clone()
                        } else {
                            display
                        },
                        path_raw: relative,
                        message: error.to_string(),
                    });
                    continue;
                }
            }
        };

        for entry in entries {
            if cancel.is_cancelled() {
                bail!("扫描已取消");
            }
            let name = entry.file_name().into_bytes();
            let full = join_remote(&directory, &name);
            let file_type = entry.file_type();
            if file_type.is_dir() {
                stack.push((full, None));
            } else if file_type.is_file() {
                push_file_entry(config, &root, &full, entry.metadata(), &mut files);
            } else if file_type.is_symlink() {
                skipped_symlinks += 1;
            } else {
                match resolve_unknown_entry(&connection.sftp, &full, entry.metadata()).await {
                    Ok(ResolvedEntry::Directory(entries)) => {
                        stack.push((full, Some(entries)));
                    }
                    Ok(ResolvedEntry::File(metadata)) => {
                        push_file_entry(config, &root, &full, metadata, &mut files);
                    }
                    Ok(ResolvedEntry::Symlink) => skipped_symlinks += 1,
                    Err(error) => {
                        let relative = relative_path(&root, &full);
                        let (display, _) = config.encoding.decode(&relative);
                        errors.push(ScanError {
                            path_display: display,
                            path_raw: relative,
                            message: format!("无法识别目录项类型：{error:#}"),
                        });
                    }
                }
            }
        }
    }

    files.sort_by(|a, b| a.relative_path_raw.cmp(&b.relative_path_raw));
    meta.finished_at_utc = Utc::now();
    meta.completeness = if errors.is_empty() {
        SnapshotCompleteness::Complete
    } else {
        SnapshotCompleteness::Incomplete
    };
    connection.sftp.close().await.ok();
    Ok(Snapshot {
        meta,
        files,
        errors,
        skipped_symlinks,
    })
}

fn push_file_entry(
    config: &ConnectionConfig,
    root: &[u8],
    full: &[u8],
    metadata: Metadata,
    files: &mut Vec<FileEntry>,
) {
    let relative = relative_path(root, full);
    let (display, display_decode_error) = config.encoding.decode(&relative);
    files.push(FileEntry {
        relative_path_display: display,
        relative_path_raw: relative,
        size: metadata.size,
        modified_unix: metadata.mtime,
        display_decode_error,
    });
}

async fn resolve_unknown_entry(
    sftp: &SftpSession,
    full: &[u8],
    listed_metadata: Metadata,
) -> Result<ResolvedEntry> {
    let metadata = sftp
        .symlink_metadata(SftpString::from(full.to_vec()))
        .await
        .unwrap_or(listed_metadata);
    let file_type = metadata.file_type();
    if file_type.is_symlink() {
        return Ok(ResolvedEntry::Symlink);
    }
    if file_type.is_dir() {
        let entries = sftp
            .read_dir(SftpString::from(full.to_vec()))
            .await
            .context("已识别为目录，但无法读取")?
            .collect();
        return Ok(ResolvedEntry::Directory(entries));
    }
    if file_type.is_file() {
        return Ok(ResolvedEntry::File(metadata));
    }

    if sftp
        .read_link(SftpString::from(full.to_vec()))
        .await
        .is_ok()
    {
        return Ok(ResolvedEntry::Symlink);
    }

    let directory_error = match sftp.read_dir(SftpString::from(full.to_vec())).await {
        Ok(entries) => return Ok(ResolvedEntry::Directory(entries.collect())),
        Err(error) => error,
    };

    match sftp.open(SftpString::from(full.to_vec())).await {
        Ok(file) => {
            file.close().await.context("文件探测后关闭句柄失败")?;
            let metadata = sftp
                .metadata(SftpString::from(full.to_vec()))
                .await
                .unwrap_or(metadata);
            Ok(ResolvedEntry::File(metadata))
        }
        Err(file_error) => bail!(
            "服务器未返回 permissions 属性；目录探测失败：{directory_error}；文件探测失败：{file_error}"
        ),
    }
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

pub async fn download(
    config: &ConnectionConfig,
    requests: Vec<DownloadRequest>,
    destination_root: &Path,
    prompt: HostKeyPrompt,
    cancel: CancellationToken,
    progress: ProgressCallback,
) -> Result<DownloadResult> {
    anyhow::ensure!(!requests.is_empty(), "没有选择可下载文件");
    let destination = create_download_dir(destination_root).await?;
    let connection = connect(config, prompt).await?;
    let root = config.encoding.encode(&config.remote_root)?;
    let total = requests.len();
    let mut succeeded = 0usize;
    let mut failures = Vec::new();

    for (index, request) in requests.into_iter().enumerate() {
        if cancel.is_cancelled() {
            break;
        }
        let remote = join_remote(&root, &request.relative_path_raw);
        let local_relative = safe_local_relative(&request.relative_path_raw, config.encoding);
        let local = destination.join(local_relative);
        let partial = local.with_extension(format!(
            "{}part",
            local
                .extension()
                .and_then(|value| value.to_str())
                .map(|value| format!("{value}."))
                .unwrap_or_default()
        ));
        let result: Result<()> = async {
            if let Some(parent) = local.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let mut remote_file = connection.sftp.open(SftpString::from(remote)).await?;
            let mut local_file = tokio::fs::File::create(&partial).await?;
            let mut buffer = vec![0u8; 128 * 1024];
            let mut bytes = 0u64;
            loop {
                if cancel.is_cancelled() {
                    bail!("下载已取消");
                }
                let count = remote_file.read(&mut buffer).await?;
                if count == 0 {
                    break;
                }
                local_file.write_all(&buffer[..count]).await?;
                bytes += count as u64;
                progress(TransferProgress::Downloading {
                    index: index + 1,
                    total,
                    current_path: request.display_path.clone(),
                    bytes,
                });
            }
            local_file.flush().await?;
            remote_file.close().await?;
            tokio::fs::rename(&partial, &local).await?;
            Ok(())
        }
        .await;

        match result {
            Ok(()) => succeeded += 1,
            Err(error) => {
                tokio::fs::remove_file(&partial).await.ok();
                failures.push(DownloadFailure {
                    display_path: request.display_path,
                    message: error.to_string(),
                });
            }
        }
    }
    connection.sftp.close().await.ok();
    Ok(DownloadResult {
        destination,
        succeeded,
        failures,
    })
}

async fn create_download_dir(root: &Path) -> Result<PathBuf> {
    tokio::fs::create_dir_all(root).await?;
    let base = Utc::now().format("%Y%m%d_%H%M%S_%3f").to_string();
    for suffix in 0..1000 {
        let name = if suffix == 0 {
            base.clone()
        } else {
            format!("{base}_{suffix}")
        };
        let path = root.join(name);
        match tokio::fs::create_dir(&path).await {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    bail!("无法创建唯一下载目录")
}

fn safe_local_relative(raw: &[u8], encoding: crate::path_encoding::RemoteEncoding) -> PathBuf {
    let mut result = PathBuf::new();
    for segment in raw.split(|byte| *byte == b'/') {
        if segment.is_empty() || segment == b"." || segment == b".." {
            continue;
        }
        let (display, _) = encoding.decode(segment);
        result.push(sanitize_windows_name(&display));
    }
    if result.as_os_str().is_empty() {
        result.push("unnamed-file");
    }
    result
}

fn sanitize_windows_name(name: &str) -> String {
    let mut value: String = name
        .chars()
        .map(|ch| {
            if ch < ' ' || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    value = value.trim_end_matches([' ', '.']).to_owned();
    if value.is_empty() {
        value = "unnamed".into();
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or(&value)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem[3..].parse::<u8>().is_ok());
    if reserved {
        value.insert(0, '_');
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_encoding::RemoteEncoding;

    #[test]
    fn sanitizes_windows_paths_without_losing_structure() {
        let path = safe_local_relative(b"folder/CON/a:b?.txt", RemoteEncoding::Utf8);
        assert_eq!(path, PathBuf::from("folder").join("_CON").join("a_b_.txt"));
    }
}
