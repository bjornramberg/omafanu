//! Gate 3 — hardening module (§8). Owner: security lane.
//!
//! All trust-boundary checks live here so they cannot be scattered through UI
//! code:
//!
//! * config file permission/size gates (`lstat` link ownership, then target
//!   regular-file/uid/mode checks for safe dotfile symlinks),
//! * lock-screen detection via `/proc`,
//! * defensive parsing of untrusted `hyprctl` JSON,
//! * log redaction for spawn diagnostics,
//! * pre-`exec` signal hygiene.
//!
//! Attacker-controlled input never panics here: every parse path returns a
//! [`HardeningError`].

use std::fmt;
use std::fs::{Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

/// Hard cap for `plugin.yaml`: 256 KiB (§8).
pub const MAX_CONFIG_BYTES: u64 = 256 * 1024;

/// Hardening gate failure. Callers log the message and refuse to proceed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardeningError {
    pub msg: String,
}

impl HardeningError {
    fn new(msg: impl Into<String>) -> Self {
        Self { msg: msg.into() }
    }
}

impl fmt::Display for HardeningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for HardeningError {}

/// Metadata for a config path that passed the file gate.
struct InspectedConfig {
    /// `true` when `path` itself is a symlink, so opening must follow it.
    is_symlink: bool,
    /// Metadata of the file that will be read (the target for a symlink).
    meta: Metadata,
}

