//! Cross-platform environment, PATH toolchain, cloud-shell, package-manager, and agentic-CLI
//! auto-discovery.
//!
//! Reads real OS environment variables (`PATH`, `ChocolateyInstall`, `SCOOP`, `HOMEBREW_PREFIX`,
//! `WINEPREFIX`, `CARGO_HOME`, `PNPM_HOME`, etc.), scans standard user binary/shim directories,
//! reads optional user extensions from `~/.oxidite/agents.json` and `OXIDITE_AGENT_CLIS`, and
//! enriches child PTY `PATH` values so newly installed tools work immediately without restarts.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// One known or user-configured coding agent CLI discovered on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredAgentCli {
    pub id: String,
    pub label: String,
    pub command: String,
    pub installed: bool,
    pub source: String,
}

#[derive(Debug, Clone)]
pub(crate) struct CustomAgentEntry {
    pub id: String,
    pub label: String,
    pub command: String,
    pub aliases: Vec<String>,
}

/// Built-in agentic CLIs checked automatically across PATH and package-manager folders.
const BUILTIN_AGENTS: &[(&str, &str, &str)] = &[
    ("claude", "Claude Code", "claude"),
    ("codex", "Codex", "codex"),
    ("antigravity", "Antigravity", "agy"),
    ("opencode", "OpenCode", "opencode"),
    ("hermes", "Hermes Agent", "hermes"),
    ("aider", "Aider", "aider"),
    ("cline", "Cline", "cline"),
    ("goose", "Goose", "goose"),
    ("amp", "Amp", "amp"),
    ("gemini", "Gemini CLI", "gemini"),
    ("qwen", "Qwen Code", "qwen"),
    ("devin", "Devin", "devin"),
    ("cursor", "Cursor Agent", "cursor-agent"),
];

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn oxidite_config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("OXIDITE_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    user_home_dir().map_or_else(|| PathBuf::from(".oxidite"), |h| h.join(".oxidite"))
}

/// Collects candidate package-manager, cloud-CLI, and user bin directories from OS env vars
/// and standard install prefixes that exist on disk.
#[must_use]
pub fn extra_toolchain_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_if_dir = |p: PathBuf| {
        if p.is_dir() && !dirs.iter().any(|existing: &PathBuf| existing == &p) {
            dirs.push(p);
        }
    };

    let home = user_home_dir();

    if let Some(cargo_home) = std::env::var_os("CARGO_HOME").filter(|v| !v.is_empty()) {
        push_if_dir(PathBuf::from(cargo_home).join("bin"));
    } else if let Some(ref h) = home {
        push_if_dir(h.join(".cargo").join("bin"));
    }

    for env_dir in ["PNPM_HOME", "FNM_DIR"] {
        if let Some(val) = std::env::var_os(env_dir).filter(|v| !v.is_empty()) {
            push_if_dir(PathBuf::from(val));
        }
    }
    for env_bin in ["VOLTA_HOME", "NVM_DIR"] {
        if let Some(val) = std::env::var_os(env_bin).filter(|v| !v.is_empty()) {
            push_if_dir(PathBuf::from(val).join("bin"));
        }
    }

    #[cfg(windows)]
    {
        if let Some(choco) = std::env::var_os("ChocolateyInstall").filter(|v| !v.is_empty()) {
            push_if_dir(PathBuf::from(choco).join("bin"));
        } else {
            push_if_dir(PathBuf::from(r"C:\ProgramData\chocolatey\bin"));
        }
        if let Some(scoop) = std::env::var_os("SCOOP").filter(|v| !v.is_empty()) {
            push_if_dir(PathBuf::from(scoop).join("shims"));
        } else if let Some(ref h) = home {
            push_if_dir(h.join("scoop").join("shims"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let local_p = PathBuf::from(local);
            push_if_dir(local_p.join("Microsoft").join("WinGet").join("Links"));
            push_if_dir(local_p.join("pnpm"));
            push_if_dir(
                local_p
                    .join("Programs")
                    .join("Microsoft VS Code")
                    .join("bin"),
            );
            push_if_dir(local_p.join("Programs").join("GitHub CLI"));
        }
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            push_if_dir(PathBuf::from(appdata).join("npm"));
        }
        if let Some(prog_files) = std::env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            let pf = PathBuf::from(prog_files);
            push_if_dir(
                pf.join("Microsoft SDKs")
                    .join("Azure")
                    .join("CLI2")
                    .join("wbin"),
            );
            push_if_dir(pf.join("GitHub CLI"));
        }
        if let Some(ref h) = home {
            push_if_dir(h.join(".local").join("bin"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(hb) = std::env::var_os("HOMEBREW_PREFIX").filter(|v| !v.is_empty()) {
            let hb_p = PathBuf::from(hb);
            push_if_dir(hb_p.join("bin"));
            push_if_dir(hb_p.join("sbin"));
        }
        for std_dir in [
            "/opt/homebrew/bin",
            "/opt/homebrew/sbin",
            "/usr/local/bin",
            "/home/linuxbrew/.linuxbrew/bin",
            "/nix/var/nix/profiles/default/bin",
        ] {
            push_if_dir(PathBuf::from(std_dir));
        }
        if let Some(ref h) = home {
            push_if_dir(h.join(".local").join("bin"));
            push_if_dir(h.join(".nix-profile").join("bin"));
            push_if_dir(h.join(".npm-global").join("bin"));
            push_if_dir(h.join(".local").join("share").join("mise").join("shims"));
        }
    }

    dirs
}

/// Returns `PATH` merged cleanly with existing toolchain/package-manager directories so spawned
/// shells and binary discovery inherit Chocolatey, Scoop, Winget, Homebrew, Cargo, npm, Cloud SDKs.
#[must_use]
pub fn enriched_path_env() -> OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let mut seen: HashSet<String> = dirs.iter().map(|p| normalize_dir_key(p)).collect();
    for extra in extra_toolchain_dirs() {
        let key = normalize_dir_key(&extra);
        if seen.insert(key) {
            dirs.push(extra);
        }
    }
    std::env::join_paths(dirs).unwrap_or(current)
}

fn normalize_dir_key(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        s.trim_end_matches(['\\', '/']).to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        s.trim_end_matches('/').to_string()
    }
}

