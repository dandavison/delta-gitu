use crate::{
    Res,
    error::Error,
    threads::db::{self, Changes},
};
use git2::Repository;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

pub struct FileWatcher {
    pending_updates: Arc<AtomicBool>,
    pending_thread_updates: Arc<AtomicBool>,
    /// Whether the watcher has started watching, which it does on a thread of its own some time
    /// after [`FileWatcher::new`] returns: on macOS, registering with fseventsd has taken over
    /// half a second. A change made before then is not seen. Only tests read it, to wait for it.
    #[cfg_attr(not(test), allow(dead_code))]
    watching: Arc<AtomicBool>,
    /// The paths whose changes it has taken as reasons to refresh. Only tests read it, to say
    /// what the watcher saw.
    #[cfg_attr(not(test), allow(dead_code))]
    seen: Arc<Mutex<Vec<PathBuf>>>,
    /// What went wrong in the watcher's thread, for the user to be told: until they are, the
    /// screens may not show changes made elsewhere.
    errors: Arc<Mutex<Vec<String>>>,
    /// Set when the watcher is dropped, to stop its thread looking for commits to the database.
    stop: Arc<AtomicBool>,
}

impl Drop for FileWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl FileWatcher {
    pub fn new(repo: &Repository) -> Res<Self> {
        let pending_updates = Arc::new(AtomicBool::new(false));
        let pending_updates_w = pending_updates.clone();
        let pending_thread_updates = Arc::new(AtomicBool::new(false));
        let pending_thread_updates_w = pending_thread_updates.clone();
        let errors = Arc::new(Mutex::new(vec![]));
        let errors_w = Arc::clone(&errors);
        let watching = Arc::new(AtomicBool::new(false));
        let watching_w = Arc::clone(&watching);
        let seen = Arc::new(Mutex::new(vec![]));
        let seen_w = Arc::clone(&seen);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = Arc::clone(&stop);
        let git_dir = repo.path().to_path_buf();
        let workdir = repo.workdir().expect("Bare repos unhandled").to_path_buf();
        // The repository's database, which has its reviews and its worktrees' threads.
        let database = db::repository_path(repo.commondir());

        std::thread::spawn(move || {
            let mut database = Changes::new(database);
            // What is committed before the watcher is watching is not a change.
            if let Err(e) = database.changed() {
                return report(&errors_w, format!("File watcher stopped: {e}"));
            }
            let (on_events, polled) = if db::POLL {
                (None, Some(database))
            } else {
                (Some(database), None)
            };
            match watch(
                &git_dir,
                &workdir,
                on_events,
                pending_updates_w,
                pending_thread_updates_w.clone(),
                Arc::clone(&errors_w),
                Arc::clone(&seen_w),
            ) {
                Ok(()) => watching_w.store(true, Ordering::Relaxed),
                Err(e) => return report(&errors_w, format!("File watcher stopped: {e}")),
            }
            if let Some(database) = polled {
                poll(
                    database,
                    &pending_thread_updates_w,
                    &errors_w,
                    &seen_w,
                    &stop_w,
                );
            }
        });

        Ok(Self {
            pending_updates,
            pending_thread_updates,
            watching,
            seen,
            errors,
            stop,
        })
    }

    /// Watch a single file and the database holding its workspace threads, when running outside a
    /// git repo.
    pub fn for_file(file: &Path, store: &Path) -> Res<Self> {
        let pending_updates = Arc::new(AtomicBool::new(false));
        let pending_updates_w = pending_updates.clone();
        let pending_thread_updates = Arc::new(AtomicBool::new(false));
        let pending_thread_updates_w = pending_thread_updates.clone();
        let errors = Arc::new(Mutex::new(vec![]));
        let errors_w = Arc::clone(&errors);
        let watching = Arc::new(AtomicBool::new(false));
        let watching_w = Arc::clone(&watching);
        let seen = Arc::new(Mutex::new(vec![]));
        let seen_w = Arc::clone(&seen);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = Arc::clone(&stop);
        let file = file.to_path_buf();
        let store = store.to_path_buf();

        std::thread::spawn(move || {
            let mut database = Changes::new(store);
            // What is committed before the watcher is watching is not a change.
            if let Err(e) = database.changed() {
                return report(&errors_w, format!("File watcher stopped: {e}"));
            }
            let (on_events, polled) = if db::POLL {
                (None, Some(database))
            } else {
                (Some(database), None)
            };
            match watch_file(
                &file,
                on_events,
                pending_updates_w,
                pending_thread_updates_w.clone(),
                Arc::clone(&errors_w),
                Arc::clone(&seen_w),
            ) {
                Ok(()) => watching_w.store(true, Ordering::Relaxed),
                Err(e) => return report(&errors_w, format!("File watcher stopped: {e}")),
            }
            if let Some(database) = polled {
                poll(
                    database,
                    &pending_thread_updates_w,
                    &errors_w,
                    &seen_w,
                    &stop_w,
                );
            }
        });

        Ok(Self {
            pending_updates,
            pending_thread_updates,
            watching,
            seen,
            errors,
            stop,
        })
    }

