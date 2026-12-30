//! Event-driven watching for `daypress bar` on Linux using `inotify` + `poll`.

#[cfg(target_os = "linux")]
mod linux {
    use chrono::{Local, NaiveTime, TimeZone};
    use daypress_core::lamp::STALE_FROM_HOUR;
    use std::collections::{BTreeMap, HashSet};
    use std::ffi::{CString, OsStr, OsString};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    const WATCH_MASK: u32 = libc::IN_CLOSE_WRITE
        | libc::IN_MODIFY
        | libc::IN_ATTRIB
        | libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;

    const WATCH_LOST_MASK: u32 =
        libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED | libc::IN_UNMOUNT;

    const REWATCH_ENTRY_MASK: u32 =
        libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_DELETE | libc::IN_MOVED_FROM;

    const MODIFY_SETTLE_MS: i32 = 50;
    const MIN_TIMEOUT_MS: i32 = 1_000;
    const MAX_TIMEOUT_MS: i32 = 3_600_000;

    #[repr(align(4))]
    struct AlignedBuf([u8; 4096]);

    #[derive(Default)]
    struct WatchTarget {
        /// Filenames watched directly in this directory.
        direct: HashSet<OsString>,
        /// Child names watched in an existing ancestor when the target parent does not exist yet.
        ancestor: HashSet<OsString>,
    }

    pub enum WaitEvent {
        StdoutClosed,
        Timeout,
        Changed {
            rewatch: bool,
        },
        /// The daemon at the other end of the watched connection ended.
        DaemonGone,
    }

    pub struct InotifyWatcher {
        fd: OwnedFd,
        watches: BTreeMap<i32, WatchTarget>,
    }

    fn nearest_watch_entry(path: &Path) -> Option<(PathBuf, OsString, bool)> {
        let mut child = path.file_name()?.to_os_string();
        let mut parent = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let mut is_ancestor = false;
        loop {
            if parent.is_dir() {
                return Some((parent.to_path_buf(), child, is_ancestor));
            }
            let next_child = parent.file_name()?;
            let next_parent = parent.parent()?;
            child = next_child.to_os_string();
            parent = if next_parent.as_os_str().is_empty() { Path::new(".") } else { next_parent };
            is_ancestor = true;
        }
    }

    fn record_target(map: &mut BTreeMap<PathBuf, WatchTarget>, file: &Path) {
        if let Some((dir, name, is_ancestor)) = nearest_watch_entry(file) {
            let entry = map.entry(dir).or_default();
            if is_ancestor {
                entry.ancestor.insert(name);
            } else {
                entry.direct.insert(name);
            }
        }
    }

    fn collect_watch_targets(files: &[PathBuf]) -> BTreeMap<PathBuf, WatchTarget> {
        let mut map = BTreeMap::new();
        for p in files {
            record_target(&mut map, p);
            if let Ok(target) = std::fs::canonicalize(p)
                && target != *p
            {
                record_target(&mut map, &target);
            } else if let Ok(link) = std::fs::read_link(p) {
                let resolved = if link.is_absolute() {
                    link
                } else {
                    p.parent().unwrap_or(Path::new(".")).join(link)
                };
                if resolved != *p {
                    record_target(&mut map, &resolved);
                }
            }
        }
        map
    }

