//! Gate 7 — detached launch (§7 slice).
//!
//! The overlay surface is already destroyed when this runs (the GTK `run`
//! returns before we spawn), so the compositor blur fade starts immediately.
//! Exactly one process is spawned per click with **direct `argv`** — nothing
//! here builds a shell string; shell features require an explicit
//! `["sh", "-c", "..."]` block in the config.

#![allow(dead_code)]

use crate::config::Block;
use crate::terminal::{self, TerminalError};
use std::fmt;
use std::process::Stdio;

/// Launch failure (resolution or spawn). User commands are never echoed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError {
    pub msg: String,
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for LaunchError {}

impl From<TerminalError> for LaunchError {
    fn from(e: TerminalError) -> Self {
        Self { msg: e.msg }
    }
}

/// Resolved spawn target: binary plus its direct argv (`argv[0]` == binary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnTarget {
    pub bin: String,
    pub argv: Vec<String>,
}

/// Build the spawn target for `block` without spawning.
///
/// * `argv[0]` gets leading-`~` expansion only; no `$VAR` expansion.
/// * `terminal: true` wraps the command with the resolved terminal's
///   per-binary adapter (Gate 5); `false` executes directly.
/// * `resolve` is injectable for tests; production passes
///   [`terminal::resolve_terminal`].
pub fn launch_target(
    block: &Block,
    resolve: impl FnOnce() -> Result<String, TerminalError>,
) -> Result<SpawnTarget, LaunchError> {
    let mut cmd = block.exec.argv();
    if cmd.is_empty() {
        return Err(LaunchError {
            msg: "block has an empty command".to_string(),
        });
    }
    cmd[0] = terminal::expand_tilde(&cmd[0]);

    if block.terminal {
        let term = resolve()?;
        let argv = terminal::terminal_argv(&term, &cmd);
        Ok(SpawnTarget { bin: term, argv })
    } else {
        Ok(SpawnTarget {
            bin: cmd[0].clone(),
            argv: cmd,
        })
    }
}

/// Spawn `target` detached: new session (`setsid`), stdin closed, stdio
/// routed away from the launcher. Returns immediately; the overlay process is
/// expected to exit right after, reparenting the child to init (no zombies).
pub fn spawn_detached(target: &SpawnTarget) -> Result<(), LaunchError> {
    use std::os::unix::process::CommandExt as _;

    // Hardening before exec: new session + signal hygiene (§8).
    // SAFETY: runs post-`fork`, pre-`exec`; async-signal-safe only.
    unsafe {
        std::process::Command::new(&target.bin)
            .args(&target.argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .pre_exec(|| {
                libc::setsid();
                crate::hardening::pre_exec_hygiene();
                Ok(())
            })
            .spawn()
    }
    .map(|_| ())
    .map_err(|e| LaunchError {
        msg: format!("cannot launch '{}': {e}", target.bin),
    })?;
    Ok(())
}

/// Resolve + spawn one block, returning the log line (label only, §8).
pub fn launch_block(block: &Block) -> Result<String, LaunchError> {
    let target = launch_target(block, terminal::resolve_terminal)?;
    spawn_detached(&target)?;
    Ok(crate::hardening::redacted_spawn_info(&block.label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Exec;

    fn block(label: &str, exec: Exec, terminal: bool) -> Block {
        Block {
            label: label.to_string(),
            icon: None,
            description: None,
            exec,
            terminal,
        }
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn direct_block_spawns_argv_untouched() {
        let b = block("Disk", Exec::Argv(argv(&["df", "-h"])), false);
        let t = launch_target(&b, || Ok("kitty".to_string())).unwrap();
        assert_eq!(t.bin, "df");
        assert_eq!(t.argv, argv(&["df", "-h"]));
    }

    #[test]
    fn terminal_block_wraps_with_resolved_terminal() {
        let b = block("Shell", Exec::Argv(argv(&["sh"])), true);
        let t = launch_target(&b, || Ok("ghostty".to_string())).unwrap();
        assert_eq!(t.bin, "ghostty");
        assert_eq!(t.argv, argv(&["ghostty", "-e", "sh"]));
    }

    #[test]
    fn tilde_expands_only_on_program() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/root".to_string());
        let b = block(
            "Script",
            Exec::Argv(argv(&["~/.local/bin/s", "$HOME/x"])),
            false,
        );
        let t = launch_target(&b, || unreachable!()).unwrap();
        assert_eq!(t.argv[0], format!("{home}/.local/bin/s"));
        // Later args are never expanded.
        assert_eq!(t.argv[1], "$HOME/x");
    }

    #[test]
    fn missing_terminal_is_a_clean_error() {
        let b = block("Term", Exec::Argv(argv(&["sh"])), true);
        let e = launch_target(&b, || {
            Err(TerminalError {
                msg: "no usable terminal found".to_string(),
            })
        })
        .unwrap_err();
        assert!(e.msg.contains("no usable terminal"), "got {e}");
    }

    #[test]
    fn empty_command_rejected() {
        let b = block("Empty", Exec::Argv(vec![]), false);
        assert!(launch_target(&b, || unreachable!()).is_err());
    }

    #[test]
    fn detached_spawn_of_true_succeeds() {
        let t = SpawnTarget {
            bin: "/bin/true".to_string(),
            argv: argv(&["/bin/true"]),
        };
        spawn_detached(&t).expect("spawning /bin/true must work");
    }
}