    pub fn pending_updates(&self) -> bool {
        self.pending_updates.swap(false, Ordering::Relaxed)
    }

    /// Whether only threads changed: another connection committed to their database, or an agent
    /// began or stopped listening. They need redrawing, not a full repo refresh.
    pub fn pending_thread_updates(&self) -> bool {
        self.pending_thread_updates.swap(false, Ordering::Relaxed)
    }

    /// Whether the watcher has started watching.
    #[cfg(test)]
    pub fn is_watching(&self) -> bool {
        self.watching.load(Ordering::Relaxed)
    }

    /// The paths whose changes it has taken as reasons to refresh since last asked.
    #[cfg(test)]
    pub fn take_seen(&self) -> Vec<PathBuf> {
        std::mem::take(
            &mut *self
                .seen
                .lock()
                .expect("no watcher thread panics holding it"),
        )
    }

    /// What has gone wrong since last asked.
    pub fn take_errors(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .errors
                .lock()
                .expect("no watcher thread panics holding it"),
        )
    }
}

fn report(errors: &Mutex<Vec<String>>, error: String) {
    log::error!("{error}");
    errors
        .lock()
        .expect("no watcher thread panics holding it")
        .push(error);
}

/// Look for commits to `database` by other connections every [`db::POLL_INTERVAL`] until `stop`
/// is set, and take each as a reason to redraw threads.
fn poll(
    mut database: Changes,
    pending_thread_updates_w: &AtomicBool,
    errors: &Mutex<Vec<String>>,
    seen: &Mutex<Vec<PathBuf>>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(db::POLL_INTERVAL);
        match database.changed() {
            Ok(false) => {}
            Ok(true) => {
                log::info!("Threads changed: {:?}", database.path());
                seen.lock()
                    .expect("no watcher thread panics holding it")
                    .push(database.path().to_owned());
                pending_thread_updates_w.store(true, Ordering::Relaxed);
            }
            Err(e) => return report(errors, format!("File watcher stopped: {e}")),
        }
    }
}

/// Watch the repository's files, and, given `database`, look for commits to it by other
/// connections on file events in its directory.
fn watch(
    git_dir: &Path,
    workdir: &Path,
    mut database: Option<Changes>,
    pending_updates_w: Arc<AtomicBool>,
    pending_thread_updates_w: Arc<AtomicBool>,
    errors: Arc<Mutex<Vec<String>>>,
    seen: Arc<Mutex<Vec<PathBuf>>>,
) -> Res<()> {
    let repo = Repository::open(git_dir).map_err(Error::OpenRepo)?;
    repo.set_workdir(workdir, false).map_err(Error::OpenRepo)?;
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let workdir = canonical(workdir);
    let git_dirs = GitDirs {
        git_dir: canonical(repo.path()),
        common_dir: canonical(repo.commondir()),
    };
    // A linked worktree's git dir and refs live outside its working directory.
    let common_dir_outside_workdir =
        (!git_dirs.common_dir.starts_with(&workdir)).then(|| git_dirs.common_dir.clone());

    let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        let event = match res {
            Ok(event) => event,
            Err(e) => {
                report(&errors, format!("File watcher error: {e}"));
                return;
            }
        };
        if !is_changed(&event) {
            return;
        }

        for path in event.paths {
            // A directory is modified, as Windows says, when what is in it changes, as when a lock
            // file comes and goes; what changed is reported with its own path.
            if matches!(event.kind, EventKind::Modify(_)) && path.is_dir() {
                continue;
            }
            if git_dirs.is_listener(&path) {
                log::info!("Listening agents changed: {:?} ({:?})", path, event.kind);
                seen.lock()
                    .expect("no watcher thread panics holding it")
                    .push(path);
                pending_thread_updates_w.store(true, Ordering::Relaxed);
                break;
            }
            if git_dirs.is_delta(&path) {
                if let Some(database) = &mut database {
                    match database.changed() {
                        Ok(false) => {}
                        Ok(true) => {
                            log::info!("Threads changed: {:?} ({:?})", path, event.kind);
                            seen.lock()
                                .expect("no watcher thread panics holding it")
                                .push(path);
                            pending_thread_updates_w.store(true, Ordering::Relaxed);
                            break;
                        }
                        Err(e) => report(&errors, format!("File watcher error: {e}")),
                    }
                }
                continue;
            }
            let relevant = match git_dirs.is_relevant(&path) {
                Some(relevant) => relevant,
                None => match repo.status_should_ignore(&path) {
                    Ok(ignored) => !ignored,
                    Err(e) => {
                        report(
                            &errors,
                            format!(
                                "File watcher couldn't tell whether git ignores {}: {e}",
                                path.display()
                            ),
                        );
                        true
                    }
                },
            };
            if relevant {
                log::info!("File changed: {:?} ({:?})", path, event.kind);
                seen.lock()
                    .expect("no watcher thread panics holding it")
                    .push(path);
                pending_updates_w.store(true, Ordering::Relaxed);
                break;
            }
        }
    })
    .map_err(Error::FileWatcher)?;

    // Adding both paths before committing starts one FSEvents stream. Calling
    // `watch` for each would start a stream and then restart it, and each
    // start registers the stream with fseventsd, which has taken over 100ms.
    let mut paths = watcher.paths_mut();
    paths
        .add(&workdir, RecursiveMode::Recursive)
        .map_err(Error::FileWatcher)?;
    if let Some(common_dir) = common_dir_outside_workdir {
        paths
            .add(&common_dir, RecursiveMode::Recursive)
            .map_err(Error::FileWatcher)?;
    }
    paths.commit().map_err(Error::FileWatcher)?;

    log::info!(
        "File watcher started (kind: {:?})",
        RecommendedWatcher::kind()
    );

    std::mem::forget(watcher);
    Ok(())
}

