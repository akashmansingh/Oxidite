//! Visual Studio developer shells, discovered through the installer's `vswhere.exe`.

use crate::ShellCommand;

/// One installed Visual Studio (or Build Tools) instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VsInstance {
    pub id: String,
    pub path: String,
    /// Product line, such as `2022`.
    pub year: String,
}

/// Parses `vswhere -format text` output, where each instance starts at `instanceId:`.
pub(crate) fn parse_vswhere(text: &str) -> Vec<VsInstance> {
    let mut found: Vec<VsInstance> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if key == "instanceId" {
            found.push(VsInstance {
                id: value.to_string(),
                path: String::new(),
                year: String::new(),
            });
        } else if let Some(current) = found.last_mut() {
            match key {
                "installationPath" => current.path = value.to_string(),
                "catalog_productLineVersion" => current.year = value.to_string(),
                _ => {}
            }
        }
    }
    found.retain(|i| {
        !i.path.is_empty() && !i.id.is_empty() && i.id.chars().all(|c| c.is_ascii_alphanumeric())
    });
    found
}

/// `cmd.exe` running `VsDevCmd.bat`. `call` keeps `cmd` from stripping the quotes around
/// paths under `Program Files (x86)`.
pub(crate) fn dev_cmd(cmd_exe: String, instance: &VsInstance) -> ShellCommand {
    let script = format!(r"{}\Common7\Tools\VsDevCmd.bat", instance.path);
    ShellCommand::with_args(
        cmd_exe,
        [
            "/k".to_string(),
            "call".to_string(),
            script,
            "-startdir=none".to_string(),
        ],
    )
}

/// PowerShell with the developer environment loaded after `prompt_hook`.
pub(crate) fn dev_powershell(
    powershell: String,
    instance: &VsInstance,
    prompt_hook: &str,
) -> ShellCommand {
    let path = instance.path.replace('\'', "''");
    let script = format!(
        "{prompt_hook}; Import-Module '{path}\\Common7\\Tools\\Microsoft.VisualStudio.DevShell.dll'; \
         Enter-VsDevShell -VsInstallPath '{path}' -SkipAutomaticLocation"
    );
    ShellCommand::with_args(
        powershell,
        [
            "-NoLogo".to_string(),
            "-NoExit".to_string(),
            "-Command".to_string(),
            script,
        ],
    )
}

/// Installed instances, queried once per process.
#[cfg(windows)]
pub(crate) fn instances() -> &'static [VsInstance] {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    static CACHE: std::sync::OnceLock<Vec<VsInstance>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        let Some(root) = std::env::var_os("ProgramFiles(x86)") else {
            return Vec::new();
        };
        let vswhere =
            std::path::PathBuf::from(root).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
        if !vswhere.is_file() {
            return Vec::new();
        }
        std::process::Command::new(vswhere)
            .args(["-all", "-products", "*", "-utf8", "-format", "text"])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| parse_vswhere(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "instanceId: 1a2b3c4d\r\n\
        installationPath: C:\\Program Files\\Microsoft Visual Studio\\2022\\Community\r\n\
        catalog_productLineVersion: 2022\r\n\
        \r\n\
        instanceId: 9f8e7d6c\r\n\
        installationPath: C:\\Program Files (x86)\\Microsoft Visual Studio\\2019\\O'Brien\r\n\
        catalog_productLineVersion: 2019\r\n";

    #[test]
    fn parses_every_instance() {
        let found = parse_vswhere(SAMPLE);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "1a2b3c4d");
        assert_eq!(found[0].year, "2022");
        assert!(found[1].path.starts_with(r"C:\Program Files (x86)\"));
    }

    #[test]
    fn builds_launch_commands_that_survive_awkward_paths() {
        let found = parse_vswhere(SAMPLE);
        let cmd = dev_cmd("cmd.exe".into(), &found[1]);
        assert_eq!(cmd.args[..2], ["/k", "call"]);
        assert!(cmd.args[2].ends_with(r"\Common7\Tools\VsDevCmd.bat"));
        let ps = dev_powershell("powershell.exe".into(), &found[1], "HOOK");
        assert!(ps.args[3].starts_with("HOOK; Import-Module '"));
        assert!(ps.args[3].contains("O''Brien"));
    }
}
