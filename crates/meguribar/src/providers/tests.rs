use std::collections::{BTreeMap, HashSet};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use super::exec::{ExecRunner, OUTPUT_CAP, reap, trim_partial_utf8};
use super::{ProviderManager, audio, battery, clock, frontmost_app, stats};
use crate::model::{ExecDedupe, ExecRequest, ExecResult, ProviderEvent, ProviderKind};

const LONG: Duration = Duration::from_secs(10);

fn runner() -> (ExecRunner, Receiver<ExecResult>) {
    let (tx, rx) = mpsc::channel();
    let runner = ExecRunner::spawn(move |r| {
        let _ = tx.send(r);
    })
    .expect("spawn runner");
    (runner, rx)
}

fn req(id: u64, cmd: &str) -> ExecRequest {
    ExecRequest {
        id,
        cmd: cmd.to_owned(),
        key: None,
        timeout_ms: 0,
        dedupe: ExecDedupe::default(),
        env: BTreeMap::new(),
    }
}

fn keyed(id: u64, cmd: &str, key: &str, dedupe: ExecDedupe) -> ExecRequest {
    ExecRequest {
        key: Some(key.to_owned()),
        dedupe,
        ..req(id, cmd)
    }
}

fn recv(rx: &Receiver<ExecResult>) -> ExecResult {
    rx.recv_timeout(LONG).expect("exec result")
}

/// The next `n` results, keyed by id; an id answered twice fails.
fn collect(rx: &Receiver<ExecResult>, n: usize) -> BTreeMap<u64, ExecResult> {
    let mut out = BTreeMap::new();
    for _ in 0..n {
        let r = recv(rx);
        let id = r.id;
        assert!(out.insert(id, r).is_none(), "id {id} answered twice");
    }
    out
}

fn assert_dropped(r: &ExecResult) {
    assert!(r.dropped && !r.ok && !r.timed_out, "{r:?}");
    assert_eq!((r.code, r.stdout.as_str()), (None, ""), "{r:?}");
}

