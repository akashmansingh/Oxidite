//! Session-scoped command, path, and Git branch Tab autocomplete endpoint.

use axum::{
    Json,
    extract::{ConnectInfo, Query, State},
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::AppState;
use crate::git_api::{
    check_auth_with_limit, resolve_git_toplevel, resolve_session_cwd, run_git_output,
};
use crate::security;

const MAX_CANDIDATES: usize = 40;
const PATH_CACHE_TTL: Duration = Duration::from_secs(30);
const COMPLETE_RATE_LIMIT_MIN: u32 = 600;

const POWERSHELL_BUILTINS: &[&str] = &[
    "cd",
    "ls",
    "git",
    "cat",
    "grep",
    "rg",
    "find",
    "fd",
    "rm",
    "cp",
    "mv",
    "mkdir",
    "touch",
    "head",
    "tail",
    "pwd",
    "clear",
    "cls",
    "echo",
    "exit",
    "cargo",
    "rustc",
    "rustup",
    "python",
    "pip",
    "uv",
    "bun",
    "bunx",
    "npm",
    "npx",
    "pnpm",
    "yarn",
    "node",
    "deno",
    "claude",
    "codex",
    "agy",
    "devin",
    "cursor-agent",
    "ssh",
    "scp",
    "docker",
    "kubectl",
    "gh",
    "curl",
    "wget",
    "vim",
    "nvim",
    "nano",
    "less",
    "code",
    "make",
    "cmake",
    "go",
    "chdir",
    "dir",
    "rmdir",
    "winget",
    "choco",
    "scoop",
    "pipx",
    "poetry",
    "dotnet",
    "mvn",
    "gradle",
    "composer",
    "bundle",
    "gem",
    "pushd",
    "popd",
    "sl",
    "gl",
    "Get-ChildItem",
    "Get-Content",
    "Set-Content",
    "Add-Content",
    "Get-Location",
    "Set-Location",
    "Push-Location",
    "Pop-Location",
    "Select-String",
    "Test-Path",
    "New-Item",
    "Remove-Item",
    "Copy-Item",
    "Move-Item",
    "Rename-Item",
    "Invoke-RestMethod",
    "Invoke-WebRequest",
    "Get-Process",
    "Stop-Process",
    "Get-Service",
    "Start-Process",
    "Where-Object",
    "ForEach-Object",
    "Format-Table",
    "Format-List",
    "Sort-Object",
    "Select-Object",
    "Measure-Object",
    "Out-String",
    "Get-Command",
    "Get-Help",
    "Write-Output",
];

const GIT_SUBCOMMANDS: &[&str] = &[
    "status",
    "diff",
    "add",
    "commit",
    "push",
    "pull",
    "checkout",
    "switch",
    "branch",
    "log",
    "stash",
    "fetch",
    "rebase",
    "merge",
    "restore",
    "reset",
    "show",
    "clone",
    "tag",
    "init",
    "cherry-pick",
    "worktree",
    "remote",
];

const CARGO_SUBCOMMANDS: &[&str] = &[
    "build", "test", "run", "check", "clippy", "fmt", "update", "add", "bench", "doc", "clean",
];

#[derive(Deserialize)]
pub struct CompleteQuery {
    pub session: Option<String>,
    pub line: Option<String>,
    pub cursor: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompletionItem {
    pub value: String,
    pub display: String,
    pub kind: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CompleteResponse {
    pub replace_start: usize,
    pub replace_end: usize,
    pub candidates: Vec<CompletionItem>,
}

struct ParsedLine {
    /// Prior tokens in the current command before the active token (lowercased for verb matching).
    prev_tokens: Vec<String>,
    /// Start index of active token in UTF-16 code units / chars (clamped).
    replace_start: usize,
    replace_end: usize,
    /// Unquoted active token text.
    active_raw: String,
    /// Quote character if user started typing `'...` or `"..."`.
    quote_char: Option<char>,
}

fn parse_line_at_cursor(line: &str, cursor_chars: usize) -> ParsedLine {
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let clamped_chars = cursor_chars.min(chars.len());
    let byte_end = if clamped_chars < chars.len() {
        chars[clamped_chars].0
    } else {
        line.len()
    };
    let slice = &line[..byte_end];

    let mut tokens: Vec<(usize, usize, String, Option<char>)> = Vec::new();
    let mut i = 0;
    let bytes = slice.as_bytes();
    while i < bytes.len() {
        while i < slice.len() {
            let ch = slice[i..].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            i += ch.len_utf8();
        }
        if i >= bytes.len() {
            break;
        }
        let start_byte = i;
        let first = slice[i..].chars().next().unwrap_or(' ');
        let mut quote_char = None;
        let mut raw = String::new();
        if first == '\'' || first == '"' {
            quote_char = Some(first);
            i += first.len_utf8();
            while i < slice.len() {
                let ch = slice[i..].chars().next().unwrap_or(' ');
                i += ch.len_utf8();
                if ch == first {
                    break;
                }
                raw.push(ch);
            }
        } else {
            while i < slice.len() {
                let ch = slice[i..].chars().next().unwrap_or(' ');
                if ch.is_whitespace() {
                    break;
                }
                raw.push(ch);
                i += ch.len_utf8();
            }
        }
        tokens.push((start_byte, i, raw, quote_char));
    }

    let trailing_ws = slice.chars().last().is_some_and(char::is_whitespace);

    if slice.is_empty() || (trailing_ws && tokens.last().is_none_or(|t| t.1 < slice.len())) {
        let char_pos = slice.chars().count();
        return ParsedLine {
            prev_tokens: tokens.into_iter().map(|t| t.2).collect(),
            replace_start: char_pos,
            replace_end: char_pos,
            active_raw: String::new(),
            quote_char: None,
        };
    }

    if let Some((start_b, end_b, raw, q)) = tokens.pop() {
        let start_c = slice[..start_b].chars().count();
        let end_c = slice[..end_b].chars().count();
        ParsedLine {
            prev_tokens: tokens.into_iter().map(|t| t.2).collect(),
            replace_start: start_c,
            replace_end: end_c,
            active_raw: raw,
            quote_char: q,
        }
    } else {
        let char_pos = slice.chars().count();
        ParsedLine {
            prev_tokens: Vec::new(),
            replace_start: char_pos,
            replace_end: char_pos,
            active_raw: String::new(),
            quote_char: None,
        }
    }
}

/// Characters that never need quoting. A backslash is a path separator on Windows, but on POSIX
/// shells it is an escape character, so a filename containing one must be quoted there.
fn is_safe_unquoted_path_char(c: char, windows: bool) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '_' | '.' | '/' | '~' | '+' | '@' | '%' | '=' | ':' | ',' | '-'
        )
        || (windows && c == '\\')
}

fn escape_single_quoted_path(clean: &str, windows: bool) -> String {
    if windows {
        let mut out = String::with_capacity(clean.len() + 4);
        for c in clean.chars() {
            out.push(c);
            if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}') {
                out.push(c);
            }
        }
        format!("'{out}'")
    } else {
        format!("'{}'", clean.replace('\'', "'\\''"))
    }
}