fn current_euid() -> libc::uid_t {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// Enforce that the inode belongs to the caller.
fn validate_owner(path: &Path, meta: &Metadata) -> Result<(), HardeningError> {
    let euid = current_euid();
    if meta.uid() != euid {
        return Err(HardeningError::new(format!(
            "config {} is owned by uid {}, expected euid {}",
            path.display(),
            meta.uid(),
            euid
        )));
    }
    Ok(())
}

/// Enforce the §8 writable-bit rules on a real config file.
fn validate_mode(path: &Path, meta: &Metadata) -> Result<(), HardeningError> {
    if meta.mode() & 0o022 != 0 {
        return Err(HardeningError::new(format!(
            "config {} is group/world-writable (mode {:04o}); chmod 600 required",
            path.display(),
            meta.mode() & 0o7777
        )));
    }
    Ok(())
}

/// Full §8 gate for the file whose contents will be read: a regular file,
/// owned by the effective uid, not group/world-writable.
fn validate_config_metadata(path: &Path, meta: &Metadata) -> Result<(), HardeningError> {
    if !meta.file_type().is_file() {
        return Err(HardeningError::new(format!(
            "config {} must be a regular file",
            path.display()
        )));
    }
    validate_owner(path, meta)?;
    validate_mode(path, meta)
}

/// Gate for a symlink's own `lstat` metadata.
///
/// The link must belong to the caller so another user cannot repoint it in a
/// shared directory. Its permission bits are not checked: Linux reports every
/// symlink inode as `0777`, which is not a meaningful write permission. The
/// target's mode is enforced separately by [`validate_config_metadata`].
fn validate_symlink_metadata(path: &Path, meta: &Metadata) -> Result<(), HardeningError> {
    if !meta.file_type().is_symlink() {
        return Err(HardeningError::new(format!(
            "config {} is not a symlink",
            path.display()
        )));
    }
    validate_owner(path, meta)
}

/// Inspect the config path with `lstat` first, then gate what will be read.
///
/// A direct regular file is gated in place. A symlink (stow/chezmoi dotfiles)
/// is accepted only when the link itself belongs to the caller and `stat`
/// (follow) shows a regular target with the caller's uid and no group/world
/// write bits.
fn inspect_config_metadata(path: &Path) -> Result<InspectedConfig, HardeningError> {
    let link_meta = std::fs::symlink_metadata(path).map_err(|e| {
        HardeningError::new(format!("cannot inspect config {}: {e}", path.display()))
    })?;

    if link_meta.file_type().is_symlink() {
        validate_symlink_metadata(path, &link_meta)?;
        let target_meta = std::fs::metadata(path).map_err(|e| {
            HardeningError::new(format!(
                "cannot resolve config symlink {}: {e}",
                path.display()
            ))
        })?;
        validate_config_metadata(path, &target_meta)?;
        Ok(InspectedConfig {
            is_symlink: true,
            meta: target_meta,
        })
    } else {
        validate_config_metadata(path, &link_meta)?;
        Ok(InspectedConfig {
            is_symlink: false,
            meta: link_meta,
        })
    }
}

/// Check `plugin.yaml` permissions before any read (§8).
///
/// Direct regular files must be owned by the effective uid and must not be
/// group/world-writable. A symlinked config is supported: `lstat` verifies the
/// link itself is owned by the caller, then the target is resolved with `stat`
/// and must pass the same regular-file, uid and mode gate. Symlink permission
/// bits are not checked because Linux reports symlink inodes as `0777`; the
/// target's mode is what protects the contents.
pub fn check_config_permissions(path: &Path) -> Result<(), HardeningError> {
    inspect_config_metadata(path).map(|_| ())
}

/// Read and decode `plugin.yaml` after applying all file-level gates (§8).
///
/// Runs the permission gate, enforces [`MAX_CONFIG_BYTES`] before reading (from
/// the resolved target's metadata) and again on the bytes actually read, then
/// requires valid UTF-8. Direct files are opened with `O_NOFOLLOW`.
///
/// Symlink handling has an accepted residual TOCTOU: the link can be repointed
/// between the pre-open `stat` and `open`. The opened fd is revalidated with
/// `fstat` and the same gate, and the post-read size check bounds actual bytes,
/// so a race can only swap in another equally safe file, never an unsafe one.
pub fn read_config_file(path: &Path) -> Result<String, HardeningError> {
    let inspected = inspect_config_metadata(path)?;

    if inspected.meta.len() > MAX_CONFIG_BYTES {
        return Err(HardeningError::new(format!(
            "config {} is {} bytes, exceeding the {} byte cap",
            path.display(),
            inspected.meta.len(),
            MAX_CONFIG_BYTES
        )));
    }

    // Direct paths keep `O_NOFOLLOW` so a last-moment swap to a symlink fails.
    // A validated symlink must be followed (that is the point); the resulting
    // fd is gated below, which bounds what a repointed link can reach.
    let open_flags = if inspected.is_symlink {
        libc::O_CLOEXEC
    } else {
        libc::O_NOFOLLOW | libc::O_CLOEXEC
    };
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(open_flags)
        .open(path)
        .map_err(|e| HardeningError::new(format!("cannot open config {}: {e}", path.display())))?;

    // Re-validate the inode actually opened: for direct files this closes the
    // lstat/open race, and for symlinks it catches a target swapped before open.
    let opened = file
        .metadata()
        .map_err(|e| HardeningError::new(format!("cannot stat config {}: {e}", path.display())))?;
    validate_config_metadata(path, &opened)?;

    if opened.len() > MAX_CONFIG_BYTES {
        return Err(HardeningError::new(format!(
            "config {} is {} bytes, exceeding the {} byte cap",
            path.display(),
            opened.len(),
            MAX_CONFIG_BYTES
        )));
    }

    // Read at most cap+1 so a file that grows after the pre-check cannot
    // exhaust memory; the post-check enforces the cap on received bytes.
    let mut bytes = Vec::new();
    let mut limited = file.take(MAX_CONFIG_BYTES + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| HardeningError::new(format!("cannot read config {}: {e}", path.display())))?;

    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(HardeningError::new(format!(
            "config {} grew past the {} byte cap while being read",
            path.display(),
            MAX_CONFIG_BYTES
        )));
    }

    String::from_utf8(bytes).map_err(|e| {
        HardeningError::new(format!("config {} is not valid UTF-8: {e}", path.display()))
    })
}

/// `/proc/<pid>/comm` names that indicate an active session lock (§8).
const LOCK_PROCESS_NAMES: &[&str] = &["hyprlock", "swaylock"];

/// Best-effort lock-screen guard: `true` if `hyprlock` or `swaylock` is
/// running.
///
/// This is deliberately fail-open: if `/proc` cannot be scanned, the launcher
/// is not blocked, and unreadable per-process `comm` entries are skipped (one
/// unreadable pid must not hide a readable lock later in the scan). A missing
/// guard only weakens defense in depth; returning `false` on I/O failure keeps
/// a broken `/proc` from making the launcher unusable.
pub fn lock_screen_active() -> bool {
    let entries = match std::fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(_) => return false,
    };

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };

        let file_name = entry.file_name();
        let Some(pid) = file_name.to_str() else {
            continue;
        };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }

        let comm = match std::fs::read_to_string(entry.path().join("comm")) {
            Ok(comm) => comm,
            Err(_) => continue,
        };
        if LOCK_PROCESS_NAMES.contains(&comm.trim()) {
            return true;
        }
    }

    false
}

