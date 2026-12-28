//! Stopping what a terminal started. Closing a pseudoterminal only hangs up
//! the shell, and a dev server that ignores that keeps its port. Here every
//! program a shell started is asked to finish, then made to.
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    thread::JoinHandle,
    time::Duration,
};

/// How long programs get to finish on their own. Quitting waits this long at
/// most, and only when something does not stop when asked.
const GRACE: Duration = Duration::from_secs(3);

/// Shells that are running, by process id.
static SHELLS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
/// Shells being stopped in the background; quitting waits for them.
static STOPPING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The process id of the shell on `pty`.
pub fn shell_id(pty: &alacritty_terminal::tty::Pty) -> Option<u32> {
    #[cfg(unix)]
    return Some(pty.child().id());
    #[cfg(windows)]
    return pty.child_watcher().pid().map(|pid| pid.get());
}

/// Remember a shell, so that quitting stops it.
pub fn track(shell: u32) {
    lock(&SHELLS).push(shell);
}

/// The shell ended by itself; its process id may now belong to anyone.
pub fn forget(shell: u32) {
    lock(&SHELLS).retain(|pid| *pid != shell);
}

/// Stop a shell and everything it started without blocking, then run `done`.
/// The terminal must be read until then: a program with unread output cannot
/// exit.
pub fn stop(shell: u32, done: impl FnOnce() + Send + 'static) {
    {
        let mut shells = lock(&SHELLS);
        let Some(ix) = shells.iter().position(|pid| *pid == shell) else {
            drop(shells);
            return done();
        };
        shells.swap_remove(ix);
    }
    let thread = std::thread::spawn(move || {
        terminate(&[shell], GRACE);
        done();
    });
    let mut stopping = lock(&STOPPING);
    stopping.retain(|thread| !thread.is_finished());
    stopping.push(thread);
}

/// Stop every shell and wait for them. Called as the app quits.
pub fn stop_all() {
    let shells = std::mem::take(&mut *lock(&SHELLS));
    if !shells.is_empty() {
        terminate(&shells, GRACE);
    }
    for thread in std::mem::take(&mut *lock(&STOPPING)) {
        let _ = thread.join();
    }
}

