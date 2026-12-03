//! Windows: links open through ShellExecute; macOS-only features say why they
//! are not here instead of pretending.

use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY, SW_SHOWNORMAL};

/// Why the scroll & mouse engine is missing on this OS (the UI shows it in place).
pub const MOUSE_ENGINE_REASON: &str = "Scroll and mouse tuning is not available on Windows.";

/// Turning the laptop keyboard off has no safe Windows equivalent here (no
/// per-device switch without a kernel driver), so only "restore" succeeds, and
/// restoring when nothing was changed is a no-op.
pub fn set_builtin_keyboard(disabled: bool) -> Result<(), String> {
    if disabled {
        Err("Turning off the laptop keyboard is not available on Windows.".into())
    } else {
        Ok(())
    }
}

/// Nothing switches the laptop keyboard off on Windows (see `set_builtin_keyboard`).
pub fn builtin_keyboard_muted() -> Option<bool> {
    Some(false)
}

/// Exporting rules for another remapper is a Mac-only feature.
pub fn install_karabiner_rules(_title: &str, _json: &str) -> Result<String, String> {
    Err("Exporting rules for another remapper is not available on Windows.".into())
}

/// Windows has no Accessibility grant to ask for; the scroll engine is absent
/// instead (see `MOUSE_ENGINE_REASON`).
pub fn accessibility_trusted() -> bool {
    true
}

pub fn open_accessibility_settings() -> Result<(), String> {
    Err("There is no Accessibility setting to open on Windows.".into())
}

// ── One running copy ────────────────────────────────────────────────────────
// Windows starts a new process for every launch (Start menu, the sign-in entry, the
// installer's "run now"). Named objects in the session's own namespace tell the copies apart
// per signed-in user: the first holds the mutex until it exits, later ones signal the event.

const INSTANCE_MUTEX: &str = "Local\\com.ultimatekeyboards.app.instance";
const INSTANCE_SHOW_EVENT: &str = "Local\\com.ultimatekeyboards.app.show";
/// A copy that is quitting, or restarting itself after an update, lets go within this time.
const INSTANCE_HANDOVER_MS: u32 = 1500;
const INSTANCE_QUIT_EVENT: &str = "Local\\com.ultimatekeyboards.app.quitting";
/// A copy that has said it is quitting gets this long to finish: it first turns remapping off
/// and lets go of its keyboards.
const INSTANCE_QUIT_WAIT_MS: u32 = 10_000;
/// The right to wait on a kernel object: all `OpenEventW` needs to learn that one exists.
const SYNCHRONIZE: u32 = 0x0010_0000;

/// The names the copies of one app meet under. Tests use names of their own.
struct InstanceNames<'a> {
    mutex: &'a str,
    show: &'a str,
    quitting: &'a str,
}

/// A kernel handle this process keeps until it exits. Handles belong to the process, so any
/// thread may use one.
#[derive(Clone, Copy)]
struct Kept(HANDLE);
// SAFETY: see above; the handle is never closed while another thread can still use it.
unsafe impl Send for Kept {}
unsafe impl Sync for Kept {}

