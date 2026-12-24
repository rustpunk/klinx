use super::capture;
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime};

const TIMEOUT: Duration = Duration::from_secs(3);

#[test]
fn exact_limit_preserves_binary_stdout_and_nonzero_status() {
    // A full stderr pipe must not block the process or count against stdout.
    // Git uses exit code 1 for a successful diff that found changes.
    let (status, bytes) = capture(
        Command::new("sh").args([
            "-c",
            r"head -c 262144 /dev/zero >&2 && printf 'a\000b' && exit 1",
        ]),
        TIMEOUT,
        3,
    )
    .unwrap();
    assert_eq!(status.code(), Some(1));
    assert_eq!(bytes, b"a\0b");
}

#[test]
fn output_overflow_rejects_the_whole_result() {
    let mut command = Command::new("head");
    command.args(["-c", "131073", "/dev/zero"]);
    assert!(capture(&mut command, TIMEOUT, 131072).is_err());
    assert!(capture(Command::new("printf").arg("x"), TIMEOUT, 0).is_err());
}

#[test]
fn deadline_covers_both_stalled_reads_and_waiting_after_eof() {
    for script in ["printf partial; exec sleep 3", "exec 1>&-; exec sleep 3"] {
        let start = Instant::now();
        let result = capture(
            Command::new("sh").args(["-c", script]),
            Duration::from_millis(100),
            32,
        );
        assert!(result.is_err());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}

#[test]
fn deadline_stops_a_descendant_holding_stdout_after_its_parent_exits() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("klinx-capture-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    // The shell exits immediately. Its background job still holds the pipe
    // and would write a second marker if only the group leader were stopped.
    let result = capture(
        Command::new("sh").current_dir(&dir).args([
            "-c",
            "(printf started > marker; sleep 1; printf survived >> marker) & exit 0",
        ]),
        Duration::from_millis(300),
        32,
    );
    std::thread::sleep(Duration::from_millis(1100));
    let marker = dir.join("marker");
    let observed = fs::read_to_string(&marker).unwrap();
    fs::remove_file(marker).unwrap();
    fs::remove_dir(dir).unwrap();
    assert!(result.is_err());
    assert_eq!(observed, "started");
}

#[test]
fn deadline_lets_git_remove_its_index_lock() {
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("klinx-lock-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command.current_dir(&dir).args(args);
        command
    };
    assert!(git(&["init", "-q"]).status().unwrap().success());
    fs::write(dir.join("file"), "text").unwrap();
    // The clean filter stalls `git add` while it holds the index lock.
    fs::write(dir.join(".gitattributes"), "file filter=stall").unwrap();
    let lock = dir.join(".git/index.lock");
    let result = capture(
        &mut git(&[
            "-c",
            "filter.stall.clean=test -e .git/index.lock && touch held; exec sleep 5",
            "add",
            "file",
        ]),
        Duration::from_millis(500),
        32,
    );
    let (held, stale) = (dir.join("held").exists(), lock.exists());
    fs::remove_dir_all(&dir).unwrap();
    assert!(result.is_err());
    assert!(held, "the command must be stopped while it holds the lock");
    assert!(!stale);
}

#[test]
fn deadline_kills_a_command_that_ignores_termination() {
    let start = Instant::now();
    let result = capture(
        Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]),
        Duration::from_millis(100),
        32,
    );
    assert!(result.is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}
