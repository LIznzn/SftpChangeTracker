use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::path_encoding::RemoteEncoding;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    #[serde(default)]
    pub connection: ConnectionConfig,
    #[serde(default)]
    pub last_download_root: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub remote_root: String,
    pub encoding: RemoteEncoding,
    pub ignore_host_key: bool,
    #[serde(default)]
    pub allow_legacy_ssh: bool,
}

impl Default for ConnectionConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            username: String::new(),
            password: String::new(),
            remote_root: "/".to_owned(),
            encoding: RemoteEncoding::Utf8,
            ignore_host_key: false,
            allow_legacy_ssh: false,
        }
    }
}

impl ConnectionConfig {
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(!self.host.trim().is_empty(), "服务器地址不能为空");
        anyhow::ensure!(
            !self.host.trim().contains("://"),
            "服务器地址只填写域名或IP，不要包含 sftp:// 或 ftp:// 前缀"
        );
        anyhow::ensure!(self.port != 0, "端口必须在 1 到 65535 之间");
        anyhow::ensure!(!self.username.is_empty(), "用户名不能为空");
        anyhow::ensure!(!self.remote_root.is_empty(), "远程目录不能为空");
        self.encoding.encode(&self.remote_root)?;
        Ok(())
    }

    pub fn compatibility_key(&self) -> Result<String> {
        let root = self.encoding.encode(&self.remote_root)?;
        Ok(format!(
            "{}:{}:{}:{}",
            self.host.trim().to_ascii_lowercase(),
            self.port,
            self.username,
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, root)
        ))
    }
}

pub fn data_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("无法确定程序路径")?;
    Ok(exe.parent().context("程序路径没有父目录")?.join("data"))
}

pub fn load(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let text =
        fs::read_to_string(path).with_context(|| format!("无法读取配置：{}", path.display()))?;
    toml::from_str(&text).context("配置文件格式错误")
}

pub fn save(path: &Path, config: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("无法创建数据目录：{}", parent.display()))?;
    }
    let text = toml::to_string_pretty(config).context("无法序列化配置")?;
    let temp = path.with_extension("toml.tmp");
    fs::write(&temp, text).with_context(|| format!("无法写入配置：{}", temp.display()))?;
    if path.exists() {
        fs::remove_file(path).with_context(|| format!("无法替换配置：{}", path.display()))?;
    }
    fs::rename(&temp, path).with_context(|| format!("无法完成配置写入：{}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatibility_uses_raw_root_bytes() {
        let a = ConnectionConfig {
            host: "Example.COM".into(),
            username: "u".into(),
            remote_root: "/测试".into(),
            encoding: RemoteEncoding::Utf8,
            ..ConnectionConfig::default()
        };
        let mut b = a.clone();
        b.host = "example.com".into();
        assert_eq!(
            a.compatibility_key().unwrap(),
            b.compatibility_key().unwrap()
        );
    }

    #[test]
    fn legacy_ssh_defaults_to_disabled_for_old_configs() {
        let text = r#"
host = "example.com"
port = 22
username = "user"
password = "pass"
remote_root = "/"
encoding = "utf8"
ignore_host_key = false
"#;
        let config: ConnectionConfig = toml::from_str(text).unwrap();
        assert!(!config.allow_legacy_ssh);
    }
}