fn assert_silent(rx: &Receiver<ExecResult>, for_: Duration) {
    match rx.recv_timeout(for_) {
        Err(RecvTimeoutError::Timeout) => {}
        other => panic!("unexpected callback: {other:?}"),
    }
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only probes.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn wait_dead(pid: i32) {
    let until = Instant::now() + Duration::from_secs(3);
    while alive(pid) {
        assert!(Instant::now() < until, "pid {pid} still alive");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("meguribar-exec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn read_pid(path: &Path) -> i32 {
    let until = Instant::now() + LONG;
    loop {
        if let Ok(s) = std::fs::read_to_string(path)
            && let Ok(pid) = s.trim().parse()
        {
            return pid;
        }
        assert!(Instant::now() < until, "{} never written", path.display());
        std::thread::sleep(Duration::from_millis(10));
    }
}

// --- exec -------------------------------------------------------------------

#[test]
fn exec_captures_stdout_stderr_and_exit_code() {
    let (runner, rx) = runner();
    runner.submit(req(1, "echo out; echo err >&2; exit 3"));
    let r = recv(&rx);
    assert_eq!(r.id, 1);
    assert_eq!(r.code, Some(3));
    assert!(!r.ok);
    assert!(!r.timed_out);
    assert_eq!(r.stdout, "out\n");
    assert_eq!(r.stderr, "err\n");

    runner.submit(req(2, "printf ok"));
    let r = recv(&rx);
    assert_eq!(
        (r.id, r.ok, r.code, r.stdout.as_str()),
        (2, true, Some(0), "ok")
    );

    runner.submit(req(3, "kill -9 $$"));
    let r = recv(&rx);
    assert_eq!((r.id, r.ok, r.code), (3, false, None));
    runner.shutdown();
}

#[test]
fn exec_stdin_is_dev_null() {
    let (runner, rx) = runner();
    runner.submit(req(1, "cat; echo end"));
    assert_eq!(recv(&rx).stdout, "end\n");
}

#[test]
fn exec_merges_and_overrides_env() {
    let (runner, rx) = runner();
    let mut r = req(
        1,
        r#"printf '%s|%s|%s' "$MEGURIBAR_TEST_VAR" "$HOME" "${PATH:+has_path}""#,
    );
    r.env
        .insert("MEGURIBAR_TEST_VAR".into(), "hello world".into());
    r.env.insert("HOME".into(), "/custom/home".into());
    runner.submit(r);
    assert_eq!(recv(&rx).stdout, "hello world|/custom/home|has_path");
}

#[test]
fn exec_env_override_with_nul_keeps_the_inherited_value() {
    let (runner, rx) = runner();
    let home = std::env::var("HOME").expect("HOME is set");
    let mut r = req(1, r#"printf '%s|%s' "$HOME" "$MEGURIBAR_TEST_VAR""#);
    r.env.insert("HOME".into(), "/a\0/b".into());
    r.env.insert("MEGURIBAR_TEST_VAR".into(), "set".into());
    runner.submit(r);
    assert_eq!(recv(&rx).stdout, format!("{home}|set"));
}

#[test]
fn exec_cap_does_not_cut_a_character_in_two() {
    let (runner, rx) = runner();
    let fill = OUTPUT_CAP - 1;
    runner.submit(req(
        1,
        &format!("head -c {fill} /dev/zero | tr '\\0' a; printf '\u{3042}\u{3044}'"),
    ));
    let r = recv(&rx);
    assert!(r.ok, "{r:?}");
    assert_eq!(r.stdout.len(), fill, "the cut-off character is left out");
    assert!(!r.stdout.contains('\u{FFFD}'));
}

#[test]
fn trim_partial_utf8_only_drops_an_unfinished_tail() {
    for (input, kept) in [
        (&b"ab"[..], &b"ab"[..]),
        ("a\u{3042}".as_bytes(), "a\u{3042}".as_bytes()),
        (&"a\u{3042}".as_bytes()[..3], &b"a"[..]),
        (&"a\u{1F600}".as_bytes()[..4], &b"a"[..]),
        (&"\u{e9}".as_bytes()[..1], &b""[..]),
        // Not a cut character: left for the lossy conversion.
        (&b"a\xff"[..], &b"a\xff"[..]),
    ] {
        let mut buf = input.to_vec();
        trim_partial_utf8(&mut buf);
        assert_eq!(buf, kept, "{input:?}");
    }
}

#[test]
fn reap_fails_fast_on_a_lost_child_and_kills_a_live_one() {
    let mut done = std::process::Command::new("/usr/bin/true").spawn().unwrap();
    let pid = done.id() as i32;
    done.wait().unwrap();
    let started = Instant::now();
    let err = reap(pid).expect_err("already reaped");
    assert_eq!(err.raw_os_error(), Some(libc::ECHILD));
    assert!(started.elapsed() < Duration::from_millis(50));

    // Its own group, as `bar.exec` children are, for the `killpg`.
    #[expect(clippy::zombie_processes, reason = "reaped by `reap`")]
    let live = std::process::Command::new("/bin/sleep")
        .arg("30")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = live.id() as i32;
    let status = reap(pid).expect("killed and reaped");
    assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL);
    assert!(!alive(pid));
}

#[test]
fn exec_caps_output_without_blocking_child() {
    let (runner, rx) = runner();
    let mut r = req(1, "head -c 1000000 /dev/zero | tr '\\0' a; echo done >&2");
    r.timeout_ms = 8000;
    runner.submit(r);
    let r = recv(&rx);
    assert!(r.ok, "{r:?}");
    assert!(!r.timed_out);
    assert_eq!(r.stdout.len(), OUTPUT_CAP);
    assert!(r.stdout.bytes().all(|b| b == b'a'));
    assert_eq!(r.stderr, "done\n");
}

#[test]
fn exec_timeout_kills_whole_process_group() {
    let dir = TempDir::new("timeout");
    let gc = dir.path().join("gc");
    let (runner, rx) = runner();
    let mut r = req(
        7,
        &format!(
            "sleep 30 & echo $! > '{}'; echo partial; sleep 30",
            gc.display()
        ),
    );
    r.timeout_ms = 300;
    let started = Instant::now();
    runner.submit(r);
    let grandchild = read_pid(&gc);
    let r = recv(&rx);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(r.id, 7);
    assert!(r.timed_out);
    assert!(!r.ok);
    assert_eq!(r.code, None);
    assert_eq!(r.stdout, "partial\n");
    wait_dead(grandchild);
}

#[test]
fn exec_sigkill_escalation_for_term_ignoring_child() {
    let (runner, rx) = runner();
    let mut r = req(1, "trap '' TERM; echo ready; while :; do sleep 0.05; done");
    r.timeout_ms = 200;
    let started = Instant::now();
    runner.submit(r);
    let r = recv(&rx);
    assert!(r.timed_out);
    assert!(started.elapsed() >= Duration::from_millis(350));
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn exec_dedupe_drop() {
    let (runner, rx) = runner();
    runner.submit(keyed(1, "sleep 0.3; echo 1", "k", ExecDedupe::Drop));
    runner.submit(keyed(2, "echo 2", "k", ExecDedupe::Drop));
    runner.submit(keyed(3, "echo 3", "other", ExecDedupe::Drop));
    let got = collect(&rx, 3);
    assert_dropped(&got[&2]);
    assert_eq!((got[&1].stdout.as_str(), got[&1].dropped), ("1\n", false));
    assert_eq!((got[&3].stdout.as_str(), got[&3].dropped), ("3\n", false));
    assert_silent(&rx, Duration::from_millis(500));

    // The key is free again once the first one finished.
    runner.submit(keyed(4, "echo 4", "k", ExecDedupe::Drop));
    assert_eq!(recv(&rx).id, 4);
}

#[test]
fn exec_dedupe_restart() {
    let dir = TempDir::new("restart");
    let pidfile = dir.path().join("first");
    let (runner, rx) = runner();
    runner.submit(keyed(
        1,
        &format!("echo $$ > '{}'; sleep 30; echo 1", pidfile.display()),
        "k",
        ExecDedupe::Restart,
    ));
    let first = read_pid(&pidfile);
    let started = Instant::now();
    runner.submit(keyed(2, "echo 2", "k", ExecDedupe::Restart));
    let got = collect(&rx, 2);
    assert_dropped(&got[&1]);
    assert_eq!((got[&2].stdout.as_str(), got[&2].dropped), ("2\n", false));
    assert!(started.elapsed() < Duration::from_secs(3));
    wait_dead(first);
    assert_silent(&rx, Duration::from_millis(500));

    // A queued request of the key is superseded too: 20 and 21 wait behind 16
    // unkeyed sleepers, then 22 restarts the key.
    for id in 100..116 {
        runner.submit(req(id, "sleep 0.3"));
    }
    runner.submit(keyed(20, "echo 20", "q", ExecDedupe::Restart));
    runner.submit(keyed(21, "echo 21", "q", ExecDedupe::Restart));
    runner.submit(keyed(22, "echo 22", "q", ExecDedupe::Restart));
    let got = collect(&rx, 19);
    assert_dropped(&got[&20]);
    assert_dropped(&got[&21]);
    assert_eq!(
        (got[&22].stdout.as_str(), got[&22].dropped),
        ("22\n", false)
    );
    assert!((100..116).all(|id| got[&id].ok));
    assert_silent(&rx, Duration::from_millis(300));
}

#[test]
fn exec_dedupe_coalesce_keeps_latest() {
    let dir = TempDir::new("coalesce");
    let started = dir.path().join("started");
    let (runner, rx) = runner();
    runner.submit(keyed(
        1,
        &format!("echo $$ > '{}'; sleep 0.3; echo 1", started.display()),
        "k",
        ExecDedupe::Coalesce,
    ));
    read_pid(&started);
    for id in 2..=4 {
        runner.submit(keyed(id, &format!("echo {id}"), "k", ExecDedupe::Coalesce));
    }
    let got = collect(&rx, 4);
    assert_dropped(&got[&2]);
    assert_dropped(&got[&3]);
    assert_eq!((got[&1].stdout.as_str(), got[&1].dropped), ("1\n", false));
    assert_eq!((got[&4].stdout.as_str(), got[&4].dropped), ("4\n", false));
    assert_silent(&rx, Duration::from_millis(500));

    // Requests that have not started yet coalesce in place as well.
    runner.submit(keyed(
        10,
        "sleep 0.2; echo 10",
        "busy",
        ExecDedupe::Coalesce,
    ));
    for id in 11..=13 {
        runner.submit(keyed(id, &format!("echo {id}"), "q", ExecDedupe::Coalesce));
    }
    // 11 and 12 are replaced in the queue (or, if 11 already started, while
    // pending behind it): either way exactly 13 runs last.
    let got = collect(&rx, 4);
    assert!(!got[&10].dropped && !got[&13].dropped, "{got:?}");
    assert_eq!(got[&13].stdout, "13\n");
    let ran: Vec<_> = [11, 12].into_iter().filter(|id| !got[id].dropped).collect();
    assert!(ran.len() <= 1, "{got:?}");
    for id in [11, 12] {
        if got[&id].dropped {
            assert_dropped(&got[&id]);
        }
    }
    assert_silent(&rx, Duration::from_millis(500));
}

#[test]
fn exec_does_not_leak_parent_fds() {
    let mut fds = [0; 2];
    // SAFETY: valid out array; plain `pipe` leaves FD_CLOEXEC unset on purpose.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: fresh descriptors we own.
    let (r, w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in [r.as_raw_fd(), w.as_raw_fd()] {
        // SAFETY: plain fcntl.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        assert_eq!(flags & libc::FD_CLOEXEC, 0, "test fd must be inheritable");
    }
    // Not a redirect: that makes the shell save stderr at fd 10+, which reads
    // as a leak whenever the pipe landed on 10 or 11.
    let probe = |fd: i32| format!("if [ -e /dev/fd/{fd} ]; then echo leaked; else echo clean; fi");

    // Control: an ordinary spawn does inherit the descriptor.
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(probe(w.as_raw_fd()))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "leaked\n");

    let (runner, rx) = runner();
    runner.submit(req(1, &probe(w.as_raw_fd())));
    assert_eq!(recv(&rx).stdout, "clean\n");
    // Nothing but 0, 1 and 2 is open in the child (builtin `[` opens no fd,
    // unlike a redirect, which makes the shell save fds at 10+).
    runner.submit(req(
        2,
        "n=3; while [ $n -lt 256 ]; do [ -e /dev/fd/$n ] && echo $n; n=$((n+1)); done; echo end",
    ));
    assert_eq!(recv(&rx).stdout, "end\n");
    drop((r, w));
}

#[test]
fn exec_cancel_all_kills_and_answers_each_as_dropped() {
    let dir = TempDir::new("cancel");
    let (runner, rx) = runner();
    let mut pidfiles = Vec::new();
    for i in 0..3 {
        let sh = dir.path().join(format!("sh{i}"));
        let gc = dir.path().join(format!("gc{i}"));
        runner.submit(req(
            i,
            &format!(
                "echo $$ > '{}'; sleep 30 & echo $! > '{}'; wait",
                sh.display(),
                gc.display()
            ),
        ));
        pidfiles.push(sh);
        pidfiles.push(gc);
    }
    for i in 0..20 {
        runner.submit(req(100 + i, "sleep 30"));
    }
    let pids: Vec<i32> = pidfiles.iter().map(|p| read_pid(p)).collect();
    runner.cancel_all();
    for pid in pids {
        wait_dead(pid);
    }
    let got = collect(&rx, 23);
    assert!(
        (0..3).chain(100..120).all(|id| got.contains_key(&id)),
        "{got:?}"
    );
    got.values().for_each(assert_dropped);
    assert_silent(&rx, Duration::from_millis(700));

    // The runner keeps working after a cancel.
    runner.submit(req(999, "echo again"));
    assert_eq!(recv(&rx).id, 999);
}

#[test]
fn exec_concurrency_cap() {
    let (runner, rx) = runner();
    let started = Instant::now();
    for id in 0..20 {
        runner.submit(req(id, "sleep 0.4; echo x"));
    }
    let mut ids: Vec<u64> = (0..20)
        .map(|_| recv(&rx))
        .map(|r| {
            assert!(r.ok);
            r.id
        })
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, (0..20).collect::<Vec<_>>());
    assert!(started.elapsed() >= Duration::from_millis(800));
    assert_eq!(runner.peak_running(), 16);
}

#[test]
fn exec_shutdown_kills_running_children() {
    let dir = TempDir::new("shutdown");
    let pidfile = dir.path().join("sh");
    let (runner, rx) = runner();
    runner.submit(req(
        1,
        &format!("echo $$ > '{}'; sleep 30", pidfile.display()),
    ));
    let pid = read_pid(&pidfile);
    runner.shutdown();
    assert!(
        !alive(pid) || {
            wait_dead(pid);
            true
        }
    );
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
}

#[test]
fn exec_rejects_nul_in_command() {
    let (runner, rx) = runner();
    runner.submit(req(1, "echo a\0b"));
    let r = recv(&rx);
    assert!(!r.ok);
    assert!(r.stderr.contains("NUL"), "{r:?}");
}

// --- clock ------------------------------------------------------------------

#[test]
fn format_time_matches_localtime() {
    for t in [0, 86_399, 1_700_000_000, 1_735_689_599, 2_000_000_000] {
        let c = clock::clock_data(t);
        let expected = format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            c.year, c.month, c.day, c.hour, c.minute, c.second
        );
        assert_eq!(
            ProviderManager::format_time(t, "yyyy-MM-dd HH:mm:ss"),
            expected
        );
        // Alternating patterns exercises the cached formatter.
        assert_eq!(ProviderManager::format_time(t, "yyyy"), c.year.to_string());
    }
    // Nov 14 2023 in every time zone.
    assert_eq!(
        ProviderManager::format_time(1_700_000_000, "yyyy-MM"),
        "2023-11"
    );
}

#[test]
fn format_time_from_many_threads() {
    let handles: Vec<_> = (0..8)
        .map(|i| {
            std::thread::spawn(move || {
                for _ in 0..200 {
                    let s = ProviderManager::format_time(1_700_000_000 + i, "yyyy");
                    assert_eq!(s, "2023");
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn clock_data_weekday() {
    // 2023-11-15 12:00:00 UTC is a Wednesday everywhere within UTC±11.
    let c = clock::clock_data(1_700_049_600);
    assert!((2..=4).contains(&c.weekday));
}

fn manager() -> (ProviderManager, Receiver<ProviderEvent>) {
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let mgr = ProviderManager::new(move |e| {
        let _ = tx.lock().unwrap().send(e);
    });
    (mgr, rx)
}

fn now_unix_f64() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
fn clock_second_fires_on_boundaries_and_stops() {
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::ClockSecond]));
    let ProviderEvent::ClockSecond(first) = rx.recv_timeout(Duration::from_millis(100)).unwrap()
    else {
        panic!("expected initial clock event");
    };
    let mut last = first.unix;
    for _ in 0..2 {
        let ProviderEvent::ClockSecond(c) = rx.recv_timeout(Duration::from_millis(1500)).unwrap()
        else {
            panic!("expected clock event");
        };
        let lag = now_unix_f64() - c.unix as f64;
        assert_eq!(c.unix, last + 1);
        assert!((0.0..0.2).contains(&lag), "tick lag {lag}");
        last = c.unix;
    }
    assert_eq!(mgr.snapshot().clock.unix, last);
    mgr.set_active(HashSet::new());
    while rx.try_recv().is_ok() {}
    assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err());
}

#[test]
fn clock_minute_emits_initial_value() {
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::ClockMinute]));
    match rx.recv_timeout(Duration::from_millis(100)).unwrap() {
        ProviderEvent::ClockMinute(c) => {
            assert!((now_unix_f64() - c.unix as f64).abs() < 2.0);
        }
        other => panic!("unexpected {other:?}"),
    }
}

// --- battery / audio / frontmost app (read-only smoke tests) ---------------

#[test]
fn battery_smoke() {
    let lpm = battery::low_power_mode();
    if let Some(b) = battery::read_battery(lpm) {
        assert!((0.0..=100.0).contains(&b.percent));
        assert_eq!(b.low_power_mode, lpm);
    }
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Battery]));
    match rx.recv_timeout(Duration::from_millis(500)).unwrap() {
        ProviderEvent::Battery { low_power_mode, .. } => assert_eq!(low_power_mode, lpm),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn audio_smoke() {
    let device = audio::default_output_device();
    let data = audio::read_device(device);
    if let Some(p) = data.percent {
        assert!(p <= 100);
    } else {
        assert!(!data.settable);
    }
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Audio]));
    match rx.recv_timeout(Duration::from_millis(500)).unwrap() {
        ProviderEvent::Audio(a) => assert_eq!(a, audio::read_default()),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn frontmost_app_smoke() {
    let direct = frontmost_app::read_frontmost();
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::FrontmostApp]));
    match rx.recv_timeout(Duration::from_millis(500)).unwrap() {
        ProviderEvent::FrontmostApp(app) => {
            if let (Some(a), Some(b)) = (&app, &direct) {
                assert!(a.pid > 0 && b.pid > 0);
            }
        }
        other => panic!("unexpected {other:?}"),
    }
}