enum Claim {
    /// This thread now holds the claim. `show` is signalled by every later launch.
    Held { mutex: Kept, show: Kept },
    /// Another copy is running (and was asked to show its window, if that was wanted).
    Taken,
    /// Windows would not say. Running a second copy beats running none.
    Unknown,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask to be the one running copy. The claim belongs to the calling thread and lasts until
/// that thread ends, so the app asks from its main thread.
fn claim_instance(names: &InstanceNames, show_running_copy: bool, handover_ms: u32, quit_wait_ms: u32) -> Claim {
    let (mutex_name, event_name, quit_name) = (wide(names.mutex), wide(names.show), wide(names.quitting));
    // SAFETY: the names are NUL-terminated and outlive the calls; null attributes are allowed.
    unsafe {
        // The event exists before the mutex is claimed, so a launch that finds the mutex taken
        // always finds the event to signal. A signal sent before anyone waits is kept.
        let show = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
        if show.is_null() {
            return Claim::Unknown;
        }
        let mutex = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());
        let existed = GetLastError() == ERROR_ALREADY_EXISTS;
        if mutex.is_null() {
            CloseHandle(show);
            return Claim::Unknown;
        }
        if !existed {
            return Claim::Held { mutex: Kept(mutex), show: Kept(show) };
        }
        let mut asked = false;
        loop {
            // A copy that is quitting is not asked to show itself, and gets the time to finish.
            let leaving = is_quitting(&quit_name);
            if show_running_copy && !leaving && !asked {
                // Only the process the user just started may pass the foreground on.
                AllowSetForegroundWindow(ASFW_ANY);
                SetEvent(show);
                asked = true;
            }
            // Take over from a copy that is on its way out; a healthy one keeps the mutex.
            match WaitForSingleObject(mutex, if leaving { quit_wait_ms } else { handover_ms }) {
                WAIT_OBJECT_0 | WAIT_ABANDONED => return Claim::Held { mutex: Kept(mutex), show: Kept(show) },
                // It began to quit while this launch waited: wait for it after all.
                _ if !leaving && is_quitting(&quit_name) => continue,
                _ => {
                    CloseHandle(mutex);
                    CloseHandle(show);
                    return Claim::Taken;
                }
            }
        }
    }
}

/// Whether the running copy has said that it is quitting (`mark_quitting`).
fn is_quitting(name: &[u16]) -> bool {
    // SAFETY: the name is NUL-terminated and outlives the call.
    unsafe {
        let mark = OpenEventW(SYNCHRONIZE, 0, name.as_ptr());
        if mark.is_null() {
            return false;
        }
        CloseHandle(mark);
        true
    }
}

/// Say that this copy is quitting. The mark lasts until the returned handle is closed, which
/// for the app is when its process ends.
fn mark_quitting(name: &str) -> Option<Kept> {
    let name = wide(name);
    // SAFETY: the name is NUL-terminated and outlives the call; null attributes are allowed.
    let mark = unsafe { CreateEventW(std::ptr::null(), 1, 1, name.as_ptr()) };
    (!mark.is_null()).then_some(Kept(mark))
}


/// The claim's two handles, kept open until the process exits: the mutex marks this copy as the
/// running one, the event is how later launches reach it.
static CLAIMED: OnceLock<(Kept, Kept)> = OnceLock::new();

/// `false` when another copy of the app already runs for this user: the caller should leave.
/// `show_running_copy` asks that copy to bring its window forward first.
pub fn claim_single_instance(show_running_copy: bool) -> bool {
    // A development build runs beside the installed app.
    if cfg!(debug_assertions) {
        return true;
    }
    let names = InstanceNames { mutex: INSTANCE_MUTEX, show: INSTANCE_SHOW_EVENT, quitting: INSTANCE_QUIT_EVENT };
    match claim_instance(&names, show_running_copy, INSTANCE_HANDOVER_MS, INSTANCE_QUIT_WAIT_MS) {
        Claim::Held { mutex, show } => {
            let _ = CLAIMED.set((mutex, show));
            true
        }
        Claim::Taken => false,
        Claim::Unknown => true,
    }
}

/// Call `show` every time a later launch asks this copy to come forward.
pub fn on_second_launch(show: impl Fn() + Send + 'static) {
    let Some(&(_, event)) = CLAIMED.get() else { return };
    let _ = std::thread::Builder::new().name("second-launch".into()).spawn(move || {
        let event: Kept = event;
        // SAFETY: the handle stays open for the life of the process. The wait sleeps until a
        // launch signals; it costs nothing in between.
        while unsafe { WaitForSingleObject(event.0, INFINITE) } == WAIT_OBJECT_0 {
            show();
        }
    });
}

/// The mark that tells later launches this copy is quitting, kept until the process ends.
static QUITTING: OnceLock<Option<Kept>> = OnceLock::new();

/// Call once the app is certain to quit. A launch that arrives while the quit is still under
/// way then waits for it and takes over, where it used to give up and leave no copy running.
pub fn announce_quit() {
    if CLAIMED.get().is_some() {
        QUITTING.get_or_init(|| mark_quitting(INSTANCE_QUIT_EVENT));
    }
}

