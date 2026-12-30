//! Git API endpoints for workspace changes, diffs, branches, and commits.

use axum::{
    Json,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use oxidite_session::actor::ActorCmd;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::sync::oneshot;

use crate::{AppState, git_network, security};

fn repo_op_locks() -> &'static git_network::RepoOpLocks {
    static LOCKS: OnceLock<git_network::RepoOpLocks> = OnceLock::new();
    LOCKS.get_or_init(git_network::RepoOpLocks::new)
}

const MAX_SYNTHETIC_DIFF_BYTES: u64 = 256 * 1024;

#[derive(Deserialize)]
pub struct GitSessionQuery {
    pub session: Option<String>,
    pub path: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct GitFileChange {
    pub path: String,
    pub add: u32,
    pub del: u32,
    pub staged: bool,
}

#[derive(Serialize, Deserialize)]
pub struct GitChangesResponse {
    pub is_repo: bool,
    pub folder: Option<String>,
    pub branch: String,
    #[serde(default)]
    pub ahead: u32,
    #[serde(default)]
    pub behind: u32,
    pub files: Vec<GitFileChange>,
}

#[derive(Serialize, Deserialize)]
pub struct GitOpResponse {
    pub ok: bool,
    pub message: String,
}

#[derive(Serialize, Deserialize)]
pub struct GitCommitSummary {
    pub hash: String,
    pub subject: String,
}

#[derive(Deserialize)]
pub struct GitStageRequest {
    pub session: Option<String>,
    pub paths: Vec<String>,
    pub staged: bool,
}

#[derive(Deserialize)]
pub struct GitCommitRequest {
    pub session: Option<String>,
    pub message: String,
    #[serde(default)]
    pub mode: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct GitBranchesResponse {
    pub is_repo: bool,
    pub current: String,
    pub branches: Vec<String>,
}

#[derive(Deserialize)]
pub struct GitCheckoutRequest {
    pub session: Option<String>,
    pub branch: String,
}

#[derive(Deserialize)]
pub struct GitWorktreeRequest {
    pub session: Option<String>,
    pub branch: String,
}

#[derive(Serialize, Deserialize)]
pub struct GitWorktreeResponse {
    pub path: String,
    pub branch: String,
}

#[derive(Deserialize)]
pub struct GitFetchRequest {
    pub session: Option<String>,
}

pub(crate) async fn check_auth(
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> Result<String, StatusCode> {
    check_auth_with_limit(
        state,
        peer,
        headers,
        "git",
        state.security.rate_limit_per_minute,
    )
    .await
}

pub(crate) async fn check_auth_with_limit(
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
    bucket: &str,
    max_per_minute: u32,
) -> Result<String, StatusCode> {
    let rl_key = security::rate_limit_key_for_peer(peer, headers, bucket);
    if !state
        .rate_limiter
        .check_limit(&rl_key, max_per_minute, Duration::from_secs(60))
    {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }

    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());

    let token = match auth_header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(t) => t.trim(),
        None => return Err(StatusCode::UNAUTHORIZED),
    };