/// Watch `file`, and, given `database`, look for commits to it by other connections on file
/// events in its directory.
fn watch_file(
    file: &Path,
    mut database: Option<Changes>,
    pending_updates_w: Arc<AtomicBool>,
    pending_thread_updates_w: Arc<AtomicBool>,
    errors: Arc<Mutex<Vec<String>>>,
    seen: Arc<Mutex<Vec<PathBuf>>>,
) -> Res<()> {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let file_dir = file.parent().map(canonical);
    let file_target = file_dir
        .as_ref()
        .and_then(|d| file.file_name().map(|n| d.join(n)));
    let database_dir = database
        .as_ref()
        .and_then(|d| d.path().parent())
        .map(|dir| {
            let _ = std::fs::create_dir_all(dir);
            canonical(dir)
        });

    let in_database_dir = database_dir.clone();
    let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
        let event = match res {
            Ok(event) => event,
            Err(e) => {
                report(&errors, format!("File watcher error: {e}"));
                return;
            }
        };
        if !is_changed(&event) {
            return;
        }
        for path in event.paths {
            if matches!(event.kind, EventKind::Modify(_)) && path.is_dir() {
                continue;
            }
            if file_target.as_deref() == Some(path.as_path()) {
                seen.lock()
                    .expect("no watcher thread panics holding it")
                    .push(path);
                pending_updates_w.store(true, Ordering::Relaxed);
                break;
            }
            if let Some(database) = &mut database
                && path.parent() == in_database_dir.as_deref()
            {
                match database.changed() {
                    Ok(false) => {}
                    Ok(true) => {
                        seen.lock()
                            .expect("no watcher thread panics holding it")
                            .push(path);
                        pending_thread_updates_w.store(true, Ordering::Relaxed);
                        break;
                    }
                    Err(e) => report(&errors, format!("File watcher error: {e}")),
                }
            }
        }
    })
    .map_err(Error::FileWatcher)?;

    let mut paths = watcher.paths_mut();
    if let Some(dir) = &file_dir {
        paths
            .add(dir, RecursiveMode::NonRecursive)
            .map_err(Error::FileWatcher)?;
    }
    if let Some(dir) = &database_dir
        && file_dir.as_ref() != Some(dir)
    {
        paths
            .add(dir, RecursiveMode::NonRecursive)
            .map_err(Error::FileWatcher)?;
    }
    paths.commit().map_err(Error::FileWatcher)?;
    std::mem::forget(watcher);
    Ok(())
}

/// For a linked worktree, `git_dir` is `<common_dir>/worktrees/<name>`.
/// Otherwise the two are the same directory.
struct GitDirs {
    git_dir: PathBuf,
    common_dir: PathBuf,
}

impl GitDirs {
    /// Whether `path` is under `<common_dir>/delta/`, where delta keeps the repository's
    /// database and its record of listening agents.
    fn is_delta(&self, path: &Path) -> bool {
        path.strip_prefix(&self.common_dir)
            .is_ok_and(|rel| rel.starts_with("delta"))
    }

    /// Whether `path` is the record of a listening agent (not a lock file).
    fn is_listener(&self, path: &Path) -> bool {
        path.strip_prefix(&self.common_dir)
            .is_ok_and(|rel| rel.starts_with("delta/review/listeners"))
            && path.extension().is_none_or(|ext| ext != "lock")
    }

    /// Whether a change to `path` can affect what gitu shows, or `None` if
    /// `path` is not in the repository's git directories.
    fn is_relevant(&self, path: &Path) -> Option<bool> {
        let rel = path.strip_prefix(&self.common_dir).ok()?;

        // Lock files are transient; the write they guard shows up as a change
        // to the locked file itself.
        if path.extension().is_some_and(|ext| ext == "lock") {
            return Some(false);
        }

        if self.git_dir != self.common_dir && path.starts_with(&self.git_dir) {
            return Some(true);
        }

        // New objects are always followed by a change to a ref or the index.
        // Other worktrees' HEAD and index do not affect this one.
        Some(!(rel.starts_with("objects") || rel.starts_with("worktrees")))
    }
}

fn is_changed(event: &Event) -> bool {
    matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}
