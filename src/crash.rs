//! Why the app died, kept on this computer (GUI only; nothing is ever sent).
//!
//! Two files in the app's per-user folder:
//! - `crash.log`: panics and fatal errors, newest last, kept under [`MAX_LOG`].
//!   A panic that was caught and survived is only noted here.
//! - `crash.pending`: written only when the process is going down. The next
//!   start shows a notice for it once and removes it.
//!
//! Three things write them: the panic hook, [`report_fatal`] (an error or a
//! panic that reached `main`) and, on Windows, a filter for exceptions nobody
//! handled, such as an access violation inside a graphics driver. A process
//! killed without either (`__fastfail`, out of memory, Task Manager) leaves
//! nothing behind.
//!
//! Panic and error texts can contain the user's paths, so they stay in the
//! log until the user copies them somewhere; they never go into a URL.

use std::any::Any;
use std::cell::RefCell;
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool as Flag, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::core::resume;
use crate::core::types::civil_from_unix;
use crate::i18n::{self, Lang};

/// Where the user can report a crash. Never carries any of the log.
pub const ISSUES_URL: &str = "https://github.com/Cukkoo12/OpenRecover/issues/new";

const LOG_FILE: &str = "crash.log";
const MARKER_FILE: &str = "crash.pending";
/// Fits into a GitHub issue (64 K characters) with room to spare.
const MAX_LOG: usize = 32 * 1024;
const MAX_ENTRY: usize = 4 * 1024;
/// A parser tripping over every block of a damaged disk must not fill the log.
const MAX_PANICS_PER_RUN: usize = 20;
/// A message box taller than the screen hides its buttons.
const MAX_DIALOG_DETAILS: usize = 900;

thread_local! {
    /// The newest panic on this thread, for the one that reaches `main`.
    static LAST_PANIC: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Starts recording: call once, first thing in `main`.
pub fn install() {
    if let Some(store) = Store::user() {
        let _ = store.trim();
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        record_panic(info);
        default_hook(info);
    }));
    watch_hard_crashes();
}

/// Registers the unhandled-exception filter (Windows). Graphics drivers and
/// overlays may put their own in place while the window is created, so this is
/// called again after that.
pub fn watch_hard_crashes() {
    #[cfg(windows)]
    if let Some(store) = Store::user() {
        hard::watch(&store);
    }
}

/// The report of a crash that has not been pointed out yet, as a Markdown code
/// block ready to be pasted. Returns it once per crash.
pub fn take_report() -> Option<String> {
    Store::user()?.take_report()
}