    if let Ok(principal) = state.devices.authenticate(token).await {
        Ok(principal.user_id)
    } else if let Some(uid) = state.auth.validate_token(token) {
        Ok(uid)
    } else if security::is_master_token(token, &state.token) {
        Ok("admin".to_string())
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Resolves the live working directory exclusively for a specific authorized session.
/// Never falls back to the gateway server's own working directory.
pub(crate) async fn resolve_session_cwd(
    state: &AppState,
    user_id: &str,
    session_param: Option<&str>,
) -> Result<Option<PathBuf>, StatusCode> {
    let raw = session_param
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(StatusCode::BAD_REQUEST)?;
    let sid = uuid::Uuid::parse_str(raw).map_err(|_| StatusCode::BAD_REQUEST)?;

    if user_id != "admin" && !state.auth.is_session_owner(sid, user_id) {
        return Err(StatusCode::FORBIDDEN);
    }

    let cwd = if let Some(handle) = state.manager.get(sid) {
        let (tx, rx) = oneshot::channel();
        let live_cwd = if handle.tx.send(ActorCmd::GetCwd { resp: tx }).await.is_ok() {
            rx.await.ok().flatten()
        } else {
            None
        };
        if let Some(dir) = live_cwd {
            state.manager.set_cwd(sid, dir.clone());
            Some(dir)
        } else {
            state.manager.get_cwd(sid)
        }
    } else if let Some(dir) = state.manager.get_cwd(sid) {
        Some(dir)
    } else {
        return Err(StatusCode::NOT_FOUND);
    };

    let Some(dir) = cwd else {
        // Active session without a local filesystem directory (for instance, remote SSH).
        return Ok(None);
    };

    if !state.security.is_workspace_path_allowed(&dir) {
        return Err(StatusCode::FORBIDDEN);
    }

    Ok(Some(dir))
}

fn is_safe_git_branch_name(name: &str) -> bool {
    if name.is_empty()
        || name.len() > 255
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("//")
        || name.contains("@{")
        || name == "@"
    {
        return false;
    }
    !name.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

fn validate_relative_repo_path(raw: &str) -> Result<PathBuf, StatusCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(StatusCode::BAD_REQUEST);
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(seg) => {
                if seg.to_string_lossy().eq_ignore_ascii_case(".git") {
                    return Err(StatusCode::BAD_REQUEST);
                }
                clean.push(seg);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(clean)
}

const LOCAL_GIT_CMD_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_LOCAL_GIT_OUTPUT_BYTES: usize = 4 * 1024 * 1024;

pub(crate) async fn run_git_output(cwd: PathBuf, args: Vec<String>) -> Result<Output, StatusCode> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.current_dir(&cwd)
        .args(["-c", "core.quotepath=false"])
        .args(&args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_ASKPASS", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd.spawn().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    tokio::time::timeout(
        LOCAL_GIT_CMD_TIMEOUT,
        crate::git_network::wait_with_bounded_output(child, MAX_LOCAL_GIT_OUTPUT_BYTES),
    )
    .await
    .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) async fn resolve_git_toplevel(
    state: &AppState,
    cwd: PathBuf,
) -> Result<Option<PathBuf>, StatusCode> {
    let out = run_git_output(cwd, vec!["rev-parse".into(), "--show-toplevel".into()]).await?;
    if !out.status.success() {
        return Ok(None);
    }
    let root = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if root.is_empty() {
        return Ok(None);
    }
    let root_path = PathBuf::from(root);
    let sec = state.security.clone();
    let allowed = tokio::task::spawn_blocking(move || sec.is_git_root_allowed(&root_path))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !allowed {
        return Ok(None);
    }
    Ok(Some(PathBuf::from(
        String::from_utf8_lossy(&out.stdout).trim(),
    )))
}

fn folder_display_name(dir: &Path) -> Option<String> {
    dir.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .or_else(|| {
            let full = dir.to_string_lossy();
            (!full.is_empty()).then(|| full.into_owned())
        })
}

fn parse_numstat_z(bytes: &[u8], into: &mut HashMap<String, (u32, u32)>) {
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(tok) = tokens.next() {
        if tok.is_empty() {
            continue;
        }
        let s = String::from_utf8_lossy(tok);
        let mut parts = s.splitn(3, '\t');
        let (Some(add_s), Some(del_s), Some(path_s)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let add = add_s.parse::<u32>().unwrap_or(0);
        let del = del_s.parse::<u32>().unwrap_or(0);
        let path = if path_s.is_empty() {
            // `-z` format for renames/copies emits `add\tdel\t\0old_path\0new_path\0`.
            let _old = tokens.next();
            let Some(new_p) = tokens.next() else {
                continue;
            };
            String::from_utf8_lossy(new_p).into_owned()
        } else {
            path_s.to_string()
        };
        let entry = into.entry(path).or_insert((0, 0));
        entry.0 += add;
        entry.1 += del;
    }
}

fn parse_status_porcelain_z(
    bytes: &[u8],
    numstats: &HashMap<String, (u32, u32)>,
) -> Vec<GitFileChange> {
    let mut files = Vec::new();
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(rec) = tokens.next() {
        if rec.len() < 4 || rec[2] != b' ' {
            continue;
        }
        let index_status = rec[0];
        let worktree_status = rec[1];
        let path = String::from_utf8_lossy(&rec[3..]).into_owned();
        if matches!(index_status, b'R' | b'C') || matches!(worktree_status, b'R' | b'C') {
            // `-z` rename/copy records emit `XY new_path\0orig_path\0`; consume orig_path.
            let _ = tokens.next();
        }
        let is_staged = index_status != b' ' && index_status != b'?';
        let (add, del) = numstats.get(&path).copied().unwrap_or((
            if worktree_status == b'?' || index_status == b'A' {
                1
            } else {
                0
            },
            0,
        ));
        files.push(GitFileChange {
            path,
            add,
            del,
            staged: is_staged,
        });
    }
    files
}

pub async fn git_changes_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GitSessionQuery>,
) -> Result<Json<GitChangesResponse>, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? else {
        return Ok(Json(GitChangesResponse {
            is_repo: false,
            folder: None,
            branch: String::new(),
            ahead: 0,
            behind: 0,
            files: Vec::new(),
        }));
    };

    let folder = folder_display_name(&cwd);
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Ok(Json(GitChangesResponse {
            is_repo: false,
            folder,
            branch: String::new(),
            ahead: 0,
            behind: 0,
            files: Vec::new(),
        }));
    };