/// Resolves an executable command across enriched `PATH` (handling Windows `.exe`/`.cmd`/`.bat`/`.ps1`
/// suffixes without spawning shells).
#[must_use]
pub fn find_command_in_env(binary: &str) -> Option<PathBuf> {
    let trimmed = binary.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path_env = enriched_path_env();
    for dir in std::env::split_paths(&path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        #[cfg(windows)]
        {
            if dir.to_string_lossy().contains("WindowsApps") {
                for ext in ["exe", "cmd", "bat"] {
                    let p = if trimmed.contains('.') {
                        dir.join(trimmed)
                    } else {
                        dir.join(format!("{trimmed}.{ext}"))
                    };
                    if p.is_file() {
                        return Some(p);
                    }
                }
                continue;
            }
            if trimmed.contains('.') {
                let p = dir.join(trimmed);
                if p.is_file() {
                    return Some(p);
                }
            } else {
                for ext in ["exe", "cmd", "bat", "ps1"] {
                    let p = dir.join(format!("{trimmed}.{ext}"));
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
        #[cfg(not(windows))]
        {
            let p = dir.join(trimmed);
            if crate::is_executable_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

fn parse_json_string_at(bytes: &[u8], mut i: usize) -> Option<(String, usize)> {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'"') {
        return None;
    }
    i += 1;
    let mut out = String::new();
    let mut raw = Vec::new();
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if !raw.is_empty() {
                    out.push_str(&String::from_utf8_lossy(&raw));
                    raw.clear();
                }
                i += 1;
                let esc = *bytes.get(i)?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    _ => out.push(char::from(esc)),
                }
                i += 1;
            }
            b'"' => {
                if !raw.is_empty() {
                    out.push_str(&String::from_utf8_lossy(&raw));
                }
                return Some((out, i + 1));
            }
            b => {
                raw.push(b);
                i += 1;
            }
        }
    }
    None
}

fn skip_json_value(bytes: &[u8], mut i: usize) -> usize {
    let mut depth_sq = 0usize;
    let mut depth_cu = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'[' => depth_sq += 1,
                b']' if depth_sq > 0 => depth_sq -= 1,
                b'{' => depth_cu += 1,
                b'}' if depth_cu > 0 => depth_cu -= 1,
                b',' | b'}' if depth_sq == 0 && depth_cu == 0 => break,
                _ => {}
            }
        }
        i += 1;
    }
    i
}

