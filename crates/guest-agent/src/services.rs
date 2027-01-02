// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a Space's services: Docker and PostgreSQL, in the background for as long as it is open.
//!
//! Neither runs as root. Docker is started in its rootless form, so that the administrator inside a
//! container is the Space's ordinary user outside it. What it can change is what every app of the
//! Space can change already, and what it writes into a project belongs to the user. What
//! both keep is in the home, so a snapshot or a copy of the home has it too.
//!
//! How it works:
//! 1. The Mac says once at each start which services this Space runs ([`run`]). For Docker the kernel
//!    modules it needs are loaded, and then loading any module is switched off until the VM ends.
//! 2. Each service has a thread that sets it up, starts it, waits until it answers, and starts it
//!    again if it ends. After [`TRIES`] failures it is left alone.
//! 3. How they are doing goes to the Mac on the watch connection, when it changes ([`tell`]).
//! 4. When the Space closes, they are asked to end while the apps do ([`ask_to_end`],
//!    [`wait_for_end`]). A container that ignores that is ended, as Docker does it, and Docker then ends
//!    in order. A service that takes too long is cut off.
//!
//! Each service is in a group of its own below the group of the user's programs (`memory.rs`), so it
//! counts in the Space's memory, and all of it can be ended at once.
//!
//! Where it fits:
//! - Called by `agent.rs` for `Services`, `ServiceEmpty` and `Shutdown`.
//! - `init.rs` keeps the modules at hand, and `launch.rs` tells apps where Docker is.
//! - `crates/engine/src/services.rs` is the Mac's side.

use crate::children::{Held, Start};
use crate::elsewhere::{DOCKER_DATA, POSTGRES_DATA};
use crate::sys::{locked, PATH};
use crate::user::{self, as_user, HOME};
use sealedoff_protocol::{GuestMsg, Service, ServiceInfo, ServiceState, MAX_IN_USE};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The kernel modules that Docker needs, each after those it depends on. They are in the folder
/// that `init.rs` keeps open, and not in `/lib/modules`, from where an app could have the kernel load
/// them in any Space.
const DOCKER_MODULES: &[&str] = &[
    "overlay",
    "veth",
    "llc",
    "stp",
    "bridge",
    "nf_defrag_ipv6",
    "nf_defrag_ipv4",
    "nf_conntrack",
    "nf_nat",
    "nfnetlink",
    "nf_tables",
    "x_tables",
    "nft_compat",
    "nft_chain_nat",
    "nft_masq",
    "nft_nat",
    "nft_ct",
    "xt_MASQUERADE",
    "xt_addrtype",
    "xt_conntrack",
    "xt_nat",
    "xt_tcpudp",
    "xt_mark",
    "xt_comment",
    "xt_multiport",
    "nf_reject_ipv4",
    "ipt_REJECT",
    "ip_tables",
];

/// Docker's folder for its sockets. It belongs to the user and is closed to everyone else.
const DOCKER_RUN: &str = "/run/sealedoff-docker";
/// Docker's socket, where the daemon makes it.
pub const DOCKER_SOCKET: &str = "/run/sealedoff-docker/docker.sock";
/// The path at which tools look for Docker. It is a link to the socket.
const DOCKER_USUAL: &str = "/run/docker.sock";

/// The folder of PostgreSQL's socket, at which its own tools look for it.
const POSTGRES_RUN: &str = "/run/postgresql";
/// Where Alpine has the programs of PostgreSQL's major versions: `postgresql18` and so on.
const POSTGRES_PROGRAMS: &str = "/usr/libexec";

/// How long Docker may take until it answers.
const DOCKER_WITHIN: Duration = Duration::from_secs(60);
/// How long PostgreSQL may take. After a power cut it first goes through what it had not written yet,
/// and must not be stopped at that.
const POSTGRES_WITHIN: Duration = Duration::from_secs(15 * 60);
/// How often a service is started again before it is left alone.
const TRIES: u32 = 3;
/// A service that answered and ran for this long has started well, and its earlier failures no longer
/// count.
const WELL_AFTER: Duration = Duration::from_secs(60);
/// How often a running service is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// How long a container may take to end when the Space closes. Many programs ignore the request when they
/// are a container's first, and Docker itself ends those after 10 seconds, for which nobody wants to
/// wait here.
const CONTAINER_WITHIN: Duration = Duration::from_secs(5);
/// How long services may take to end when the Space closes. The Mac waits a little longer
/// (`crates/desktop-macos/src/ending.rs`): long enough for what follows, and no longer than people wait.
const END_WITHIN: Duration = Duration::from_secs(8);
/// With less room than this, in bytes, a service that does not start is said to lack room.
const LITTLE_ROOM: u64 = 200 << 20;

