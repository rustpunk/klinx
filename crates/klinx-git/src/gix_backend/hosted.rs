//! Linux-only transport for private, operator-managed checkouts.
use super::{GitCliOps, GitError, GitOps, HostedRepository};
use rustix::process::{Pid, Signal, kill_process_group};
use std::fs::DirBuilder;
use std::os::unix::{fs::DirBuilderExt, process::CommandExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn rejected() -> GitError {
    GitError::Operation("invalid hosted repository".into())
}

fn loopback(origin: &str) -> bool {
    origin
        .strip_prefix("http://127.0.0.1:")
        .and_then(|port| port.parse::<u16>().ok())
        .is_some_and(|port| port != 0 && origin == format!("http://127.0.0.1:{port}"))
}

pub(super) fn valid_plc_did(value: &str) -> bool {
    value.strip_prefix("did:plc:").is_some_and(|id| {
        id.len() == 24
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
    })
}

fn remote(repository: HostedRepository<'_>) -> Result<String, GitError> {
    match repository {
        HostedRepository::GitHub { origin, full_name } => github_url(origin, full_name),
        HostedRepository::Tangled {
            knot,
            repository_did,
        } => {
            // An audience restricted to a repository DID requires the exact DID
            // path, without ".git". Do not fall back to knot-wide authorization.
            if (knot != "https://knot1.tangled.sh" && !loopback(knot))
                || !valid_plc_did(repository_did)
            {
                return Err(rejected());
            }
            Ok(format!("{knot}/{repository_did}"))
        }
    }
}

fn github_url(origin: &str, full_name: &str) -> Result<String, GitError> {
    if origin != "https://github.com" && !loopback(origin) {
        return Err(rejected());
    }
    let (owner, name) = full_name.split_once('/').ok_or_else(rejected)?;
    for part in [owner, name] {
        if matches!(part, "" | "." | "..")
            || part.len() > 128
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_'))
        {
            return Err(rejected());
        }
    }
    Ok(format!("{origin}/{full_name}.git"))
}

pub(super) fn verify(ops: &GitCliOps, repository: HostedRepository<'_>) -> Result<(), GitError> {
    if !ops.private {
        return Err(rejected());
    }
    let url = remote(repository)?;
    // get-url expands insteadOf and pushInsteadOf. Check raw configuration
    // separately so a rewrite cannot make a different stored URL look valid.
    // A private clone has one URL and no push override. NUL framing
    // distinguishes duplicate values, including empty entries.
    let raw = ops
        .snapshot_bytes(&[
            "config",
            "--null",
            "--get-regexp",
            r"^remote\.origin\.(url|pushurl)$",
        ])
        .map_err(|_| rejected())?;
    if raw != format!("remote.origin.url\n{url}\0").as_bytes() {
        return Err(rejected());
    }
    for args in [
        &["remote", "get-url", "--all", "origin"][..],
        &["remote", "get-url", "--push", "--all", "origin"],
    ] {
        let value = ops.snapshot_bytes(args).map_err(|_| rejected())?;
        if value.strip_suffix(b"\n") != Some(url.as_bytes()) {
            return Err(rejected());
        }
    }
    Ok(())
}

fn transport(destination: &Path, url: &str, basic: &str) -> Result<Command, GitError> {
    let parent = destination.parent().ok_or_else(rejected)?;
    if !destination.is_absolute()
        || basic.is_empty()
        || basic.len() > 8192
        || !basic
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
    {
        return Err(rejected());
    }
    let mut cmd = Command::new("git");
    // The header lives only in this isolated child environment. Git clone's
    // own -c option would persist configuration in the new repository.
    cmd.current_dir(destination)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CEILING_DIRECTORIES", parent)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_ALLOW_PROTOCOL",
            if url.starts_with("https:") {
                "https"
            } else {
                "http"
            },
        )
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", format!("http.{url}.extraHeader"))
        .env(
            "GIT_CONFIG_VALUE_0",
            format!("Authorization: Basic {basic}"),
        )
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "credential.helper=",
            "-c",
            "http.followRedirects=false",
            "-c",
            "fetch.fsckObjects=true",
        ]);
    Ok(cmd)
}

pub(super) fn fetch(
    ops: &GitCliOps,
    repository: HostedRepository<'_>,
    basic: &str,
    branch: &str,
) -> Result<(), GitError> {
    verify(ops, repository)?;
    let tracking = super::pipeline::sync::tracking(ops, branch)?;
    let url = remote(repository)?;
    let mut cmd = transport(ops.root(), &url, basic)?;
    // An explicit destination and empty refmap keep configured wildcards
    // from advancing unrelated branches. The review reads the tracking ref.
    cmd.args([
        "--no-replace-objects",
        "fetch",
        "--no-tags",
        "--no-prune",
        "--no-recurse-submodules",
        "--no-auto-maintenance",
        "--no-write-fetch-head",
        "--refmap=",
        "--",
        "origin",
        &format!("refs/heads/{branch}:{tracking}"),
    ]);
    run(&mut cmd, Duration::from_secs(120))
}