// --- cpu / memory / disk / gpu ---------------------------------------------

#[test]
fn cpu_first_sample_arrives_quickly_then_stops() {
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Cpu]));
    // Well before a full period: a repeated reading is retried after `CPU_FIRST`.
    let ProviderEvent::Cpu(c) = rx.recv_timeout(Duration::from_millis(1500)).unwrap() else {
        panic!("expected cpu event");
    };
    assert!((0.0..=100.0).contains(&c.percent), "{c:?}");
    assert!((c.user + c.system + c.idle - 100.0).abs() < 0.01, "{c:?}");
    assert!(c.cores > 0);
    assert_eq!(mgr.snapshot().cpu, Some(c));
    mgr.set_active(HashSet::new());
    while rx.try_recv().is_ok() {}
    assert!(rx.recv_timeout(Duration::from_millis(2500)).is_err());
}

#[test]
fn cpu_sampler_measures_a_busy_thread() {
    let mut s = stats::CpuSampler::new();
    // `host_statistics` answers a few times a second per process and repeats
    // its last reading in between, so other tests may leave nothing new yet.
    for _ in 0..10 {
        let until = std::time::Instant::now() + Duration::from_millis(300);
        while std::time::Instant::now() < until {
            std::hint::black_box(0u64);
        }
        if let Some(c) = s.sample() {
            // One spinning thread is at least a share of one core.
            assert!(c.percent > 0.0, "{c:?}");
            return;
        }
    }
    panic!("no new CPU reading in 3s");
}