    let branch_output = run_git_output(
        repo_root.clone(),
        vec!["branch".into(), "--show-current".into()],
    )
    .await?;
    let mut branch = String::from_utf8_lossy(&branch_output.stdout)
        .trim()
        .to_string();
    if branch.is_empty() {
        let head_output = run_git_output(
            repo_root.clone(),
            vec!["rev-parse".into(), "--short".into(), "HEAD".into()],
        )
        .await?;
        if head_output.status.success() {
            branch = format!(
                "detached@{}",
                String::from_utf8_lossy(&head_output.stdout).trim()
            );
        } else {
            branch = "HEAD (unborn)".to_string();
        }
    }

    let mut numstats: HashMap<String, (u32, u32)> = HashMap::new();
    if let Ok(out) = run_git_output(
        repo_root.clone(),
        vec!["diff".into(), "--numstat".into(), "-z".into()],
    )
    .await
        && out.status.success()
    {
        parse_numstat_z(&out.stdout, &mut numstats);
    }
    if let Ok(out) = run_git_output(
        repo_root.clone(),
        vec![
            "diff".into(),
            "--staged".into(),
            "--numstat".into(),
            "-z".into(),
        ],
    )
    .await
        && out.status.success()
    {
        parse_numstat_z(&out.stdout, &mut numstats);
    }

    let status_output = run_git_output(
        repo_root.clone(),
        vec!["status".into(), "--porcelain=v1".into(), "-z".into()],
    )
    .await?;
    let files = parse_status_porcelain_z(&status_output.stdout, &numstats);

    let mut ahead = 0u32;
    let mut behind = 0u32;
    if let Ok(out) = run_git_output(
        repo_root.clone(),
        vec![
            "rev-list".into(),
            "--left-right".into(),
            "--count".into(),
            "HEAD...@{u}".into(),
        ],
    )
    .await
        && out.status.success()
    {
        let counts = String::from_utf8_lossy(&out.stdout);
        let mut parts = counts.split_whitespace();
        ahead = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        behind = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    }

