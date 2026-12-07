use anyhow::{Result, bail};
use encoding_rs::GBK;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteEncoding {
    #[default]
    Utf8,
    Gbk,
}

impl RemoteEncoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Gbk => "GBK",
        }
    }

    pub fn decode(self, bytes: &[u8]) -> (String, bool) {
        match self {
            Self::Utf8 => match String::from_utf8(bytes.to_vec()) {
                Ok(value) => (value, false),
                Err(error) => (String::from_utf8_lossy(error.as_bytes()).into_owned(), true),
            },
            Self::Gbk => {
                let (text, _, had_errors) = GBK.decode(bytes);
                (text.into_owned(), had_errors)
            }
        }
    }

    pub fn encode(self, text: &str) -> Result<Vec<u8>> {
        match self {
            Self::Utf8 => Ok(text.as_bytes().to_vec()),
            Self::Gbk => {
                let (bytes, _, had_errors) = GBK.encode(text);
                if had_errors {
                    bail!("路径包含 GBK 无法表示的字符：{text}");
                }
                Ok(bytes.into_owned())
            }
        }
    }
}

pub fn relative_path(root: &[u8], full: &[u8]) -> Vec<u8> {
    let mut normalized_root = root;
    while normalized_root.len() > 1 && normalized_root.ends_with(b"/") {
        normalized_root = &normalized_root[..normalized_root.len() - 1];
    }
    if full == normalized_root {
        return Vec::new();
    }
    full.strip_prefix(normalized_root)
        .unwrap_or(full)
        .strip_prefix(b"/")
        .unwrap_or_else(|| full.strip_prefix(normalized_root).unwrap_or(full))
        .to_vec()
}

pub fn join_remote(parent: &[u8], child: &[u8]) -> Vec<u8> {
    let mut result = parent.to_vec();
    if result.is_empty() || !result.ends_with(b"/") {
        result.push(b'/');
    }
    result.extend_from_slice(child);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gbk_round_trip() {
        let encoded = RemoteEncoding::Gbk.encode("/资料/报告.txt").unwrap();
        assert_eq!(
            RemoteEncoding::Gbk.decode(&encoded),
            ("/资料/报告.txt".into(), false)
        );
    }

    #[test]
    fn relative_paths_are_byte_exact() {
        assert_eq!(relative_path(b"/root", b"/root/a/b"), b"a/b");
        assert_eq!(join_remote(b"/root", b"a"), b"/root/a");
    }
}