fn format_path_value(raw_path: &str, quote_char: Option<char>) -> String {
    format_path_value_for(raw_path, quote_char, cfg!(windows))
}

fn format_path_value_for(raw_path: &str, quote_char: Option<char>, windows: bool) -> String {
    let clean: String = raw_path.chars().filter(|c| !c.is_control()).collect();
    match quote_char {
        Some('"') => {
            // Inside POSIX double quotes `\` and `!` (history expansion) cannot be neutralised
            // reliably: `\\` followed by `$(..)` re-enables the substitution. Re-emit such names
            // single-quoted instead, which has no special characters except the quote itself.
            if !windows && clean.chars().any(|c| matches!(c, '\\' | '!')) {
                return escape_single_quoted_path(&clean, windows);
            }
            // PowerShell escapes with a backtick; POSIX shells with a backslash.
            let esc = if windows { '`' } else { '\\' };
            let mut escaped = String::with_capacity(clean.len() + 4);
            escaped.push('"');
            for c in clean.chars() {
                if matches!(c, '"' | '$' | '`') {
                    escaped.push(esc);
                }
                escaped.push(c);
            }
            escaped.push('"');
            escaped
        }
        Some('\'') => escape_single_quoted_path(&clean, windows),
        _ if clean
            .chars()
            .all(|c| is_safe_unquoted_path_char(c, windows)) =>
        {
            clean
        }
        _ => escape_single_quoted_path(&clean, windows),
    }
}