fn counting_sampler(
    period: Duration,
    soon: Option<Duration>,
    skip_first: bool,
) -> (stats::Sampler, Receiver<ProviderEvent>) {
    let (tx, rx) = mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let mut n = 0u32;
    let mut skip = skip_first;
    let sampler = stats::Sampler::spawn(
        "test-sampler",
        std::sync::Arc::new(move |e| {
            let _ = tx.lock().unwrap().send(e);
        }),
        period,
        soon,
        None,
        move || {
            if std::mem::take(&mut skip) {
                return None;
            }
            n += 1;
            Some(ProviderEvent::Cpu(crate::model::CpuData {
                cores: n,
                ..Default::default()
            }))
        },
    );
    (sampler, rx)
}

#[test]
fn sampler_period_changes_take_effect_at_once() {
    let (s, rx) = counting_sampler(Duration::from_secs(60), None, false);
    assert_silent_event(&rx, Duration::from_millis(200));
    // Already more than 50ms since the start: the next reading comes now.
    s.set_period(Duration::from_millis(50));
    for want in 1..=3 {
        match rx.recv_timeout(Duration::from_millis(500)).unwrap() {
            ProviderEvent::Cpu(c) => assert_eq!(c.cores, want),
            other => panic!("unexpected {other:?}"),
        }
    }
    s.set_period(Duration::from_secs(60));
    while rx.try_recv().is_ok() {}
    assert_silent_event(&rx, Duration::from_millis(300));
    drop(s);
}

