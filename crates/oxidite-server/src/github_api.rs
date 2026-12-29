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

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubLabel {
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubAuthor {
    pub login: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GithubItem {
    pub number: u64,
    pub title: String,
    pub url: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub labels: Vec<GithubLabel>,
    #[serde(default)]
    pub author: Option<GithubAuthor>,
    #[serde(default, alias = "updatedAt")]
    pub updated_at: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Default, Serialize)]
pub struct GithubOverview {
    /// False when `gh` is missing, signed out, or this is not a GitHub repository.
    pub available: bool,
    pub message: String,
    /// Current branch name, when the session directory is a git repo on a branch.
    #[serde(default)]
    pub branch: Option<String>,
    /// HTTPS repository root URL returned by `gh repo view`.
    #[serde(default)]
    pub repo_url: Option<String>,
    /// Direct webpage URL to create a PR for the current branch (`.../compare/<branch>?expand=1`).
    #[serde(default)]
    pub create_pr_url: Option<String>,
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
    let mut cmd = tokio::process::Command::new("gh");
    cmd.args(args)
        .current_dir(repo)
        .env_remove("GH_REPO")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd.output();
    let out = tokio::time::timeout(TIMEOUT, child)
        .await
        .map_err(|_| "GitHub CLI timed out".to_string())?
        .map_err(|_| "GitHub CLI (gh) is not installed on the gateway".to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = scrub_credentials(&String::from_utf8_lossy(&out.stderr));
        Err(friendly_gh_error(&err))
    }
}

fn friendly_gh_error(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if lower.contains("not logged into any github")
        || lower.contains("authentication")
        || lower.contains("gh auth login")
    {
        return "Sign in with `gh auth login` on the gateway to load GitHub PRs and issues."
            .to_string();
    }
    if lower.contains("none of the git remotes")
        || lower.contains("could not determine base repo")
        || lower.contains("no git remotes found")
    {
        return "No GitHub remote is configured for this repository.".to_string();
    }
    raw.trim().chars().take(240).collect()
}

async fn try_repo_root(
    state: &AppState,
    user: &str,
    session: &str,
) -> Result<Option<PathBuf>, StatusCode> {
    let Some(cwd) = git_api::resolve_session_cwd(state, user, Some(session)).await? else {
        return Ok(None);
    };
    git_api::resolve_git_toplevel(state, cwd).await
}

async fn repo_root(state: &AppState, user: &str, session: &str) -> Result<PathBuf, StatusCode> {
    try_repo_root(state, user, session)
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

fn encode_branch_path(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    for b in branch.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(*b as char);
            }
            _ => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn create_pr_url_for(repo_url: &str, branch: Option<&str>) -> Option<String> {
    let root = repo_url.trim().trim_end_matches('/');
    if !root.starts_with("https://") {
        return None;
    }
    match branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => Some(format!("{root}/compare/{}?expand=1", encode_branch_path(b))),
        None => Some(format!("{root}/pulls")),
    }
}

pub async fn overview_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<GithubQuery>,
) -> Result<Json<GithubOverview>, StatusCode> {
    let user = git_api::check_auth(&state, peer.map(|c| c.0), &headers).await?;
    let Some(repo) = try_repo_root(&state, &user, q.session.as_deref().unwrap_or_default()).await?
    else {
        return Ok(Json(GithubOverview::default()));
    };
    let issue_args = words(&[
        "issue",
        "list",
        "--limit=30",
        "--json=number,title,url,state,labels,author,updatedAt,body",
    ]);
    let repo_args = words(&["repo", "view", "--json=url"]);
    let branch = git_api::current_branch(&repo).await;
    let mut overview = GithubOverview {
        branch: branch.clone(),
        ..Default::default()
    };

    let pr_fut = async {
        let br = branch.as_ref()?;
        let mut args = words(&[
            "pr",
            "list",
            "--limit=1",
            "--json=number,title,url,state,labels,author,updatedAt,body",
        ]);
        args.push(format!("--head={br}"));
        Some(gh(&repo, &args).await)
    };
    let (issue_res, repo_res, pr_res) =
        tokio::join!(gh(&repo, &issue_args), gh(&repo, &repo_args), pr_fut);

    match issue_res {
        Ok(json) => {
            overview.available = true;
            match serde_json::from_str(&json) {
                Ok(issues) => overview.issues = issues,
                Err(_) if overview.message.is_empty() => {
                    overview.message = "Could not parse GitHub issues output".to_string();
                }
                Err(_) => {}
            }
        }
        Err(message) => overview.message = message,
    }
    if let Ok(json) = repo_res {
        #[derive(Deserialize)]
        struct RepoUrl {
            #[serde(default)]
            url: String,
        }
        if let Ok(parsed) = serde_json::from_str::<RepoUrl>(&json) {
            let trimmed = parsed.url.trim().trim_end_matches('/').to_string();
            if trimmed.starts_with("https://") {
                overview.create_pr_url = create_pr_url_for(&trimmed, branch.as_deref());
                overview.repo_url = Some(trimmed);
                overview.available = true;
            }
        }
    }
    if let Some(res) = pr_res {
        match res {
            Ok(json) => {
                overview.available = true;
                let list: Vec<GithubItem> = serde_json::from_str(&json).unwrap_or_default();
                overview.pull_request = list.into_iter().next();
            }
            Err(message) if overview.message.is_empty() => overview.message = message,
            Err(_) => {}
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
        let list: Vec<GithubItem> = serde_json::from_str(
            r#"[{"number":7,"title":"T","url":"https://x/7","state":"OPEN","labels":[{"name":"bug","color":"d73a4a"}],"author":{"login":"octocat"}}]"#,
        )
        .unwrap();
        assert_eq!(list[0].number, 7);
        assert_eq!(list[0].labels[0].name, "bug");
        assert_eq!(list[0].author.as_ref().unwrap().login, "octocat");
    }

    #[test]
    fn builds_create_pr_url_for_branch_and_rejects_non_https() {
        assert_eq!(
            create_pr_url_for("https://github.com/org/repo/", Some("feat/my branch#1")).as_deref(),
            Some("https://github.com/org/repo/compare/feat/my%20branch%231?expand=1")
        );
        assert_eq!(
            create_pr_url_for("http://github.com/org/repo", Some("main")),
            None
        );
    }
}