    Ok(Json(GitChangesResponse {
        is_repo: true,
        folder: folder_display_name(&repo_root).or(folder),
        branch,
        ahead,
        behind,
        files,
    }))
}

pub async fn git_diff_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GitSessionQuery>,
) -> Result<impl IntoResponse, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let path_str = match q.path {
        Some(ref p) if !p.trim().is_empty() => p.as_str(),
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let rel_path = validate_relative_repo_path(path_str)?;
    let rel_display = rel_path.to_string_lossy().replace('\\', "/");

    let Some(cwd) = resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? else {
        return Ok((
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            String::new(),
        ));
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Ok((
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            String::new(),
        ));
    };

    let mut diff = String::new();
    if let Ok(out) = run_git_output(
        repo_root.clone(),
        vec![
            "diff".into(),
            "-U3".into(),
            "--".into(),
            rel_display.clone(),
        ],
    )
    .await
    {
        diff = String::from_utf8_lossy(&out.stdout).to_string();
    }

    if diff.is_empty()
        && let Ok(out) = run_git_output(
            repo_root.clone(),
            vec![
                "diff".into(),
                "--staged".into(),
                "-U3".into(),
                "--".into(),
                rel_display.clone(),
            ],
        )
        .await
    {
        diff = String::from_utf8_lossy(&out.stdout).to_string();
    }

    if diff.is_empty() {
        let sec = state.security.clone();
        let synthetic = tokio::task::spawn_blocking(move || -> Option<String> {
            let root_canon = std::fs::canonicalize(&repo_root).ok()?;
            let joined = root_canon.join(&rel_path);
            let file_canon = std::fs::canonicalize(&joined).ok()?;
            if !file_canon.starts_with(&root_canon) || !sec.is_workspace_path_allowed(&file_canon) {
                return None;
            }
            let meta = std::fs::metadata(&file_canon).ok()?;
            if !meta.is_file() || meta.len() > MAX_SYNTHETIC_DIFF_BYTES {
                return None;
            }
            let bytes = std::fs::read(&file_canon).ok()?;
            if bytes.contains(&0) {
                return None;
            }
            let content = String::from_utf8(bytes).ok()?;
            let lines: Vec<&str> = content.lines().collect();
            let mut out = format!(
                "--- /dev/null\n+++ b/{rel_display}\n@@ -0,0 +1,{} @@\n",
                lines.len()
            );
            for l in lines {
                out.push('+');
                out.push_str(l);
                out.push('\n');
            }
            Some(out)
        })
        .await
        .ok()
        .flatten();

        if let Some(s) = synthetic {
            diff = s;
        }
    }

    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], diff))
}

pub async fn git_log_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GitSessionQuery>,
) -> Result<Json<Vec<GitCommitSummary>>, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? else {
        return Ok(Json(Vec::new()));
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Ok(Json(Vec::new()));
    };

    let output = run_git_output(
        repo_root,
        vec![
            "log".into(),
            "-n".into(),
            "20".into(),
            "--pretty=format:%h\t%s".into(),
        ],
    )
    .await?;

    if !output.status.success() {
        return Ok(Json(Vec::new()));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut list = Vec::new();
    for line in text.lines() {
        if let Some((hash, subject)) = line.split_once('\t') {
            list.push(GitCommitSummary {
                hash: hash.to_string(),
                subject: subject.to_string(),
            });
        }
    }

    Ok(Json(list))
}

pub async fn git_stage_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitStageRequest>,
) -> Result<StatusCode, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, payload.session.as_deref()).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };

    const MAX_STAGE_PATHS: usize = 4096;
    if payload.paths.len() > MAX_STAGE_PATHS {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let mut clean_paths = Vec::with_capacity(payload.paths.len());
    for p in &payload.paths {
        let rel = validate_relative_repo_path(p)?;
        clean_paths.push(rel.to_string_lossy().replace('\\', "/"));
    }

    let mut args = if payload.staged {
        vec!["add".to_string()]
    } else {
        vec!["restore".to_string(), "--staged".to_string()]
    };

    if clean_paths.is_empty() {
        args.push(if payload.staged { "-A" } else { "." }.to_string());
    } else {
        args.push("--".to_string());
        args.extend(clean_paths);
    }

    let lock = repo_op_locks().lock_for(&repo_root);
    let _guard = lock.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    let output = run_git_output(repo_root, args).await?;
    if output.status.success() {
        Ok(StatusCode::OK)
    } else {
        Err(StatusCode::BAD_REQUEST)
    }
}