#[test]
fn sampler_retries_soon_after_nothing_new() {
    let (_s, rx) = counting_sampler(
        Duration::from_secs(60),
        Some(Duration::from_millis(50)),
        true,
    );
    // The first call (after 50ms) has nothing; the retry 50ms later does.
    match rx.recv_timeout(Duration::from_millis(500)).unwrap() {
        ProviderEvent::Cpu(c) => assert_eq!(c.cores, 1),
        other => panic!("unexpected {other:?}"),
    }
    // Then a full period.
    assert_silent_event(&rx, Duration::from_millis(300));
}

fn assert_silent_event(rx: &Receiver<ProviderEvent>, for_: Duration) {
    match rx.recv_timeout(for_) {
        Err(RecvTimeoutError::Timeout) => {}
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn intervals_reach_running_and_later_samplers() {
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Disk]));
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(100)),
        Ok(ProviderEvent::Disk(_))
    ));
    let iv = crate::model::StatsIntervals {
        disk_ms: 250,
        ..Default::default()
    };
    mgr.set_intervals(iv);
    mgr.set_active(HashSet::from([ProviderKind::Disk, ProviderKind::Memory]));
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(100)),
        Ok(ProviderEvent::Memory(_))
    ));
    drop(mgr);
}

#[test]
fn memory_counts_like_activity_monitor() {
    let m = stats::memory_for_test(100, 10, 20, 5, 40, 16384, 1 << 30);
    assert_eq!(m.app, 90 * 16384);
    assert_eq!(m.wired, 20 * 16384);
    assert_eq!(m.compressed, 5 * 16384);
    assert_eq!(m.cached, 50 * 16384);
    assert_eq!(m.used, 115 * 16384);
    assert_eq!(m.free, (1 << 30) - 115 * 16384);
    assert!((m.percent - 115.0 * 16384.0 / f64::from(1u32 << 30) * 100.0).abs() < 1e-9);
}