fn list_dir_entries(
    canon_dir: &Path,
    typed_dir: &str,
    typed_prefix: &str,
    sep_used: char,
    quote_char: Option<char>,
    dirs_only: bool,
) -> Vec<CompletionItem> {
    let Ok(entries) = std::fs::read_dir(canon_dir) else {
        return Vec::new();
    };

    let prefix_lower = typed_prefix.to_ascii_lowercase();
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut sub_dirs = Vec::new();
    let mut sub_files = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !typed_prefix.starts_with('.') && name.starts_with('.') {
            continue;
        }
        let name_lower = name.to_ascii_lowercase();
        let is_prefix = name_lower.starts_with(&prefix_lower);
        let is_sub = !is_prefix && prefix_lower.len() >= 2 && name_lower.contains(&prefix_lower);
        if !is_prefix && !is_sub {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            let display = format!("{name}{sep_used}");
            let full = format!("{typed_dir}{display}");
            let item = CompletionItem {
                value: format_path_value(&full, quote_char),
                display: if typed_dir.is_empty() { display } else { full },
                kind: "dir".into(),
            };
            if is_prefix {
                dirs.push(item);
            } else {
                sub_dirs.push(item);
            }
        } else if !dirs_only {
            let full = format!("{typed_dir}{name}");
            let item = CompletionItem {
                value: format_path_value(&full, quote_char),
                display: if typed_dir.is_empty() { name } else { full },
                kind: "file".into(),
            };
            if is_prefix {
                files.push(item);
            } else {
                sub_files.push(item);
            }
        }
    }

    let sort_ci = |v: &mut Vec<CompletionItem>| {
        v.sort_by(|a, b| {
            a.display
                .to_ascii_lowercase()
                .cmp(&b.display.to_ascii_lowercase())
        });
    };
    sort_ci(&mut dirs);
    sort_ci(&mut files);
    sort_ci(&mut sub_dirs);
    sort_ci(&mut sub_files);
    dirs.extend(files);
    dirs.extend(sub_dirs);
    dirs.extend(sub_files);
    dirs.truncate(MAX_CANDIDATES);
    dirs
}

fn resolve_dir_target(cwd: &Path, typed_dir: &str) -> Option<PathBuf> {
    if typed_dir.is_empty() {
        return Some(cwd.to_path_buf());
    }
    if let Some(rest) = typed_dir
        .strip_prefix("~/")
        .or_else(|| typed_dir.strip_prefix("~\\"))
    {
        let home = if cfg!(windows) {
            std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        } else {
            std::env::var_os("HOME")
        }?;
        return Some(PathBuf::from(home).join(rest));
    }
    let p = Path::new(typed_dir);
    Some(if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    })
}

