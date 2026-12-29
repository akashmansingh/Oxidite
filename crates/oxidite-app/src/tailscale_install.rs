//! Chooses how to install Tailscale on the current OS.
//!
//! The planner is pure: callers pass in which programs exist and whether the process is root, so
//! every OS branch is unit-testable from any host. Nothing runs until the user presses the
//! install button, and the exact command is always shown in the UI beforehand.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Os {
    Windows,
    Mac,
    Linux,
}

impl Os {
    pub(crate) fn current() -> Self {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Mac
        } else {
            Os::Linux
        }
    }
}

/// One external command. `optional` steps may fail without failing the whole install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Step {
    pub argv: Vec<String>,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallPlan {
    /// Short name shown on buttons, for example `winget` or `Homebrew`.
    pub method: &'static str,
    /// Human-readable equivalent shown before the user confirms and on failure.
    pub display_command: String,
    pub steps: Vec<Step>,
}

pub(crate) const TAILSCALE_INSTALL_SCRIPT_URL: &str = "https://tailscale.com/install.sh";

/// Runs under `sh` as root. Downloads to a temp file first so a truncated download is never
/// executed, then removes it. `FETCH` is replaced with the curl or wget invocation.
fn script_runner(fetch: &str) -> String {
    format!(
        "set -e; f=$(mktemp); trap 'rm -f \"$f\"' EXIT; {fetch}; sh \"$f\"",
        fetch = fetch
    )
}