#[test]
fn memory_smoke() {
    let m = stats::read_memory_now();
    assert!(m.total > 0);
    assert!(m.used > 0 && m.used <= m.total, "{m:?}");
    assert!((0.0..=100.0).contains(&m.percent));
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Memory]));
    match rx.recv_timeout(Duration::from_millis(100)).unwrap() {
        ProviderEvent::Memory(m) => assert!(m.total > 0),
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn disk_smoke() {
    let d = stats::read_disk().expect("statfs /");
    assert!(d.total > 0 && d.used + d.free == d.total, "{d:?}");
    assert!((0.0..=100.0).contains(&d.percent));
}

#[test]
fn gpu_smoke() {
    let mut r = stats::GpuReader::default();
    if let Some(g) = r.read() {
        assert!((0.0..=100.0).contains(&g.percent), "{g:?}");
        // A second read reuses the cached services.
        assert!(r.read().is_some());
    }
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Gpu]));
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(500)).unwrap(),
        ProviderEvent::Gpu(_)
    ));
}

#[test]
fn loopback_counters_count_local_traffic() {
    use std::io::{Read, Write};
    let (rx0, tx0) = stats::loopback_bytes().expect("lo0 counters");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut c = std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (mut s, _) = l.accept().unwrap();
    // Read while writing: 1MiB is more than the socket buffers hold.
    let reader = std::thread::spawn(move || {
        let mut got = Vec::new();
        s.read_to_end(&mut got).unwrap();
        got.len()
    });
    let data = vec![0u8; 1 << 20];
    c.write_all(&data).unwrap();
    drop(c);
    assert_eq!(reader.join().unwrap(), data.len());
    let (rx1, tx1) = stats::loopback_bytes().unwrap();
    // On loopback every byte sent is also received.
    assert!(
        rx1 - rx0 >= 1 << 20 && tx1 - tx0 >= 1 << 20,
        "{rx0} {rx1} {tx0} {tx1}"
    );
}