/// What ended the app.
pub enum Fatal<'a> {
    /// `eframe::run_native` returned an error.
    Error(&'a eframe::Error),
    /// A panic unwound out of it.
    Panic(&'a (dyn Any + Send)),
}

/// Logs why the app is closing and tells the user: a message box on Windows
/// (the release build has no console), standard error elsewhere.
pub fn report_fatal(fatal: Fatal<'_>) {
    let graphics = matches!(fatal, Fatal::Error(e) if is_graphics_error(e));
    let cause = match fatal {
        Fatal::Error(e) if graphics => format!("the graphics could not be started: {e}"),
        Fatal::Error(e) => format!("the app stopped with an error: {e}"),
        Fatal::Panic(payload) => {
            let panic = LAST_PANIC
                .try_with(|p| p.borrow().clone())
                .ok()
                .flatten()
                .unwrap_or_else(|| payload_text(payload).to_string());
            format!("the app closed after a {panic}")
        }
    };
    if let Some(store) = Store::user() {
        let _ = store.append(&entry(unix_now(), &format!("FATAL: {cause}")));
        let _ = store.mark_fatal();
    }
    let details = format!("{}\n{}", system_line(), cause);
    let text = dialog_text(i18n::initial_language(), graphics, &details);
    // Not `eprintln!`: it panics when there is nowhere to print to.
    let _ = writeln!(io::stderr(), "{details}\n{ISSUES_URL}");
    #[cfg(windows)]
    hard::show_dialog(&text);
    #[cfg(not(windows))]
    let _ = text;
}

/// Errors that mean OpenGL (the renderer) could not be set up or used.
fn is_graphics_error(error: &eframe::Error) -> bool {
    matches!(
        error,
        eframe::Error::OpenGL(_) | eframe::Error::Glutin(_) | eframe::Error::NoGlutinConfigs(_, _)
    )
}

fn dialog_text(lang: Lang, graphics: bool, details: &str) -> String {
    let what = if graphics {
        lang.crash_dialog_graphics()
    } else {
        lang.crash_dialog_error()
    };
    format!(
        "{what}\n\n{}\n{}\n\n{}",
        lang.crash_dialog_details(),
        clip(details, MAX_DIALOG_DETAILS),
        lang.crash_dialog_question()
    )
}

fn record_panic(info: &PanicHookInfo<'_>) {
    let message = payload_text(info.payload());
    let thread = std::thread::current();
    let at = info.location().map_or_else(String::new, |l| {
        format!(
            " at {}:{}:{}",
            short_source_path(l.file()),
            l.line(),
            l.column()
        )
    });
    let cause = format!(
        "panic on thread '{}'{at}: {message}",
        thread.name().unwrap_or("<unnamed>")
    );
    let _ = LAST_PANIC.try_with(|last| {
        if let Ok(mut last) = last.try_borrow_mut() {
            *last = Some(cause.clone());
        }
    });

    // These end the process right after the hook, without reaching `main`.
    let aborts = is_abort_panic(message);
    static PANICS: AtomicUsize = AtomicUsize::new(0);
    if !aborts && PANICS.fetch_add(1, Ordering::Relaxed) >= MAX_PANICS_PER_RUN {
        return;
    }
    if let Some(store) = Store::user() {
        let fatal = if aborts { "FATAL: " } else { "" };
        let _ = store.append(&entry(unix_now(), &format!("{fatal}{cause}")));
        if aborts {
            let _ = store.mark_fatal();
        }
    }
}

fn is_abort_panic(message: &str) -> bool {
    message.starts_with("panic in a function that cannot unwind")
        || message.starts_with("panic in a destructor during cleanup")
}

fn payload_text(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(no message)")
}

/// Panic locations inside dependencies carry the build machine's home folder.
fn short_source_path(file: &str) -> &str {
    for registry in ["registry\\src\\", "registry/src/"] {
        if let Some(start) = file.find(registry) {
            let rest = &file[start + registry.len()..];
            if let Some(slash) = rest.find(['\\', '/']) {
                return &rest[slash + 1..];
            }
        }
    }
    file
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn clip(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// `OpenRecover <version> | <operating system> <architecture>`.
fn system_line() -> &'static str {
    static LINE: OnceLock<String> = OnceLock::new();
    LINE.get_or_init(|| {
        format!(
            "OpenRecover {} | {} {}",
            env!("CARGO_PKG_VERSION"),
            os_version(),
            std::env::consts::ARCH
        )
    })
}

#[cfg(windows)]
fn os_version() -> String {
    hard::os_version()
}

#[cfg(not(windows))]
fn os_version() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|name| name.trim_matches('"').to_string())
        })
        .unwrap_or_else(|| std::env::consts::OS.to_string())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// One log entry: a `== time | version | system` line, then the cause.
fn entry(unix: i64, cause: &str) -> String {
    let (y, mo, d, h, mi, s) = civil_from_unix(unix);
    let head = format!(
        "== {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC | {}\n",
        system_line()
    );
    let cause = clip(cause, MAX_ENTRY.saturating_sub(head.len() + 1));
    format!("{head}{cause}\n")
}

/// The newest part of `log` that fits in `max` bytes, starting at an entry.
fn trim_log(log: &str, max: usize) -> &str {
    if log.len() <= max {
        return log;
    }
    let mut start = log.len() - max;
    while !log.is_char_boundary(start) {
        start += 1;
    }
    let tail = &log[start..];
    match tail.find("\n== ") {
        Some(i) => &tail[i + 1..],
        None => tail,
    }
}

/// Set once a scan source shares the app folder's volume. Writing there could
/// overwrite the deleted files being recovered, so entries wait in memory
/// until the app closes.
struct Hold {
    on: Flag,
    pending: Mutex<String>,
}

impl Hold {
    const fn new() -> Self {
        Self {
            on: Flag::new(false),
            pending: Mutex::new(String::new()),
        }
    }

    fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }
}

static HOLD: Hold = Hold::new();

/// Stops every write to the app folder for the rest of this run.
pub fn protect_app_dir() {
    HOLD.on.store(true, Ordering::SeqCst);
}

/// Whether [`protect_app_dir`] was called.
pub fn app_dir_protected() -> bool {
    HOLD.is_on()
}

