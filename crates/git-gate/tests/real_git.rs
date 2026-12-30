// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs real Git through the gate, against a Git server of the test's own.
//!
//! The server is `git http-backend`, which comes with Git, behind a few lines of HTTP that ask for the
//! key as GitHub does. Everything is on this computer, and nothing reaches GitHub.
//!
//! Where it fits: the unit tests beside the code have the attacks; this shows that Git itself works.

use sealedoff_git_gate::commands::Change;
use sealedoff_git_gate::message::{Answer, Job, Why};
use sealedoff_git_gate::{gate, Key, Repo};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

const KEY: &str = "ghu_a_marked_key_0123456789";

/// Runs Git with nothing of this computer's own settings. Returns whether it succeeded, and what it said.
fn git(at: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com", "-C"])
        .arg(at)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git");
    let said = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&said).into_owned(),
    )
}

fn ok(at: &Path, args: &[&str]) -> String {
    let (ok, said) = git(at, args);
    assert!(ok, "git {args:?}: {said}");
    said
}

/// Answers one request as GitHub would, from the projects in `root`.
fn serve(mut to: TcpStream, root: &Path, status: Option<&str>) -> Option<()> {
    let mut from = BufReader::new(to.try_clone().ok()?);
    let (mut first, mut chunked, mut gzip, mut version, mut key) = Default::default();
    from.read_line(&mut first).ok()?;
    loop {
        let mut l = String::new();
        from.read_line(&mut l).ok()?;
        let (name, value) = match l.trim_end().split_once(": ") {
            Some((n, v)) => (n.to_ascii_lowercase(), v.to_string()),
            None => break,
        };
        match name.as_str() {
            "transfer-encoding" => chunked = value == "chunked",
            "content-encoding" => gzip = value,
            "git-protocol" => version = value,
            "authorization" => key = value,
            _ => {}
        }
    }
    use base64::Engine;
    let right = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{KEY}"));
    if let Some(s) = status {
        return write!(to, "HTTP/1.1 {s}\r\nLocation: https://example.org/{KEY}\r\nContent-Length: {}\r\n\r\n{KEY}", KEY.len()).ok();
    }
    if key != format!("Basic {right}") {
        return to
            .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
            .ok();
    }
    let mut body = Vec::new();
    // A request without chunks has no body here: the gate writes every body in chunks.
    loop {
        if !chunked {
            break;
        }
        let mut l = String::new();
        from.read_line(&mut l).ok()?;
        let n = usize::from_str_radix(l.trim_end(), 16).ok()?;
        let at = body.len();
        body.resize(at + n, 0);
        from.read_exact(&mut body[at..]).ok()?;
        from.read_line(&mut l).ok()?;
        if n == 0 {
            break;
        }
    }
    let mut parts = first.split(' ');
    let (method, target) = (parts.next()?, parts.next()?);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let mut cgi = Command::new("git")
        .arg("http-backend")
        .env("GIT_PROJECT_ROOT", root)
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("REMOTE_USER", "t")
        .env("REQUEST_METHOD", method)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("GIT_PROTOCOL", version)
        .env("HTTP_CONTENT_ENCODING", gzip)
        .env("CONTENT_LENGTH", body.len().to_string())
        .env(
            "CONTENT_TYPE",
            format!("application/x-{}-request", path.rsplit('/').next()?),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut input = cgi.stdin.take()?;
    let feed = std::thread::spawn(move || input.write_all(&body));
    let mut out = Vec::new();
    cgi.stdout.take()?.read_to_end(&mut out).ok()?;
    let _ = (feed.join(), cgi.wait());
    let end = out.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&out[..end]).into_owned();
    let status = head
        .lines()
        .find_map(|l| l.strip_prefix("Status: "))
        .unwrap_or("200 OK")
        .to_string();
    let head: String = head
        .lines()
        .filter(|l| !l.starts_with("Status"))
        .map(|l| format!("{l}\r\n"))
        .collect();
    write!(to, "HTTP/1.1 {status}\r\n{head}Connection: close\r\n\r\n").ok()?;
    to.write_all(&out[end + 4..]).ok()
}