#[test]
fn network_rates_are_per_second_and_skip_resets() {
    let t0 = std::time::Instant::now();
    let t1 = t0 + Duration::from_millis(500);
    assert_eq!(
        stats::rates((t0, 1000, 2000), (t1, 1500, 2100)),
        Some((1000.0, 200.0))
    );
    assert_eq!(
        stats::rates((t0, 0, 0), (t0, 10, 10)),
        None,
        "no time passed"
    );
    assert_eq!(
        stats::rates((t0, 1000, 0), (t1, 10, 10)),
        None,
        "received went back"
    );
    assert_eq!(
        stats::rates((t0, 0, 1000), (t1, 10, 10)),
        None,
        "sent went back"
    );
    assert_eq!(
        stats::rates((t1, 0, 0), (t0, 10, 10)),
        None,
        "clock went back"
    );
}

#[test]
fn network_first_rate_arrives_soon_then_stops() {
    let (mut mgr, rx) = manager();
    mgr.set_active(HashSet::from([ProviderKind::Network]));
    // Offline machines get `None` at once; otherwise the first rate after `NETWORK_SOON`.
    let ProviderEvent::Network(n) = rx.recv_timeout(Duration::from_millis(1500)).unwrap() else {
        panic!("expected network event");
    };
    if let Some(n) = &n {
        assert!(!n.interface.is_empty(), "{n:?}");
        assert!(n.up >= 0.0 && n.down >= 0.0, "{n:?}");
        assert!(n.received > 0 || n.sent > 0, "{n:?}");
    }
    assert_eq!(mgr.snapshot().network, n);
    mgr.set_active(HashSet::new());
    while rx.try_recv().is_ok() {}
    assert!(rx.recv_timeout(Duration::from_millis(2500)).is_err());
}