pub(super) fn push(
    ops: &GitCliOps,
    repository: HostedRepository<'_>,
    basic: &str,
    state: &super::PipelineStatus,
) -> Result<(), GitError> {
    verify(ops, repository)?;
    let url = remote(repository)?;
    let mut cmd = transport(ops.root(), &url, basic)?;
    // A single explicit OID refspec, without force, cannot follow an
    // unreviewed branch move or publish other local refs.
    cmd.args([
        "--no-replace-objects",
        "-c",
        "remote.origin.mirror=false",
        "-c",
        "push.gpgSign=false",
        "push",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "--",
        "origin",
        &format!("{}:refs/heads/{}", state.head, state.branch),
    ]);
    run(&mut cmd, Duration::from_secs(120))
}

pub(super) fn clone(
    repository: HostedRepository<'_>,
    destination: &Path,
    basic: &str,
) -> Result<GitCliOps, GitError> {
    let url = remote(repository)?;
    let mut cmd = transport(destination, &url, basic)?;
    DirBuilder::new()
        .mode(0o700)
        .create(destination)
        .map_err(|_| rejected())?;
    cmd.args([
        "clone",
        "--no-local",
        "--template=",
        "--no-recurse-submodules",
        "--",
        &url,
        ".",
    ]);
    run(&mut cmd, Duration::from_secs(120))?;
    let ops = GitCliOps::private_checkout(destination).map_err(|_| rejected())?;
    ops.verify_hosted_origin(repository)?;
    Ok(ops)
}