/// Writes what was held back; call when the app is closing.
pub fn flush_held() {
    if let Some(store) = Store::user() {
        let _ = store.flush();
    }
}

/// The folder holding the log and the marker.
struct Store {
    dir: PathBuf,
    hold: &'static Hold,
}

impl Store {
    /// The app's per-user folder, the one scan checkpoints live in.
    fn user() -> Option<Self> {
        resume::app_dir().map(|dir| Self { dir, hold: &HOLD })
    }

    fn log_path(&self) -> PathBuf {
        self.dir.join(LOG_FILE)
    }

    fn marker_path(&self) -> PathBuf {
        self.dir.join(MARKER_FILE)
    }

    fn read_log(&self) -> String {
        std::fs::read(self.log_path())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    }

    /// Written beside the log and renamed over it, so a crash in the middle
    /// never leaves half a file.
    fn write_log(&self, text: &str) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join("crash.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, self.log_path())
    }

    fn append(&self, entry: &str) -> io::Result<()> {
        static LOCK: Mutex<()> = Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        if self.hold.is_on() {
            let mut held = self
                .hold
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            held.push_str(entry);
            let kept = trim_log(&held, MAX_LOG).to_string();
            *held = kept;
            return Ok(());
        }
        let mut log = self.read_log();
        log.push_str(entry);
        self.write_log(trim_log(&log, MAX_LOG))
    }

    /// Appends the held entries. Only for when the app is closing.
    fn flush(&self) -> io::Result<()> {
        let held = std::mem::take(
            &mut *self
                .hold
                .pending
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if held.is_empty() {
            return Ok(());
        }
        let mut log = self.read_log();
        log.push_str(&held);
        self.write_log(trim_log(&log, MAX_LOG))
    }

    /// The exception filter only appends; the size is brought back here.
    fn trim(&self) -> io::Result<()> {
        if self.hold.is_on() {
            return Ok(());
        }
        let log = self.read_log();
        if log.len() > MAX_LOG {
            self.write_log(trim_log(&log, MAX_LOG))?;
        }
        Ok(())
    }

    fn mark_fatal(&self) -> io::Result<()> {
        if self.hold.is_on() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.marker_path(), b"1")
    }

    fn take_report(&self) -> Option<String> {
        // A marker that cannot be removed would come back on every start.
        std::fs::remove_file(self.marker_path()).ok()?;
        let log = self.read_log();
        let body = match log.trim_end() {
            "" => system_line(),
            text => text,
        };
        Some(format!("```\n{body}\n```\n"))
    }
}

/// The Windows parts: the exception filter and the message box.
#[cfg(windows)]
mod hard {
    use std::ffi::c_void;
    use std::fmt::{self, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;

    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::Foundation::{
        CloseHandle, EXCEPTION_ACCESS_VIOLATION, GENERIC_WRITE, INVALID_HANDLE_VALUE, SYSTEMTIME,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, CREATE_ALWAYS, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_ALWAYS,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    };
    use windows_sys::Win32::System::Memory::{VirtualQuery, MEMORY_BASIC_INFORMATION};
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::SystemInformation::{GetSystemTime, OSVERSIONINFOW};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONERROR, MB_SETFOREGROUND, MB_TASKMODAL, MB_YESNO,
        SW_SHOWNORMAL,
    };

    use super::{system_line, Store, ISSUES_URL};

    /// Everything the filter needs, made ready while the process is healthy.
    struct Prepared {
        log: Vec<u16>,
        marker: Vec<u16>,
        system: &'static str,
        main_thread: u32,
    }