#[test]
fn manager_toggles_providers_lazily() {
    let (mut mgr, rx) = manager();
    assert!(mgr.active().is_empty());
    assert!(rx.try_recv().is_err(), "nothing starts before set_active");

    let all = HashSet::from([
        ProviderKind::ClockSecond,
        ProviderKind::ClockMinute,
        ProviderKind::Battery,
        ProviderKind::Audio,
        ProviderKind::FrontmostApp,
        ProviderKind::Memory,
        ProviderKind::Disk,
        ProviderKind::Gpu,
    ]);
    for _ in 0..5 {
        mgr.set_active(all.clone());
        assert_eq!(mgr.active(), all);
        mgr.set_active(HashSet::from([ProviderKind::Audio]));
        assert_eq!(mgr.active(), HashSet::from([ProviderKind::Audio]));
        mgr.set_active(HashSet::new());
        assert!(mgr.active().is_empty());
    }
    let kinds: HashSet<_> = rx
        .try_iter()
        .map(|e| match e {
            ProviderEvent::ClockSecond(_) => ProviderKind::ClockSecond,
            ProviderEvent::ClockMinute(_) => ProviderKind::ClockMinute,
            ProviderEvent::Battery { .. } => ProviderKind::Battery,
            ProviderEvent::Audio(_) => ProviderKind::Audio,
            ProviderEvent::FrontmostApp(_) => ProviderKind::FrontmostApp,
            ProviderEvent::Cpu(_) => ProviderKind::Cpu,
            ProviderEvent::Memory(_) => ProviderKind::Memory,
            ProviderEvent::Disk(_) => ProviderKind::Disk,
            ProviderEvent::Gpu(_) => ProviderKind::Gpu,
            ProviderEvent::Network(_) => ProviderKind::Network,
        })
        .collect();
    assert_eq!(kinds, all);

    // Re-requesting an already running provider does not restart it.
    mgr.set_active(HashSet::from([ProviderKind::ClockMinute]));
    let _ = rx.recv_timeout(Duration::from_millis(100)).unwrap();
    mgr.set_active(HashSet::from([ProviderKind::ClockMinute]));
    assert!(rx.try_recv().is_err());
    drop(mgr);
}

#[test]
fn handles_cross_threads() {
    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send::<ProviderManager>();
    assert_send_sync::<ExecRunner>();
}