/// How each service is doing; empty until the Mac has said which ones run.
static LIST: Mutex<Vec<ServiceInfo>> = Mutex::new(Vec::new());
/// Whether the Space is closing, so that nothing is started again.
static CLOSING: AtomicBool = AtomicBool::new(false);
/// For each service, by its place in [`Service::ALL`], whether one that was left alone is to try again.
/// Emptying one makes room for the other too.
static AGAIN: [AtomicBool; Service::ALL.len()] =
    [const { AtomicBool::new(false) }; Service::ALL.len()];
/// Held while a service is emptied, so that it is not started meanwhile.
static EMPTYING: Mutex<()> = Mutex::new(());

/// Whether the Mac has said which services run, after which the kernel takes no more parts.
static TOLD: AtomicBool = AtomicBool::new(false);

/// Returns whether the Mac has said which services this Space runs.
pub fn told() -> bool {
    TOLD.load(Ordering::SeqCst)
}

/// Runs `services` until the VM ends. Only the first call does anything.
pub fn run(services: &[Service]) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if services.contains(&Service::Docker) {
            for m in DOCKER_MODULES {
                if let Err(e) = crate::init::load_kept_module(m) {
                    eprintln!("sealedoff-agent: {m}: {e}");
                }
            }
        }
        // Whatever this Space needs is loaded now. From here on not even root can load a module.
        if let Err(e) = fs::write("/proc/sys/kernel/modules_disabled", "1") {
            eprintln!("sealedoff-agent: modules can still be loaded: {e}");
        }
        TOLD.store(true, Ordering::SeqCst);
        *locked(&LIST) = services
            .iter()
            .map(|s| ServiceInfo {
                service: *s,
                state: ServiceState::Starting,
                in_use: 0,
            })
            .collect();
        for s in services {
            let s = *s;
            std::thread::spawn(move || keep(s));
        }
        tell();
    });
}

/// Sends the Mac how the services are doing. Does nothing in a Space that runs none.
pub fn tell() {
    let list = locked(&LIST).clone();
    if !list.is_empty() {
        crate::opener::to_watcher(&GuestMsg::Services { list });
    }
}

/// Notes how `service` is doing, and tells the Mac if that is new.
fn say(service: Service, state: ServiceState, in_use: u32) {
    let new = ServiceInfo {
        service,
        state,
        in_use,
    };
    let changed = {
        let mut list = locked(&LIST);
        match list.iter_mut().find(|s| s.service == service) {
            Some(s) if *s != new => {
                *s = new;
                true
            }
            _ => false,
        }
    };
    if changed {
        tell();
    }
}

/// Returns whether `service` is to try again, and takes that back.
fn again(service: Service) -> bool {
    let at = Service::ALL.iter().position(|s| *s == service);
    at.is_some_and(|i| AGAIN[i].swap(false, Ordering::SeqCst))
}

/// Returns the cgroup of `service`.
fn group(service: Service) -> PathBuf {
    let name = match service {
        Service::Docker => "docker",
        Service::Postgres => "postgres",
    };
    Path::new(crate::memory::SERVICES).join(name)
}

/// Ends every process of `service` at once, whatever it does.
fn kill(service: Service) {
    let _ = fs::write(group(service).join("cgroup.kill"), "1");
}

