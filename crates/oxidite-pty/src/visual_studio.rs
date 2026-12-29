//! Visual Studio developer shells, discovered through the installer's `vswhere.exe`.

use crate::ShellCommand;

/// One installed Visual Studio (or Build Tools) instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VsInstance {
    pub id: String,
    pub path: String,
    /// Product line, such as `2022`.
    pub year: String,
    /// Concise edition label (`Community`, `Pro`, `Enterprise`, `Build Tools`), if known.
    pub edition: String,
    /// True for Build Tools-only installations without the full IDE.
    pub is_build_tools: bool,
}

fn classify_edition(product_id: &str, display_name: &str) -> (String, bool) {
    let pid = product_id.to_ascii_lowercase();
    let disp = display_name.to_ascii_lowercase();
    if pid.ends_with(".buildtools") || disp.contains("build tools") {
        return ("Build Tools".to_string(), true);
    }
    if pid.ends_with(".community") || disp.contains("community") {
        return ("Community".to_string(), false);
    }
    if pid.ends_with(".professional") || disp.contains("professional") {
        return ("Pro".to_string(), false);
    }
    if pid.ends_with(".enterprise") || disp.contains("enterprise") {
        return ("Enterprise".to_string(), false);
    }
    (String::new(), false)
}

/// Parses `vswhere -format text` output, where each instance starts at `instanceId:`.
pub(crate) fn parse_vswhere(text: &str) -> Vec<VsInstance> {
    struct RawInstance {
        id: String,
        path: String,
        year: String,
        product_id: String,
        display_name: String,
    }

    let mut raw: Vec<RawInstance> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if key == "instanceId" {
            raw.push(RawInstance {
                id: value.to_string(),
                path: String::new(),
                year: String::new(),
                product_id: String::new(),
                display_name: String::new(),
            });
        } else if let Some(current) = raw.last_mut() {
            match key {
                "installationPath" => current.path = value.to_string(),
                "catalog_productLineVersion" => current.year = value.to_string(),
                "productId" => current.product_id = value.to_string(),
                "displayName" => current.display_name = value.to_string(),
                _ => {}
            }
        }
    }

    let mut found: Vec<VsInstance> = raw
        .into_iter()
        .filter(|i| {
            !i.path.is_empty()
                && !i.id.is_empty()
                && i.id.chars().all(|c| c.is_ascii_alphanumeric())
        })
        .map(|i| {
            let (edition, is_build_tools) = classify_edition(&i.product_id, &i.display_name);
            VsInstance {
                id: i.id,
                path: i.path,
                year: i.year,
                edition,
                is_build_tools,
            }
        })
        .collect();

    // Avoid redundant `(2)` duplicates when both a full IDE and standalone Build Tools exist for one year.
    let years_with_full_ide: Vec<String> = found
        .iter()
        .filter(|i| !i.is_build_tools && !i.year.is_empty())
        .map(|i| i.year.clone())
        .collect();
    found.retain(|i| !(i.is_build_tools && years_with_full_ide.contains(&i.year)));

    // Sort full IDEs before Build Tools cleanly by year descending.
    found.sort_by(|a, b| {
        b.year
            .cmp(&a.year)
            .then_with(|| a.is_build_tools.cmp(&b.is_build_tools))
            .then_with(|| a.edition.cmp(&b.edition))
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
            .map_or_else(Vec::new, |out| {
                parse_vswhere(&String::from_utf8_lossy(&out.stdout))
            })
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn developer_powershell_keeps_the_users_execution_policy() {
        let instance = super::VsInstance {
            id: "a".to_string(),
            path: r"C:\VS".to_string(),
            year: "2022".to_string(),
            edition: String::new(),
            is_build_tools: false,
        };
        let cmd = super::dev_powershell("pwsh".to_string(), &instance, "hook");
        assert!(!cmd.args.iter().any(|a| a == "-ExecutionPolicy"));
    }

    use super::*;

    const SAMPLE: &str = "instanceId: 1a2b3c4d\r\n\
        installationPath: C:\\Program Files\\Microsoft Visual Studio\\2022\\Community\r\n\
        productId: Microsoft.VisualStudio.Product.Community\r\n\
        displayName: Visual Studio Community 2022\r\n\
        catalog_productLineVersion: 2022\r\n\
        \r\n\
        instanceId: 55667788\r\n\
        installationPath: C:\\Program Files (x86)\\Microsoft Visual Studio\\2022\\BuildTools\r\n\
        productId: Microsoft.VisualStudio.Product.BuildTools\r\n\
        displayName: Visual Studio Build Tools 2022\r\n\
        catalog_productLineVersion: 2022\r\n\
        \r\n\
        instanceId: 9f8e7d6c\r\n\
        installationPath: C:\\Program Files (x86)\\Microsoft Visual Studio\\2019\\O'Brien\r\n\
        productId: Microsoft.VisualStudio.Product.Professional\r\n\
        catalog_productLineVersion: 2019\r\n";

    #[test]
    fn parses_every_instance_and_deduplicates_build_tools_for_same_year() {
        let found = parse_vswhere(SAMPLE);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].id, "1a2b3c4d");
        assert_eq!(found[0].year, "2022");
        assert_eq!(found[0].edition, "Community");
        assert_eq!(found[1].id, "9f8e7d6c");
        assert_eq!(found[1].edition, "Pro");
        assert!(found[1].path.starts_with(r"C:\Program Files (x86)\"));
    }

    #[test]
    fn builds_launch_commands_that_survive_awkward_paths() {
        let found = parse_vswhere(SAMPLE);
        let cmd = dev_cmd("cmd.exe".into(), &found[1]);
        assert_eq!(cmd.args[..2], ["/k", "call"]);
        assert!(cmd.args[2].ends_with(r"\Common7\Tools\VsDevCmd.bat"));
        let ps = dev_powershell("powershell.exe".into(), &found[1], "HOOK");
        assert!(ps.args.last().unwrap().starts_with("HOOK; Import-Module '"));
        assert!(ps.args.last().unwrap().contains("O''Brien"));
    }
}