// Discard all output, including any provider-supplied failure text. The
// process group includes the HTTP transport and pack processing children.
fn run(cmd: &mut Command, timeout: Duration) -> Result<(), GitError> {
    let failed = || GitError::Operation("hosted Git operation failed".into());
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| failed())?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(failed()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    fn github<'a>(origin: &'a str, full_name: &'a str) -> HostedRepository<'a> {
        HostedRepository::GitHub { origin, full_name }
    }

    const NAME: &str = "owner/project";
    const BASIC: &str = "ZmFrZTpmYWtl";

    #[test]
    fn github_clone_inputs_are_not_general_urls_or_headers() {
        assert_eq!(
            github_url("https://github.com", "org/.github").unwrap(),
            "https://github.com/org/.github.git"
        );
        for invalid in [
            "file:",
            "https://github.com:9000",
            "https://github.com.invalid",
            "http://127.0.0.1:3000@github.com",
            "http://127.0.0.1:0",
            "http://localhost:9",
        ] {
            assert!(github_url(invalid, "owner/project").is_err());
        }
        for invalid in [
            "",
            "/project",
            "owner/",
            "../project",
            "owner/name/extra",
            "owner/repo?test",
            "owner/name\n",
            "owner/.%2e",
        ] {
            assert!(github_url("https://github.com", invalid).is_err());
        }
        let dest = Path::new("relative");
        assert!(
            GitCliOps::clone_hosted(github("https://github.com", "owner/project"), dest, "YWJj")
                .is_err()
        );
        let (repo, _) = super::super::tests::fixture();
        let destination = repo.0.join("workspace");
        assert!(
            GitCliOps::clone_hosted(
                github("http://127.0.0.1:1", NAME),
                &destination,
                "YWJj\r\nOther: header"
            )
            .is_err()
        );
        assert!(!destination.exists());
    }

    #[test]
    fn child_timeout_interrupts_the_transport() {
        let mut cmd = Command::new("sleep");
        cmd.arg("15");
        let now = Instant::now();
        assert!(run(&mut cmd, Duration::from_millis(30)).is_err());
        assert!(now.elapsed() < Duration::from_secs(5));
    }

    const DID: &str = "did:plc:abcdefghijklmnopqrstuvwx";

    fn tangled(knot: &str) -> HostedRepository<'_> {
        HostedRepository::Tangled {
            knot,
            repository_did: DID,
        }
    }

    #[test]
    fn tangled_requires_an_exact_repository_did_and_trusted_knot() {
        let knot = "https://knot1.tangled.sh";
        assert_eq!(remote(tangled(knot)).unwrap(), format!("{knot}/{DID}"));
        for host in [
            "https://github.com",
            "https://knot1.tangled.sh.invalid",
            "https://knot1.tangled.sh/",
            "https://knot1.tangled.sh@localhost",
            "http://knot1.tangled.sh",
        ] {
            assert!(remote(tangled(host)).is_err());
        }
        for repository_did in [
            "owner/project",
            "did:plc:",
            "did:plc:abcdefghijklmnopqrstuvwx.git",
            "did:plc:abcdefghijklmnopqrstuvw/",
            "did:plc:abcdefghijklmnopqrstuvw1",
            "did:web:example.org",
        ] {
            assert!(
                remote(HostedRepository::Tangled {
                    knot,
                    repository_did
                })
                .is_err()
            );
        }
    }

    #[test]
    fn tangled_clone_keeps_only_the_did_remote() {
        let (repo, _) = super::super::tests::fixture();
        let destination = repo.0.join("tangled");
        let body = "001e# service=git-upload-pack\n00000000";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (origin, result) = serve_repo(&destination, &response, true);
        let ops = result.unwrap();
        ops.verify_hosted_origin(tangled(&origin)).unwrap();
        assert!(ops.verify_hosted_origin(github(&origin, NAME)).is_err());
        assert!(
            ops.verify_hosted_origin(HostedRepository::Tangled {
                knot: &origin,
                repository_did: "did:plc:abcdefghijklmnopqrstuvwy"
            })
            .is_err()
        );
        let config = std::fs::read_to_string(destination.join(".git/config")).unwrap();
        assert!(!config.contains(BASIC));
        assert!(!config.to_lowercase().contains("extraheader"));
        let alias = "https://alias.invalid/repository";
        ops.git(&["config", "remote.origin.pushurl", alias])
            .unwrap();
        assert!(ops.verify_hosted_origin(tangled(&origin)).is_err());
        let expected = remote(tangled(&origin)).unwrap();
        ops.git(&["config", &format!("url.{expected}.insteadOf"), alias])
            .unwrap();
        assert_eq!(
            ops.git(&["remote", "get-url", "origin"]).unwrap().trim(),
            expected
        );
        assert_eq!(
            ops.git(&["remote", "get-url", "--push", "origin"])
                .unwrap()
                .trim(),
            expected
        );
        assert!(ops.verify_hosted_origin(tangled(&origin)).is_err());
        ops.git(&["config", "--add", "remote.origin.pushurl", &expected])
            .unwrap();
        assert!(ops.verify_hosted_origin(tangled(&origin)).is_err());
    }

    fn serve(destination: &Path, response: &str) -> (String, Result<GitCliOps, GitError>) {
        serve_repo(destination, response, false)
    }

    fn serve_repo(
        destination: &Path,
        response: &str,
        use_did: bool,
    ) -> (String, Result<GitCliOps, GitError>) {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", server.local_addr().unwrap());
        let result = std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let repo = if use_did {
                    tangled(&origin)
                } else {
                    github(&origin, NAME)
                };
                GitCliOps::clone_hosted(repo, destination, BASIC)
            });
            server.set_nonblocking(true).unwrap();
            let now = Instant::now();
            let mut stream = loop {
                if let Ok((stream, _)) = server.accept() {
                    break stream;
                }
                assert!(!worker.is_finished() && now.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let headers = BufReader::new(&stream)
                .lines()
                .map(Result::unwrap)
                .take_while(|l| !l.is_empty())
                .collect::<Vec<_>>();
            assert!(headers[0].starts_with(&format!(
                "GET /{}/info/refs?service=git-upload-pack ",
                if use_did { DID } else { "owner/project.git" }
            )));
            assert!(headers.contains(&format!("Authorization: Basic {BASIC}")));
            stream.write_all(response.as_bytes()).unwrap();
            drop(stream);
            drop(server);
            worker.join().unwrap()
        });
        (origin, result)
    }

    #[test]
    fn clone_refuses_redirects_and_suppresses_provider_errors() {
        let (repo, _) = super::super::tests::fixture();
        let redirected = TcpListener::bind("127.0.0.1:0").unwrap();
        redirected.set_nonblocking(true).unwrap();
        let target = redirected.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: http://{target}/private.git/info/refs?service=git-upload-pack\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (_, result) = serve(&repo.0.join("redirect"), &response);
        assert!(result.is_err());
        assert_eq!(
            redirected.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let response = format!(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: {}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n{BASIC}",
            BASIC.len()
        );
        let (_, result) = serve(&repo.0.join("denied"), &response);
        assert_eq!(
            result.err().unwrap().to_string(),
            "git error: hosted Git operation failed"
        );
    }

    #[test]
    fn clone_sends_basic_once_and_reopens_only_the_original_remote() {
        let (repo, _) = super::super::tests::fixture();
        let destination = repo.0.join("workspace");
        // Advertise a valid empty repository via Git smart HTTP.
        let body = "001e# service=git-upload-pack\n00000000";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let (origin, cloned) = serve(&destination, &response);
        assert_eq!(cloned.unwrap().root(), destination);
        let config = std::fs::read_to_string(destination.join(".git/config")).unwrap();
        assert!(!config.contains(BASIC));
        assert!(!config.to_lowercase().contains("extraheader"));
        let ops = GitCliOps::private_checkout(&destination).unwrap();
        ops.verify_hosted_origin(github(&origin, NAME)).unwrap();
        assert!(GitCliOps::clone_hosted(github(&origin, NAME), &destination, BASIC).is_err());
        assert!(
            ops.verify_hosted_origin(github(&origin, "owner/another"))
                .is_err()
        );
        for key in [
            "url.https://example.invalid/.insteadOf",
            "url.https://example.invalid/.pushInsteadOf",
            "remote.origin.pushurl",
        ] {
            ops.git(&["config", key, &origin]).unwrap();
            assert!(
                ops.verify_hosted_origin(github(&origin, NAME)).is_err(),
                "{key}"
            );
            ops.git(&["config", "--unset", key]).unwrap();
        }
        ops.git(&["config", "--add", "remote.origin.url", &origin])
            .unwrap();
        assert!(ops.verify_hosted_origin(github(&origin, NAME)).is_err());
    }
}