/// Ends every process of `service`, and waits until they are gone.
fn end_now(service: Service) {
    kill(service);
    let until = Instant::now() + Duration::from_secs(5);
    while !processes(service).is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Keeps `service` running until the Space closes. Runs on a thread of its own.
fn keep(service: Service) {
    let mut failed = 0;
    while !CLOSING.load(Ordering::SeqCst) {
        let one = locked(&EMPTYING);
        // The Space may have begun to close while this waited.
        if CLOSING.load(Ordering::SeqCst) {
            return;
        }
        again(service);
        say(service, ServiceState::Starting, 0);
        // What is left of the time before must not hold the new one's files.
        end_now(service);
        let started = Instant::now();
        let child = match service {
            Service::Docker => start_docker(),
            Service::Postgres => start_postgres(),
        };
        drop(one);
        let mut answered = false;
        match child {
            Ok(child) => answered = watch(service, child),
            Err(ServiceState::OtherVersion) => {
                // Trying again would change nothing, until its data is deleted.
                say(service, ServiceState::OtherVersion, 0);
                failed = TRIES;
            }
            Err(_) => {}
        }
        if CLOSING.load(Ordering::SeqCst) {
            return;
        }
        if answered && started.elapsed() > WELL_AFTER {
            failed = 0;
        }
        failed += 1;
        if failed < TRIES {
            std::thread::sleep(Duration::from_secs(failed.into()));
            continue;
        }
        if failed == TRIES {
            let room = crate::files::room(Path::new(HOME));
            let why = match room < LITTLE_ROOM {
                true => ServiceState::NoRoom,
                false => ServiceState::Failed,
            };
            say(service, why, 0);
        }
        // Left alone until the user empties it, or starts the Space again.
        while !again(service) {
            std::thread::sleep(Duration::from_millis(500));
            if CLOSING.load(Ordering::SeqCst) {
                return;
            }
        }
        failed = 0;
    }
}

/// Waits until `child` answers, then looks at it until it ends. Returns whether it ever answered.
fn watch(service: Service, mut child: Held) -> bool {
    let within = match service {
        Service::Docker => DOCKER_WITHIN,
        Service::Postgres => POSTGRES_WITHIN,
    };
    let began = Instant::now();
    let mut answered = false;
    loop {
        if !matches!(child.try_wait(), Ok(None)) {
            return answered;
        }
        match in_use(service) {
            Some(n) => {
                if !answered && service == Service::Postgres {
                    first_names();
                }
                answered = true;
                say(service, ServiceState::Running, n);
            }
            // It is ended, and so started again.
            None if !answered && began.elapsed() > within => kill(service),
            None => {}
        }
        let pause = match answered {
            true => LOOK_EVERY,
            false => Duration::from_millis(200),
        };
        // Its end is noticed soon, and it is asked how it is doing less often.
        let until = Instant::now() + pause;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_millis(200));
            if !matches!(child.try_wait(), Ok(None)) {
                return answered;
            }
        }
    }
}

/// Returns how many containers run, or how many programs are connected to the database. `None` when
/// the service does not answer.
fn in_use(service: Service) -> Option<u32> {
    match service {
        Service::Docker => containers(&ask_docker("/containers/json")?),
        Service::Postgres => {
            let clients = "select count(*) from pg_stat_activity \
                 where backend_type = 'client backend' and pid <> pg_backend_pid()";
            sql(clients)?
                .trim()
                .parse()
                .ok()
                .map(|n: u32| n.min(MAX_IN_USE))
        }
    }
}

/// How long a service may take to say how it is.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// Returns the answer of Docker's daemon to a request for `path`, as it came over its socket.
///
/// The folder of the socket belongs to the user, so an app could put a socket of its own there that
/// never answers. It is asked on a thread of its own, and one that hangs holds up nothing: no other is
/// started until it is done.
fn ask_docker(path: &'static str) -> Option<String> {
    static ASKING: AtomicBool = AtomicBool::new(false);
    if ASKING.swap(true, Ordering::SeqCst) {
        return None;
    }
    let (to, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = to.send(asked_docker(path));
        ASKING.store(false, Ordering::SeqCst);
    });
    answer.recv_timeout(ANSWER_WITHIN).ok()?
}

