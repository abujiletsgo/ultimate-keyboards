//! Windows only: the real service binary on a real named pipe. CI runs these on windows-latest
//! and windows-11-arm; nothing here can run on the Mac.
#![cfg(windows)]

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[link(name = "kernel32")]
extern "system" {
    fn QueryProcessCycleTime(process: *mut core::ffi::c_void, cycles: *mut u64) -> i32;
    fn GetProcessHandleCount(process: *mut core::ffi::c_void, count: *mut u32) -> i32;
}

/// The service on a throwaway pipe (`--test-pipe`): the same threads as the installed one, but
/// it never hooks keys and saves nothing. Stopped however the test ends, so a failed assertion
/// cannot leave it running.
struct TestService {
    child: Child,
    pipe: String,
}

impl Drop for TestService {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl TestService {
    /// `UK_SERVICE_UNDER_TEST` points the same tests at another build of the service.
    fn start(tag: &str) -> Self {
        let suffix = format!("{tag}-{}", std::process::id());
        let exe = std::env::var_os("UK_SERVICE_UNDER_TEST")
            .unwrap_or_else(|| env!("CARGO_BIN_EXE_ultimate-keyboards-remapper-win").into());
        let child = Command::new(exe)
            .args(["--test-pipe", &suffix])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the service");
        Self { child, pipe: format!(r"\\.\pipe\ultimatekeyboards-remapper-test-{suffix}") }
    }

    /// A connection to the service, waiting up to 10 s for it to open its pipe.
    fn connect(&self) -> File {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match OpenOptions::new().read(true).write(true).open(&self.pipe) {
                Ok(pipe) => return pipe,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                Err(e) => panic!("pipe never opened: {e}"),
            }
        }
    }

    /// One request on a connection of its own, as the app sends them, and the service's reply.
    fn ask(&self, command: &str) -> serde_json::Value {
        let mut pipe = self.connect();
        writeln!(pipe, "{{\"version\":1,\"command\":\"{command}\"}}").expect("send");
        let mut line = String::new();
        BufReader::new(&pipe).read_line(&mut line).expect("reply");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("reply is not JSON ({e}): {line}"))
    }

    /// CPU cycles all of its threads have used since it started.
    fn cycles(&self) -> u64 {
        let mut cycles = 0;
        let ok = unsafe { QueryProcessCycleTime(self.child.as_raw_handle().cast(), &mut cycles) };
        assert_ne!(ok, 0, "cannot read the service's CPU cycles: {}", std::io::Error::last_os_error());
        cycles
    }

    /// Handles it holds open right now, once the last request has been cleared away.
    fn handles(&self) -> u32 {
        std::thread::sleep(Duration::from_millis(500));
        let mut count = 0;
        let ok = unsafe { GetProcessHandleCount(self.child.as_raw_handle().cast(), &mut count) };
        assert_ne!(ok, 0, "cannot count the service's handles: {}", std::io::Error::last_os_error());
        count
    }
}

/// B-7: a client running as the same user must be authorized to change remapping. The service
/// once checked identity before reading the request, which Windows refuses
/// (ERROR_CANNOT_IMPERSONATE), so every change, the app's included, was turned away.
#[test]
fn same_user_client_is_authorized_over_the_real_pipe() {
    let service = TestService::start("auth");
    // `disable` is a change: it needs authorization but works in the synthetic test service.
    let reply = service.ask("disable");
    assert_eq!(reply["ok"], true, "same-user change refused: {reply}");
}

/// A second of an idle service may cost this many CPU cycles. Measured on the hosted runners on
/// 2026-12-03 with this test: 0 in every second for this service, x64 and ARM64; 2.1 to 2.8
/// million in every second for the one that polled (commit 13aa702).
const IDLE_CYCLES_A_SECOND: u64 = 50_000;

/// IDLE-2: with remapping off and nobody connected the service has nothing to do and must not
/// run. Its worker, watchdog and hook thread used to wake on fixed timers, 18 times a second in
/// all, for as long as the user was signed in.
#[test]
fn an_idle_service_does_not_run() {
    let service = TestService::start("idle");
    assert_eq!(service.ask("status")["ok"], true);
    // Start-up and the closed connection settle first.
    std::thread::sleep(Duration::from_secs(1));
    // The quietest of five seconds: a stray system message may cost one of them, polling costs
    // every one.
    let mut seconds = Vec::new();
    let mut before = service.cycles();
    for _ in 0..5 {
        std::thread::sleep(Duration::from_secs(1));
        let now = service.cycles();
        seconds.push(now - before);
        before = now;
    }
    let quietest = seconds.iter().copied().min().unwrap_or(u64::MAX);
    println!("idle service: CPU cycles in each of five seconds {seconds:?}, quietest {quietest}");
    assert!(
        quietest <= IDLE_CYCLES_A_SECOND,
        "an idle service used {quietest} CPU cycles in its quietest second (limit {IDLE_CYCLES_A_SECOND}): something in it polls"
    );
}

/// Every request is a connection of its own: a pipe instance, an event and a thread. None may
/// outlive it, or the service grows with every status check the app sends (one every 3 seconds
/// while the app is open).
#[test]
fn requests_leave_no_handles_behind() {
    let service = TestService::start("handles");
    // What the service opens once, on its first requests, is open after these.
    for _ in 0..20 {
        assert_eq!(service.ask("status")["ok"], true);
    }
    let before = service.handles();
    for _ in 0..300 {
        assert_eq!(service.ask("status")["ok"], true);
    }
    let after = service.handles();
    println!("service handles: {before} before 300 requests, {after} after");
    assert!(after <= before + 3, "the service holds {after} handles after 300 requests and held {before} before: a request leaves something open");
}