/// A tool the app started, together with whatever that tool starts in turn. Git for Windows
/// starts the real `git.exe` from a small launcher, and `git push` runs `git-remote-https` or
/// `ssh`. A Windows job holds them all, so they can be stopped at once. A null handle means
/// Windows refused the job: then only the tool itself can be stopped, as before.
pub struct ToolFamily(HANDLE);

impl ToolFamily {
    /// Call before the tool is started. Windows needs nothing here.
    pub fn prepare(_cmd: &mut std::process::Command) {}

    /// Call right after the tool is started.
    pub fn of(tool: &std::process::Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: null attributes and name are allowed; the tool's handle is open while `tool` lives.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() && AssignProcessToJobObject(job, tool.as_raw_handle() as HANDLE) == 0 {
                CloseHandle(job);
                return ToolFamily(std::ptr::null_mut());
            }
            ToolFamily(job)
        }
    }

    /// Stop the tool and everything it started, and collect the tool.
    pub fn stop(&self, tool: &mut std::process::Child) {
        if !self.0.is_null() {
            // SAFETY: the job handle is open until this value is dropped.
            unsafe { TerminateJobObject(self.0, 1) };
        }
        let _ = tool.kill();
        let _ = tool.wait();
    }
}

impl Drop for ToolFamily {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: closed once. Closing the handle stops nothing: the job lives on until the
            // processes in it have ended.
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub(super) fn open_url_os(url: &str) -> Result<(), String> {
    let verb = wide("open");
    let target = wide(url);
    // SAFETY: both buffers are NUL-terminated and outlive the call; null
    // parameters and directory are allowed by ShellExecuteW.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    // Values above 32 mean success.
    if code > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open the link (ShellExecute code {code})"))
    }
}