fn complete_filesystem_paths(
    cwd: &Path,
    sec: &security::SecurityConfig,
    token: &str,
    quote_char: Option<char>,
    dirs_only: bool,
) -> Vec<CompletionItem> {
    let default_sep = if cfg!(windows) { '\\' } else { '/' };

    // Handle parent navigation like `cd ..` or `cd ..\..` before the trailing slash is typed
    if token == ".." || token.ends_with("/..") || token.ends_with("\\..") {
        let sep = if token.contains('/') && !token.contains('\\') {
            '/'
        } else {
            default_sep
        };
        let typed_dir = format!("{token}{sep}");
        let mut items = vec![CompletionItem {
            value: format_path_value(&typed_dir, quote_char),
            display: typed_dir.clone(),
            kind: "dir".into(),
        }];
        if let Some(target) = resolve_dir_target(cwd, &typed_dir)
            && let Some(canon_dir) = security::canonical_clean_path(&target).filter(|p| p.is_dir())
            && sec.is_workspace_path_allowed(&canon_dir)
        {
            items.extend(list_dir_entries(
                &canon_dir, &typed_dir, "", sep, quote_char, dirs_only,
            ));
        }
        items.truncate(MAX_CANDIDATES);
        return items;
    }

    // Handle bare drive prefix on Windows like `cd c:`
    if cfg!(windows)
        && token.len() == 2
        && token.as_bytes()[0].is_ascii_alphabetic()
        && token.ends_with(':')
    {
        let typed_dir = format!("{token}\\");
        let mut items = vec![CompletionItem {
            value: format_path_value(&typed_dir, quote_char),
            display: typed_dir.clone(),
            kind: "dir".into(),
        }];
        if let Some(canon_dir) =
            security::canonical_clean_path(Path::new(&typed_dir)).filter(|p| p.is_dir())
            && sec.is_workspace_path_allowed(&canon_dir)
        {
            items.extend(list_dir_entries(
                &canon_dir, &typed_dir, "", '\\', quote_char, dirs_only,
            ));
        }
        items.truncate(MAX_CANDIDATES);
        return items;
    }

    let (typed_dir, typed_prefix, sep_used) = if let Some(pos) = token.rfind(['/', '\\']) {
        let sep = token.as_bytes()[pos] as char;
        (&token[..=pos], &token[pos + 1..], sep)
    } else {
        ("", token, default_sep)
    };

    let Some(target_dir) = resolve_dir_target(cwd, typed_dir) else {
        return Vec::new();
    };
    let Some(canon_dir) = security::canonical_clean_path(&target_dir).filter(|p| p.is_dir()) else {
        return Vec::new();
    };
    if !sec.is_workspace_path_allowed(&canon_dir) {
        return Vec::new();
    }

    let mut items = Vec::new();
    if token == "." && dirs_only {
        let cur = format!(".{sep_used}");
        let par = format!("..{sep_used}");
        items.push(CompletionItem {
            value: format_path_value(&par, quote_char),
            display: par,
            kind: "dir".into(),
        });
        items.push(CompletionItem {
            value: format_path_value(&cur, quote_char),
            display: cur,
            kind: "dir".into(),
        });
    }
    items.extend(list_dir_entries(
        &canon_dir,
        typed_dir,
        typed_prefix,
        sep_used,
        quote_char,
        dirs_only,
    ));
    items.truncate(MAX_CANDIDATES);
    items
}

type PathExecCache = OnceLock<Mutex<Option<(Instant, Vec<String>)>>>;

fn cached_path_executables() -> Vec<String> {
    static CACHE: PathExecCache = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = lock.lock()
        && let Some((at, ref items)) = *guard
        && at.elapsed() < PATH_CACHE_TTL
    {
        return items.clone();
    }

    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var).take(40) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                #[cfg(windows)]
                let clean_name = {
                    let lc = name.to_ascii_lowercase();
                    if !(lc.ends_with(".exe")
                        || lc.ends_with(".cmd")
                        || lc.ends_with(".bat")
                        || lc.ends_with(".ps1"))
                    {
                        continue;
                    }
                    name.strip_suffix(".exe")
                        .or_else(|| name.strip_suffix(".EXE"))
                        .unwrap_or(&name)
                        .to_string()
                };
                #[cfg(not(windows))]
                let clean_name = name;
                seen.insert((clean_name.to_ascii_lowercase(), clean_name));
            }
        }
    }

    let list: Vec<String> = seen.into_iter().map(|(_, name)| name).collect();
    if let Ok(mut guard) = lock.lock() {
        *guard = Some((Instant::now(), list.clone()));
    }
    list
}