    static PREPARED: OnceLock<Prepared> = OnceLock::new();

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn wide_path(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub(super) fn watch(store: &Store) {
        // The filter cannot create folders.
        let _ = std::fs::create_dir_all(&store.dir);
        PREPARED.get_or_init(|| Prepared {
            log: wide_path(&store.log_path()),
            marker: wide_path(&store.marker_path()),
            system: system_line(),
            // SAFETY: takes no arguments.
            main_thread: unsafe { GetCurrentThreadId() },
        });
        // SAFETY: `filter` has the required signature and lives as long as the process.
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    /// Text built in a fixed buffer: after a crash the heap may be unusable.
    /// What does not fit is dropped.
    pub(super) struct Line {
        buf: [u8; 1024],
        len: usize,
    }

    impl Line {
        pub(super) fn new() -> Self {
            Self {
                buf: [0; 1024],
                len: 0,
            }
        }

        pub(super) fn as_bytes(&self) -> &[u8] {
            &self.buf[..self.len]
        }
    }

    impl Write for Line {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            let mut n = s.len().min(self.buf.len() - self.len);
            while !s.is_char_boundary(n) {
                n -= 1;
            }
            self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
            self.len += n;
            Ok(())
        }
    }

    /// Appends the exception to the log and marks the crash, then lets Windows
    /// carry on as if this filter were not there (Windows Error Reporting
    /// still records it). Only plain system calls: no allocation, no locks.
    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        static ENTERED: AtomicBool = AtomicBool::new(false);
        if !ENTERED.swap(true, Ordering::SeqCst) {
            if let Some(prepared) = PREPARED.get() {
                // SAFETY: Windows passes a valid exception to the filter.
                unsafe { record(prepared, info) };
            }
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    unsafe fn record(prepared: &Prepared, info: *const EXCEPTION_POINTERS) {
        if info.is_null() || unsafe { (*info).ExceptionRecord.is_null() } {
            return;
        }
        let exception = unsafe { &*(*info).ExceptionRecord };

        let mut t: SYSTEMTIME = unsafe { std::mem::zeroed() };
        unsafe { GetSystemTime(&mut t) };
        let mut line = Line::new();
        let _ = write!(
            line,
            "== {:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC | {}\nFATAL: unhandled exception 0x{:08X}",
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            prepared.system,
            exception.ExceptionCode as u32,
        );
        if exception.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && exception.NumberParameters >= 2
        {
            let kind = match exception.ExceptionInformation[0] {
                0 => "reading",
                1 => "writing",
                _ => "executing",
            };
            let _ = write!(
                line,
                " (access violation {kind} 0x{:X})",
                exception.ExceptionInformation[1]
            );
        }

        let address: *const c_void = exception.ExceptionAddress;
        // The file name only: asked from the memory manager, which unlike the
        // module functions does not need the loader lock.
        let mut path = [0u16; 512];
        let len = unsafe {
            K32GetMappedFileNameW(
                GetCurrentProcess(),
                address,
                path.as_mut_ptr(),
                path.len() as u32,
            )
        } as usize;
        let _ = line.write_str(" in ");
        if len > 0 && len <= path.len() {
            let name = path[..len]
                .rsplit(|&c| c == u16::from(b'\\'))
                .next()
                .unwrap_or_default();
            for c in char::decode_utf16(name.iter().copied()) {
                let _ = line.write_char(c.unwrap_or('?'));
            }
            let mut region: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
            if unsafe { VirtualQuery(address, &mut region, size) } != 0 {
                let offset = (address as usize).wrapping_sub(region.AllocationBase as usize);
                let _ = write!(line, "+0x{offset:X}");
            }
        } else {
            let _ = write!(line, "unknown module at 0x{:X}", address as usize);
        }
        let thread = unsafe { GetCurrentThreadId() };
        if thread == prepared.main_thread {
            let _ = line.write_str(" on the main thread\n");
        } else {
            let _ = writeln!(line, " on thread {thread}");
        }

        // The dialog still shows the cause; the disk being recovered stays untouched.
        if super::app_dir_protected() {
            return;
        }
        unsafe {
            write_file(
                &prepared.log,
                FILE_APPEND_DATA,
                OPEN_ALWAYS,
                line.as_bytes(),
            );
            write_file(&prepared.marker, GENERIC_WRITE, CREATE_ALWAYS, b"1");
        }
    }

    unsafe fn write_file(path: &[u16], access: u32, disposition: u32, bytes: &[u8]) {
        let file = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                null(),
                disposition,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if file == INVALID_HANDLE_VALUE {
            return;
        }
        let mut written = 0u32;
        unsafe {
            WriteFile(
                file,
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                null_mut(),
            );
            CloseHandle(file);
        }
    }

    /// `GetVersionEx` reports Windows 8 to programs without a manifest.
    pub(super) fn os_version() -> String {
        let mut v: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        v.dwOSVersionInfoSize = std::mem::size_of::<OSVERSIONINFOW>() as u32;
        // SAFETY: `v` is a properly sized OSVERSIONINFOW.
        if unsafe { RtlGetVersion(&mut v) } < 0 {
            return "Windows".to_string();
        }
        format!(
            "Windows {}.{}.{}",
            v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber
        )
    }

    /// The error box; "Yes" opens the issues page. Ctrl+C copies its text.
    pub(super) fn show_dialog(text: &str) {
        let (text, caption) = (wide(text), wide("OpenRecover"));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        let answer = unsafe {
            MessageBoxW(
                null_mut(),
                text.as_ptr(),
                caption.as_ptr(),
                MB_YESNO | MB_ICONERROR | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TASKMODAL,
            )
        };
        if answer == IDYES {
            open_issues_page();
        }
    }

    fn open_issues_page() {
        let (verb, url) = (wide("open"), wide(ISSUES_URL));
        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        // The process exits right after this: finish the launch before returning.
        info.fMask = SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = url.as_ptr();
        info.nShow = SW_SHOWNORMAL;
        // SAFETY: `info` is filled in and its strings outlive the call.
        unsafe { ShellExecuteExW(&mut info) };
    }
}

/// Debug builds only: `OPENRECOVER_CRASH_TEST=gl` pretends the renderer failed.
#[cfg(debug_assertions)]
pub fn debug_startup_error() -> Option<eframe::Error> {
    (std::env::var("OPENRECOVER_CRASH_TEST").ok()? == "gl").then(|| {
        eframe::Error::OpenGL(eframe::egui_glow::PainterError::from(
            "test: egui_glow requires opengl 2.0+.".to_string(),
        ))
    })
}

/// Debug builds only: breaks the app on purpose once the window is up.
/// `OPENRECOVER_CRASH_TEST` = `panic` (on the UI thread), `survived` (caught
/// and background-thread panics), `abort` (a panic that cannot unwind) or
/// `crash` (access violation).
#[cfg(debug_assertions)]
pub fn debug_trigger(ctx: &eframe::egui::Context) {
    let Ok(kind) = std::env::var("OPENRECOVER_CRASH_TEST") else {
        return;
    };
    ctx.request_repaint();
    if ctx.cumulative_frame_nr() != 3 {
        return;
    }
    match kind.as_str() {
        "panic" => panic!("test: panic on the UI thread"),
        "survived" => {
            let _ = std::panic::catch_unwind(|| panic!("test: caught panic"));
            let _ = std::thread::Builder::new()
                .name("crash-test".to_string())
                .spawn(|| panic!("test: panic on a background thread"))
                .map(std::thread::JoinHandle::join);
        }
        "abort" => {
            extern "C" fn cannot_unwind() {
                panic!("test: panic that cannot unwind");
            }
            cannot_unwind();
        }
        // SAFETY: none, this is the point. Address 16 is never mapped.
        "crash" => unsafe { std::ptr::without_provenance_mut::<u8>(16).write_volatile(1) },
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> Store {
        let dir =
            std::env::temp_dir().join(format!("openrecover-crash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Store {
            dir,
            hold: Box::leak(Box::new(Hold::new())),
        }
    }

    #[test]
    fn a_protected_app_folder_is_not_written_until_the_app_closes() {
        let store = temp_store("held");
        store.hold.on.store(true, Ordering::SeqCst);
        store.append("== one\nFATAL: boom\n").unwrap();
        store.mark_fatal().unwrap();
        store.trim().unwrap();
        assert!(!store.dir.exists(), "nothing may be written while held");
        store.flush().unwrap();
        assert!(store.read_log().contains("boom"));
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn entries_say_when_what_and_where() {
        let e = entry(1_700_000_000, "FATAL: boom");
        let mut lines = e.lines();
        let head = lines.next().unwrap();
        assert!(head.starts_with("== 2023-11-14 22:13:20 UTC | OpenRecover "));
        assert!(head.contains(env!("CARGO_PKG_VERSION")), "{head}");
        assert!(head.ends_with(std::env::consts::ARCH), "{head}");
        assert_eq!(lines.next(), Some("FATAL: boom"));
        assert!(e.ends_with('\n'));
        #[cfg(windows)]
        assert!(head.contains("| Windows 1"), "{head}");
    }

    #[test]
    fn a_huge_cause_is_cut_between_characters() {
        let e = entry(0, &"ğ".repeat(MAX_ENTRY));
        assert!(e.len() <= MAX_ENTRY, "{}", e.len());
        assert!(e.ends_with("ğ\n"));
    }

    #[test]
    fn the_log_stays_bounded_and_keeps_the_newest_entries() {
        let store = temp_store("bounded");
        for i in 0..200 {
            let cause = format!("entry {i} {}", "п".repeat(300));
            store.append(&entry(i, &cause)).unwrap();
        }
        let log = store.read_log();
        assert!(log.len() <= MAX_LOG, "{}", log.len());
        assert!(log.len() > MAX_LOG - 2 * 1024, "{}", log.len());
        assert!(log.starts_with("== "), "a cut entry was kept");
        assert!(log.contains("entry 199 "));
        assert!(!log.contains("entry 0 "));
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn a_log_grown_by_the_exception_filter_is_trimmed() {
        let store = temp_store("trim");
        std::fs::create_dir_all(&store.dir).unwrap();
        std::fs::write(store.log_path(), "== x\ny\n".repeat(10_000)).unwrap();
        store.trim().unwrap();
        let log = store.read_log();
        assert!(log.len() <= MAX_LOG && log.starts_with("== x\n"));
        // Without any entry header the newest bytes stay.
        assert_eq!(trim_log("abcdef", 3), "def");
        assert_eq!(trim_log("aжb", 2), "b");
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn a_survived_panic_does_not_raise_the_notice() {
        let store = temp_store("survived");
        assert_eq!(store.take_report(), None);
        store
            .append(&entry(1, "panic on thread 'x': caught"))
            .unwrap();
        assert_eq!(store.take_report(), None);
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn a_fatal_crash_is_reported_once() {
        let store = temp_store("once");
        store.append(&entry(1, "panic: earlier")).unwrap();
        store.append(&entry(2, "FATAL: boom")).unwrap();
        store.mark_fatal().unwrap();
        let report = store.take_report().unwrap();
        assert!(report.starts_with("```\n== ") && report.ends_with("\n```\n"));
        assert!(report.contains("panic: earlier") && report.contains("FATAL: boom"));
        assert_eq!(store.take_report(), None);
        // The log itself stays; the next crash is reported again.
        store.mark_fatal().unwrap();
        assert!(store.take_report().is_some());
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn a_marker_without_a_log_still_gives_a_report() {
        let store = temp_store("nolog");
        store.mark_fatal().unwrap();
        let report = store.take_report().unwrap();
        assert!(report.contains(env!("CARGO_PKG_VERSION")), "{report}");
        let _ = std::fs::remove_dir_all(&store.dir);
    }

    #[test]
    fn only_panics_that_end_the_process_count_as_aborts() {
        assert!(is_abort_panic("panic in a function that cannot unwind"));
        assert!(is_abort_panic("panic in a destructor during cleanup"));
        assert!(!is_abort_panic("index out of bounds"));
    }

    #[test]
    fn dependency_paths_lose_the_build_machines_folders() {
        assert_eq!(
            short_source_path(
                r"C:\Users\someone\.cargo\registry\src\index.crates.io-1\winit-0.30.13\src\a.rs"
            ),
            r"winit-0.30.13\src\a.rs"
        );
        assert_eq!(
            short_source_path("/home/x/.cargo/registry/src/index.crates.io-1/egui-0.37.0/src/b.rs"),
            "egui-0.37.0/src/b.rs"
        );
        assert_eq!(short_source_path("src/ui/app.rs"), "src/ui/app.rs");
    }

    #[test]
    fn the_dialog_names_opengl_only_for_renderer_errors() {
        let gl = eframe::Error::OpenGL(eframe::egui_glow::PainterError::from("x".to_string()));
        let other = eframe::Error::AppCreation("x".into());
        assert!(is_graphics_error(&gl));
        assert!(!is_graphics_error(&other));
        for lang in Lang::ALL {
            let text = dialog_text(lang, true, "DETAIL_A");
            assert!(text.contains("OpenGL 2.0"), "{lang:?}: {text}");
            assert!(text.contains("DETAIL_A") && text.contains("GitHub"));
            let text = dialog_text(lang, false, &"é".repeat(5_000));
            assert!(!text.contains("OpenGL"), "{lang:?}: {text}");
            assert!(text.len() < 2_000, "{lang:?}: {}", text.len());
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_filters_buffer_drops_what_does_not_fit() {
        use std::fmt::Write;
        let mut line = hard::Line::new();
        write!(line, "a{}", "ж".repeat(2_000)).unwrap();
        let text = std::str::from_utf8(line.as_bytes()).unwrap();
        assert!(text.len() <= 1024 && text.starts_with("aж"));
    }
}