/// Minimal dependency-free parser for `~/.oxidite/agents.json` array objects.
fn parse_agents_json(raw: &str) -> Vec<CustomAgentEntry> {
    let mut entries = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i] != b'{' {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        i += 1;
        let mut id = String::new();
        let mut label = String::new();
        let mut command = String::new();
        let mut aliases = Vec::new();

        while i < bytes.len() {
            while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
                i += 1;
            }
            if bytes.get(i) == Some(&b'}') {
                i += 1;
                break;
            }
            let Some((key, mut pos)) = parse_json_string_at(bytes, i) else {
                i += 1;
                continue;
            };
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if bytes.get(pos) != Some(&b':') {
                i = pos;
                continue;
            }
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if key == "aliases" && bytes.get(pos) == Some(&b'[') {
                pos += 1;
                while pos < bytes.len() {
                    while pos < bytes.len()
                        && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b',')
                    {
                        pos += 1;
                    }
                    if bytes.get(pos) == Some(&b']') {
                        pos += 1;
                        break;
                    }
                    if let Some((item, next)) = parse_json_string_at(bytes, pos) {
                        let a_clean = item.trim().to_ascii_lowercase();
                        if !a_clean.is_empty() {
                            aliases.push(a_clean);
                        }
                        pos = next;
                    } else {
                        pos = skip_json_value(bytes, pos);
                        break;
                    }
                }
                i = pos;
            } else if let Some((val, next)) = parse_json_string_at(bytes, pos) {
                match key.as_str() {
                    "id" => id = val,
                    "label" => label = val,
                    "command" => command = val,
                    _ => {}
                }
                i = next;
            } else {
                i = skip_json_value(bytes, pos);
            }
        }
        if !id.is_empty() {
            entries.push(CustomAgentEntry {
                id,
                label,
                command,
                aliases,
            });
        }
    }
    entries
}

pub(crate) fn load_custom_agents() -> Vec<CustomAgentEntry> {
    let mut out = Vec::new();
    let cfg_path = oxidite_config_dir().join("agents.json");
    if let Ok(raw) = std::fs::read_to_string(cfg_path) {
        out.extend(parse_agents_json(&raw));
    }
    if let Ok(env_list) = std::env::var("OXIDITE_AGENT_CLIS") {
        for raw_item in env_list.split([',', ';']) {
            let tok = raw_item.trim();
            if !tok.is_empty() {
                out.push(CustomAgentEntry {
                    id: tok.to_ascii_lowercase(),
                    label: tok.to_string(),
                    command: tok.to_string(),
                    aliases: vec![tok.to_ascii_lowercase()],
                });
            }
        }
    }
    out
}

/// Discovers installed and known coding agent CLIs (built-ins + `~/.oxidite/agents.json` +
/// `OXIDITE_AGENT_CLIS`), sorted with installed CLIs first.
#[must_use]
pub fn discover_agent_clis() -> Vec<DiscoveredAgentCli> {
    let mut items = Vec::new();
    let mut seen_ids = HashSet::new();

    for &(id, label, cmd) in BUILTIN_AGENTS {
        let found = find_command_in_env(cmd);
        let source = found
            .as_ref()
            .and_then(|p| p.parent())
            .map_or_else(String::new, |d| d.display().to_string());
        seen_ids.insert(id.to_ascii_lowercase());
        items.push(DiscoveredAgentCli {
            id: id.to_string(),
            label: label.to_string(),
            command: cmd.to_string(),
            installed: found.is_some(),
            source,
        });
    }

    for custom in load_custom_agents() {
        let key = custom.id.to_ascii_lowercase();
        if !seen_ids.insert(key) {
            continue;
        }
        let cmd = if custom.command.trim().is_empty() {
            custom.id.clone()
        } else {
            custom.command.trim().to_string()
        };
        let label = if custom.label.trim().is_empty() {
            cmd.clone()
        } else {
            custom.label.trim().to_string()
        };
        let found = find_command_in_env(&cmd);
        let source = found
            .as_ref()
            .and_then(|p| p.parent())
            .map_or_else(String::new, |d| d.display().to_string());
        items.push(DiscoveredAgentCli {
            id: custom.id,
            label,
            command: cmd,
            installed: found.is_some(),
            source,
        });
    }

    items.sort_by_key(|a| std::cmp::Reverse(a.installed));
    items
}

