//! Gate 5 — terminal resolution and terminal argv adapters (§7).
//!
//! Resolution order: `$TERMINAL` (allowlisted and present in `PATH`),
//! `xdg-terminal-exec`, then the static fallback probe. Commands are always
//! passed as discrete argv elements; nothing in this module builds a shell
//! string.

#![allow(dead_code)] // staging: wired into the launch path in Gate 7

use std::fmt;

/// Fallback terminal probe order (§7 step 3).
pub const FALLBACK_TERMINALS: &[&str] = &["ghostty", "kitty", "alacritty", "foot", "wezterm"];

/// Omarchy / user default-terminal indirection. It is accepted as a
/// `$TERMINAL` value even though it is not part of the fallback probe.
const XDG_TERMINAL_EXEC: &str = "xdg-terminal-exec";

/// Terminal resolution failure (no usable terminal was found).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalError {
    pub msg: String,
}

impl TerminalError {
    fn new(msg: impl Into<String>) -> Self {
        Self { msg: msg.into() }
    }
}

impl fmt::Display for TerminalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for TerminalError {}

/// Last path component, e.g. `/usr/bin/kitty` → `kitty`.
fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_allowlisted_terminal(name: &str) -> bool {
    name == XDG_TERMINAL_EXEC || FALLBACK_TERMINALS.contains(&name)
}

/// Expand a leading `~` or `~/…` using an explicit home directory.
///
/// Only the leading tilde is replaced; `~user`, embedded tildes and `$VAR`
/// tokens are left untouched. A trailing slash on `home` is not doubled.
pub fn expand_tilde_with(home: &str, s: &str) -> String {
    if s == "~" {
        return home.to_string();
    }
    match s.strip_prefix("~/") {
        Some(rest) => {
            let home = home.trim_end_matches('/');
            if home.is_empty() {
                format!("/{rest}")
            } else {
                format!("{home}/{rest}")
            }
        }
        None => s.to_string(),
    }
}

/// Expand a leading `~` using `$HOME`; no other expansion happens.
///
/// If `HOME` is unset the string is returned unchanged.
pub fn expand_tilde(s: &str) -> String {
    if s == "~" || s.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return expand_tilde_with(&home, s);
        }
    }
    s.to_string()
}

/// Resolve the terminal from injected environment and `PATH` predicates.
///
/// 1. `$TERMINAL`: only its basename is considered. It must be allowlisted
///    (fallback list or `xdg-terminal-exec`) *and* present in `PATH`; a
///    non-allowlisted or missing value is ignored and resolution falls
///    through to the next step rather than executing the custom value.
/// 2. `xdg-terminal-exec` when present in `PATH`.
/// 3. First entry of [`FALLBACK_TERMINALS`] present in `PATH`.
/// 4. [`TerminalError`] naming every terminal that was probed.
pub fn resolve_terminal_with(
    env: impl Fn(&str) -> Option<String>,
    in_path: impl Fn(&str) -> bool,
) -> Result<String, TerminalError> {
    let terminal_env = env("TERMINAL");
    if let Some(raw) = &terminal_env {
        let name = basename(raw);
        if is_allowlisted_terminal(name) && in_path(name) {
            return Ok(name.to_string());
        }
    }

    if in_path(XDG_TERMINAL_EXEC) {
        return Ok(XDG_TERMINAL_EXEC.to_string());
    }

    for term in FALLBACK_TERMINALS {
        if in_path(term) {
            return Ok((*term).to_string());
        }
    }

    let mut probed = Vec::new();
    if let Some(raw) = &terminal_env {
        probed.push(format!("$TERMINAL={raw}"));
    }
    probed.push(XDG_TERMINAL_EXEC.to_string());
    probed.extend(FALLBACK_TERMINALS.iter().map(|t| (*t).to_string()));

    Err(TerminalError::new(format!(
        "no usable terminal found; probed: {}",
        probed.join(", ")
    )))
}

/// Resolve the terminal using the real environment and `PATH` lookup.
pub fn resolve_terminal() -> Result<String, TerminalError> {
    resolve_terminal_with(|key| std::env::var(key).ok(), executable_in_path)
}

/// Build the direct argv used to launch `cmd_argv` inside `term_bin`.
///
/// Each terminal gets its documented form: no separator for kitty, `-e` for
/// the xterm-compatible terminals, `start --` for wezterm and `--` for
/// xdg-terminal-exec. The command elements are appended verbatim, never
/// joined or shell-quoted.
pub fn terminal_argv(term_bin: &str, cmd_argv: &[String]) -> Vec<String> {
    let flags: &[&str] = match basename(term_bin) {
        // `kitty [options] [program-to-run ...]`: the program follows the
        // options directly, with no execution flag.
        "kitty" => &[],
        // `ghostty -e <program> [args...]`; foot accepts and ignores `-e` for
        // xterm compatibility, treating trailing args as the command.
        "ghostty" | "alacritty" | "foot" => &["-e"],
        // `wezterm start -- <program> [args...]`
        "wezterm" => &["start", "--"],
        // `xdg-terminal-exec [--] <command> [args...]`
        "xdg-terminal-exec" => &["--"],
        // Unknown terminal: fall back to the common `-e` form.
        _ => &["-e"],
    };

    let mut argv = Vec::with_capacity(1 + flags.len() + cmd_argv.len());
    argv.push(term_bin.to_string());
    argv.extend(flags.iter().map(|flag| (*flag).to_string()));
    argv.extend(cmd_argv.iter().cloned());
    argv
}

/// True when `name` is an executable file in one of the `$PATH` directories.
fn executable_in_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| is_executable_file(&dir.join(name)))
}

