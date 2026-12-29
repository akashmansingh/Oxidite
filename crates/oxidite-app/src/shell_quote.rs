//! Quoting a file path for the shell that will receive it.
//!
//! The app types paths into a shell on the gateway, so the rules follow that shell's kind, never
//! the operating system the app runs on. A path that cannot be expressed safely is refused.

/// `PowerShell` accepts all of these as a single quote.
const POWERSHELL_QUOTES: [char; 5] = ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'];

/// Returns `raw` quoted for a shell of `kind`, or `None` if it must not be typed there.
///
/// `runs_batch` marks a program that is a batch file on Windows (`code.cmd`): `PowerShell` hands
/// it arguments that `cmd.exe` parses a second time.
pub fn quote(kind: Option<&str>, raw: &str, runs_batch: bool) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    match kind {
        Some("bash" | "zsh" | "sh") => Some(posix(raw)),
        // A WSL distro's login shell may be fish, which reads \' inside quotes differently.
        Some("wsl" | "ubuntu" | "kali" | "debian" | "fedora" | "arch") => {
            (!raw.contains("\\'")).then(|| posix(raw))
        }
        Some("fish") => Some(format!(
            "'{}'",
            raw.replace('\\', "\\\\").replace('\'', "\\'")
        )),
        Some("powershell") => {
            if runs_batch && raw.contains(['&', '|', '<', '>', '^', '%', '!', '"']) {
                return None;
            }
            let mut out = String::from("'");
            for c in raw.chars() {
                if POWERSHELL_QUOTES.contains(&c) {
                    out.push(c);
                }
                out.push(c);
            }
            out.push('\'');
            Some(out)
        }
        // cmd.exe has no way to escape % (or ! with delayed expansion) inside quotes.
        Some("cmd") => (!raw.contains(['"', '%', '!'])).then(|| format!("\"{raw}\"")),
        // Unknown shell: only characters that mean nothing inside double quotes anywhere.
        _ => raw
            .chars()
            .all(|c| c.is_alphanumeric() || " _-./\\:+@,=".contains(c))
            .then(|| format!("\"{raw}\"")),
    }
}

fn posix(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::quote;

    #[cfg(unix)]
    const HOSTILE: [&str; 6] = [
        "a b.txt",
        "x&echo injected&.txt",
        "a';echo injected;#.txt",
        "a\u{2019};echo injected;#.txt",
        "$(echo injected)`echo injected`.txt",
        "a\\';echo injected;#.txt",
    ];

    /// The real shell must hand back exactly the name, having run nothing else.
    #[test]
    #[cfg(unix)]
    fn real_shells_receive_the_name_unchanged() {
        for shell in ["bash", "sh", "zsh", "fish", "pwsh"] {
            let kind = if shell == "pwsh" { "powershell" } else { shell };
            for name in HOSTILE {
                let quoted = quote(Some(kind), name, false).expect("quotable");
                let script = if shell == "pwsh" {
                    format!("[Console]::Out.Write({quoted})")
                } else {
                    format!("printf %s {quoted}")
                };
                let Ok(out) = std::process::Command::new(shell)
                    .args(["-c", &script])
                    .output()
                else {
                    break;
                };
                assert_eq!(String::from_utf8_lossy(&out.stdout), name, "{shell}");
            }
        }
    }

    #[test]
    fn powershell_doubles_every_single_quote_character() {
        assert_eq!(
            quote(Some("powershell"), "a'b\u{2019}c", false).as_deref(),
            Some("'a''b\u{2019}\u{2019}c'")
        );
    }

    #[test]
    fn cmd_uses_double_quotes_and_refuses_expansion() {
        assert_eq!(
            quote(Some("cmd"), "x&calc&.txt", true).as_deref(),
            Some("\"x&calc&.txt\"")
        );
        assert_eq!(quote(Some("cmd"), "%PATH%.txt", false), None);
        assert_eq!(quote(Some("cmd"), "a!b!.txt", false), None);
    }

    #[test]
    fn batch_programs_refuse_cmd_operators_from_powershell() {
        assert_eq!(quote(Some("powershell"), "x&calc&.txt", true), None);
        assert!(quote(Some("powershell"), "report (1).txt", true).is_some());
    }

    #[test]
    fn unknown_shells_only_take_plain_names() {
        assert_eq!(
            quote(None, "C:\\src\\my file.rs", false).as_deref(),
            Some("\"C:\\src\\my file.rs\"")
        );
        assert_eq!(quote(None, "$(x).txt", false), None);
        assert_eq!(quote(Some("azure"), "a&b", false), None);
    }

    #[test]
    fn control_characters_are_always_refused() {
        assert_eq!(quote(Some("bash"), "a\nrm -rf x", false), None);
    }
}