    impl InotifyWatcher {
        /// `None` when any of `files` could not be watched (the user's inotify
        /// limit is used up): a watcher deaf to one of them would show old news.
        pub fn new(files: &[PathBuf]) -> Option<Self> {
            // SAFETY: inotify_init1 takes flag bits and returns a new fd or -1.
            let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            if raw < 0 {
                return None;
            }
            // SAFETY: raw is a valid, freshly owned file descriptor.
            let fd = unsafe { OwnedFd::from_raw_fd(raw) };
            let mut watches = BTreeMap::new();
            for (dir, target) in collect_watch_targets(files) {
                let Ok(c_path) = CString::new(dir.as_os_str().as_bytes()) else {
                    continue;
                };
                // SAFETY: fd is open and c_path is NUL-terminated.
                let wd =
                    unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c_path.as_ptr(), WATCH_MASK) };
                if wd < 0 {
                    return None;
                }
                watches
                    .entry(wd)
                    .and_modify(|existing: &mut WatchTarget| {
                        existing.direct.extend(target.direct.iter().cloned());
                        existing.ancestor.extend(target.ancestor.iter().cloned());
                    })
                    .or_insert(target);
            }
            Some(Self { fd, watches })
        }

        /// Wait for a change, for `daemon` (a held connection) to end, or for
        /// stdout's reader to leave.
        pub fn wait(&self, timeout_ms: i32, daemon: Option<RawFd>) -> WaitEvent {
            self.wait_on(timeout_ms, libc::STDOUT_FILENO, daemon)
        }

        #[cfg(test)]
        pub(crate) fn wait_with_out_fd(&self, timeout_ms: i32, out_fd: RawFd) -> WaitEvent {
            self.wait_on(timeout_ms, out_fd, None)
        }

        pub(crate) fn wait_on(
            &self,
            timeout_ms: i32,
            out_fd: RawFd,
            daemon: Option<RawFd>,
        ) -> WaitEvent {
            let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
            loop {
                let remaining_ms = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32;
                let mut fds = [
                    libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: out_fd, events: 0, revents: 0 },
                    // poll skips a negative fd.
                    libc::pollfd { fd: daemon.unwrap_or(-1), events: libc::POLLIN, revents: 0 },
                ];
                // SAFETY: fds points to three valid pollfd entries.
                let rc = unsafe {
                    libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, remaining_ms)
                };
                if rc < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return WaitEvent::StdoutClosed;
                }
                if fds[1].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                    return WaitEvent::StdoutClosed;
                }
                if rc == 0 {
                    return WaitEvent::Timeout;
                }
                if fds[2].revents != 0 {
                    return WaitEvent::DaemonGone;
                }
                if fds[0].revents & libc::POLLIN != 0 {
                    let (dirty, rewatch, only_modify) = self.drain_events();
                    if dirty {
                        if only_modify && !rewatch {
                            if let Some(ev) = self.settle_modify(out_fd) {
                                return ev;
                            }
                            return WaitEvent::Changed { rewatch: false };
                        }
                        return WaitEvent::Changed { rewatch };
                    }
                }
                if fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return WaitEvent::Changed { rewatch: true };
                }
                if remaining_ms == 0 || Instant::now() >= deadline {
                    return WaitEvent::Timeout;
                }
            }
        }

        fn settle_modify(&self, out_fd: RawFd) -> Option<WaitEvent> {
            let deadline = Instant::now() + Duration::from_millis(MODIFY_SETTLE_MS as u64);
            let mut rewatch = false;
            loop {
                let remaining_ms = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32;
                let mut fds = [
                    libc::pollfd { fd: self.fd.as_raw_fd(), events: libc::POLLIN, revents: 0 },
                    libc::pollfd { fd: out_fd, events: 0, revents: 0 },
                ];
                // SAFETY: fds points to two valid pollfd entries.
                let rc = unsafe {
                    libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, remaining_ms)
                };
                if rc < 0 {
                    if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return Some(WaitEvent::StdoutClosed);
                }
                if fds[1].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                    return Some(WaitEvent::StdoutClosed);
                }
                if rc == 0 {
                    return Some(WaitEvent::Changed { rewatch });
                }
                if fds[0].revents & libc::POLLIN != 0 {
                    let (dirty, more_rewatch, only_modify) = self.drain_events();
                    rewatch |= more_rewatch;
                    if dirty && (rewatch || !only_modify) {
                        return Some(WaitEvent::Changed { rewatch });
                    }
                }
                if fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                    return Some(WaitEvent::Changed { rewatch: true });
                }
                if remaining_ms == 0 || Instant::now() >= deadline {
                    return Some(WaitEvent::Changed { rewatch });
                }
            }
        }

        fn drain_events(&self) -> (bool, bool, bool) {
            let mut buf = AlignedBuf([0u8; 4096]);
            let mut dirty = false;
            let mut rewatch = false;
            let mut saw_non_modify = false;
            let header_size = std::mem::size_of::<libc::inotify_event>();

            loop {
                // SAFETY: fd is open and buf.0 is writable for buf.0.len() bytes.
                let n = unsafe {
                    libc::read(
                        self.fd.as_raw_fd(),
                        buf.0.as_mut_ptr().cast::<libc::c_void>(),
                        buf.0.len(),
                    )
                };
                if n < 0 {
                    let err = std::io::Error::last_os_error().raw_os_error();
                    if err == Some(libc::EINTR) {
                        continue;
                    }
                    break;
                }
                if n == 0 {
                    break;
                }
                let len = n as usize;
                let mut offset = 0;
                while offset + header_size <= len {
                    // SAFETY: offset + header_size <= len within buf.0.
                    let ev = unsafe {
                        std::ptr::read_unaligned(
                            buf.0.as_ptr().add(offset).cast::<libc::inotify_event>(),
                        )
                    };
                    let name_len = ev.len as usize;
                    let next =
                        match offset.checked_add(header_size).and_then(|o| o.checked_add(name_len))
                        {
                            Some(end) if end <= len => end,
                            _ => break,
                        };
                    let name_bytes = &buf.0[offset + header_size..next];
                    let trimmed = name_bytes.split(|&b| b == 0).next().unwrap_or(&[]);
                    let name = OsStr::from_bytes(trimmed);
                    offset = next;

                    if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                        dirty = true;
                        rewatch = true;
                        saw_non_modify = true;
                        continue;
                    }
                    if ev.mask & WATCH_LOST_MASK != 0 {
                        dirty = true;
                        rewatch = true;
                        saw_non_modify = true;
                        continue;
                    }
                    let Some(target) = self.watches.get(&ev.wd) else {
                        continue;
                    };
                    if name.is_empty() {
                        continue;
                    }
                    if target.ancestor.contains(name) {
                        dirty = true;
                        rewatch = true;
                        saw_non_modify = true;
                    } else if target.direct.contains(name) {
                        dirty = true;
                        if ev.mask & REWATCH_ENTRY_MASK != 0 {
                            rewatch = true;
                        }
                        if ev.mask & !libc::IN_MODIFY != 0 {
                            saw_non_modify = true;
                        }
                    }
                }
            }
            (dirty, rewatch, dirty && !saw_non_modify)
        }
    }

    /// How long until the lamp may change on its own: at midday, when
    /// yesterday's plate turns stale, or at midnight. An hour at most, since
    /// this clock stops while the machine sleeps.
    pub fn ms_until_next_check() -> i32 {
        let now = Local::now();
        let today = now.date_naive();
        let at = |day: chrono::NaiveDate, hour: u32| {
            let naive = day.and_time(NaiveTime::from_hms_opt(hour, 0, 1).expect("valid time"));
            Local.from_local_datetime(&naive).earliest()
        };
        let next = [at(today, STALE_FROM_HOUR), today.succ_opt().and_then(|d| at(d, 0))]
            .into_iter()
            .flatten()
            .map(|t| (t - now).num_milliseconds())
            .filter(|ms| *ms > 0)
            .min()
            .unwrap_or(60_000);
        next.clamp(i64::from(MIN_TIMEOUT_MS), i64::from(MAX_TIMEOUT_MS)) as i32
    }
}