/// Discovers installed package managers (`choco`, `scoop`, `winget`, `brew`, `wine`, etc.)
/// and cloud CLIs (`az`, `gcloud`, `aws`) on the host.
#[must_use]
pub fn detect_installed_package_managers_and_clouds() -> Vec<(&'static str, &'static str, bool)> {
    const TOOLS: &[(&str, &str, &str)] = &[
        ("choco", "Chocolatey", "choco"),
        ("scoop", "Scoop", "scoop"),
        ("winget", "WinGet", "winget"),
        ("brew", "Homebrew", "brew"),
        ("wine", "Wine", "wine"),
        ("az", "Azure CLI", "az"),
        ("gcloud", "Google Cloud SDK", "gcloud"),
        ("aws", "AWS CLI", "aws"),
    ];
    TOOLS
        .iter()
        .map(|&(id, label, bin)| (id, label, find_command_in_env(bin).is_some()))
        .collect()
}

/// Finds MSYS2 or Cygwin bash binaries on Windows when installed in standard roots or `MSYS2_ROOT`.
#[cfg(windows)]
pub(crate) fn resolve_msys2_bash() -> Option<String> {
    let mut roots = Vec::new();
    if let Some(env_root) = std::env::var_os("MSYS2_ROOT").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(env_root));
    }
    roots.push(PathBuf::from(r"C:\msys64"));
    roots.push(PathBuf::from(r"C:\msys32"));
    roots
        .into_iter()
        .map(|r| r.join("usr").join("bin").join("bash.exe"))
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
pub(crate) fn resolve_cygwin_bash() -> Option<String> {
    [r"C:\cygwin64\bin\bash.exe", r"C:\cygwin\bin\bash.exe"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .map(|p| p.to_string_lossy().into_owned())
}

/// Reads `/etc/shells` on Unix and yields clean shell paths not in the core fixed list.
#[cfg(not(windows))]
pub(crate) fn read_etc_shells() -> Vec<(String, String, String)> {
    let Ok(text) = std::fs::read_to_string("/etc/shells") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in text.lines() {
        let path = line.trim();
        if path.is_empty() || path.starts_with('#') || !crate::is_executable_file(Path::new(path)) {
            continue;
        }
        let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        if !seen.insert(lower.clone()) {
            continue;
        }
        let label = match lower.as_str() {
            "bash" => "Bash".to_string(),
            "zsh" => "Zsh".to_string(),
            "fish" => "Fish".to_string(),
            "nu" => "Nushell".to_string(),
            "pwsh" => "PowerShell".to_string(),
            "sh" => "POSIX sh".to_string(),
            _ => lower.clone(),
        };
        out.push((lower.clone(), label, lower));
    }
    out
}

/// Resolves a shell ID listed in `/etc/shells` back to its full trusted executable path.
#[cfg(not(windows))]
pub(crate) fn resolve_etc_shell_by_id(id: &str) -> Option<String> {
    if id.is_empty() || id.contains(['/', '\\']) || id == "." || id == ".." {
        return None;
    }
    let text = std::fs::read_to_string("/etc/shells").ok()?;
    for line in text.lines() {
        let path = line.trim();
        if path.is_empty() || path.starts_with('#') {
            continue;
        }
        let p = Path::new(path);
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(id))
            && crate::is_executable_file(p)
        {
            return Some(path.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_agents_include_hermes_aider_cline_and_opencode() {
        let discovered = discover_agent_clis();
        let ids: Vec<&str> = discovered.iter().map(|a| a.id.as_str()).collect();
        for expected in ["claude", "codex", "opencode", "hermes", "aider", "cline"] {
            assert!(ids.contains(&expected), "missing built-in agent {expected}");
        }
    }

    #[test]
    fn package_manager_list_checks_chocolatey_scoop_winget_brew_wine_and_clouds() {
        let list = detect_installed_package_managers_and_clouds();
        let ids: Vec<&str> = list.iter().map(|(id, _, _)| *id).collect();
        for expected in [
            "choco", "scoop", "winget", "brew", "wine", "az", "gcloud", "aws",
        ] {
            assert!(ids.contains(&expected));
        }
    }

    #[test]
    fn parses_custom_agents_json_without_external_crate() {
        let raw = r#"[{"id": "myagent", "label": "My Agent", "command": "my-agent-cli", "aliases": ["ma", "my\"agent"]}]"#;
        let parsed = parse_agents_json(raw);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "myagent");
        assert_eq!(parsed[0].label, "My Agent");
        assert_eq!(parsed[0].command, "my-agent-cli");
        assert_eq!(parsed[0].aliases, vec!["ma", "my\"agent"]);
    }
}
