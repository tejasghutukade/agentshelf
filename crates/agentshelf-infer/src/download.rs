//! Resumable, checksum-verified model downloads.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::InferError;
use crate::registry::ModelSpec;

/// Ensure all of `spec`'s files (model and vision projector, if any) exist in
/// `models_dir` with the right checksums, downloading what is missing.
/// `progress(done, total)` counts bytes across all files.
pub fn ensure_model(
    spec: &ModelSpec,
    models_dir: &Path,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<PathBuf, InferError> {
    fs::create_dir_all(models_dir).map_err(|e| InferError::Io(models_dir.to_path_buf(), e))?;
    let total = spec.total_bytes();
    let main = ensure_file(
        &spec.url(),
        &spec.path_in(models_dir),
        spec.sha256,
        spec.size_bytes,
        &mut |done| progress(done, total),
    )?;
    if let Some(m) = spec.mmproj {
        let url = format!("https://huggingface.co/{}/resolve/main/{}", spec.repo, m.file);
        let base = spec.size_bytes;
        ensure_file(&url, &models_dir.join(m.file), m.sha256, m.size_bytes, &mut |done| {
            progress(base + done, total)
        })?;
    }
    Ok(main)
}

fn ensure_file(
    url: &str,
    dest: &Path,
    sha256: &str,
    size: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<PathBuf, InferError> {
    if dest.is_file() && verified(dest, sha256, size)? {
        progress(size);
        return Ok(dest.to_path_buf());
    }
    let part = dest.with_extension("gguf.part");
    download(url, size, &part, progress)?;
    if !verified(&part, sha256, size)? {
        let _ = fs::remove_file(&part);
        return Err(InferError::Checksum(
            dest.file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ));
    }
    fs::rename(&part, dest).map_err(|e| InferError::Io(dest.to_path_buf(), e))?;
    Ok(dest.to_path_buf())
}

fn download(url: &str, size_bytes: u64, part: &Path, progress: &mut dyn FnMut(u64)) -> Result<(), InferError> {
    let have = fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    let have = if have >= size_bytes { 0 } else { have };
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(20)))
        .build()
        .into();
    let mut req = agent.get(url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let mut resp = req.call().map_err(|e| InferError::Http(e.to_string()))?;
    let resumed = resp.status().as_u16() == 206;
    let mut file = if resumed {
        OpenOptions::new().append(true).open(part)
    } else {
        File::create(part)
    }
    .map_err(|e| InferError::Io(part.to_path_buf(), e))?;
    let mut done = if resumed { have } else { 0 };
    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| InferError::Http(e.to_string()))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])
            .map_err(|e| InferError::Io(part.to_path_buf(), e))?;
        done += n as u64;
        progress(done);
    }
    Ok(())
}

fn verified(path: &Path, sha256: &str, size_bytes: u64) -> Result<bool, InferError> {
    let mut f = File::open(path).map_err(|e| InferError::Io(path.to_path_buf(), e))?;
    if f.metadata().map(|m| m.len()).unwrap_or(0) != size_bytes {
        return Ok(false);
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| InferError::Io(path.to_path_buf(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() == sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::GRANITE_EMBEDDING;

    #[test]
    fn rejects_files_with_the_wrong_size_or_hash() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.gguf");
        std::fs::write(&p, b"not a model").unwrap();
        assert!(!verified(&p, GRANITE_EMBEDDING.sha256, GRANITE_EMBEDDING.size_bytes).unwrap());
        assert!(
            !verified(&p, GRANITE_EMBEDDING.sha256, 11).unwrap(),
            "right size, wrong hash"
        );
    }
}
