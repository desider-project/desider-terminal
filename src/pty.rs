//! PTY process handling: spawn the user's shell and exchange bytes with it.

use std::ffi::CString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;

pub enum PtyEvent {
    Data(Vec<u8>),
    Exit,
}

pub struct Pty {
    master: libc::c_int,
    child: libc::pid_t,
    stop: Arc<AtomicBool>,
    closed: AtomicBool,
}

impl Pty {
    /// Spawn `$SHELL` on a new PTY and start the reader thread.
    pub fn spawn(rows: u16, cols: u16) -> io::Result<(Self, Receiver<PtyEvent>)> {
        let mut master = -1;
        let mut slave = -1;
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };

        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &ws,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }

        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
        let shell_c = CString::new(shell.as_bytes()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
        let arg0 = CString::new(shell.as_bytes()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());

        let pid = unsafe { libc::fork() };
        if pid < 0 {
            let err = io::Error::last_os_error();
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            return Err(err);
        }

        if pid == 0 {
            // Child: become session leader, make the slave our controlling tty.
            unsafe {
                libc::close(master);
                libc::setsid();
                libc::ioctl(slave, libc::TIOCSCTTY as _, 0);
                libc::dup2(slave, 0);
                libc::dup2(slave, 1);
                libc::dup2(slave, 2);
                if slave > 2 {
                    libc::close(slave);
                }
                libc::signal(libc::SIGPIPE, libc::SIG_DFL);
                libc::signal(libc::SIGCHLD, libc::SIG_DFL);
                setenv("TERM", "xterm-256color");
                setenv("COLORTERM", "truecolor");

                let argv = [arg0.as_ptr(), std::ptr::null()];
                libc::execvp(shell_c.as_ptr(), argv.as_ptr());

                // Last resort if exec failed.
                let fallback = CString::new("/bin/sh").unwrap();
                let fallback_argv = [fallback.as_ptr(), std::ptr::null()];
                libc::execvp(fallback.as_ptr(), fallback_argv.as_ptr());
                libc::_exit(127);
            }
        }

        // Parent
        unsafe {
            libc::close(slave);
            let flags = libc::fcntl(master, libc::F_GETFD);
            libc::fcntl(master, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }

        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let reader_stop = stop.clone();
        thread::Builder::new()
            .name("desider-pty-reader".into())
            .spawn(move || {
                let mut buf = [0u8; 8192];
                loop {
                    if reader_stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let mut pfd = libc::pollfd {
                        fd: master,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    let ready = unsafe { libc::poll(&mut pfd, 1, 100) };
                    if ready < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        break;
                    }
                    if ready == 0 {
                        continue;
                    }
                    if pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) == 0 {
                        continue;
                    }
                    let n = unsafe {
                        libc::read(master, buf.as_mut_ptr() as *mut libc::c_void, buf.len())
                    };
                    if n > 0 {
                        if tx.send(PtyEvent::Data(buf[..n as usize].to_vec())).is_err() {
                            break;
                        }
                    } else if n == 0 {
                        break;
                    } else {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted
                            || err.kind() == io::ErrorKind::WouldBlock
                        {
                            continue;
                        }
                        break;
                    }
                }
                let _ = tx.send(PtyEvent::Exit);
            })
            .inspect_err(|_| {
                unsafe { libc::close(master) };
            })?;

        Ok((
            Self {
                master,
                child: pid,
                stop,
                closed: AtomicBool::new(false),
            },
            rx,
        ))
    }

    /// Send bytes to the shell.
    pub fn write(&self, data: &[u8]) -> io::Result<()> {
        let mut offset = 0;
        while offset < data.len() {
            let n = unsafe {
                libc::write(
                    self.master,
                    data[offset..].as_ptr() as *const libc::c_void,
                    data.len() - offset,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            offset += n as usize;
        }
        Ok(())
    }

    /// Tell the kernel about the new terminal size.
    pub fn resize(&self, rows: u16, cols: u16) {
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(self.master, libc::TIOCSWINSZ, &ws);
        }
    }

    /// Stop the shell and release the PTY. Idempotent.
    pub fn shutdown(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stop.store(true, Ordering::Relaxed);
        unsafe {
            libc::kill(-self.child, libc::SIGHUP);
            libc::kill(self.child, libc::SIGHUP);
            // Give the shell a moment to exit, then force it.
            let mut status = 0;
            let mut reaped = false;
            for _ in 0..20 {
                let r = libc::waitpid(self.child, &mut status, libc::WNOHANG);
                if r == self.child || r < 0 {
                    reaped = true;
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            if !reaped {
                libc::kill(-self.child, libc::SIGKILL);
                libc::kill(self.child, libc::SIGKILL);
                libc::waitpid(self.child, &mut status, 0);
            }
            libc::close(self.master);
        }
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn setenv(key: &str, value: &str) {
    if let (Ok(k), Ok(v)) = (CString::new(key), CString::new(value)) {
        unsafe {
            libc::setenv(k.as_ptr(), v.as_ptr(), 1);
        }
    }
}