pub async fn git_commit_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitCommitRequest>,
) -> Result<StatusCode, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, payload.session.as_deref()).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };

    let msg = payload.message.trim().to_string();
    if msg.is_empty() {
        return Err(StatusCode::BAD_REQUEST);
    }

    let lock = repo_op_locks().lock_for(&repo_root);
    let _guard = lock.try_lock().map_err(|_| StatusCode::CONFLICT)?;

    let mode = payload.mode.as_deref().map(str::trim).unwrap_or("staged");
    let args = match mode {
        "tracked" => vec!["commit".into(), "-a".into(), "-m".into(), msg],
        "all" => {
            let add_out =
                run_git_output(repo_root.clone(), vec!["add".into(), "-A".into()]).await?;
            if !add_out.status.success() {
                return Err(StatusCode::BAD_REQUEST);
            }
            vec!["commit".into(), "-m".into(), msg]
        }
        "staged" | "" => vec!["commit".into(), "-m".into(), msg],
        _ => return Err(StatusCode::BAD_REQUEST),
    };

    let output = run_git_output(repo_root, args).await?;
    if output.status.success() {
        Ok(StatusCode::OK)
    } else {
        Err(StatusCode::BAD_REQUEST)
    }
}

pub async fn git_branches_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GitSessionQuery>,
) -> Result<Json<GitBranchesResponse>, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? else {
        return Ok(Json(GitBranchesResponse {
            is_repo: false,
            current: String::new(),
            branches: Vec::new(),
        }));
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Ok(Json(GitBranchesResponse {
            is_repo: false,
            current: String::new(),
            branches: Vec::new(),
        }));
    };

    let output = run_git_output(repo_root, vec!["branch".into(), "--list".into()]).await?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut current = String::new();
    let mut branches = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("* ") {
            current = rest.trim().to_string();
            branches.push(current.clone());
        } else if !trimmed.is_empty() {
            branches.push(trimmed.to_string());
        }
    }

    Ok(Json(GitBranchesResponse {
        is_repo: true,
        current,
        branches,
    }))
}

pub async fn git_checkout_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitCheckoutRequest>,
) -> Result<StatusCode, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, payload.session.as_deref()).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };

    let branch = payload.branch.trim().to_string();
    if !is_safe_git_branch_name(&branch) {
        return Err(StatusCode::BAD_REQUEST);
    }

    let lock = repo_op_locks().lock_for(&repo_root);
    let _guard = lock.try_lock().map_err(|_| StatusCode::CONFLICT)?;
    let output = run_git_output(repo_root, vec!["checkout".into(), branch, "--".into()]).await?;
    if output.status.success() {
        Ok(StatusCode::OK)
    } else {
        Err(StatusCode::BAD_REQUEST)
    }
}

pub async fn git_fetch_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitFetchRequest>,
) -> Result<StatusCode, StatusCode> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let repo_root = resolve_verified_repo_root(&state, &user_id, payload.session.as_deref())
        .await
        .map_err(|(st, _)| st)?;

    git_network::git_fetch(repo_op_locks(), &repo_root)
        .await
        .map(|_| StatusCode::OK)
        .map_err(|err| match err {
            git_network::GitNetworkError::Busy => StatusCode::CONFLICT,
            git_network::GitNetworkError::TimedOut { .. } => StatusCode::GATEWAY_TIMEOUT,
            git_network::GitNetworkError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_GATEWAY,
        })
}

fn map_git_network_err(err: git_network::GitNetworkError) -> (StatusCode, Json<GitOpResponse>) {
    let status = match err {
        git_network::GitNetworkError::Busy => StatusCode::CONFLICT,
        git_network::GitNetworkError::TimedOut { .. } => StatusCode::GATEWAY_TIMEOUT,
        git_network::GitNetworkError::AuthFailed { .. } => StatusCode::BAD_GATEWAY,
        git_network::GitNetworkError::CommandFailed { .. } => StatusCode::BAD_REQUEST,
        git_network::GitNetworkError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(GitOpResponse {
            ok: false,
            message: err.to_string(),
        }),
    )
}

