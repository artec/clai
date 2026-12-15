//! 电脑端收下的附件副本。返回给上层的只有名称、类型和大小，路径留在私有字段里。
#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(PartialEq, Eq)]
pub struct ReceivedFile {
    pub display_name: String,
    pub media_type: String,
    pub byte_size: u64,
    path: PathBuf,
}

impl std::fmt::Debug for ReceivedFile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ReceivedFile")
            .field("display_name", &self.display_name)
            .field("media_type", &self.media_type)
            .field("byte_size", &self.byte_size)
            .finish()
    }
}

impl ReceivedFile {
    pub fn accept(
        dir: &Path,
        display_name: &str,
        media_type: &str,
        bytes: &[u8],
    ) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{:032x}", simple_id(bytes)));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(Self {
            display_name: display_name.to_string(),
            media_type: media_type.to_string(),
            byte_size: bytes.len() as u64,
            path,
        })
    }

    pub fn mode_is_owner_only(&self) -> std::io::Result<bool> {
        Ok(fs::metadata(&self.path)?.permissions().mode() & 0o777 == 0o600)
    }
}

impl Drop for ReceivedFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn simple_id(bytes: &[u8]) -> u128 {
    let mut acc = 0xcbf29ce484222325_u128;
    for byte in bytes {
        acc ^= *byte as u128;
        acc = acc.wrapping_mul(0x100000001b3);
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_copy_is_private_and_removed_on_drop() {
        let dir = std::env::temp_dir().join(format!("clat-att-{}", simple_id(b"dir")));
        let _ = fs::remove_dir_all(&dir);
        let file = ReceivedFile::accept(&dir, "截图.png", "image/png", b"png-bytes").unwrap();
        let path = file.path.clone();
        assert!(file.mode_is_owner_only().unwrap());
        assert!(path.exists());
        let rendered = format!("{file:?}");
        assert!(!rendered.contains(&dir.display().to_string()));
        drop(file);
        assert!(!path.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
