//! Cache locks retain their lifetime through the open file, including on Android where std's locks are unsupported.
use std::fs::File;
use std::io;

/// Holds a shared or exclusive lock until the file is closed.
pub fn lock(file: &File, shared: bool) -> io::Result<()> {
    // Rust's std file locks do not implement Android, although Bionic provides flock.
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        loop {
            if unsafe { libc::flock(file.as_raw_fd(), if shared { libc::LOCK_SH } else { libc::LOCK_EX }) } == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        if shared { file.lock_shared() } else { file.lock() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn shared_holders_delay_exclusive_writer_until_both_close() {
        let path = std::env::temp_dir().join(format!("chestnut-cache-lock-{}", std::process::id()));
        let open = || File::options().read(true).write(true).create(true).truncate(false).open(&path).unwrap();
        let first = open();
        let second = open();
        lock(&first, true).unwrap();
        lock(&second, true).unwrap();
        let writer = open();
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            tx.send(false).unwrap();
            lock(&writer, false).unwrap();
            tx.send(true).unwrap();
        });
        assert!(!rx.recv().unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(first);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(second);
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap());
        thread.join().unwrap();
        std::fs::remove_file(path).unwrap();
    }
}