async fn resolve_verified_repo_root(
    state: &AppState,
    user_id: &str,
    session: Option<&str>,
) -> Result<PathBuf, (StatusCode, Json<GitOpResponse>)> {
    let cwd = resolve_session_cwd(state, user_id, session)
        .await
        .map_err(|st| {
            (
                st,
                Json(GitOpResponse {
                    ok: false,
                    message: "Session directory is unavailable or outside workspace roots".into(),
                }),
            )
        })?
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(GitOpResponse {
                    ok: false,
                    message: "Active session has no local filesystem path".into(),
                }),
            )
        })?;
    let repo_root = resolve_git_toplevel(state, cwd)
        .await
        .map_err(|st| {
            (
                st,
                Json(GitOpResponse {
                    ok: false,
                    message: "Failed to resolve Git repository root".into(),
                }),
            )
        })?
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(GitOpResponse {
                    ok: false,
                    message: "Not inside an allowed Git repository".into(),
                }),
            )
        })?;
    let sec = state.security.clone();
    let (canon, allowed) = tokio::task::spawn_blocking(move || {
        let canon = security::canonical_clean_path(&repo_root).unwrap_or(repo_root);
        let allowed = sec.is_workspace_path_allowed(&canon);
        (canon, allowed)
    })
    .await
    .map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(GitOpResponse {
                ok: false,
                message: "Failed to verify repository workspace root".into(),
            }),
        )
    })?;
    if !allowed {
        return Err((
            StatusCode::FORBIDDEN,
            Json(GitOpResponse {
                ok: false,
                message: "Repository is outside permitted workspace roots".into(),
            }),
        ));
    }
    Ok(canon)
}

pub async fn git_pull_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitFetchRequest>,
) -> Result<Json<GitOpResponse>, (StatusCode, Json<GitOpResponse>)> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers)
        .await
        .map_err(|st| {
            (
                st,
                Json(GitOpResponse {
                    ok: false,
                    message: "Unauthorized or rate-limited".into(),
                }),
            )
        })?;
    let repo_root =
        resolve_verified_repo_root(&state, &user_id, payload.session.as_deref()).await?;
    let out = git_network::git_pull_ff_only(repo_op_locks(), &repo_root)
        .await
        .map_err(map_git_network_err)?;
    Ok(Json(GitOpResponse {
        ok: out.ok,
        message: out.message,
    }))
}

pub async fn git_push_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitFetchRequest>,
) -> Result<Json<GitOpResponse>, (StatusCode, Json<GitOpResponse>)> {
    let user_id = check_auth(&state, peer.map(|c| c.0), &headers)
        .await
        .map_err(|st| {
            (
                st,
                Json(GitOpResponse {
                    ok: false,
                    message: "Unauthorized or rate-limited".into(),
                }),
            )
        })?;
    let repo_root =
        resolve_verified_repo_root(&state, &user_id, payload.session.as_deref()).await?;
    let out = git_network::git_push(repo_op_locks(), &repo_root)
        .await
        .map_err(map_git_network_err)?;
    Ok(Json(GitOpResponse {
        ok: out.ok,
        message: out.message,
    }))
}

/// Stricter than [`is_safe_git_branch_name`]: worktree directories are derived from the branch,
/// so only a conservative portable character set is accepted.
fn is_valid_worktree_branch(name: &str) -> bool {
    is_safe_git_branch_name(name)
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && name
            .split('/')
            .all(|seg| !seg.is_empty() && !seg.starts_with('.'))
}

/// Directory name for a branch's worktree (`feat/login` becomes `feat-login`).
fn worktree_dir_name(branch: &str) -> String {
    branch.replace('/', "-")
}