#[cfg(target_os = "linux")]
pub use linux::{InotifyWatcher, WaitEvent, ms_until_next_check};

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::fd::OwnedFd;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "daypress-barwatch-{label}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn pipe() -> (OwnedFd, OwnedFd) {
        use std::os::fd::FromRawFd;
        let mut fds = [0; 2];
        // SAFETY: pipe writes two valid fds into fds.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: both fds are freshly allocated.
        unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) }
    }

    #[test]
    fn watches_atomic_rename_and_ignores_unrelated_files() {
        use std::os::fd::AsRawFd;
        let dir = TempDir::new("rename");
        let target = dir.0.join("state.json");
        let tmp = dir.0.join(".state.json.tmp");
        let other = dir.0.join("other.txt");
        let (_rd, wr) = pipe();

        let watcher = InotifyWatcher::new(std::slice::from_ref(&target)).unwrap();

        std::fs::write(&other, "ignore").unwrap();
        assert!(matches!(watcher.wait_with_out_fd(80, wr.as_raw_fd()), WaitEvent::Timeout));

        std::fs::write(&tmp, "data").unwrap();
        std::fs::rename(&tmp, &target).unwrap();
        assert!(matches!(
            watcher.wait_with_out_fd(500, wr.as_raw_fd()),
            WaitEvent::Changed { rewatch: true }
        ));
    }

    #[test]
    fn watches_symlink_target_and_recreated_parent_dir() {
        use std::os::fd::AsRawFd;
        let dir = TempDir::new("symlink-parent");
        let real_dir = dir.0.join("real");
        let link_dir = dir.0.join("link");
        let missing_parent = dir.0.join("later/sub");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::create_dir_all(&link_dir).unwrap();

        let real_file = real_dir.join("config.toml");
        std::fs::write(&real_file, "a = 1\n").unwrap();
        let link_file = link_dir.join("config.toml");
        std::os::unix::fs::symlink(&real_file, &link_file).unwrap();
        let future_file = missing_parent.join("state.json");

        let (_rd, wr) = pipe();
        let watcher = InotifyWatcher::new(&[link_file.clone(), future_file.clone()]).unwrap();

        // Updating the symlink target via atomic rename wakes the watcher.
        let tmp = real_dir.join(".config.tmp");
        std::fs::write(&tmp, "a = 2\n").unwrap();
        std::fs::rename(&tmp, &real_file).unwrap();
        assert!(matches!(watcher.wait_with_out_fd(500, wr.as_raw_fd()), WaitEvent::Changed { .. }));

        // Creating the missing ancestor triggers rewatch so we descend to the real parent.
        let watcher = InotifyWatcher::new(std::slice::from_ref(&future_file)).unwrap();
        std::fs::create_dir_all(&missing_parent).unwrap();
        assert!(matches!(
            watcher.wait_with_out_fd(500, wr.as_raw_fd()),
            WaitEvent::Changed { rewatch: true }
        ));

        let watcher = InotifyWatcher::new(std::slice::from_ref(&future_file)).unwrap();
        std::fs::remove_dir_all(&missing_parent).unwrap();
        assert!(matches!(
            watcher.wait_with_out_fd(500, wr.as_raw_fd()),
            WaitEvent::Changed { rewatch: true }
        ));
    }

    #[test]
    fn exits_when_stdout_pipe_reader_closes() {
        use std::os::fd::AsRawFd;
        let dir = TempDir::new("hup");
        let target = dir.0.join("state.json");
        let (rd, wr) = pipe();
        let watcher = InotifyWatcher::new(std::slice::from_ref(&target)).unwrap();
        drop(rd);
        assert!(matches!(watcher.wait_with_out_fd(500, wr.as_raw_fd()), WaitEvent::StdoutClosed));
    }

    #[test]
    fn a_file_that_cannot_be_watched_is_not_ignored() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("denied");
        let closed = dir.0.join("closed");
        std::fs::create_dir_all(&closed).unwrap();
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
        // Root may watch anything, so there is nothing to refuse it.
        let is_root = std::fs::read_dir(&closed).is_ok();
        let watcher = InotifyWatcher::new(&[dir.0.join("state.json"), closed.join("x")]);
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_root || watcher.is_none());
    }

    #[test]
    fn the_end_of_the_daemon_is_an_event() {
        use std::os::fd::AsRawFd;
        let dir = TempDir::new("daemon");
        let watcher = InotifyWatcher::new(&[dir.0.join("state.json")]).unwrap();
        let (_rd, wr) = pipe();
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let wait = |ms| watcher.wait_on(ms, wr.as_raw_fd(), Some(ours.as_raw_fd()));
        assert!(matches!(wait(50), WaitEvent::Timeout));
        drop(theirs);
        assert!(matches!(wait(500), WaitEvent::DaemonGone));
    }
}