/// One monitor's geometry from `hyprctl monitors -j` (§3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Cursor position from `hyprctl cursorpos -j` (§3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cursor {
    pub x: f64,
    pub y: f64,
}

/// Extract one required numeric field from a JSON object.
fn finite_field(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    context: &str,
) -> Result<f64, HardeningError> {
    let value = object
        .get(field)
        .ok_or_else(|| HardeningError::new(format!("{context}: missing field `{field}`")))?;
    let number = value.as_f64().ok_or_else(|| {
        HardeningError::new(format!("{context}: field `{field}` must be a number"))
    })?;
    if !number.is_finite() {
        return Err(HardeningError::new(format!(
            "{context}: field `{field}` must be finite"
        )));
    }
    Ok(number)
}

/// Parse `hyprctl monitors -j` as untrusted data (§8).
///
/// Rejects non-arrays, an empty monitor list, missing/non-numeric/non-finite
/// coordinates, and non-positive dimensions. Never panics.
pub fn parse_monitors(src: &str) -> Result<Vec<Monitor>, HardeningError> {
    let parsed: serde_json::Value = serde_json::from_str(src)
        .map_err(|e| HardeningError::new(format!("hyprctl monitors: invalid JSON: {e}")))?;
    let entries = parsed
        .as_array()
        .ok_or_else(|| HardeningError::new("hyprctl monitors: expected a JSON array"))?;
    if entries.is_empty() {
        return Err(HardeningError::new(
            "hyprctl monitors: no monitors returned",
        ));
    }

    let mut monitors = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let context = format!("hyprctl monitors[{index}]");
        let object = entry
            .as_object()
            .ok_or_else(|| HardeningError::new(format!("{context}: expected a JSON object")))?;

        let x = finite_field(object, "x", &context)?;
        let y = finite_field(object, "y", &context)?;
        let w = finite_field(object, "width", &context)?;
        let h = finite_field(object, "height", &context)?;
        if w <= 0.0 {
            return Err(HardeningError::new(format!(
                "{context}: width must be greater than 0"
            )));
        }
        if h <= 0.0 {
            return Err(HardeningError::new(format!(
                "{context}: height must be greater than 0"
            )));
        }

        monitors.push(Monitor { x, y, w, h });
    }

    Ok(monitors)
}

/// Parse `hyprctl cursorpos -j` as untrusted data (§8).
///
/// Requires a JSON object with finite numeric `x` and `y`. Never panics.
pub fn parse_cursor(src: &str) -> Result<Cursor, HardeningError> {
    let parsed: serde_json::Value = serde_json::from_str(src)
        .map_err(|e| HardeningError::new(format!("hyprctl cursorpos: invalid JSON: {e}")))?;
    let object = parsed
        .as_object()
        .ok_or_else(|| HardeningError::new("hyprctl cursorpos: expected a JSON object"))?;

    let context = "hyprctl cursorpos";
    Ok(Cursor {
        x: finite_field(object, "x", context)?,
        y: finite_field(object, "y", context)?,
    })
}

/// Maximum number of label characters echoed by [`redacted_spawn_info`].
const MAX_LOG_LABEL_CHARS: usize = 120;

/// Build the only spawn diagnostic that may reach logs (§8).
///
/// Contains the block label only — never `argv` — because commands can carry
/// tokens, passwords, or private paths. Control characters in the label are
/// replaced so a crafted label cannot inject extra log lines.
pub fn redacted_spawn_info(label: &str) -> String {
    let label: String = label
        .chars()
        .take(MAX_LOG_LABEL_CHARS)
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect();
    format!("spawn block \"{label}\"")
}

