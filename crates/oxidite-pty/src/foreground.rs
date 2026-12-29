//! Names the program a shell is currently running, for tab menus and completion notices.

use crate::agent_detect::ProcessProbeCache;

/// Console hosts Windows attaches to a shell; they are never what the user is running.
const HOSTS: [&str; 2] = ["conhost", "openconsole"];
const MAX_NAME: usize = 48;

/// Reads `(process group, terminal foreground group)` from a Linux `/proc/<pid>/stat` line.
fn stat_groups(stat: &str) -> Option<(i64, i64)> {
    // The command name may contain spaces and parentheses, so split after the last `)`.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let pgrp = fields.nth(2)?.parse().ok()?;
    let tpgid = fields.nth(2)?.parse().ok()?;
    Some((pgrp, tpgid))
}

fn tidy(name: &str) -> Option<String> {
    let name = name.trim();
    let stem = match name
        .len()
        .checked_sub(4)
        .and_then(|i| name.split_at_checked(i))
    {
        Some((stem, ext)) if ext.eq_ignore_ascii_case(".exe") => stem,
        _ => name,
    };
    let clean: String = stem
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    (!clean.is_empty() && !HOSTS.contains(&clean.to_ascii_lowercase().as_str())).then_some(clean)
}

impl ProcessProbeCache {
    /// The foreground program under `shell_pid`, or `None` while the shell is at its prompt.
    ///
    /// Linux asks the terminal which process group is in front. Elsewhere the most recently
    /// listed descendant is used, which can name a background job. Blocking: call from
    /// `spawn_blocking`.
    pub fn foreground_for_shell(&self, shell_pid: u32) -> Option<String> {
        if cfg!(target_os = "linux") {
            let read = |path: String| std::fs::read_to_string(path).ok();
            let (pgrp, tpgid) = stat_groups(&read(format!("/proc/{shell_pid}/stat"))?)?;
            if tpgid <= 0 || tpgid == pgrp {
                return None;
            }
            if let Some(name) = read(format!("/proc/{tpgid}/comm")).and_then(|s| tidy(&s)) {
                return Some(name);
            }
        }
        self.descendants_of(shell_pid)
            .iter()
            .rev()
            .find_map(|node| tidy(&node.exe_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_groups_past_an_awkward_command_name() {
        assert_eq!(
            stat_groups("42 (a) b (c)) S 1 42 42 34816 99 4194304"),
            Some((42, 99))
        );
        assert_eq!(stat_groups("garbage"), None);
    }

    #[test]
    fn trims_extensions_and_ignores_console_hosts() {
        assert_eq!(tidy("cargo.EXE\n").as_deref(), Some("cargo"));
        assert_eq!(tidy("conhost.exe"), None);
        assert_eq!(tidy("\u{1b}\n"), None);
    }
}