/// Does what [`ask_docker`] describes, on its thread.
fn asked_docker(path: &str) -> Option<String> {
    let until = Instant::now() + ANSWER_WITHIN;
    let mut s = UnixStream::connect(DOCKER_SOCKET).ok()?;
    s.set_write_timeout(Some(ANSWER_WITHIN)).ok()?;
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: docker\r\n\r\n").as_bytes())
        .ok()?;
    let mut said = Vec::new();
    let mut buf = [0u8; 16384];
    // A list of containers is small. More than 4 MB is not read, whoever sends it.
    while said.len() < 4 << 20 {
        let left = until.checked_duration_since(Instant::now())?;
        s.set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match s.read(&mut buf).ok()? {
            0 => break,
            n => said.extend_from_slice(&buf[..n]),
        }
    }
    String::from_utf8(said).ok()
}

/// Returns how many containers `answer` lists. `None` when it is no such list.
fn containers(answer: &str) -> Option<u32> {
    let (head, body) = answer.split_once("\r\n\r\n")?;
    let good = head.split_whitespace().nth(1) == Some("200");
    let count = body.matches("{\"Id\":\"").count() as u32;
    good.then_some(count.min(MAX_IN_USE))
}

/// Prepares `cmd` to run as the Space's user in the group of `service`, with nothing of the agent's
/// own environment.
fn as_service(cmd: &mut Command, service: Service, may_gain: bool) {
    cmd.env_clear()
        .env("PATH", PATH)
        .current_dir(HOME)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    user::run_in_group(cmd, &group(service).join("cgroup.procs"), may_gain);
}

/// Makes the folder `path` for the user alone, empty.
fn own_folder(path: &str) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::create_dir(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    user::give(Path::new(path));
    Ok(())
}

/// Reports `e` in the agent's log, and returns it as a failed service.
fn failed(e: std::io::Error) -> ServiceState {
    eprintln!("sealedoff-agent: a service did not start: {e}");
    ServiceState::Failed
}

/// Starts Docker's daemon in its rootless form.
fn start_docker() -> Result<Held, ServiceState> {
    let prepare = || -> std::io::Result<()> {
        fs::create_dir_all(group(Service::Docker))?;
        own_folder(DOCKER_RUN)?;
        // The other accounts inside containers become these numbers outside, which are nobody's.
        for f in ["/etc/subuid", "/etc/subgid"] {
            fs::write(f, format!("{}:100000:65536\n", user::NAME))?;
        }
        // A project may publish port 80, and containers may ping one another.
        fs::write("/proc/sys/net/ipv4/ip_unprivileged_port_start", "0")?;
        fs::write("/proc/sys/net/ipv4/ping_group_range", "0 2147483647")?;
        // The network of the containers is a device that Docker's helper makes in a namespace of
        // its own. The device file gives nobody a right over the Space's own network.
        fs::set_permissions("/dev/net/tun", fs::Permissions::from_mode(0o666))?;
        // Tools look for Docker at its usual path.
        let _ = fs::remove_file(DOCKER_USUAL);
        std::os::unix::fs::symlink(DOCKER_SOCKET, DOCKER_USUAL)
    };
    prepare().map_err(failed)?;
    let mut cmd = Command::new("dockerd-rootless");
    // It gets the right to use the numbers above from two small helpers, which is why it may gain
    // rights where apps may not.
    as_service(&mut cmd, Service::Docker, true);
    cmd.env("XDG_RUNTIME_DIR", DOCKER_RUN)
        .start()
        .map_err(failed)
}

/// Returns the major version of PostgreSQL in this image: the newest, if there are several.
fn postgres_major() -> Option<u32> {
    fs::read_dir(POSTGRES_PROGRAMS)
        .ok()?
        .flatten()
        .filter_map(|e| major_of(e.file_name().to_str()?, "postgresql"))
        .max()
}

/// Returns the number that follows `before` in `name`.
fn major_of(name: &str, before: &str) -> Option<u32> {
    name.strip_prefix(before)?.parse().ok()
}

/// Returns a command of PostgreSQL's own, of the version `major`.
fn postgres_program(major: u32, name: &str) -> Command {
    Command::new(format!("{POSTGRES_PROGRAMS}/postgresql{major}/{name}"))
}

