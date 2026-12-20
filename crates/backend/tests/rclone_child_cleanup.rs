//! Regression tests for the rclone backend child-process cleanup.
//!
//! Bug: `RcloneBackend::new` spawns the `rclone serve` child process, then can
//! still fail (e.g. a `rest-url` that does not start with `http://`, or a
//! failing `RestBackend::new`). Before the fix, every such error path dropped
//! the `Child` handle without killing it, orphaning the `rclone serve` process:
//! it survived rustic's exit (reparented to init) and kept running forever
//! (observed live, ppid=1, in the CLI).
//!
//! These tests drive `RcloneBackend::new` directly with a controllable fake
//! `rclone` (a shell script via the `rclone-command` option) and assert that
//! no fake-rclone process is left running after `new()` fails.
//!
//! The fake child blocks forever once started, so:
//!
//! - WITHOUT the fix: the orphan lives indefinitely -> pgrep finds it.
//! - WITH the fix: the child is killed on the error path -> pgrep finds nothing.
//!
//! The test waits a short, generous grace period before checking, making the
//! assertion deterministic in both directions.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use rustic_backend::RcloneBackend;

/// A unique temp directory that removes itself on drop (no external deps).
struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let mut p = std::env::temp_dir();
        p.push(format!(
            "rustic-rclone-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos())
        ));
        std::fs::create_dir_all(&p).expect("create temp dir");
        Self(p)
    }
    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Write a fake `rclone` script: records its PID (diagnostics) and then blocks
/// forever. It never writes to stderr, so its survival does not depend on the
/// (closed) stderr pipe.
fn write_fake_rclone(dir: &std::path::Path, pid_file: &std::path::Path) -> String {
    let script = dir.join("fake-rclone.sh");
    std::fs::write(
        &script,
        format!(
            r#"#!/bin/bash
echo $$ > "{pidfile}"
# Block until killed; never write to stderr.
while true; do sleep 1; done
"#,
            pidfile = pid_file.display()
        ),
    )
    .expect("write fake rclone script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&script)
            .expect("stat script")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).expect("chmod script");
    }
    script.to_string_lossy().into_owned()
}

/// Count processes whose command line contains `needle` (pgrep -f). Returns 0
/// if pgrep is unavailable or reports no match (pgrep exits 1 for no match).
fn count_matching(needle: &str) -> usize {
    match Command::new("pgrep").args(["-f", "-c", needle]).output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .trim()
            .parse()
            .unwrap_or(0),
        _ => 0,
    }
}

/// Run `new()` with the given (failing) options, then wait a generous grace
/// period and assert no fake-rclone process survives.
fn assert_no_orphan(options: &BTreeMap<String, String>, script: &str, what: &str) {
    let res = RcloneBackend::new("remote:/tmp/rustic-test-repo", options.clone());
    assert!(res.is_err(), "new() must fail: {what}");

    // Grace period: the fix kills the child within milliseconds; an orphan
    // lives forever. 2 s is generous for the kill and short enough to keep
    // the suite fast.
    std::thread::sleep(Duration::from_secs(2));

    let n = count_matching(script);
    assert_eq!(
        n, 0,
        "the spawned rclone child must be killed when new() fails ({what}); \
         {n} orphaned fake-rclone process(es) still running"
    );
}

/// The child must be killed when `new()` fails on the `rest-url` scheme check
/// (which happens after the child has been spawned).
#[test]
fn rclone_child_is_killed_when_new_fails_on_rest_url() {
    let dir = TempDir::new("resturl");
    let pid_file = dir.path().join("child.pid");
    let script = write_fake_rclone(dir.path(), &pid_file);

    let mut options = BTreeMap::new();
    _ = options.insert("rclone-command".to_string(), script.clone());
    // `rest-url` that does NOT start with http:// -> new() errors AFTER spawn.
    _ = options.insert("rest-url".to_string(), "https://127.0.0.1:1/".to_string());

    assert_no_orphan(&options, &script, "non-http rest-url");
}

/// Same, but the failure comes from `RestBackend::new` (unparseable URL) rather
/// than the scheme check. Different error path, same leak before the fix.
#[test]
fn rclone_child_is_killed_when_rest_backend_new_fails() {
    let dir = TempDir::new("restnew");
    let pid_file = dir.path().join("child.pid");
    let script = write_fake_rclone(dir.path(), &pid_file);

    let mut options = BTreeMap::new();
    _ = options.insert("rclone-command".to_string(), script.clone());
    // rest-url passes the http:// check but is not a valid URL for
    // Url::parse -> RestBackend::new errors AFTER spawn.
    _ = options.insert("rest-url".to_string(), "http://".to_string());

    assert_no_orphan(&options, &script, "unparseable rest-url");
}
