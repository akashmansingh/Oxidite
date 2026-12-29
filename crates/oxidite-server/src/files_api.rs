//! Saving workspace files edited in the desktop app.

use crate::{AppState, git_api, security};
use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub struct FsWriteRequest {
    pub session: String,
    pub path: String,
    pub content: String,
    /// The content the edit started from. A save is refused if the file changed since.
    /// Absent creates a new file, and fails if it exists.
    #[serde(default)]
    pub expected: Option<String>,
}

/// Writes `content` to `path`, keeping permissions and never leaving a half-written file.
fn write_checked(path: &Path, content: &[u8], expected: Option<&[u8]>) -> Result<(), StatusCode> {
    let fail = |_| StatusCode::INTERNAL_SERVER_ERROR;
    let Some(expected) = expected else {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|_| StatusCode::CONFLICT)?;
        return file.write_all(content).map_err(fail);
    };
    let meta = std::fs::metadata(path).map_err(|_| StatusCode::NOT_FOUND)?;
    if !meta.is_file() {
        return Err(StatusCode::BAD_REQUEST);
    }
    if meta.len() != expected.len() as u64 || std::fs::read(path).map_err(fail)? != expected {
        return Err(StatusCode::CONFLICT);
    }
    let parent = path.parent().ok_or(StatusCode::BAD_REQUEST)?;
    let temp = parent.join(format!(".oxidite-save-{}", uuid::Uuid::new_v4()));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .and_then(|mut file| {
            file.set_permissions(meta.permissions())?;
            file.write_all(content)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written.map_err(fail)
}

pub async fn fs_write_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(req): Json<FsWriteRequest>,
) -> Result<StatusCode, StatusCode> {
    let user_id = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    if req.content.len() > MAX_FILE_BYTES {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    if security::has_ntfs_ads(&req.path) {
        return Err(StatusCode::FORBIDDEN);
    }
    let cwd = git_api::resolve_session_cwd(&state, &user_id, Some(&req.session))
        .await?
        .ok_or(StatusCode::FORBIDDEN)?;
    let sec = state.security.clone();
    tokio::task::spawn_blocking(move || {
        let given = PathBuf::from(&req.path);
        let candidate = if given.is_absolute() {
            given
        } else {
            cwd.join(given)
        };
        // An existing file is resolved through links; a new one through its directory.
        let target = if req.expected.is_some() {
            security::canonical_clean_path(&candidate).ok_or(StatusCode::NOT_FOUND)?
        } else {
            let name = candidate.file_name().ok_or(StatusCode::BAD_REQUEST)?;
            let parent = candidate.parent().ok_or(StatusCode::BAD_REQUEST)?;
            security::canonical_clean_path(parent)
                .ok_or(StatusCode::NOT_FOUND)?
                .join(name)
        };
        if !sec.is_workspace_path_allowed(&target) {
            return Err(StatusCode::FORBIDDEN);
        }
        write_checked(
            &target,
            req.content.as_bytes(),
            req.expected.as_deref().map(str::as_bytes),
        )
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)??;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_only_over_the_version_that_was_edited() {
        let dir = std::env::temp_dir().join(format!("oxidite-write-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        assert_eq!(write_checked(&file, b"one", None), Ok(()));
        assert_eq!(write_checked(&file, b"x", None), Err(StatusCode::CONFLICT));
        assert_eq!(write_checked(&file, b"two", Some(b"one")), Ok(()));
        assert_eq!(
            write_checked(&file, b"three", Some(b"one")),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temp files");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
