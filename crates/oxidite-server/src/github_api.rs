//! Pull request and issue information for a session's repository, through the GitHub CLI.
//!
//! `gh` holds the user's login on the gateway host, so Oxidite never sees or stores a token.

use crate::{AppState, git_api, git_network::scrub_credentials};
use axum::{
    Json,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubItem {
    pub number: u64,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Default, Serialize)]
pub struct GithubOverview {
    /// False when `gh` is missing, signed out, or this is not a GitHub repository.
    pub available: bool,
    pub message: String,
    /// The open pull request of the current branch.
    pub pull_request: Option<GithubItem>,
    pub issues: Vec<GithubItem>,
}

#[derive(Deserialize)]
pub struct GithubQuery {
    pub session: Option<String>,
}

#[derive(Deserialize)]
pub struct CreatePrRequest {
    pub session: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Serialize)]
pub struct CreatePrResponse {
    pub ok: bool,
    pub message: String,
}

async fn gh(repo: &Path, args: &[String]) -> Result<String, String> {
    let child = tokio::process::Command::new("gh")
        .args(args)
        .current_dir(repo)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(TIMEOUT, child)
        .await
        .map_err(|_| "GitHub CLI timed out".to_string())?
        .map_err(|_| "GitHub CLI (gh) is not installed on the gateway".to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = scrub_credentials(&String::from_utf8_lossy(&out.stderr));
        Err(err.trim().chars().take(400).collect())
    }
}

async fn repo_root(state: &AppState, user: &str, session: &str) -> Result<PathBuf, StatusCode> {
    let cwd = git_api::resolve_session_cwd(state, user, Some(session))
        .await?
        .ok_or(StatusCode::BAD_REQUEST)?;
    git_api::resolve_git_toplevel(state, cwd)
        .await?
        .ok_or(StatusCode::BAD_REQUEST)
}

/// `--flag=value` keeps a value that starts with `-` from being read as another option.
fn create_args(title: &str, body: &str, draft: bool) -> Vec<String> {
    let mut args = vec![
        "pr".into(),
        "create".into(),
        format!("--title={title}"),
        format!("--body={body}"),
    ];
    if draft {
        args.push("--draft".into());
    }
    args
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

pub async fn overview_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GithubQuery>,
) -> Result<Json<GithubOverview>, StatusCode> {
    let user = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let repo = repo_root(&state, &user, q.session.as_deref().unwrap_or_default()).await?;
    let issue_args = words(&["issue", "list", "--limit=30", "--json=number,title,url"]);
    let pr_args = words(&["pr", "list", "--limit=1", "--json=number,title,url"]);
    let branch = git_api::current_branch(&repo).await;
    let mut overview = GithubOverview::default();
    match gh(&repo, &issue_args).await {
        Ok(json) => {
            overview.available = true;
            overview.issues = serde_json::from_str(&json).unwrap_or_default();
        }
        Err(message) => overview.message = message,
    }
    if let Some(branch) = branch {
        let mut args = pr_args;
        args.push(format!("--head={branch}"));
        match gh(&repo, &args).await {
            Ok(json) => {
                overview.available = true;
                let list: Vec<GithubItem> = serde_json::from_str(&json).unwrap_or_default();
                overview.pull_request = list.into_iter().next();
            }
            Err(message) => overview.message = message,
        }
    }
    Ok(Json(overview))
}

pub async fn create_pr_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Json(req): Json<CreatePrRequest>,
) -> Result<Json<CreatePrResponse>, StatusCode> {
    let user = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let title = req.title.trim();
    if title.is_empty() || title.len() > 256 || req.body.len() > 64 * 1024 {
        return Err(StatusCode::BAD_REQUEST);
    }
    let repo = repo_root(&state, &user, &req.session).await?;
    let (ok, message) = match gh(&repo, &create_args(title, &req.body, req.draft)).await {
        Ok(out) => (true, out.trim().to_string()),
        Err(err) => (false, err),
    };
    Ok(Json(CreatePrResponse { ok, message }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_text_cannot_become_an_option() {
        let args = create_args("--web", "-F /etc/passwd", true);
        assert_eq!(args[2], "--title=--web");
        assert_eq!(args[3], "--body=-F /etc/passwd");
        assert_eq!(args[4], "--draft");
    }

    #[test]
    fn reads_gh_json() {
        let list: Vec<GithubItem> =
            serde_json::from_str(r#"[{"number":7,"title":"T","url":"https://x/7"}]"#).unwrap();
        assert_eq!(list[0].number, 7);
    }
}