#[cfg(test)]
mod windows_instance_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::WAIT_TIMEOUT;

    /// Names of their own for each test, so tests cannot meet each other or the installed app.
    #[derive(Clone)]
    struct TestNames {
        mutex: String,
        show: String,
        quitting: String,
    }

    impl TestNames {
        fn new(tag: &str) -> Self {
            let pid = std::process::id();
            let name = |what: &str| format!("Local\\uk-test-{tag}-{pid}-{what}");
            Self { mutex: name("instance"), show: name("show"), quitting: name("quitting") }
        }

        fn claim(&self, show_running_copy: bool, handover_ms: u32, quit_wait_ms: u32) -> Claim {
            let names = InstanceNames { mutex: &self.mutex, show: &self.show, quitting: &self.quitting };
            claim_instance(&names, show_running_copy, handover_ms, quit_wait_ms)
        }
    }

    /// The running copy: holds the claim on a thread that stays alive, as the app's main thread
    /// does, until `exit`. With `quitting` it has said that it is on its way out.
    struct RunningCopy {
        thread: std::thread::JoinHandle<()>,
        quit: mpsc::Sender<()>,
        mutex: Kept,
        show: Kept,
        mark: Option<Kept>,
    }

    fn running_copy(names: &TestNames, quitting: bool) -> RunningCopy {
        let (held_tx, held_rx) = mpsc::channel();
        let (quit, quit_rx) = mpsc::channel::<()>();
        let names = names.clone();
        let thread = std::thread::spawn(move || {
            let Claim::Held { mutex, show } = names.claim(true, 50, 50) else {
                panic!("the first launch holds the claim")
            };
            let mark = quitting.then(|| mark_quitting(&names.quitting).expect("the quitting mark can be made"));
            held_tx.send((mutex, show, mark)).unwrap();
            // Ends without releasing: what a process that exits leaves behind.
            let _ = quit_rx.recv();
        });
        let (mutex, show, mark) = held_rx.recv().unwrap();
        RunningCopy { thread, quit, mutex, show, mark }
    }

    impl RunningCopy {
        /// The copy's process ends: its thread goes and its handles are closed.
        fn exit(self) {
            self.quit.send(()).unwrap();
            self.thread.join().unwrap();
            unsafe {
                CloseHandle(self.mutex.0);
                CloseHandle(self.show.0);
                if let Some(mark) = self.mark {
                    CloseHandle(mark.0);
                }
            }
        }
    }

    /// A later launch by the user, on a thread of its own: whether it became the running copy,
    /// and how long it took to know.
    fn launch(names: &TestNames, handover_ms: u32, quit_wait_ms: u32) -> std::thread::JoinHandle<(bool, Duration)> {
        let names = names.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            (matches!(names.claim(true, handover_ms, quit_wait_ms), Claim::Held { .. }), started.elapsed())
        })
    }

    /// A second launch used to start a whole second app: another tray icon and another
    /// heartbeat on the same keyboard service.
    #[test]
    fn a_second_launch_asks_the_running_copy_to_show_itself_and_leaves() {
        let names = TestNames::new("second");
        let first = running_copy(&names, false);
        // The sign-in entry firing while the app already runs must not raise its window.
        assert!(matches!(names.claim(false, 50, 50), Claim::Taken));
        assert_eq!(unsafe { WaitForSingleObject(first.show.0, 0) }, WAIT_TIMEOUT, "a background launch stays quiet");
        // A launch by the user does.
        assert!(matches!(names.claim(true, 50, 50), Claim::Taken));
        assert_eq!(unsafe { WaitForSingleObject(first.show.0, 2000) }, WAIT_OBJECT_0, "the running copy is asked to show itself");
        first.exit();
    }

    /// Restarting after an update starts the new copy while the old one is still closing.
    #[test]
    fn a_launch_takes_over_from_a_copy_that_is_on_its_way_out() {
        let names = TestNames::new("handover");
        let first = running_copy(&names, false);
        let next = launch(&names, 10_000, 10_000);
        std::thread::sleep(Duration::from_millis(100));
        first.exit();
        assert!(next.join().unwrap().0, "the next launch becomes the running copy");
    }

    /// Quitting turns remapping off and closes the keyboards first, which can outlast the short
    /// hand-over wait. A launch in that time gave up, and then no copy was running at all.
    #[test]
    fn a_launch_waits_for_a_copy_that_says_it_is_quitting() {
        let names = TestNames::new("quitting");
        let first = running_copy(&names, true);
        let next = launch(&names, 100, 20_000);
        // Still busy quitting, for longer than a launch waits for a healthy copy.
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(unsafe { WaitForSingleObject(first.show.0, 0) }, WAIT_TIMEOUT, "a copy that is quitting is not asked to show itself");
        first.exit();
        let (held, waited) = next.join().unwrap();
        assert!(held, "the launch becomes the running copy once the old one is gone");
        assert!(waited >= Duration::from_millis(500), "it waited past the short hand-over time");
    }
}

#[cfg(test)]
mod windows_tool_tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::JobObjects::{
        JobObjectBasicAccountingInformation, QueryInformationJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };

    /// (processes that were ever in the job, processes still running in it)
    fn counts(family: &ToolFamily) -> (u32, u32) {
        let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        let answered = unsafe {
            QueryInformationJobObject(
                family.0,
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of_val(&info) as u32,
                std::ptr::null_mut(),
            )
        };
        assert_ne!(answered, 0, "the job answers");
        (info.TotalProcesses, info.ActiveProcesses)
    }

    fn until(limit: Duration, mut met: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            if met() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stopping `git` used to end only the launcher Git for Windows installs; the real git it
    /// had started kept running, with the app's output pipes open.
    #[test]
    fn stopping_a_tool_stops_what_it_started() {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let mut cmd = Command::new(std::path::PathBuf::from(root).join("System32").join("cmd.exe"));
        ToolFamily::prepare(&mut cmd);
        // cmd starts PING.EXE as a process of its own and waits for it.
        let mut tool = cmd
            .args(["/c", "ping -n 30 127.0.0.1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let family = ToolFamily::of(&tool);
        assert!(!family.0.is_null(), "Windows gave the tool a job");
        assert!(until(Duration::from_secs(20), || counts(&family).0 >= 2), "what the tool starts joins its job");
        family.stop(&mut tool);
        assert!(until(Duration::from_secs(10), || counts(&family).1 == 0), "nothing of the tool is left running");
    }
}