/// Starts PostgreSQL, and makes its files before that if there are none.
fn start_postgres() -> Result<Held, ServiceState> {
    let major = postgres_major().ok_or(ServiceState::Failed)?;
    let all = Path::new(HOME).join(POSTGRES_DATA);
    let data = all.join(major.to_string());
    let prepare = || -> std::io::Result<Option<u32>> {
        fs::create_dir_all(group(Service::Postgres))?;
        own_folder(POSTGRES_RUN)?;
        as_user(|| {
            fs::create_dir_all(&all)?;
            if data.join("PG_VERSION").exists() {
                return Ok(None);
            }
            // Data of another version is never opened, changed or put aside by itself.
            Ok(fs::read_dir(&all)?
                .flatten()
                .find_map(|e| major_of(e.file_name().to_str()?, "")))
        })?
    };
    if prepare().map_err(failed)?.is_some() {
        return Err(ServiceState::OtherVersion);
    }
    if !as_user(|| data.exists()).unwrap_or(false) {
        // The files are made beside their place and moved there when they are whole.
        let new = all.join("new");
        let _ = as_user(|| fs::remove_dir_all(&new));
        let mut cmd = postgres_program(major, "initdb");
        cmd.arg("-D").arg(&new);
        cmd.args([
            "-U",
            user::NAME,
            "--auth=trust",
            "-E",
            "UTF8",
            "--locale=C.UTF-8",
        ]);
        as_service(&mut cmd, Service::Postgres, false);
        let made = cmd.run().map_err(failed)?.success();
        let moved = made && as_user(|| fs::rename(&new, &data).is_ok()).unwrap_or(false);
        if !moved {
            return Err(ServiceState::Failed);
        }
        crate::sys::sync();
    }
    // After a cut-off its note of who runs it is still there. If another program has that number now,
    // PostgreSQL would refuse to start. Nothing of it runs here: the group was emptied before.
    let _ = as_user(|| fs::remove_file(data.join("postmaster.pid")));
    let mut cmd = postgres_program(major, "postgres");
    cmd.arg("-D").arg(&data);
    // Only programs in this Space reach it, and all of them do.
    cmd.args(["-c", "listen_addresses=127.0.0.1", "-c"]);
    cmd.arg(format!("unix_socket_directories={POSTGRES_RUN}"));
    as_service(&mut cmd, Service::Postgres, false);
    cmd.start().map_err(failed)
}