/// The checked-out branch, or `None` when detached.
pub(crate) async fn current_branch(repo_root: &Path) -> Option<String> {
    let out = run_git_output(
        repo_root.to_path_buf(),
        vec![
            "symbolic-ref".into(),
            "--short".into(),
            "-q".into(),
            "HEAD".into(),
        ],
    )
    .await
    .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

/// Finds the main repository root for `repo_root`, even when `repo_root` is itself a linked
/// worktree, so new worktrees are siblings of the main checkout and never nest.
async fn resolve_main_repo_root(repo_root: &Path) -> PathBuf {
    let out = run_git_output(
        repo_root.to_path_buf(),
        vec![
            "rev-parse".into(),
            "--path-format=absolute".into(),
            "--git-common-dir".into(),
        ],
    )
    .await;
    if let Ok(out) = out
        && out.status.success()
    {
        let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        if common.file_name().is_some_and(|n| n == ".git")
            && let Some(parent) = common.parent()
        {
            return parent.to_path_buf();
        }
    }
    repo_root.to_path_buf()
}

/// `POST /api/v1/git/worktree`: creates `<repo>.worktrees/<branch>` next to the session's
/// repository on a new (or existing, unchecked-out) branch and returns its path.
pub async fn git_worktree_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(payload): Json<GitWorktreeRequest>,
) -> Result<Json<GitWorktreeResponse>, StatusCode> {
    let user_id =
        check_auth_with_limit(&state, peer.map(|c| c.0), &headers, "git-worktree", 10).await?;
    let branch = payload.branch.trim().to_string();
    if !is_valid_worktree_branch(&branch) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let Some(cwd) = resolve_session_cwd(&state, &user_id, payload.session.as_deref()).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Some(repo_root) = resolve_git_toplevel(&state, cwd).await? else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let main_root = resolve_main_repo_root(&repo_root).await;
    let Some(repo_name) = main_root
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
    else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let Some(parent) = main_root.parent().map(Path::to_path_buf) else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let worktrees_dir = parent.join(format!("{repo_name}.worktrees"));
    let target = worktrees_dir.join(worktree_dir_name(&branch));

    // Both the repository's parent directory and the main checkout must sit inside the allowed
    // workspace roots; the new directory is then a child of that parent.
    let sec = state.security.clone();
    let (parent_check, root_check) = (parent.clone(), main_root.clone());
    let allowed = tokio::task::spawn_blocking(move || {
        sec.is_git_root_allowed(&root_check) && sec.is_workspace_path_allowed(&parent_check)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if !allowed {
        return Err(StatusCode::FORBIDDEN);
    }

    let lock = repo_op_locks().lock_for(&main_root);
    let _guard = lock.try_lock().map_err(|_| StatusCode::CONFLICT)?;

    if tokio::fs::try_exists(&target)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    {
        return Err(StatusCode::CONFLICT);
    }
    tokio::fs::create_dir_all(&worktrees_dir)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    let exists = run_git_output(
        repo_root.clone(),
        vec![
            "show-ref".into(),
            "--verify".into(),
            "--quiet".into(),
            format!("refs/heads/{branch}"),
        ],
    )
    .await?
    .status
    .success();
    let target_arg = target.to_string_lossy().into_owned();
    let args: Vec<String> = if exists {
        vec![
            "worktree".into(),
            "add".into(),
            "--".into(),
            target_arg,
            branch.clone(),
        ]
    } else {
        vec![
            "worktree".into(),
            "add".into(),
            "-b".into(),
            branch.clone(),
            "--".into(),
            target_arg,
        ]
    };
    let out = run_git_output(repo_root, args).await?;
    if !out.status.success() {
        // The branch may already be checked out in another worktree; treat that as a conflict.
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(if stderr.contains("already") {
            StatusCode::CONFLICT
        } else {
            StatusCode::BAD_REQUEST
        });
    }

    let sec = state.security.clone();
    let created = tokio::task::spawn_blocking(move || {
        security::canonical_clean_path(&target).filter(|p| sec.is_workspace_path_allowed(p))
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(GitWorktreeResponse {
        path: created.to_string_lossy().into_owned(),
        branch,
    }))
}