fn is_executable_file(path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn terminal_env_allowlisted_and_present_wins() {
        let env = |key: &str| (key == "TERMINAL").then(|| "kitty".to_string());
        let found = resolve_terminal_with(env, |name| matches!(name, "ghostty" | "kitty"));
        assert_eq!(found, Ok("kitty".to_string()));
    }

    #[test]
    fn terminal_env_uses_basename_of_absolute_path() {
        let env = |key: &str| (key == "TERMINAL").then(|| "/usr/local/bin/foot".to_string());
        let found = resolve_terminal_with(env, |name| name == "foot");
        assert_eq!(found, Ok("foot".to_string()));
    }

    #[test]
    fn terminal_env_not_allowlisted_falls_through_to_probe() {
        // The custom value is never executed; probing continues.
        let env = |key: &str| (key == "TERMINAL").then(|| "my-custom-term".to_string());
        let found = resolve_terminal_with(env, |name| matches!(name, "my-custom-term" | "ghostty"));
        assert_eq!(found, Ok("ghostty".to_string()));
    }

    #[test]
    fn terminal_env_allowlisted_but_missing_falls_through() {
        let env = |key: &str| (key == "TERMINAL").then(|| "kitty".to_string());
        let found = resolve_terminal_with(env, |name| name == "alacritty");
        assert_eq!(found, Ok("alacritty".to_string()));
    }

    #[test]
    fn xdg_terminal_exec_precedes_fallbacks() {
        let env = |_: &str| None;
        let found =
            resolve_terminal_with(env, |name| matches!(name, "xdg-terminal-exec" | "ghostty"));
        assert_eq!(found, Ok("xdg-terminal-exec".to_string()));
    }

    #[test]
    fn fallback_probe_follows_declared_order() {
        let env = |_: &str| None;
        let found = resolve_terminal_with(env, |name| {
            matches!(name, "wezterm" | "alacritty" | "kitty")
        });
        assert_eq!(found, Ok("kitty".to_string()));
    }

    #[test]
    fn nothing_found_error_names_all_probes() {
        let env = |_: &str| None;
        let err = resolve_terminal_with(env, |_| false).expect_err("no terminal available");
        for name in [
            "xdg-terminal-exec",
            "ghostty",
            "kitty",
            "alacritty",
            "foot",
            "wezterm",
        ] {
            assert!(err.msg.contains(name), "error missing {name}: {err}");
        }
        assert_eq!(err.to_string(), err.msg);
    }

    #[test]
    fn argv_adapters_keep_each_command_element_discrete() {
        // Spaces and shell metacharacters stay inside their original element.
        let cmd = strings(&["sh", "-c", "df -h; read -n 1", "a b"]);

        assert_eq!(
            terminal_argv("ghostty", &cmd),
            strings(&["ghostty", "-e", "sh", "-c", "df -h; read -n 1", "a b"])
        );
        // kitty takes the program directly, without an exec flag.
        assert_eq!(
            terminal_argv("kitty", &cmd),
            strings(&["kitty", "sh", "-c", "df -h; read -n 1", "a b"])
        );
        assert_eq!(
            terminal_argv("alacritty", &cmd),
            strings(&["alacritty", "-e", "sh", "-c", "df -h; read -n 1", "a b"])
        );
        assert_eq!(
            terminal_argv("foot", &cmd),
            strings(&["foot", "-e", "sh", "-c", "df -h; read -n 1", "a b"])
        );
        assert_eq!(
            terminal_argv("wezterm", &cmd),
            strings(&[
                "wezterm",
                "start",
                "--",
                "sh",
                "-c",
                "df -h; read -n 1",
                "a b"
            ])
        );
        assert_eq!(
            terminal_argv("xdg-terminal-exec", &cmd),
            strings(&[
                "xdg-terminal-exec",
                "--",
                "sh",
                "-c",
                "df -h; read -n 1",
                "a b"
            ])
        );
        assert_eq!(
            terminal_argv("some-other-terminal", &cmd),
            strings(&[
                "some-other-terminal",
                "-e",
                "sh",
                "-c",
                "df -h; read -n 1",
                "a b"
            ])
        );
    }

    #[test]
    fn argv_adapter_keeps_terminal_path_and_single_element_command() {
        let cmd = strings(&["a b"]);
        assert_eq!(
            terminal_argv("/usr/bin/kitty", &cmd),
            strings(&["/usr/bin/kitty", "a b"])
        );
        assert_eq!(terminal_argv("kitty", &[]), strings(&["kitty"]));
    }

    #[test]
    fn tilde_expands_only_a_leading_home_prefix() {
        assert_eq!(expand_tilde_with("/home/u", "~"), "/home/u");
        assert_eq!(expand_tilde_with("/home/u", "~/bin/a b"), "/home/u/bin/a b");
        assert_eq!(expand_tilde_with("/home/u/", "~/x"), "/home/u/x");
        assert_eq!(expand_tilde_with("/", "~/x"), "/x");
        assert_eq!(expand_tilde_with("/home/u", "~user/x"), "~user/x");
        assert_eq!(expand_tilde_with("/home/u", "a~"), "a~");
        assert_eq!(expand_tilde_with("/home/u", "/x/~/y"), "/x/~/y");
        assert_eq!(expand_tilde_with("/home/u", "$HOME/x"), "$HOME/x");
        assert_eq!(expand_tilde_with("/home/u", "~/$(id)"), "/home/u/$(id)");
    }

    #[test]
    fn expand_tilde_reads_home_for_leading_tilde_only() {
        if let Ok(home) = std::env::var("HOME") {
            assert_eq!(expand_tilde("~/x"), expand_tilde_with(&home, "~/x"));
        }
        assert_eq!(expand_tilde("~someone/x"), "~someone/x");
        assert_eq!(expand_tilde("$HOME/x"), "$HOME/x");
    }
}