/// Runs one statement in PostgreSQL, and returns what it printed. `None` when it failed.
fn sql(statement: &str) -> Option<String> {
    // An app could put a socket of its own in its place, so `psql` is ended if it takes too long.
    let psql = format!("{POSTGRES_PROGRAMS}/postgresql{}/psql", postgres_major()?);
    let mut cmd = Command::new("timeout");
    cmd.args(["-s", "KILL", "5", &psql]);
    cmd.args(["-X", "-A", "-t", "-h", POSTGRES_RUN, "-U", user::NAME]);
    cmd.args(["-d", "postgres", "-c", statement]);
    as_service(&mut cmd, Service::Postgres, false);
    cmd.env("PGCONNECT_TIMEOUT", "3");
    let out = cmd.run_for_output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Makes what most projects expect: a database with the user's name, and the account `postgres`.
/// Both are there already after the first start, and the statement then fails, which is fine.
fn first_names() {
    let _ = sql("create role postgres superuser login");
    let _ = sql(&format!("create database \"{}\"", user::NAME));
}

/// Stops `service`, deletes everything it kept, and has it start again. Returns whether all of it is
/// gone.
pub fn empty(service: Service) -> bool {
    let runs = locked(&LIST).iter().any(|s| s.service == service);
    if !runs {
        return false;
    }
    let _one = locked(&EMPTYING);
    end_now(service);
    let (mut cmd, data) = match service {
        // Some of the files belong to accounts inside containers. As those are the user's own in a
        // namespace, the user can delete them there, and the agent needs no right of root's.
        Service::Docker => {
            let mut cmd = Command::new("rootlesskit");
            cmd.arg("rm");
            (cmd, Path::new(HOME).join(DOCKER_DATA))
        }
        Service::Postgres => (Command::new("rm"), Path::new(HOME).join(POSTGRES_DATA)),
    };
    cmd.arg("-rf").arg("--").arg(&data);
    as_service(&mut cmd, service, service == Service::Docker);
    let done = cmd.env("XDG_RUNTIME_DIR", DOCKER_RUN).run();
    crate::sys::sync();
    let gone = done.is_ok_and(|s| s.success()) && !as_user(|| data.exists()).unwrap_or(true);
    // Any that was left alone tries again: there is room now.
    for a in &AGAIN {
        a.store(true, Ordering::SeqCst);
    }
    gone
}

/// Returns the ids of the processes of `service`.
fn processes(service: Service) -> Vec<libc::pid_t> {
    crate::memory::members(&group(service))
}

/// Asks every service to end, and returns at once. Nothing is started again after this. Returns the
/// processes that were asked, for [`wait_for_end`].
pub fn ask_to_end() -> Vec<libc::pid_t> {
    CLOSING.store(true, Ordering::SeqCst);
    let mut asked = Vec::new();
    ask(&mut asked);
    asked
}

/// Asks the first process of each service to end, unless it is in `asked`, and puts it there.
fn ask(asked: &mut Vec<libc::pid_t>) {
    for p in processes(Service::Docker) {
        // The daemon alone: it asks each container in the way that container wants. `containerd` and
        // the network's helper have to go on until it is done.
        if !asked.contains(&p) && comm(p) == "dockerd" {
            crate::sys::signal(p, libc::SIGTERM);
            asked.push(p);
        }
    }
    for p in processes(Service::Postgres) {
        // INT ends PostgreSQL without waiting for those who are connected.
        if !asked.contains(&p) && is_postmaster(p) {
            crate::sys::signal(p, libc::SIGINT);
            asked.push(p);
        }
    }
}

/// Waits until the services have ended, at most [`END_WITHIN`] after `since`, and then stops what is
/// left. `asked` are the processes that were asked already. Returns whether all of them had ended by
/// themselves.
pub fn wait_for_end(since: Instant, mut asked: Vec<libc::pid_t>) -> bool {
    let left = || {
        Service::ALL
            .into_iter()
            .filter(|s| !processes(*s).is_empty())
            .collect::<Vec<_>>()
    };
    while !left().is_empty() && since.elapsed() < END_WITHIN {
        // One that was only starting when the others were asked is asked as soon as it is there.
        ask(&mut asked);
        if since.elapsed() > CONTAINER_WITHIN {
            for p in containers_first() {
                crate::sys::signal(p, libc::SIGKILL);
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let late = left();
    for s in &late {
        eprintln!("sealedoff-agent: a service took too long to end: {s:?}");
        end_now(*s);
    }
    late.is_empty()
}

/// Returns the first process of each container: those that `containerd` started for one.
fn containers_first() -> Vec<libc::pid_t> {
    let mut all = processes(Service::Docker);
    all.retain(|p| parent(*p).is_some_and(|q| comm(q) == "containerd-shim"));
    all
}

/// Returns the process that started process `pid`.
fn parent(pid: libc::pid_t) -> Option<libc::pid_t> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
    line.trim().parse().ok()
}

/// Returns the name of process `pid`.
fn comm(pid: libc::pid_t) -> String {
    let name = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    name.trim().to_string()
}

/// Returns whether process `pid` is PostgreSQL's first one, which starts all the others.
fn is_postmaster(pid: libc::pid_t) -> bool {
    let line = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    // The others change their command line to say what they do.
    line.split(|b| *b == 0).nth(1) == Some(b"-D")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_are_counted_only_in_a_good_answer() {
        let ok = "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n";
        assert_eq!(containers(&format!("{ok}[]\n")), Some(0));
        let two = r#"[{"Id":"ab","Names":["/a"],"ImageID":"x"},{"Id":"cd","Names":["/b"]}]"#;
        assert_eq!(containers(&format!("{ok}{two}")), Some(2));
        assert_eq!(containers("HTTP/1.0 500 No\r\n\r\n[]"), None);
        assert_eq!(containers("nothing"), None);
    }

    #[test]
    fn a_major_version_is_a_number_and_nothing_else() {
        assert_eq!(major_of("postgresql18", "postgresql"), Some(18));
        assert_eq!(major_of("postgresql-common", "postgresql"), None);
        assert_eq!(major_of("17", ""), Some(17));
        assert_eq!(major_of("new", ""), None);
    }
}
