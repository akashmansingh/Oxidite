//! Injects [Clink](https://github.com/chrisant996/clink) into `cmd.exe` when it is installed,
//! for readline-style completion and history.

use crate::ShellCommand;
use std::path::PathBuf;

/// The first `clink.bat` found in `dirs`.
pub(crate) fn find_in(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("clink.bat"))
        .find(|bat| bat.is_file())
}

/// `call` keeps `cmd` from stripping the quotes around paths under `Program Files (x86)`.
pub(crate) fn inject(cmd_exe: String, clink_bat: String) -> ShellCommand {
    ShellCommand::with_args(
        cmd_exe,
        [
            "/k".to_string(),
            "call".to_string(),
            clink_bat,
            "inject".to_string(),
            "--quiet".to_string(),
        ],
    )
}

/// Install directories first, then `PATH`. Relative `PATH` entries are ignored.
#[cfg(windows)]
pub(crate) fn installed() -> Option<String> {
    let installs = ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|root| PathBuf::from(root).join("clink"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_in(installs.chain(std::env::split_paths(&path)))
        .map(|bat| bat.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_clink_only_in_absolute_directories() {
        let dir = std::env::temp_dir().join(format!("oxidite-clink-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("clink.bat"), "").unwrap();
        assert_eq!(
            find_in([PathBuf::from("."), dir.clone()]),
            Some(dir.join("clink.bat"))
        );
        assert_eq!(find_in([dir.join("missing")]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn launches_cmd_with_injection() {
        let shell = inject(
            "cmd.exe".into(),
            r"C:\Program Files (x86)\clink\clink.bat".into(),
        );
        assert_eq!(shell.args[..2], ["/k", "call"]);
        assert_eq!(shell.args[3..], ["inject", "--quiet"]);
    }
}