#[cfg(unix)]
fn terminate(shells: &[u32], grace: Duration) {
    use rustix::process::{Pid, Signal, kill_process};
    use std::time::Instant;

    let signal = |pid: u32, signal: Signal| {
        i32::try_from(pid)
            .ok()
            .and_then(Pid::from_raw)
            .map(|pid| kill_process(pid, signal))
    };
    // Programs running as another user (sudo) cannot be signalled. They are
    // hung up by the system when their shell goes, so do not wait for them.
    let mut denied = Vec::new();
    let started = Instant::now();
    let wait = |denied: &[u32], with_shells: bool| {
        loop {
            let left = members(shells)
                .into_iter()
                .any(|pid| !denied.contains(&pid) && (with_shells || !shells.contains(&pid)));
            if !left || started.elapsed() >= grace {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    };

    // Hold the shells still, or `build; serve` would move on to `serve` as
    // soon as `build` stops.
    for shell in shells {
        signal(*shell, Signal::STOP);
    }
    let mut asked = false;
    for pid in members(shells) {
        if !shells.contains(&pid) {
            if signal(pid, Signal::TERM) == Some(Err(rustix::io::Errno::PERM)) {
                denied.push(pid);
            }
            // A suspended job only sees the request once it continues.
            signal(pid, Signal::CONT);
            asked = true;
        }
    }
    if asked {
        wait(&denied, false);
    }
    // Shells ignore TERM; a hangup lets them save their history and leave.
    for shell in shells {
        signal(*shell, Signal::HUP);
        signal(*shell, Signal::CONT);
    }
    wait(&denied, true);
    // Look again after each round: a program may have started another, and a
    // port is only free once its owner is really gone.
    for _ in 0..40 {
        let left = members(shells);
        if left.iter().all(|pid| denied.contains(pid)) {
            return;
        }
        for pid in left {
            signal(pid, Signal::KILL);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Every live process in the shells' sessions or descended from them. Each
/// shell leads its own session, which background jobs stay in even after the
/// program that started them is gone.
#[cfg(unix)]
fn members(shells: &[u32]) -> Vec<u32> {
    let processes = processes();
    let belongs = |pid: u32| {
        if processes
            .get(&pid)
            .and_then(|process| process.session)
            .is_some_and(|session| shells.contains(&session))
        {
            return true;
        }
        let mut ancestor = pid;
        // Bounded, since the list is not read in one instant.
        for _ in 0..64 {
            if shells.contains(&ancestor) {
                return true;
            }
            match processes.get(&ancestor) {
                Some(process) if process.parent > 1 => ancestor = process.parent,
                _ => return false,
            }
        }
        false
    };
    processes
        .keys()
        .copied()
        .filter(|pid| belongs(*pid))
        .collect()
}

#[cfg(unix)]
struct Process {
    parent: u32,
    session: Option<u32>,
}

/// Every process by its id, without the ones that have already ended.
///
/// The session comes from `stat`, not from rustix's `getsid`: kernel threads
/// are in session 0, which a rustix `Pid` cannot hold, so asking panics.
#[cfg(target_os = "linux")]
fn processes() -> std::collections::HashMap<u32, Process> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Default::default();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read(entry.path().join("stat")).ok()?;
            let stat = String::from_utf8_lossy(&stat);
            // `pid (name) state parent group session ...`, where the name may
            // hold anything.
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
            let state = fields.next()?;
            let parent = fields.next()?.parse().ok()?;
            let session = fields.nth(1)?.parse().ok();
            (!matches!(state, "Z" | "X")).then_some((pid, Process { parent, session }))
        })
        .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn processes() -> std::collections::HashMap<u32, Process> {
    use rustix::process::{Pid, getsid};

    let session = |pid: u32| {
        let pid = Pid::from_raw(i32::try_from(pid).ok()?)?;
        u32::try_from(getsid(Some(pid)).ok()?.as_raw_nonzero().get()).ok()
    };
    let Ok(output) = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,ppid=,stat="])
        .output()
    else {
        return Default::default();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let parent = fields.next()?.parse().ok()?;
            let ended = fields.next()?.starts_with('Z');
            (!ended).then(|| {
                let session = session(pid);
                (pid, Process { parent, session })
            })
        })
        .collect()
}

/// Windows has no request to finish that a console program must hear, so end
/// the whole tree. Closing the pseudoconsole ends anything still attached.
#[cfg(windows)]
fn terminate(shells: &[u32], _grace: Duration) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let taskkill = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| r"C:\Windows".into())
        .join(r"System32\taskkill.exe");
    let mut command = std::process::Command::new(taskkill);
    command.args(["/T", "/F"]).creation_flags(CREATE_NO_WINDOW);
    for shell in shells {
        command.args(["/PID", &shell.to_string()]);
    }
    let _ = command.output();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        net::{TcpListener, TcpStream},
        path::Path,
        time::Instant,
    };

    use alacritty_terminal::{
        event::{VoidListener, WindowSize},
        event_loop::{EventLoop, EventLoopSender, Msg},
        sync::FairMutex,
        term::{Config, Term, test::TermSize},
        tty,
    };

    const PORT_FILE: &str = "MODO_TEST_PORT_FILE";

    /// Not a test: the server the tests below run in a terminal.
    #[test]
    #[ignore = "run by the other tests"]
    fn serve() {
        let Some(file) = std::env::var_os(PORT_FILE) else {
            return;
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let partial = Path::new(&file).with_extension("partial");
        std::fs::write(&partial, port.to_string()).unwrap();
        std::fs::rename(partial, file).unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }

    /// Run `script` in a shell on a real pseudoterminal, with `{serve}`
    /// standing for the server. Returns once the server is listening.
    fn start(script: &str) -> (u32, EventLoopSender, u16) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("port");
        let exe = std::env::current_exe().unwrap();
        let serve = format!(
            "\"{}\" --ignored --exact processes::tests::serve",
            exe.display()
        );
        let script = script.replace("{serve}", &serve);
        let shell = if cfg!(windows) {
            let bat = dir.path().join("run.bat");
            std::fs::write(&bat, script).unwrap();
            tty::Shell::new(
                "cmd.exe".into(),
                vec!["/c".into(), bat.display().to_string()],
            )
        } else {
            tty::Shell::new("/bin/sh".into(), vec!["-c".into(), script])
        };
        let options = tty::Options {
            shell: Some(shell),
            env: [(PORT_FILE.to_owned(), file.display().to_string())].into(),
            ..Default::default()
        };
        let size = WindowSize {
            num_lines: 24,
            num_cols: 80,
            cell_width: 8,
            cell_height: 16,
        };
        let pty = tty::new(&options, size, 0).unwrap();
        let pid = shell_id(&pty).unwrap();
        let term = Term::new(Config::default(), &TermSize::new(80, 24), VoidListener);
        let term = std::sync::Arc::new(FairMutex::new(term));
        let event_loop = EventLoop::new(term, VoidListener, pty, true, false).unwrap();
        let sender = event_loop.channel();
        event_loop.spawn();
        let started = Instant::now();
        let port = loop {
            if let Ok(port) = std::fs::read_to_string(&file) {
                break port.parse().unwrap();
            }
            assert!(started.elapsed() < Duration::from_secs(30), "no server");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(listening(port));
        (pid, sender, port)
    }

    fn listening(port: u16) -> bool {
        TcpStream::connect(("127.0.0.1", port)).is_ok()
    }

    fn assert_frees_its_port(script: &str) {
        let (shell, sender, port) = start(script);
        track(shell);
        let (tx, rx) = std::sync::mpsc::channel();
        stop(shell, move || {
            let _ = sender.send(Msg::Shutdown);
            let _ = tx.send(());
        });
        rx.recv_timeout(GRACE * 4).expect("stopping finishes");
        assert!(!listening(port), "the port is free again: {script}");
    }

    #[test]
    fn a_server_started_in_a_terminal_frees_its_port() {
        assert_frees_its_port("{serve}\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_ignores_requests_to_stop_is_ended() {
        assert_frees_its_port("trap '' HUP TERM INT; {serve}; true");
    }

    #[cfg(unix)]
    #[test]
    fn a_background_server_frees_its_port() {
        // Its parent is gone, so only the session still ties it to the shell.
        assert_frees_its_port("(trap '' HUP; {serve} &); sleep 60");
    }
}