/// Reset signal dispositions that must not leak across `exec` (§7/§8).
///
/// Gate 7 installs this as the `pre_exec` closure on the child `Command`, so
/// it runs after `fork` and immediately before `exec`. `SIGPIPE` is reset to
/// `SIG_DFL` because the Rust runtime ignores it by default, and that ignored
/// disposition would otherwise be inherited by the launched application.
///
/// # Safety
///
/// Must only run in the post-`fork`, pre-`exec` child: only async-signal-safe
/// work is permitted there, and the caller must not rely on this process
/// continuing after the subsequent `exec`.
pub unsafe fn pre_exec_hygiene() {
    libc::signal(libc::SIGPIPE, libc::SIG_DFL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{self, Exec};
    use std::fs;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    /// Unique temp file that removes itself on drop.
    struct TempConfig {
        path: PathBuf,
    }

    impl TempConfig {
        fn new(tag: &str, mode: u32, contents: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "omafanu-hardening-{}-{}-{tag}.yaml",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
            ));
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .expect("create temp config");
            file.write_all(contents).expect("write temp config");
            file.set_permissions(fs::Permissions::from_mode(mode))
                .expect("set temp config mode");
            Self { path }
        }
    }

    impl Drop for TempConfig {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    /// Unique temp symlink that removes itself on drop.
    struct TempLink {
        path: PathBuf,
    }

    impl TempLink {
        fn new(tag: &str, target: &Path) -> Self {
            let path = std::env::temp_dir().join(format!(
                "omafanu-hardening-{}-{}-{tag}.yaml",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
            ));
            let _ = fs::remove_file(&path);
            symlink(target, &path).expect("create temp symlink");
            Self { path }
        }
    }

    impl Drop for TempLink {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    #[test]
    fn rejects_group_or_world_writable_config() {
        let file = TempConfig::new("perm-0666", 0o666, b"blades: []\n");
        let error = check_config_permissions(&file.path).unwrap_err();
        assert!(error.msg.contains("writable"), "unexpected error: {error}");
    }

    #[test]
    fn accepts_owner_only_config_and_reads_it() {
        let file = TempConfig::new("perm-0600", 0o600, b"blades: []\n");
        check_config_permissions(&file.path).expect("0600 file must pass");
        let source = read_config_file(&file.path).expect("0600 file must be readable");
        assert_eq!(source, "blades: []\n");
    }

    #[test]
    fn rejects_config_larger_than_cap() {
        let bytes = vec![b'x'; (MAX_CONFIG_BYTES + 1) as usize];
        let file = TempConfig::new("oversized", 0o600, &bytes);
        let error = read_config_file(&file.path).unwrap_err();
        assert!(error.msg.contains("cap"), "unexpected error: {error}");
    }

    #[test]
    fn accepts_safe_symlinked_config() {
        let target = TempConfig::new("symlink-safe-target", 0o600, b"blades: []\n");
        let link = TempLink::new("symlink-safe", &target.path);

        check_config_permissions(&link.path).expect("safe symlink must pass");
        let source = read_config_file(&link.path).expect("safe symlink must be readable");
        assert_eq!(source, "blades: []\n");
    }

    #[test]
    fn rejects_symlink_to_group_or_world_writable_target() {
        let target = TempConfig::new("symlink-writable-target", 0o666, b"blades: []\n");
        let link = TempLink::new("symlink-writable", &target.path);

        let error = check_config_permissions(&link.path).unwrap_err();
        assert!(error.msg.contains("writable"), "unexpected error: {error}");
    }

    #[test]
    fn rejects_symlink_to_wrong_uid_target() {
        if current_euid() == 0 {
            // Root can create a target owned by another user.
            let target = TempConfig::new("symlink-wrong-uid-target", 0o600, b"blades: []\n");
            let c_path = std::ffi::CString::new(target.path.as_os_str().as_bytes())
                .expect("temp path has no interior NUL");
            let rc = unsafe { libc::chown(c_path.as_ptr(), 65534, libc::gid_t::MAX) };
            assert_eq!(rc, 0, "chown failed: {}", std::io::Error::last_os_error());

            let link = TempLink::new("symlink-wrong-uid", &target.path);
            let error = check_config_permissions(&link.path).unwrap_err();
            assert!(error.msg.contains("owned by"), "unexpected error: {error}");

            // Best-effort restore so TempConfig cleanup stays unprivileged-safe.
            let _ = unsafe { libc::chown(c_path.as_ptr(), current_euid(), libc::gid_t::MAX) };
        } else {
            // Unprivileged tests cannot chown; use a root-owned system file as
            // the symlink target instead.
            let foreign = Path::new("/etc/passwd");
            let foreign_meta = fs::metadata(foreign).expect("stat /etc/passwd");
            assert_ne!(
                foreign_meta.uid(),
                current_euid(),
                "expected a foreign-owned target"
            );

            let link = TempLink::new("symlink-wrong-uid", foreign);
            let error = check_config_permissions(&link.path).unwrap_err();
            assert!(error.msg.contains("owned by"), "unexpected error: {error}");
        }
    }

    #[test]
    fn shell_metacharacters_stay_data() {
        let yaml = r#"
blades:
  - name: "A"
    blocks:
      - label: "looks dangerous"
        exec: "echo hi; touch /tmp/pwned"
"#;
        let cfg = config::load_from_str(yaml).expect("config parses");
        let argv = cfg.blades[0].blocks[0].exec.argv();

        // A string exec is split on whitespace only; metacharacters remain
        // literal argv data and no shell is selected.
        assert_eq!(argv, vec!["echo", "hi;", "touch", "/tmp/pwned"]);
        assert!(!argv
            .iter()
            .any(|arg| matches!(arg.as_str(), "sh" | "bash" | "-c")));

        // Explicit argv-list passthrough preserves one metacharacter-heavy arg.
        let argv = Exec::Argv(vec!["printf".into(), "%s; rm -rf /".into()]).argv();
        assert_eq!(argv, vec!["printf", "%s; rm -rf /"]);

        // Redaction includes the label but never the command tokens.
        let info = redacted_spawn_info(&cfg.blades[0].blocks[0].label);
        assert!(info.contains("looks dangerous"), "got: {info}");
        assert!(!info.contains("/tmp/pwned"), "got: {info}");
        assert!(!info.contains("touch"), "got: {info}");
    }

    #[test]
    fn parses_valid_monitors() {
        let monitors = parse_monitors(
            r#"[{"x":-1920,"y":0,"width":1920,"height":1080},
                {"x":0,"y":0,"width":2560.5,"height":1440}]"#,
        )
        .expect("valid monitor JSON");
        assert_eq!(monitors.len(), 2);
        assert_eq!(
            monitors[0],
            Monitor {
                x: -1920.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            }
        );
        assert_eq!(monitors[1].w, 2560.5);
    }

    #[test]
    fn rejects_malformed_monitor_json_without_panicking() {
        let cases = [
            "",
            "not json",
            "{}",
            "[]",
            r#"[{"x":0,"y":0,"width":0,"height":1080}]"#,
            r#"[{"x":0,"y":0,"width":1920,"height":0}]"#,
            r#"[{"x":0,"y":0,"width":-1920,"height":1080}]"#,
            r#"[{"x":0,"y":0,"width":1920,"height":-1080}]"#,
            r#"[{"x":0,"y":0,"width":1920}]"#,
            r#"[{"x":0,"y":0,"height":1080}]"#,
            r#"[{"y":0,"width":1920,"height":1080}]"#,
            r#"[{"x":0,"width":1920,"height":1080}]"#,
            r#"[{"x":"NaN","y":0,"width":1920,"height":1080}]"#,
            r#"[{"x":0,"y":0,"width":"NaN","height":1080}]"#,
            r#"[null]"#,
            r#"[42]"#,
        ];
        for case in cases {
            assert!(
                parse_monitors(case).is_err(),
                "accepted malformed monitor JSON: {case}"
            );
        }
    }

    #[test]
    fn parses_and_rejects_cursor_json() {
        let cursor = parse_cursor(r#"{"x": 1024.5, "y": -12}"#).expect("valid cursor JSON");
        assert_eq!(
            cursor,
            Cursor {
                x: 1024.5,
                y: -12.0,
            }
        );

        let cases = [
            "",
            "not json",
            "null",
            "[]",
            "{}",
            r#"{"x":1}"#,
            r#"{"y":1}"#,
            r#"{"x":"NaN","y":0}"#,
            r#"{"x":0,"y":null}"#,
        ];
        for case in cases {
            assert!(
                parse_cursor(case).is_err(),
                "accepted malformed cursor JSON: {case}"
            );
        }
    }
}