fn complete_commands(prefix: &str) -> Vec<CompletionItem> {
    if prefix.is_empty() {
        return Vec::new();
    }
    let lower = prefix.to_ascii_lowercase();
    let mut seen_lower: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();

    // Prioritize curated shell builtins and common developer tools in frequency order
    for &cmd in POWERSHELL_BUILTINS {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        let lc = cmd.to_ascii_lowercase();
        if lc.starts_with(&lower) && seen_lower.insert(lc) {
            out.push(CompletionItem {
                value: cmd.to_string(),
                display: cmd.to_string(),
                kind: "cmd".into(),
            });
        }
    }

    for cmd in cached_path_executables() {
        if out.len() >= MAX_CANDIDATES {
            break;
        }
        let lc = cmd.to_ascii_lowercase();
        if lc.starts_with(&lower) && seen_lower.insert(lc) {
            out.push(CompletionItem {
                value: cmd.clone(),
                display: cmd,
                kind: "cmd".into(),
            });
        }
    }

    out.truncate(MAX_CANDIDATES);
    out
}

pub async fn complete_handler(
    State(state): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    Query(q): Query<CompleteQuery>,
) -> Result<Json<CompleteResponse>, StatusCode> {
    let complete_limit = state
        .security
        .rate_limit_per_minute
        .saturating_mul(5)
        .max(COMPLETE_RATE_LIMIT_MIN);
    let user_id = check_auth_with_limit(
        &state,
        peer.map(|c| c.0),
        &headers,
        "complete",
        complete_limit,
    )
    .await?;
    let Some(cwd) = resolve_session_cwd(&state, &user_id, q.session.as_deref()).await? else {
        return Ok(Json(CompleteResponse {
            replace_start: 0,
            replace_end: 0,
            candidates: Vec::new(),
        }));
    };

    let line = q.line.unwrap_or_default();
    let cursor = q.cursor.unwrap_or_else(|| line.chars().count());
    let parsed = parse_line_at_cursor(&line, cursor);

    let verb = parsed
        .prev_tokens
        .first()
        .map(|v| v.to_ascii_lowercase())
        .unwrap_or_default();

    // 1. Git & Cargo subcommands and branches
    if verb == "cargo"
        && parsed.prev_tokens.len() == 1
        && !parsed.active_raw.contains(['/', '\\', '.'])
    {
        let lower = parsed.active_raw.to_ascii_lowercase();
        let candidates = CARGO_SUBCOMMANDS
            .iter()
            .filter(|s| s.starts_with(&lower))
            .take(MAX_CANDIDATES)
            .map(|s| CompletionItem {
                value: (*s).to_string(),
                display: (*s).to_string(),
                kind: "cmd".into(),
            })
            .collect();
        return Ok(Json(CompleteResponse {
            replace_start: parsed.replace_start,
            replace_end: parsed.replace_end,
            candidates,
        }));
    }
    if verb == "git" {
        if parsed.prev_tokens.len() == 1 && !parsed.active_raw.contains(['/', '\\', '.']) {
            let lower = parsed.active_raw.to_ascii_lowercase();
            let candidates = GIT_SUBCOMMANDS
                .iter()
                .filter(|s| s.starts_with(&lower))
                .take(MAX_CANDIDATES)
                .map(|s| CompletionItem {
                    value: (*s).to_string(),
                    display: (*s).to_string(),
                    kind: "cmd".into(),
                })
                .collect();
            return Ok(Json(CompleteResponse {
                replace_start: parsed.replace_start,
                replace_end: parsed.replace_end,
                candidates,
            }));
        }
        let sub = parsed
            .prev_tokens
            .get(1)
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            sub.as_str(),
            "checkout" | "switch" | "branch" | "merge" | "rebase"
        ) && !parsed.active_raw.starts_with('-')
            && !parsed.active_raw.contains(['/', '\\'])
            && let Some(repo_root) = resolve_git_toplevel(&state, cwd.clone()).await?
        {
            let out = run_git_output(
                repo_root,
                vec![
                    "branch".into(),
                    "--list".into(),
                    "--format=%(refname:short)".into(),
                ],
            )
            .await?;
            if out.status.success() {
                let lower = parsed.active_raw.to_ascii_lowercase();
                let branches: Vec<CompletionItem> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|b| !b.is_empty() && b.to_ascii_lowercase().starts_with(&lower))
                    .take(MAX_CANDIDATES)
                    .map(|b| CompletionItem {
                        value: b.to_string(),
                        display: b.to_string(),
                        kind: "branch".into(),
                    })
                    .collect();
                if !branches.is_empty() {
                    return Ok(Json(CompleteResponse {
                        replace_start: parsed.replace_start,
                        replace_end: parsed.replace_end,
                        candidates: branches,
                    }));
                }
            }
        }
    }

    // 2. Command verb completion vs path/file completion
    let sec = state.security.clone();
    let active = parsed.active_raw.clone();
    let quote_char = parsed.quote_char;
    let is_first_word = parsed.prev_tokens.is_empty();
    let has_path_hint = active.contains(['/', '\\', '~', ':']) || active.starts_with('.');
    let dirs_only = matches!(
        verb.as_str(),
        "cd" | "chdir"
            | "sl"
            | "set-location"
            | "pushd"
            | "push-location"
            | "rmdir"
            | "rd"
            | "md"
            | "mkdir"
    );

    let candidates = tokio::task::spawn_blocking(move || {
        if is_first_word && !has_path_hint {
            let mut items = complete_commands(&active);
            let mut path_items = complete_filesystem_paths(&cwd, &sec, &active, quote_char, false);
            items.append(&mut path_items);
            items.truncate(MAX_CANDIDATES);
            items
        } else {
            complete_filesystem_paths(&cwd, &sec, &active, quote_char, dirs_only)
        }
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

    Ok(Json(CompleteResponse {
        replace_start: parsed.replace_start,
        replace_end: parsed.replace_end,
        candidates,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::SecurityConfig;

    #[test]
    fn parse_line_handles_quotes_spaces_and_trailing_ws() {
        let p = parse_line_at_cursor("cat 'my fi", 10);
        assert_eq!(p.prev_tokens, vec!["cat"]);
        assert_eq!(p.replace_start, 4);
        assert_eq!(p.replace_end, 10);
        assert_eq!(p.active_raw, "my fi");
        assert_eq!(p.quote_char, Some('\''));

        let trailing = parse_line_at_cursor("git switch ", 11);
        assert_eq!(trailing.prev_tokens, vec!["git", "switch"]);
        assert_eq!(trailing.replace_start, 11);
        assert_eq!(trailing.replace_end, 11);
        assert_eq!(trailing.active_raw, "");
        assert_eq!(trailing.quote_char, None);

        let dbl = parse_line_at_cursor("cd \"C:\\Program Fi", 17);
        assert_eq!(dbl.prev_tokens, vec!["cd"]);
        assert_eq!(dbl.quote_char, Some('"'));
        assert_eq!(dbl.active_raw, "C:\\Program Fi");
    }

    #[test]
    fn parse_line_handles_multibyte_utf8_and_midline_cursor() {
        let line = "echo café naïve bar";
        let chars_len = line.chars().count();
        assert_eq!(chars_len, 19);

        // Cursor right after "echo café naï" (char index 13)
        let mid = parse_line_at_cursor(line, 13);
        assert_eq!(mid.prev_tokens, vec!["echo", "café"]);
        assert_eq!(mid.replace_start, 10);
        assert_eq!(mid.replace_end, 13);
        assert_eq!(mid.active_raw, "naï");

        // Cursor past end clamps safely even with multi-byte chars
        let clamped = parse_line_at_cursor("cd 日本", 99);
        assert_eq!(clamped.prev_tokens, vec!["cd"]);
        assert_eq!(clamped.replace_start, 3);
        assert_eq!(clamped.replace_end, 5);
        assert_eq!(clamped.active_raw, "日本");
    }

    #[test]
    fn format_path_quotes_spaces_and_preserves_clean_paths() {
        // Windows: backslash is a separator and PowerShell escapes with a backtick.
        assert_eq!(format_path_value_for("crates\\", None, true), "crates\\");
        assert_eq!(
            format_path_value_for("Program Files\\", None, true),
            "'Program Files\\'"
        );
        assert_eq!(
            format_path_value_for("Program Files\\", Some('"'), true),
            "\"Program Files\\\""
        );
        assert_eq!(
            format_path_value_for("a$(id)b", Some('"'), true),
            "\"a`$(id)b\""
        );
        assert_eq!(
            format_path_value_for("it\u{2019}s", None, true),
            "'it\u{2019}\u{2019}s'"
        );

        // POSIX
        assert_eq!(format_path_value_for("crates/", None, false), "crates/");
        assert_eq!(
            format_path_value_for("a;touch PWNED;b", None, false),
            "'a;touch PWNED;b'"
        );
        assert_eq!(format_path_value_for("x`id`y", None, false), "'x`id`y'");
        assert_eq!(
            format_path_value_for("a$(id>PWNED2)c", None, false),
            "'a$(id>PWNED2)c'"
        );
        assert_eq!(
            format_path_value_for("a$(id)b", Some('"'), false),
            "\"a\\$(id)b\""
        );
        assert_eq!(
            format_path_value_for("it's", Some('\''), false),
            "'it'\\''s'"
        );
        assert_eq!(format_path_value("bad\nname", None), "badname");
    }

    #[test]
    fn format_path_posix_backslash_and_bang_cannot_reenable_expansion() {
        // `"a\\$(cmd)"` would leave `$(cmd)` live in bash; a backslash in the name must force
        // single quoting in every quoting context.
        for q in [None, Some('"'), Some('\'')] {
            assert_eq!(
                format_path_value_for("a\\$(touch PWNED3)", q, false),
                "'a\\$(touch PWNED3)'"
            );
            assert_eq!(
                format_path_value_for("b\\`touch PWNED4`", q, false),
                "'b\\`touch PWNED4`'"
            );
        }
        assert_eq!(format_path_value_for("d\\e", None, false), "'d\\e'");
        assert_eq!(format_path_value_for("c!x", Some('"'), false), "'c!x'");
    }

    #[test]
    fn complete_filesystem_paths_respects_workspace_roots_and_parent_nav() {
        let base = std::env::temp_dir().join(format!("oxidite-comp-unit-{}", std::process::id()));
        let child = base.join("inside");
        let sub = child.join("target_sub");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&sub).unwrap();

        let sec_open = SecurityConfig::default();
        let up_items = complete_filesystem_paths(&sub, &sec_open, "..", None, true);
        assert!(up_items.iter().any(|c| c.value.starts_with("..")));
        assert!(up_items.iter().any(|c| c.value.contains("target_sub")));

        let sec_jailed = SecurityConfig {
            workspace_roots: vec![sub.clone()],
            ..Default::default()
        };
        // `..` resolves to `child` outside workspace_roots -> only the literal `..\` token remains, parent contents are NOT leaked
        let jailed_up = complete_filesystem_paths(&sub, &sec_jailed, "..", None, true);
        assert!(!jailed_up.iter().any(|c| c.display.contains("target_sub")));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn complete_commands_prioritizes_common_verbs_over_shorter_aliases() {
        let g_items = complete_commands("g");
        let values: Vec<&str> = g_items.iter().map(|c| c.value.as_str()).collect();
        let git_pos = values.iter().position(|v| *v == "git").unwrap();
        if let Some(gl_pos) = values.iter().position(|v| *v == "gl") {
            assert!(git_pos < gl_pos, "expected git before gl: {values:?}");
        }
        assert!(GIT_SUBCOMMANDS.starts_with(&["status", "diff", "add", "commit", "push"]));
    }

    #[test]
    fn list_dir_entries_hides_dotfiles_unless_dot_typed() {
        let base = std::env::temp_dir().join(format!("oxidite-dot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(".docker")).unwrap();
        std::fs::create_dir_all(base.join("Desktop")).unwrap();

        let no_dot = list_dir_entries(&base, "", "d", '/', None, true);
        assert!(no_dot.iter().any(|c| c.value == "Desktop/"));
        assert!(!no_dot.iter().any(|c| c.value == ".docker/"));

        let with_dot = list_dir_entries(&base, "", ".d", '/', None, true);
        assert!(with_dot.iter().any(|c| c.value == ".docker/"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