fn is_safe_username(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// `find(program)` returns the path (or bare name) to execute when the program is available.
pub(crate) fn plan_tailscale_install(
    os: Os,
    find: &dyn Fn(&str) -> Option<String>,
    is_root: bool,
    username: Option<&str>,
) -> Result<InstallPlan, String> {
    match os {
        Os::Windows => {
            let winget = find("winget").ok_or_else(|| {
                "winget was not found. Install Tailscale from https://tailscale.com/download/windows"
                    .to_string()
            })?;
            Ok(InstallPlan {
                method: "winget",
                display_command: "winget install --id Tailscale.Tailscale -e --accept-package-agreements --accept-source-agreements".into(),
                steps: vec![Step {
                    argv: vec![
                        winget,
                        "install".into(),
                        "--id".into(),
                        "Tailscale.Tailscale".into(),
                        "-e".into(),
                        "--accept-package-agreements".into(),
                        "--accept-source-agreements".into(),
                    ],
                    optional: false,
                }],
            })
        }
        Os::Mac => {
            let brew = find("brew").ok_or_else(|| {
                "Homebrew was not found. Install Tailscale from the Mac App Store or \
                 https://tailscale.com/download/mac, or install Homebrew (https://brew.sh) and retry."
                    .to_string()
            })?;
            Ok(InstallPlan {
                method: "Homebrew",
                display_command: "brew install --cask tailscale-app".into(),
                steps: vec![Step {
                    argv: vec![
                        brew,
                        "install".into(),
                        "--cask".into(),
                        "tailscale-app".into(),
                    ],
                    optional: false,
                }],
            })
        }
        Os::Linux => plan_linux(find, is_root, username),
    }
}

fn plan_linux(
    find: &dyn Fn(&str) -> Option<String>,
    is_root: bool,
    username: Option<&str>,
) -> Result<InstallPlan, String> {
    // Installing system packages needs root. A GUI has no terminal for a password prompt, so use
    // polkit (graphical prompt) and only fall back to passwordless sudo.
    let elevate: Vec<String> = if is_root {
        Vec::new()
    } else if let Some(pk) = find("pkexec") {
        vec![pk]
    } else if let Some(sudo) = find("sudo") {
        vec![sudo, "-n".into()]
    } else {
        Vec::new()
    };
    let needs_root_tool = !is_root && elevate.is_empty();

    let with_root = |argv: Vec<String>| -> Vec<String> {
        let mut out = elevate.clone();
        out.extend(argv);
        out
    };

    // 1. The vendor's installer: handles apt, dnf/yum, zypper, pacman and apk, and enables the
    //    tailscaled service where the package manager does not.
    let fetch = if find("curl").is_some() {
        Some(format!(
            "curl -fsSL \"{TAILSCALE_INSTALL_SCRIPT_URL}\" -o \"$f\""
        ))
    } else if find("wget").is_some() {
        Some(format!(
            "wget -qO \"$f\" \"{TAILSCALE_INSTALL_SCRIPT_URL}\""
        ))
    } else {
        None
    };

    let sh = find("sh").unwrap_or_else(|| "sh".into());
    let (method, display_command, mut steps) = if let Some(fetch) = fetch {
        (
            "script",
            format!("curl -fsSL {TAILSCALE_INSTALL_SCRIPT_URL} | sh"),
            vec![Step {
                argv: with_root(vec![sh, "-c".into(), script_runner(&fetch)]),
                optional: false,
            }],
        )
    } else if let Some(snap) = find("snap") {
        // 2. No downloader available: Canonical's snap of Tailscale.
        (
            "snap",
            "sudo snap install tailscale".to_string(),
            vec![Step {
                argv: with_root(vec![snap, "install".into(), "tailscale".into()]),
                optional: false,
            }],
        )
    } else {
        return Err(format!(
            "Neither curl, wget nor snap was found. Install curl and retry, or follow \
             https://tailscale.com/kb/1031/install-cli (run: curl -fsSL {TAILSCALE_INSTALL_SCRIPT_URL} | sh)."
        ));
    };

    if needs_root_tool {
        return Err(format!(
            "Installing Tailscale needs administrator rights, but neither pkexec nor sudo was found. \
             Run this in a terminal instead: {}",
            if method == "snap" {
                display_command.clone()
            } else {
                format!("{display_command} (as root)")
            }
        ));
    }

    // Let the logged-in user run `tailscale up` / `serve` without sudo, which the console does.
    // Tailscale is not installed yet at planning time, so resolve it by name when the step runs.
    if let Some(user) = username.filter(|u| is_safe_username(u)) {
        steps.push(Step {
            argv: with_root(vec![
                "tailscale".into(),
                "set".into(),
                format!("--operator={user}"),
            ]),
            optional: true,
        });
    }

    Ok(InstallPlan {
        method,
        display_command,
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finder(available: &'static [&'static str]) -> impl Fn(&str) -> Option<String> {
        move |p| available.contains(&p).then(|| format!("/usr/bin/{p}"))
    }

    #[test]
    fn windows_uses_winget_and_explains_when_missing() {
        let plan = plan_tailscale_install(Os::Windows, &finder(&["winget"]), false, None).unwrap();
        assert_eq!(plan.method, "winget");
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(
            plan.steps[0].argv[1..4],
            ["install", "--id", "Tailscale.Tailscale"]
        );
        let err = plan_tailscale_install(Os::Windows, &finder(&[]), false, None).unwrap_err();
        assert!(err.contains("tailscale.com/download/windows"));
    }

    #[test]
    fn macos_uses_homebrew_cask_and_never_winget() {
        let plan =
            plan_tailscale_install(Os::Mac, &finder(&["brew", "winget"]), false, None).unwrap();
        assert_eq!(plan.method, "Homebrew");
        assert_eq!(plan.display_command, "brew install --cask tailscale-app");
        assert_eq!(
            plan.steps[0].argv,
            ["/usr/bin/brew", "install", "--cask", "tailscale-app"]
        );
        let err = plan_tailscale_install(Os::Mac, &finder(&[]), false, None).unwrap_err();
        assert!(err.contains("brew.sh") && err.contains("download/mac"));
    }

    #[test]
    fn linux_prefers_the_official_script_through_polkit() {
        let plan = plan_tailscale_install(
            Os::Linux,
            &finder(&["curl", "pkexec", "sudo", "snap", "sh", "tailscale"]),
            false,
            Some("oxidite-user"),
        )
        .unwrap();
        assert_eq!(plan.method, "script");
        assert_eq!(
            plan.display_command,
            "curl -fsSL https://tailscale.com/install.sh | sh"
        );
        let argv = &plan.steps[0].argv;
        assert_eq!(argv[..3], ["/usr/bin/pkexec", "/usr/bin/sh", "-c"]);
        assert!(argv[3].contains("curl -fsSL \"https://tailscale.com/install.sh\" -o \"$f\""));
        assert!(
            argv[3].starts_with("set -e;"),
            "a failed download must abort"
        );
        assert!(!plan.steps[0].optional);
        // Operator setup is best-effort and also elevated.
        let op = &plan.steps[1];
        assert!(op.optional);
        assert_eq!(
            op.argv,
            [
                "/usr/bin/pkexec",
                "tailscale",
                "set",
                "--operator=oxidite-user"
            ]
        );
    }

    #[test]
    fn linux_root_needs_no_elevation_and_wget_is_a_fallback() {
        let plan = plan_tailscale_install(Os::Linux, &finder(&["wget", "sh"]), true, None).unwrap();
        assert_eq!(plan.steps.len(), 1);
        assert_eq!(plan.steps[0].argv[0], "/usr/bin/sh");
        assert!(plan.steps[0].argv[2].contains("wget -qO"));
    }

    #[test]
    fn linux_falls_back_to_snap_then_sudo_then_explains() {
        let plan =
            plan_tailscale_install(Os::Linux, &finder(&["snap", "sudo"]), false, None).unwrap();
        assert_eq!(plan.method, "snap");
        assert_eq!(
            plan.steps[0].argv,
            [
                "/usr/bin/sudo",
                "-n",
                "/usr/bin/snap",
                "install",
                "tailscale"
            ]
        );

        let err =
            plan_tailscale_install(Os::Linux, &finder(&["curl", "sh"]), false, None).unwrap_err();
        assert!(err.contains("pkexec") && err.contains("install.sh"));

        let err = plan_tailscale_install(Os::Linux, &finder(&["pkexec"]), false, None).unwrap_err();
        assert!(err.contains("Neither curl, wget nor snap"));
    }

    #[test]
    fn operator_step_rejects_unsafe_usernames() {
        for bad in ["", "a b", "x;rm -rf /", "$(id)", "a/b"] {
            let plan = plan_tailscale_install(
                Os::Linux,
                &finder(&["curl", "pkexec", "sh"]),
                false,
                Some(bad),
            )
            .unwrap();
            assert_eq!(plan.steps.len(), 1, "{bad:?} must not reach a command line");
        }
    }
}