/// A gate for `me/app` in front of a server with the projects `me/app` and `me/other`.
struct World {
    dir: tempfile::TempDir,
    gate: SocketAddr,
    answers: Arc<Mutex<Vec<Answer>>>,
    /// Everything that a Space got to see.
    seen: Arc<Mutex<Vec<u8>>>,
}

/// The Space's end of a connection, which keeps what is written to it.
struct Seen(TcpStream, Arc<Mutex<Vec<u8>>>);
impl Read for Seen {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Seen {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let n = self.0.write(b)?;
        self.1.lock().unwrap().extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl World {
    fn new(key: &str, status: Option<&'static str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("server");
        for name in ["app", "other"] {
            let work = dir.path().join(format!("make-{name}"));
            std::fs::create_dir_all(&work).unwrap();
            ok(&work, &["init", "-q", "-b", "main"]);
            std::fs::write(work.join("README"), name).unwrap();
            ok(&work, &["add", "."]);
            ok(&work, &["commit", "-qm", "first"]);
            let bare = root.join(format!("me/{name}.git"));
            std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
            ok(
                &work,
                &["clone", "-q", "--bare", ".", bare.to_str().unwrap()],
            );
        }
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let github = server.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in server.incoming().flatten() {
                let root = root.clone();
                std::thread::spawn(move || serve(s, &root, status));
            }
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gate = listener.local_addr().unwrap();
        let job = Arc::new(Job {
            repo: Repo::new("me", "app").unwrap(),
            key: Key::try_from(Zeroizing::new(key.to_string())).unwrap(),
        });
        let answers: Arc<Mutex<Vec<Answer>>> = Arc::default();
        let seen: Arc<Mutex<Vec<u8>>> = Arc::default();
        let (a, s) = (answers.clone(), seen.clone());
        std::thread::spawn(move || {
            for c in listener.incoming().flatten() {
                let (job, a, s) = (job.clone(), a.clone(), s.clone());
                std::thread::spawn(move || {
                    let end = gate::carry(Seen(c, s), || TcpStream::connect(github), &job);
                    a.lock().unwrap().push(end);
                });
            }
        });
        Self {
            dir,
            gate,
            answers,
            seen,
        }
    }

    fn url(&self, name: &str) -> String {
        format!("http://{}/me/{name}", self.gate)
    }

    fn clone(&self, args: &[&str]) -> PathBuf {
        let to = tempfile::tempdir_in(self.dir.path()).unwrap().keep();
        ok(
            self.dir.path(),
            &[
                &["clone", "-q"],
                args,
                &[&self.url("app.git"), to.to_str().unwrap()],
            ]
            .concat(),
        );
        to
    }

    /// Returns how the connections ended since the last call, once they have.
    fn ends(&self) -> Vec<Answer> {
        std::thread::sleep(std::time::Duration::from_millis(100));
        std::mem::take(&mut self.answers.lock().unwrap())
    }

    fn never_showed_the_key(&self) {
        use base64::Engine;
        let packed =
            base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{KEY}"));
        let seen = self.seen.lock().unwrap();
        for k in [KEY, &packed] {
            assert!(
                !seen.windows(k.len()).any(|w| w == k.as_bytes()),
                "a Space saw the key"
            );
        }
    }
}

#[test]
fn git_clones_fetches_and_pushes_through_the_gate() {
    let w = World::new(KEY, None);
    for args in [&[][..], &["--depth=1"], &["-c", "protocol.version=0"]] {
        let c = w.clone(args);
        assert_eq!(std::fs::read_to_string(c.join("README")).unwrap(), "app");
    }
    let c = w.clone(&[]);
    w.ends();
    // More than Git sends at once without chunks, and nothing that packs well.
    let mut big = vec![0u8; 5 << 20];
    let mut x = 1u64;
    for b in &mut big {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    std::fs::write(c.join("big"), &big).unwrap();
    ok(&c, &["add", "."]);
    ok(&c, &["commit", "-qm", "second"]);
    ok(&c, &["tag", "v1"]);
    ok(
        &c,
        &["push", "-q", "origin", "main", "main:feature/x", "v1"],
    );
    let pushed: Vec<Change> = w
        .ends()
        .into_iter()
        .flat_map(|a| match a {
            Answer::Done(c) => c,
            a => panic!("{a:?}"),
        })
        .collect();
    let mut names: Vec<_> = pushed.iter().map(|c| (c.name.as_str(), c.tag)).collect();
    names.sort_unstable();
    assert_eq!(names, [("feature/x", false), ("main", false), ("v1", true)]);
    // Many commits, so that Git's list of what it has is long enough to be packed.
    for i in 0..60 {
        ok(&c, &["commit", "-q", "--allow-empty", "-m", &i.to_string()]);
    }
    ok(&c, &["push", "-q", "origin", "main"]);
    ok(&c, &["fetch", "-q", "--refetch"]);
    ok(&c, &["fsck", "--strict"]);
    w.never_showed_the_key();
}

#[test]
fn what_is_refused_is_said_in_git_and_changes_nothing() {
    let w = World::new(KEY, None);
    let c = w.clone(&[]);
    let (fine, said) = git(w.dir.path(), &["ls-remote", &w.url("other.git")]);
    assert!(
        !fine && said.contains("only reach its own project"),
        "{said}"
    );
    ok(&c, &["push", "-q", "origin", "main:gone"]);
    w.ends();
    let (fine, said) = git(&c, &["push", "origin", ":gone"]);
    assert!(!fine, "{said}");
    assert!(w.ends().contains(&Answer::Refused(Why::Deletes)));
    assert!(ok(&c, &["ls-remote", "origin"]).contains("refs/heads/gone"));
    // An older state over a newer one: the server says no, and nothing counts as pushed.
    ok(&c, &["commit", "-q", "--allow-empty", "-m", "a"]);
    ok(&c, &["push", "-q", "origin", "main"]);
    w.ends();
    assert!(!git(&c, &["push", "origin", "HEAD~1:main"]).0);
    assert!(w.ends().iter().all(|a| *a == Answer::Done(vec![])));
}

#[test]
fn nothing_of_an_error_reaches_the_space() {
    for (status, end) in [
        ("401 Unauthorized", Answer::KeyRefused),
        ("403 Forbidden", Answer::NotAllowed),
        ("404 Not Found", Answer::NotAllowed),
        ("302 Found", Answer::Broken),
        ("500 Oops", Answer::Broken),
        ("200 OK", Answer::Broken),
    ] {
        let w = World::new(KEY, Some(status));
        let (fine, _) = git(w.dir.path(), &["ls-remote", &w.url("app.git")]);
        assert!(!fine, "{status}");
        assert!(w.ends().contains(&end), "{status}");
        w.never_showed_the_key();
        assert!(
            !String::from_utf8_lossy(&w.seen.lock().unwrap()).contains("example.org"),
            "{status}"
        );
    }
    let w = World::new("ghu_an_old_key", None);
    assert!(!git(w.dir.path(), &["ls-remote", &w.url("app.git")]).0);
    assert_eq!(w.ends(), [Answer::KeyRefused]);
}

#[test]
fn a_second_request_on_a_connection_is_never_answered() {
    let w = World::new(KEY, None);
    let mut c = TcpStream::connect(w.gate).unwrap();
    let one = "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1\r\nHost: x\r\n\r\n";
    c.write_all((one.to_string() + &one.replace("app", "other")).as_bytes())
        .unwrap();
    let mut got = Vec::new();
    let _ = c.read_to_end(&mut got);
    let got = String::from_utf8_lossy(&got);
    assert_eq!(got.matches("HTTP/1.1 200 OK").count(), 1, "{got}");
    assert_eq!(w.ends().len(), 1);
}
