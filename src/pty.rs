//! PTY process handling: spawn the user's shell and exchange bytes with it.

use std::ffi::CString;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

extern "C" {
    static environ: *mut *mut libc::c_char;
}

pub struct Pty {
    master: libc::c_int,
    child: libc::pid_t,
    closed: AtomicBool,
}

impl Pty {
    /// Spawn `$SHELL` on a new PTY.
    ///
    /// Output is read by the caller through [`Pty::read`], driven by a GLib
    /// file-descriptor watch on [`Pty::master_fd`]; no background thread or
    /// polling timer is needed.
    pub fn spawn(rows: u16, cols: u16) -> io::Result<Self> {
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
        let shell_c =
            CString::new(shell.as_bytes()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
        let arg0 =
            CString::new(shell.as_bytes()).unwrap_or_else(|_| CString::new("/bin/sh").unwrap());
        let fallback = CString::new("/bin/sh").unwrap();

        // Build the child environment before fork so no allocation happens
        // between fork and exec. Inherited environment pointers are copied
        // as-is; TERM/COLORTERM are overridden when missing.
        const TERM: &[u8] = b"TERM=xterm-256color\0";
        const COLORTERM: &[u8] = b"COLORTERM=truecolor\0";
        let mut envp: Vec<*const libc::c_char> = Vec::new();
        let mut has_term = false;
        let mut has_colorterm = false;
        unsafe {
            let mut inherited = environ;
            while !inherited.is_null() && !(*inherited).is_null() {
                let entry = *inherited;
                let bytes = std::ffi::CStr::from_ptr(entry).to_bytes();
                if bytes.starts_with(b"TERM=") {
                    has_term = true;
                } else if bytes.starts_with(b"COLORTERM=") {
                    has_colorterm = true;
                } else {
                    envp.push(entry);
                }
                inherited = inherited.add(1);
            }
        }
        if !has_term {
            envp.push(TERM.as_ptr() as *const libc::c_char);
        }
        if !has_colorterm {
            envp.push(COLORTERM.as_ptr() as *const libc::c_char);
        }
        envp.push(std::ptr::null());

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
            // Only async-signal-safe calls run between fork and exec: strings
            // and the fallback CString were prepared before fork.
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
                // The environment was prepared before fork; execve avoids
                // PATH lookup and heap allocation in the child.
                let argv = [arg0.as_ptr(), std::ptr::null()];
                libc::execve(shell_c.as_ptr(), argv.as_ptr(), envp.as_ptr());

                let fallback_argv = [fallback.as_ptr(), std::ptr::null()];
                libc::execve(fallback.as_ptr(), fallback_argv.as_ptr(), envp.as_ptr());
                libc::_exit(127);
            }
        }

        // Parent
        unsafe {
            libc::close(slave);
            let flags = libc::fcntl(master, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(master, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }

        Ok(Self {
            master,
            child: pid,
            closed: AtomicBool::new(false),
        })
    }

    pub fn master_fd(&self) -> libc::c_int {
        self.master
    }

    /// Read available output from the PTY. Returns `Ok(0)` when the shell side
    /// has closed (including the Linux `EIO` hangup case).
    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(0);
        }
        loop {
            let n = unsafe {
                libc::read(
                    self.master,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                )
            };
            if n >= 0 {
                return Ok(n as usize);
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if err.raw_os_error() == Some(libc::EIO) {
                return Ok(0);
            }
            return Err(err);
        }
    }

    /// Send bytes to the shell.
    pub fn write(&self, data: &[u8]) -> io::Result<()> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "PTY is closed"));
        }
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
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "PTY write returned 0"));
            }
            offset += n as usize;
        }
        Ok(())
    }

    /// Tell the kernel about the new terminal size.
    pub fn resize(&self, rows: u16, cols: u16) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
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
        unsafe {
            libc::kill(-self.child, libc::SIGHUP);
            libc::kill(self.child, libc::SIGHUP);
            // Give the shell a moment to exit, then force it.
            let mut status = 0;
            let mut reaped = false;
            for _ in 0..20 {
                let r = libc::waitpid(self.child, &mut status, libc::WNOHANG);
                if r == self.child {
                    reaped = true;
                    break;
                }
                if r < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if err.raw_os_error() == Some(libc::ECHILD) {
                        reaped = true;
                    }
                    break;
                }
                thread::sleep(std::time::Duration::from_millis(5));
            }
            if !reaped {
                libc::kill(-self.child, libc::SIGKILL);
                libc::kill(self.child, libc::SIGKILL);
                loop {
                    let r = libc::waitpid(self.child, &mut status, 0);
                    if r == self.child {
                        break;
                    }
                    if r < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                    }
                    break;
                }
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
