//! Workspace threads: line-anchored comment threads on working-tree files under a project root
//! (a git worktree or an explicit directory). Built on [`crate::threads::store`]; always
//! local-only, with no git or GitHub dependency.

use super::{
    Comment, CommitResolutionCache, Side, Subject, Thread, ThreadsBackend, Working,
    store::{
        ADDED_LOCAL, Anchor, CommitAnchor, HAS_REPLIES, ImportPayload, MarkdownThread,
        SendMessageContext, StartedMessage, StoredComment, StoredMessage, StoredThread,
        build_anchor, locate, merge_imported, message_matches_listener, message_recipients, new_id,
        prepare_import, quote_from_lines, replace_unfinished, spawn_send_message_command_in,
        threads_markdown, undeliver_messages, working_messages,
    },
};
use crate::threads::db::{self, Db, Target};
use crate::{Res, error::Error, pr::remote::Consent};
use git2::Repository;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
};

/// Threads on working-tree files under a project root directory.
pub(crate) struct WorkspaceThreads {
    root: PathBuf,
    /// Whether `root` is a git worktree (so CLI hints use `--workspace`).
    in_git_repo: bool,
    /// Current git branch if `root` is in a git repo on a branch, for `{branch}` in
    /// `send-message-command`.
    branch: Option<String>,
    reviewer: String,
    agent: Option<String>,
    session: Option<String>,
    /// The database the threads are stored in.
    store_path: PathBuf,
    /// Which of the database's targets the threads are.
    location: Location,
}

/// Which target of its database a workspace is.
enum Location {
    /// A worktree of a repository, by git's id for it: '' for the main worktree.
    Worktree(String),
    /// A directory that is no git worktree's root, by its canonical path.
    Directory(String),
}

/// A message from the user to an agent in a workspace.
#[derive(Clone)]
pub(crate) struct WorkspaceMessage {
    pub id: String,
    pub from: String,
    pub body: String,
    pub thread: Option<String>,
    pub to: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct WorkspaceFile {
    root: String,
    threads: Vec<StoredThread>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    messages: Vec<StoredMessage>,
}

/// The database storing the workspace threads of `root`, and their target in it: the
/// repository's, if `root` is the root of one of its worktrees, else the database for
/// directories outside git.
fn location(root: &Path) -> (PathBuf, Location) {
    let canonical = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = canonical(root);
    if let Ok(repo) = Repository::open(&root)
        && repo.workdir().map(canonical).as_deref() == Some(root.as_path())
    {
        let worktree = if repo.is_worktree() {
            repo.path()
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            String::new()
        };
        return (
            db::repository_path(repo.commondir()),
            Location::Worktree(worktree),
        );
    }
    (
        db::directory_path(),
        Location::Directory(root.to_string_lossy().into_owned()),
    )
}

/// The database storing the workspace threads of `root`.
pub(crate) fn store_path_for_root(root: &Path) -> PathBuf {
    location(root).0
}

/// The directory delta stored workspace threads in, as JSON files, before it used SQLite:
/// `DELTA_THREADS_DIR`, or `$XDG_DATA_HOME/delta/threads`, or `~/.local/share/delta/threads`.
fn old_threads_dir() -> PathBuf {
    if let Some(dir) = env::var_os("DELTA_THREADS_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    db::data_dir().join("threads")
}

/// The JSON file delta stored the workspace threads of `root` in before it used SQLite: named by
/// the root's directory name and a hash of its path.
fn old_json_path(root: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let hash = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name: String = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let prefix = if name.is_empty() { "workspace" } else { &name };
    old_threads_dir().join(format!("{prefix}-{hex}.json"))
}

/// The old JSON files of the workspace threads that belong in the database at `database`, with
/// the target each belongs to there. For a repository's database, those of its worktrees; for the
/// database for directories outside git, those of directories that are no worktree's root.
fn old_json_files(database: &Path) -> Res<Vec<(PathBuf, Location)>> {
    if database == db::directory_path() {
        let dir = old_threads_dir();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => {
                return Err(Error::Threads(format!(
                    "Couldn't read {}: {e}",
                    dir.display()
                )));
            }
        };
        let mut files = vec![];
        for entry in entries {
            let path = entry
                .map_err(|e| Error::Threads(format!("Couldn't read {}: {e}", dir.display())))?
                .path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let file = read_old_json(&path)?;
            if let (database, Location::Directory(dir)) = location(Path::new(&file.root))
                && database == db::directory_path()
            {
                files.push((path, Location::Directory(dir)));
            }
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        return Ok(files);
    }
    let common_dir = database
        .parent()
        .and_then(Path::parent)
        .expect("a repository's database is in its git directory");
    let Ok(repo) = Repository::open(common_dir) else {
        return Ok(vec![]);
    };
    let mut roots = vec![];
    if let Some(workdir) = repo.workdir() {
        roots.push((workdir.to_path_buf(), String::new()));
    }
    let fail = |e: git2::Error| {
        Error::Threads(format!(
            "Couldn't list the worktrees of {}: {e}",
            common_dir.display()
        ))
    };
    for name in repo.worktrees().map_err(fail)?.iter().flatten() {
        let worktree = repo.find_worktree(name).map_err(fail)?;
        roots.push((worktree.path().to_path_buf(), name.to_owned()));
    }
    Ok(roots
        .into_iter()
        .map(|(root, worktree)| (old_json_path(&root), Location::Worktree(worktree)))
        .filter(|(path, _)| path.exists())
        .collect())
}

fn read_old_json(path: &Path) -> Res<WorkspaceFile> {
    let text = fs::read_to_string(path)
        .map_err(|e| Error::Threads(format!("Couldn't read {}: {e}", path.display())))?;
    serde_json::from_str(&text)
        .map_err(|e| Error::Threads(format!("Couldn't read {}: {e}", path.display())))
}

/// Whether there are old JSON files of workspace threads that belong in the database at
/// `database`.
pub(crate) fn old_json_exists(database: &Path) -> Res<bool> {
    Ok(!old_json_files(database)?.is_empty())
}

/// Take into the new database that will be at `database` the workspace threads in the old JSON
/// files that belong in it, leaving the files as they are.
pub(crate) fn take_in_old_json(tx: &rusqlite::Transaction, database: &Path) -> Res<()> {
    for (path, location) in old_json_files(database)? {
        let file = read_old_json(&path)?;
        let target = match &location {
            Location::Worktree(worktree) => Target::Worktree(worktree),
            Location::Directory(dir) => Target::Directory(dir),
        };
        let sql = |e| {
            Error::Threads(format!(
                "Couldn't take {} into {}: {e}",
                path.display(),
                database.display()
            ))
        };
        let id = target.id_or_insert(tx).map_err(sql)?;
        db::save_threads(tx, id, &file.threads).map_err(sql)?;
        db::save_messages(tx, id, &file.messages).map_err(sql)?;
    }
    Ok(())
}

/// What is recorded of the workspace threads of `root`, as JSON.
#[cfg(test)]
pub(crate) fn recorded_json(root: &Path) -> serde_json::Value {
    let threads = WorkspaceThreads::new(root.to_path_buf(), None).unwrap();
    serde_json::to_value(threads.read_file().unwrap()).unwrap()
}

/// Author name for workspace comments: git `user.name` if available, else `$USER` / `"user"`.
fn workspace_reviewer(repo: Option<&Repository>) -> String {
    if let Some(repo) = repo
        && let Ok(name) = crate::pr::local::reviewer(repo)
    {
        return name;
    }
    if let Ok(config) = git2::Config::open_default()
        && let Ok(name) = config.get_string("user.name")
    {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    env::var("USER")
        .or_else(|_| env::var("USERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "user".to_owned())
}

impl WorkspaceThreads {
    /// Open workspace threads for `root`. When `repo` is given, `root` is treated as a git
    /// worktree so CLI hints use `--workspace` and git `user.name` / branch are used.
    pub fn new(root: PathBuf, repo: Option<&Repository>) -> Res<Self> {
        let root = root.canonicalize().unwrap_or(root);
        let (store_path, location) = location(&root);
        let reviewer = workspace_reviewer(repo);
        let branch = repo.and_then(|r| crate::pr::local::current_branch(r).ok());
        Ok(Self {
            root,
            in_git_repo: repo.is_some(),
            branch,
            reviewer,
            agent: None,
            session: None,
            store_path,
            location,
        })
    }

    /// Open workspace threads for the working tree of `repo`.
    pub fn for_repo(repo: &Repository) -> Res<Self> {
        let workdir = repo.workdir().ok_or(Error::NoRepoWorkdir)?;
        Self::new(workdir.to_path_buf(), Some(repo))
    }

    pub fn with_agent(mut self, agent: Option<String>, session: Option<String>) -> Self {
        self.agent = agent;
        self.session = session;
        self
    }

    pub fn store_path(&self) -> &Path {
        &self.store_path
    }

    fn target(&self) -> Target<'_> {
        match &self.location {
            Location::Worktree(worktree) => Target::Worktree(worktree),
            Location::Directory(dir) => Target::Directory(dir),
        }
    }

    fn empty_file(&self) -> WorkspaceFile {
        WorkspaceFile {
            root: self.root.to_string_lossy().into_owned(),
            threads: vec![],
            messages: vec![],
        }
    }

    fn read_file(&self) -> Res<WorkspaceFile> {
        let Some(mut db) = Db::open_existing(&self.store_path)? else {
            return Ok(self.empty_file());
        };
        let path = db.path().to_owned();
        let sql = |e| db::sql_error(&path, e);
        db.read(|tx| {
            let Some(id) = self.target().id(tx).map_err(sql)? else {
                return Ok(self.empty_file());
            };
            Ok(WorkspaceFile {
                threads: db::load_threads(tx, id).map_err(sql)?,
                messages: db::load_messages(tx, id).map_err(sql)?,
                ..self.empty_file()
            })
        })
    }

    fn update_file(&self, change: impl FnOnce(&mut WorkspaceFile)) -> Res<()> {
        let mut db = Db::open(&self.store_path)?;
        let path = db.path().to_owned();
        let sql = |e| db::sql_error(&path, e);
        db.write(|tx| {
            let id = self.target().id_or_insert(tx).map_err(sql)?;
            let mut file = WorkspaceFile {
                threads: db::load_threads(tx, id).map_err(sql)?,
                messages: db::load_messages(tx, id).map_err(sql)?,
                ..self.empty_file()
            };
            change(&mut file);
            db::save_threads(tx, id, &file.threads).map_err(sql)?;
            db::save_messages(tx, id, &file.messages).map_err(sql)
        })
    }

    fn file_lines(&self, path: &str) -> Res<Vec<String>> {
        match fs::read(self.root.join(path)) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::to_owned)
                .collect()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
            Err(e) => Err(Error::Threads(format!("Couldn't read {path}: {e}"))),
        }
    }

    fn new_comment(&self, body: &str, unfinished: bool) -> StoredComment {
        StoredComment {
            id: new_id(),
            review: None,
            author: self.reviewer.clone(),
            agent: self.agent.clone(),
            session: self.session.clone(),
            body: body.to_owned(),
            created_at: chrono::Local::now().fixed_offset(),
            github: None,
            url: None,
            posting_since: None,
            reactions: vec![],
            unfinished,
        }
    }

    /// Whether `line` exists in `path` under `self.root`.
    pub fn has_line(&self, path: &str, line: u32) -> Res<bool> {
        let lines = self.file_lines(path)?;
        Ok(line >= 1 && line as usize <= lines.len())
    }

    /// Add a new thread on `line` of `path`.
    pub fn add_comment(&self, path: &str, line: u32, body: &str) -> Res<String> {
        let lines = self.file_lines(path)?;
        let anchor = build_anchor(&lines, path, Side::New, line, String::new());
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::Line,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Add a new file-scoped thread on `path`.
    pub fn add_file_comment(&self, path: &str, body: &str) -> Res<String> {
        let anchor = Anchor {
            path: path.to_owned(),
            side: Side::New,
            line: 0,
            start_line: None,
            commit: String::new(),
            text: vec![],
            before: vec![],
            after: vec![],
            commit_anchor: None,
        };
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::File,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Add a new whole-workspace thread (not tied to a file).
    pub fn add_review_comment(&self, body: &str) -> Res<String> {
        let anchor = Anchor {
            path: String::new(),
            side: Side::New,
            line: 0,
            start_line: None,
            commit: String::new(),
            text: vec![],
            before: vec![],
            after: vec![],
            commit_anchor: None,
        };
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::Review,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Add a new commit-level thread anchored to `oid` (with its `patch_id` and `subject` for
    /// re-anchoring across history rewrites).
    pub fn add_commit_comment(
        &self,
        oid: &str,
        patch_id: &str,
        subject: &str,
        body: &str,
    ) -> Res<String> {
        let anchor = Anchor {
            path: oid.to_owned(),
            side: Side::New,
            line: 0,
            start_line: None,
            commit: oid.to_owned(),
            text: vec![],
            before: vec![],
            after: vec![],
            commit_anchor: Some(CommitAnchor {
                oid: oid.to_owned(),
                patch_id: patch_id.to_owned(),
                subject: subject.to_owned(),
            }),
        };
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::Commit,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Add a new commit-scoped diff-line thread on `(path, side, line)` of commit `oid`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_commit_line_comment(
        &self,
        repo: &Repository,
        oid: &str,
        patch_id: &str,
        subject: &str,
        path: &str,
        side: Side,
        line: u32,
        body: &str,
    ) -> Res<String> {
        let lines = commit_file_lines(repo, oid, side, path);
        let mut anchor = build_anchor(&lines, path, side, line, oid.to_owned());
        anchor.commit_anchor = Some(CommitAnchor {
            oid: oid.to_owned(),
            patch_id: patch_id.to_owned(),
            subject: subject.to_owned(),
        });
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::Line,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Add a new commit-scoped file-level thread on `path` in commit `oid`.
    pub fn add_commit_file_comment(
        &self,
        oid: &str,
        patch_id: &str,
        subject: &str,
        path: &str,
        body: &str,
    ) -> Res<String> {
        let anchor = Anchor {
            path: path.to_owned(),
            side: Side::New,
            line: 0,
            start_line: None,
            commit: oid.to_owned(),
            text: vec![],
            before: vec![],
            after: vec![],
            commit_anchor: Some(CommitAnchor {
                oid: oid.to_owned(),
                patch_id: patch_id.to_owned(),
                subject: subject.to_owned(),
            }),
        };
        let thread = StoredThread {
            id: new_id(),
            anchor,
            subject: Subject::File,
            resolved: false,
            github: None,
            comments: vec![self.new_comment(body, false)],
        };
        self.update_file(|file| file.threads.push(thread))?;
        Ok(ADDED_LOCAL.to_owned())
    }

    /// Delete an entire thread (including any replies), used to dismiss unattached commit threads.
    pub fn delete_thread(&self, thread_id: &str) -> Res<()> {
        let mut found = false;
        self.update_file(|file| {
            if let Some(i) = file.threads.iter().position(|t| t.id == thread_id) {
                file.threads.remove(i);
                found = true;
            }
        })?;
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't dismiss: no thread {thread_id}"
            )));
        }
        Ok(())
    }

    /// Reattach commit thread `thread_id` to `target_rev` in `repo`, updating its stored OID,
    /// patch-id, and subject.
    pub fn reattach_commit_thread(
        &self,
        thread_id: &str,
        repo: &Repository,
        target_rev: &str,
    ) -> Res<String> {
        let (oid, patch_id, subject) = commit_metadata(repo, target_rev)?;
        let mut found = false;
        self.update_file(|file| {
            if let Some(thread) = file
                .threads
                .iter_mut()
                .find(|t| t.id == thread_id && t.subject == Subject::Commit)
            {
                found = true;
                thread.anchor.path = oid.clone();
                thread.anchor.commit = oid.clone();
                thread.anchor.commit_anchor = Some(CommitAnchor {
                    oid: oid.clone(),
                    patch_id: patch_id.clone(),
                    subject: subject.clone(),
                });
            }
        })?;
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't reattach: no commit thread {thread_id}"
            )));
        }
        let short = &oid[..oid.len().min(7)];
        Ok(format!("Reattached thread to {short}"))
    }

    /// Match stored `Subject::Commit` threads against `on_screen` (`(full_oid, summary)` pairs,
    /// top-to-bottom).
    ///
    /// Order of matching:
    /// 1. Exact OID match against `on_screen`.
    /// 2. Reachability guard: if the stored OID is still an ancestor of `on_screen[0]`, the commit
    ///    was not rewritten (it is just further down the log), so leave it alone.
    /// 3. Unique `patch_id` match (lazily computed for `on_screen` only when needed): survives
    ///    clean rebase, reorder, cherry-pick, and reword.
    /// 4. Unique `subject` match: survives amend or conflict-resolving rebase (`commit_changed`).
    ///
    /// Whenever a thread uniquely re-anchors (step 3 or 4), its stored anchor is updated on disk
    /// so chained rewrites (e.g. reword then amend) continue to match.
    pub(crate) fn resolve_commit_threads(
        &self,
        repo: &Repository,
        on_screen: &[(String, String)],
    ) -> Res<CommitResolutionCache> {
        let on_screen_oids: Vec<String> = on_screen.iter().map(|(oid, _)| oid.clone()).collect();
        let mut attached: HashMap<String, (String, bool)> = HashMap::new();
        let mut unattached = std::collections::HashSet::new();
        if on_screen.is_empty() {
            return Ok(CommitResolutionCache {
                on_screen_oids,
                attached,
                unattached,
            });
        }

        let file = self.read_file()?;
        let commit_threads: Vec<&StoredThread> = file
            .threads
            .iter()
            .filter(|t| t.subject == Subject::Commit)
            .collect();
        if commit_threads.is_empty() {
            return Ok(CommitResolutionCache {
                on_screen_oids,
                attached,
                unattached,
            });
        }

        let on_screen_set: std::collections::HashSet<&str> =
            on_screen.iter().map(|(oid, _)| oid.as_str()).collect();
        let top_oid = git2::Oid::from_str(&on_screen[0].0).ok();

        let mut candidates: Vec<&StoredThread> = Vec::new();
        for thread in commit_threads {
            let oid = thread
                .anchor
                .commit_anchor
                .as_ref()
                .map(|a| a.oid.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(thread.anchor.commit.as_str());
            if on_screen_set.contains(oid) {
                attached.insert(thread.id.clone(), (oid.to_owned(), false));
                continue;
            }
            // Reachability guard: if the commit is still an ancestor of the log's top commit, it
            // wasn't rewritten — it's just outside the displayed slice (e.g. `-n`).
            if let (Some(top), Ok(orig)) = (top_oid, git2::Oid::from_str(oid))
                && (top == orig || repo.graph_descendant_of(top, orig).unwrap_or(false))
            {
                continue;
            }
            candidates.push(thread);
        }

        if candidates.is_empty() {
            return Ok(CommitResolutionCache {
                on_screen_oids,
                attached,
                unattached,
            });
        }

        let needs_patch_ids = candidates.iter().any(|t| {
            t.anchor
                .commit_anchor
                .as_ref()
                .is_some_and(|a| !a.patch_id.is_empty())
        });
        let patch_ids: HashMap<String, String> = if needs_patch_ids {
            let oids: Vec<&str> = on_screen.iter().map(|(oid, _)| oid.as_str()).collect();
            commit_patch_ids(repo, &oids)
        } else {
            HashMap::new()
        };

        let mut updates: HashMap<String, CommitAnchor> = HashMap::new();
        for thread in candidates {
            let Some(anchor) = thread.anchor.commit_anchor.as_ref() else {
                unattached.insert(thread.id.clone());
                continue;
            };

            // Step 3: unique patch-id match (break ties by exact subject if unique).
            let patch_match = if !anchor.patch_id.is_empty() {
                let matching: Vec<&(String, String)> = on_screen
                    .iter()
                    .filter(|(oid, _)| {
                        patch_ids.get(oid).map(String::as_str) == Some(anchor.patch_id.as_str())
                    })
                    .collect();
                if matching.len() == 1 {
                    Some(matching[0])
                } else if matching.len() > 1 && !anchor.subject.is_empty() {
                    let by_subj: Vec<&(String, String)> = matching
                        .into_iter()
                        .filter(|(_, subj)| *subj == anchor.subject)
                        .collect();
                    (by_subj.len() == 1).then(|| by_subj[0])
                } else {
                    None
                }
            } else {
                None
            };

            if let Some((new_oid, new_subject)) = patch_match {
                let new_patch_id = patch_ids
                    .get(new_oid)
                    .cloned()
                    .unwrap_or_else(|| anchor.patch_id.clone());
                attached.insert(thread.id.clone(), (new_oid.clone(), false));
                updates.insert(
                    thread.id.clone(),
                    CommitAnchor {
                        oid: new_oid.clone(),
                        patch_id: new_patch_id,
                        subject: new_subject.clone(),
                    },
                );
                continue;
            }

            // Step 4: unique subject match.
            if !anchor.subject.is_empty() {
                let by_subj: Vec<&(String, String)> = on_screen
                    .iter()
                    .filter(|(_, subj)| *subj == anchor.subject)
                    .collect();
                if by_subj.len() == 1 {
                    let (new_oid, new_subject) = by_subj[0];
                    let new_patch_id = patch_ids.get(new_oid).cloned().unwrap_or_else(|| {
                        commit_patch_ids(repo, &[new_oid.as_str()])
                            .remove(new_oid)
                            .unwrap_or_default()
                    });
                    attached.insert(thread.id.clone(), (new_oid.clone(), true));
                    updates.insert(
                        thread.id.clone(),
                        CommitAnchor {
                            oid: new_oid.clone(),
                            patch_id: new_patch_id,
                            subject: new_subject.clone(),
                        },
                    );
                    continue;
                }
            }

            unattached.insert(thread.id.clone());
        }

        if !updates.is_empty() {
            self.update_file(|file| {
                for thread in &mut file.threads {
                    if let Some(new_anchor) = updates.get(&thread.id) {
                        thread.anchor.path = new_anchor.oid.clone();
                        thread.anchor.commit = new_anchor.oid.clone();
                        thread.anchor.commit_anchor = Some(new_anchor.clone());
                    }
                }
            })?;
        }

        Ok(CommitResolutionCache {
            on_screen_oids,
            attached,
            unattached,
        })
    }

    /// Add a reply to `thread_id`, returning the new comment's id.
    pub fn add_reply(&self, thread_id: &str, body: &str) -> Res<String> {
        let comment = self.new_comment(body, false);
        let mut final_id = comment.id.clone();
        let mut found = false;
        self.update_file(|file| {
            if let Some(thread) = file.threads.iter_mut().find(|t| t.id == thread_id) {
                found = true;
                replace_unfinished(thread, comment);
                if let Some(last) = thread.comments.last() {
                    final_id = last.id.clone();
                }
            }
        })?;
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't reply: no thread {thread_id}"
            )));
        }
        Ok(final_id)
    }

    /// Record an agent's unfinished progress comment on `thread_id`.
    pub fn progress(&self, thread_id: &str, body: &str) -> Res<()> {
        let comment = self.new_comment(body, true);
        let mut found = false;
        self.update_file(|file| {
            if let Some(thread) = file.threads.iter_mut().find(|t| t.id == thread_id) {
                found = true;
                replace_unfinished(thread, comment);
            }
        })?;
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't show progress: no thread {thread_id}"
            )));
        }
        Ok(())
    }

    /// Edit `comment_id` in place.
    pub fn edit(&self, comment_id: &str, body: &str) -> Res<()> {
        let mut found = false;
        self.update_file(|file| {
            for thread in &mut file.threads {
                if let Some(comment) = thread.comments.iter_mut().find(|c| c.id == comment_id) {
                    comment.body = body.to_owned();
                    found = true;
                    break;
                }
            }
        })?;
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't edit: no comment {comment_id}"
            )));
        }
        Ok(())
    }

    /// Delete `comment_id` (and its thread if it was the only comment).
    pub fn delete(&self, comment_id: &str) -> Res<()> {
        let mut found = false;
        let mut has_replies = false;
        self.update_file(|file| {
            for i in 0..file.threads.len() {
                if let Some(ci) = file.threads[i]
                    .comments
                    .iter()
                    .position(|c| c.id == comment_id)
                {
                    found = true;
                    if ci == 0 && file.threads[i].comments.len() > 1 {
                        has_replies = true;
                    } else if file.threads[i].comments.len() == 1 {
                        file.threads.remove(i);
                    } else {
                        file.threads[i].comments.remove(ci);
                    }
                    break;
                }
            }
        })?;
        if has_replies {
            return Err(Error::Threads(HAS_REPLIES.to_owned()));
        }
        if !found {
            return Err(Error::Threads(format!(
                "Couldn't delete: no comment {comment_id}"
            )));
        }
        Ok(())
    }

    /// Import structured threads from JSON into this workspace. Idempotent by id.
    pub fn import(&self, payload: ImportPayload, default_path: Option<&str>) -> Res<usize> {
        let prepared = prepare_import(payload, default_path, "", |path| self.file_lines(path))?;
        let count = prepared.len();
        self.update_file(|file| merge_imported(&mut file.threads, prepared))?;
        Ok(count)
    }

    /// Send `body` to an agent about `thread` (or the whole workspace), tagged with `label`.
    /// When `command` is `Some`, spawns it asynchronously and returns the running handles.
    pub(crate) fn start_message_commands_with_label(
        &self,
        body: &str,
        thread: Option<&str>,
        command: Option<&str>,
        label: Option<&str>,
    ) -> Res<Vec<StartedMessage>> {
        let commit = match thread {
            Some(tid) => {
                let file = self.read_file()?;
                let Some(t) = file.threads.iter().find(|t| t.id == tid) else {
                    return Err(Error::Threads(format!(
                        "Couldn't send the message: no thread {tid}"
                    )));
                };
                t.anchor
                    .commit_anchor
                    .as_ref()
                    .map(|c| c.oid.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| (!t.anchor.commit.is_empty()).then_some(t.anchor.commit.as_str()))
                    .map(str::to_owned)
            }
            None => None,
        };
        let target = self.target_flag();
        let now = chrono::Local::now().fixed_offset();
        let mut to_store = Vec::new();
        let mut started = Vec::new();
        for to in message_recipients(body)? {
            let id = new_id();
            let delivered_at = match command {
                Some(command) => {
                    let message = WorkspaceMessage {
                        id: id.clone(),
                        from: self.reviewer.clone(),
                        body: body.to_owned(),
                        thread: thread.map(str::to_owned),
                        to: to.clone(),
                    };
                    let ctx = SendMessageContext {
                        branch: self.branch.as_deref(),
                        agent: to.as_deref(),
                        commit: commit.as_deref(),
                        thread,
                        target: &target,
                    };
                    let spawned = spawn_send_message_command_in(
                        &self.root,
                        &ctx,
                        command,
                        &self.format_message_markdown(&message, true)?,
                    )?;
                    started.push(StartedMessage {
                        message_id: id.clone(),
                        thread_id: thread.map(str::to_owned),
                        agent: to.clone(),
                        spawned,
                    });
                    Some(now)
                }
                None => None,
            };
            to_store.push(StoredMessage {
                id,
                body: body.to_owned(),
                thread: thread.map(str::to_owned),
                to,
                commit: String::new(),
                merge_base: String::new(),
                created_at: now,
                delivered_at,
                done_at: None,
                label: label.map(str::to_owned),
                progress: None,
                answer: None,
            });
        }
        self.update_file(|file| {
            file.messages.extend(to_store);
        })?;
        Ok(started)
    }

    /// Record `agent`'s progress on the latest message about the whole workspace, for the bottom
    /// bar.
    pub fn whole_progress(&self, body: &str, agent: Option<&str>) -> Res<()> {
        let body = body.trim();
        if body.is_empty() {
            return Err(Error::Threads(
                "Progress message cannot be empty".to_owned(),
            ));
        }
        self.update_file(|file| {
            super::store::set_pr_progress(&mut file.messages, "agent", body, agent);
        })
    }

    /// Record `agent`'s answer to the latest message about the whole workspace, for the bottom bar.
    pub fn answer_message(&self, body: &str, agent: Option<&str>) -> Res<()> {
        let mut result = Ok(());
        self.update_file(|file| {
            result =
                super::store::answer_whole_message(&mut file.messages, body, agent, "workspace");
        })?;
        result.map_err(Error::Threads)
    }

    /// Mark the messages about the whole workspace done, clearing the bottom bar.
    pub fn finish_progress(&self) -> Res<()> {
        self.update_file(|file| super::store::finish_pr_messages(&mut file.messages))
    }

    /// Record an in-band agent progress comment on `thread_id` (or message progress if `None`).
    pub(crate) fn record_agent_progress(
        &self,
        thread_id: Option<&str>,
        body: &str,
        agent: &str,
    ) -> Res<()> {
        let Some(tid) = thread_id else {
            return self.update_file(|file| {
                super::store::set_pr_progress(&mut file.messages, "agent", body, Some(agent));
            });
        };
        let mut comment = self.new_comment(body, true);
        comment.agent = Some(agent.to_owned());
        self.update_file(|file| {
            if let Some(thread) = file.threads.iter_mut().find(|t| t.id == tid) {
                replace_unfinished(thread, comment);
            }
        })
    }

    /// Record an in-band agent reply on `thread_id` and mark `message_id` done.
    pub(crate) fn record_agent_reply(
        &self,
        thread_id: &str,
        body: &str,
        agent: &str,
        message_id: &str,
    ) -> Res<()> {
        let mut comment = self.new_comment(body, false);
        comment.agent = Some(agent.to_owned());
        let now = chrono::Local::now().fixed_offset();
        self.update_file(|file| {
            if let Some(thread) = file.threads.iter_mut().find(|t| t.id == thread_id) {
                replace_unfinished(thread, comment);
            }
            if let Some(m) = file.messages.iter_mut().find(|m| m.id == message_id) {
                m.done_at = Some(now);
            }
        })
    }

    /// Mark `message_id` done, optionally removing any unfinished progress comment on `thread_id`.
    pub(crate) fn finish_message(
        &self,
        message_id: &str,
        thread_id: Option<&str>,
        remove_unfinished: bool,
    ) -> Res<()> {
        let now = chrono::Local::now().fixed_offset();
        self.update_file(|file| {
            if let Some(m) = file.messages.iter_mut().find(|m| m.id == message_id) {
                m.done_at = Some(now);
            }
            if remove_unfinished
                && let Some(tid) = thread_id
                && let Some(thread) = file.threads.iter_mut().find(|t| t.id == tid)
            {
                thread.comments.retain(|c| !c.unfinished);
            }
        })
    }

    /// Remove `message_id` from the store (used when `send-message-command` fails before producing
    /// any output).
    pub(crate) fn discard_message(&self, message_id: &str) -> Res<()> {
        self.update_file(|file| {
            file.messages.retain(|m| m.id != message_id);
        })
    }

    /// Synchronous test helper that starts `send-message-command` and waits for it to finish.
    #[cfg(test)]
    pub fn send_message_with_label(
        &self,
        body: &str,
        thread: Option<&str>,
        command: Option<&str>,
        label: Option<&str>,
    ) -> Res<()> {
        use super::store::{MessageStreamEvent, send_message_command_error};
        let started = self.start_message_commands_with_label(body, thread, command, label)?;
        for s in started {
            for ev in s.spawned.events {
                if let MessageStreamEvent::Exited { status, stderr, .. } = ev
                    && !status.success()
                {
                    return Err(send_message_command_error(status, &stderr));
                }
            }
        }
        Ok(())
    }

    /// Take undelivered messages matching `agent`, marking them delivered, and mark earlier
    /// delivered messages matching `agent` done.
    pub(crate) fn take_messages(&self, agent: Option<&str>) -> Res<Vec<WorkspaceMessage>> {
        if self.read_file()?.messages.iter().all(|m| {
            !message_matches_listener(m.to.as_deref(), agent)
                || (m.delivered_at.is_some() && m.done_at.is_some())
        }) {
            return Ok(vec![]);
        }
        let now = chrono::Local::now().fixed_offset();
        let mut taken = vec![];
        self.update_file(|file| {
            for message in &mut file.messages {
                if !message_matches_listener(message.to.as_deref(), agent) {
                    continue;
                }
                if message.delivered_at.is_some() && message.done_at.is_none() {
                    message.done_at = Some(now);
                } else if message.delivered_at.is_none() {
                    message.delivered_at = Some(now);
                    taken.push(WorkspaceMessage {
                        id: message.id.clone(),
                        from: self.reviewer.clone(),
                        body: message.body.clone(),
                        thread: message.thread.clone(),
                        to: message.to.clone(),
                    });
                }
            }
        })?;
        Ok(taken)
    }

    /// Put `messages` back as undelivered if printing failed.
    pub fn undeliver(&self, messages: &[WorkspaceMessage]) -> Res<()> {
        let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
        self.update_file(|file| undeliver_messages(&mut file.messages, &ids))
    }

    fn target_flag(&self) -> String {
        if self.in_git_repo {
            "--workspace".to_owned()
        } else {
            format!(
                "--root {}",
                shell_words::quote(&self.root.to_string_lossy())
            )
        }
    }

    /// All threads in this workspace formatted as markdown.
    pub fn markdown(&self) -> Res<String> {
        let title = self
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        Ok(format!(
            "# Threads in {title}\n{}",
            self.markdown_only(None)?
        ))
    }

    fn markdown_only(&self, only: Option<&str>) -> Res<String> {
        let file = self.read_file()?;
        let threads = self.threads()?;
        let entries = threads
            .iter()
            .filter(|thread| only.is_none_or(|id| thread.id == id))
            .map(|thread| {
                let anchor = &file
                    .threads
                    .iter()
                    .find(|t| t.id == thread.id)
                    .ok_or_else(|| {
                        Error::Threads(format!(
                            "Thread {} changed while threads were printed: print again",
                            thread.id
                        ))
                    })?
                    .anchor;
                let (quote, old_side) = if thread.commit.is_some() {
                    if thread.subject == Subject::Line {
                        (
                            super::store::Quote {
                                before: anchor.before.clone(),
                                text: anchor.text.clone(),
                                after: anchor.after.clone(),
                            },
                            anchor.side == Side::Old,
                        )
                    } else {
                        (
                            super::store::Quote {
                                before: vec![],
                                text: vec![],
                                after: vec![],
                            },
                            false,
                        )
                    }
                } else if matches!(thread.subject, Subject::Review | Subject::Commit) {
                    (
                        super::store::Quote {
                            before: vec![],
                            text: vec![],
                            after: vec![],
                        },
                        false,
                    )
                } else {
                    let lines = self.file_lines(&thread.path)?;
                    (quote_from_lines(thread, anchor, &lines), false)
                };
                Ok(MarkdownThread {
                    thread,
                    old_side,
                    recorded_line: Some(anchor.line),
                    quote,
                })
            })
            .collect::<Res<Vec<_>>>()?;
        Ok(threads_markdown(entries))
    }

    /// Format `message` as `delta tui threads listen` prints it.
    pub fn message_markdown(&self, message: &WorkspaceMessage) -> Res<String> {
        self.format_message_markdown(message, false)
    }

    fn format_message_markdown(&self, message: &WorkspaceMessage, in_band: bool) -> Res<String> {
        let about = match &message.thread {
            Some(thread) => format!(", about thread {thread}"),
            None => String::new(),
        };
        let target = self.target_flag();
        let workspace_name = self
            .root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let mut out = format!(
            "# Message from {} on workspace {workspace_name} ({target}){about}\n\n{}\n",
            message.from, message.body
        );
        let threads = self.markdown_only(message.thread.as_deref())?;
        let deleted = threads.is_empty() && message.thread.is_some();
        if deleted {
            out += "\nThe thread has been deleted since.\n";
        }
        out += &threads;
        if !deleted {
            if in_band && message.thread.is_some() {
                out += "\nAnswer directly in your response; your answer will be posted as a reply \
                        in this thread. Do not run `delta tui threads reply` or `delta tui threads \
                        progress`.\n";
            } else {
                let agent_name = message.to.as_deref().unwrap_or("<your-name>");
                out += &match message.thread.as_deref() {
                    Some(thread) => format!(
                        "\nWhile you work, show your progress in the thread at each step, not only at the start, \
                         with what you have done so far, and what you are doing now, on stdin. Each progress \
                         replaces the last, and your reply replaces it:\n\n\
                         ```sh\n\
                         delta tui threads progress {thread} {target} --agent {agent_name} <<'EOF'\n\
                         <your progress>\n\
                         EOF\n\
                         ```\n\
                         \nTo answer, reply in the thread, with the reply on stdin:\n\n\
                         ```sh\n\
                         delta tui threads reply {thread} {target} --agent {agent_name} <<'EOF'\n\
                         <your reply>\n\
                         EOF\n\
                         ```\n"
                    ),
                    None => whole_answer_markdown(&target, &target, agent_name),
                };
            }
        }
        Ok(out)
    }

    /// All threads as JSON, for tests.
    #[cfg(test)]
    pub fn json(&self) -> Res<serde_json::Value> {
        let file = self.read_file()?;
        let threads = self.threads()?;
        type Place = (Option<(Side, u32)>, Option<u32>);
        let places: HashMap<String, Place> = threads
            .iter()
            .map(|t| (t.id.clone(), (t.line, t.start_line)))
            .collect();
        let threads: Vec<serde_json::Value> = file
            .threads
            .iter()
            .map(|t| {
                let (line, start_line) = places.get(&t.id).copied().unwrap_or_default();
                serde_json::json!({
                    "id": t.id,
                    "path": t.anchor.path,
                    "subject": t.subject,
                    "commit": (!t.anchor.commit.is_empty()).then_some(&t.anchor.commit),
                    "commit_subject": t.anchor.commit_anchor.as_ref().map(|a| &a.subject),
                    "side": t.anchor.side,
                    "line": line.map(|(_, n)| n),
                    "start_line": start_line,
                    "resolved": t.resolved,
                    "comments": t.comments.iter().map(|c| serde_json::json!({
                        "id": c.id,
                        "local_only": true,
                        "unfinished": c.unfinished,
                        "author": c.author,
                        "agent": c.agent,
                        "session": c.session,
                        "body": c.body,
                        "created_at": c.created_at,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        Ok(serde_json::json!({
            "root": file.root,
            "threads": threads,
        }))
    }
}

impl ThreadsBackend for WorkspaceThreads {
    fn threads(&self) -> Res<Vec<Thread>> {
        let file = self.read_file()?;
        let mut files: HashMap<String, Vec<String>> = HashMap::new();
        let mut threads = Vec::with_capacity(file.threads.len());
        for thread in file.threads {
            let anchor = &thread.anchor;
            let (line, anchor_changed, start_line, commit) = if !anchor.commit.is_empty() {
                let line = (thread.subject == Subject::Line).then_some((anchor.side, anchor.line));
                (line, false, anchor.start_line, Some(anchor.commit.clone()))
            } else {
                let located = if matches!(
                    thread.subject,
                    Subject::File
                        | Subject::Review
                        | Subject::Walkthrough
                        | Subject::PrBody
                        | Subject::Commit
                ) || anchor.text.is_empty()
                {
                    None
                } else {
                    if !files.contains_key(&anchor.path) {
                        files.insert(anchor.path.clone(), self.file_lines(&anchor.path)?);
                    }
                    locate(anchor, &files[&anchor.path])
                };
                let line = located.map(|l| (Side::New, l.line));
                let anchor_changed = located.is_some_and(|l| !l.exact);
                let start_line = anchor
                    .start_line
                    .zip(line)
                    .map(|(start, (_, end))| end.saturating_sub(anchor.line.saturating_sub(start)));
                (line, anchor_changed, start_line, None)
            };
            let comments = thread
                .comments
                .into_iter()
                .map(|c| Comment {
                    id: c.id,
                    author: c.author,
                    agent: c.agent.clone(),
                    session: c.session,
                    body: c.body,
                    url: None,
                    created_at: c.created_at,
                    draft: false,
                    local_only: true,
                    unfinished: c.unfinished,
                    reactions: vec![],
                    pending: false,
                    submitted: false,
                    editable: c.agent.is_none(),
                    deletable: true,
                })
                .collect();
            let commit_subject = thread
                .anchor
                .commit_anchor
                .as_ref()
                .map(|a| a.subject.clone());
            threads.push(Thread {
                id: thread.id,
                path: thread.anchor.path,
                line,
                anchor_changed,
                start_line,
                subject: thread.subject,
                resolved: thread.resolved,
                deleted_on_github: false,
                commit,
                commit_subject,
                comments,
            });
        }
        Ok(threads)
    }

    fn reply(&self, thread_id: &str, body: &str) -> Res<&'static str> {
        self.add_reply(thread_id, body)?;
        Ok(ADDED_LOCAL)
    }

    fn comment(&self, path: &str, (side, line): (Side, u32), body: &str) -> Res<String> {
        if side == Side::Old {
            return Err(Error::Threads(
                "Can't comment on a deleted line here: comment on an added or context line, or on the file header"
                    .to_owned(),
            ));
        }
        self.add_comment(path, line, body)
    }

    fn comment_file(&self, path: &str, body: &str) -> Res<String> {
        self.add_file_comment(path, body)
    }

    fn comment_review(&self, body: &str) -> Res<String> {
        self.add_review_comment(body)
    }

    fn comment_commit(&self, oid: &str, patch_id: &str, subject: &str, body: &str) -> Res<String> {
        self.add_commit_comment(oid, patch_id, subject, body)
    }

    fn comment_commit_line(
        &self,
        repo: &git2::Repository,
        oid: &str,
        patch_id: &str,
        subject: &str,
        path: &str,
        line: (Side, u32),
        body: &str,
    ) -> Res<String> {
        self.add_commit_line_comment(repo, oid, patch_id, subject, path, line.0, line.1, body)
    }

    fn comment_commit_file(
        &self,
        oid: &str,
        patch_id: &str,
        subject: &str,
        path: &str,
        body: &str,
    ) -> Res<String> {
        self.add_commit_file_comment(oid, patch_id, subject, path, body)
    }

    fn edit_comment(
        &self,
        _thread_id: &str,
        comment_id: &str,
        body: &str,
        _consent: Consent,
    ) -> Res<&'static str> {
        self.edit(comment_id, body)?;
        Ok("Comment updated")
    }

    fn delete_comment(
        &self,
        _thread_id: &str,
        comment_id: &str,
        _consent: Consent,
    ) -> Res<&'static str> {
        self.delete(comment_id)?;
        Ok("Comment deleted")
    }

    fn working(&self) -> Res<Vec<Working>> {
        Ok(working_messages(&self.read_file()?.messages))
    }

    fn answers(&self) -> Res<Vec<super::Answered>> {
        Ok(super::store::answered_messages(&self.read_file()?.messages))
    }

    fn as_workspace(&self) -> Option<&WorkspaceThreads> {
        Some(self)
    }
}

/// Compute stable git patch-ids for `oids` in one `git log | git patch-id --stable` pipeline.
/// Commits with empty diffs (or merge commits) are omitted from the returned map.
pub(crate) fn commit_patch_ids(repo: &Repository, oids: &[&str]) -> HashMap<String, String> {
    if oids.is_empty() {
        return HashMap::new();
    }
    let dir = repo.workdir().unwrap_or_else(|| repo.path());
    let mut log_cmd = std::process::Command::new("git");
    log_cmd
        .current_dir(dir)
        .args([
            "log",
            "--no-walk=unsorted",
            "--no-ext-diff",
            "--no-textconv",
            "--format=commit %H",
            "-p",
        ])
        .args(oids)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let Ok(mut log_child) = log_cmd.spawn() else {
        return HashMap::new();
    };
    let Some(log_stdout) = log_child.stdout.take() else {
        let _ = log_child.wait();
        return HashMap::new();
    };
    let patch_id_out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["patch-id", "--stable"])
        .stdin(log_stdout)
        .stderr(std::process::Stdio::null())
        .output();
    let _ = log_child.wait();
    let Ok(output) = patch_id_out else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut map = HashMap::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(patch_id), Some(oid)) = (parts.next(), parts.next()) {
            map.insert(oid.to_owned(), patch_id.to_owned());
        }
    }
    map
}

/// Resolve `rev` in `repo` to `(full_oid, patch_id, subject)`.
pub(crate) fn commit_metadata(repo: &Repository, rev: &str) -> Res<(String, String, String)> {
    let commit = repo
        .revparse_single(rev)
        .and_then(|obj| obj.peel_to_commit())
        .map_err(|e| Error::Threads(format!("Couldn't find commit {rev}: {e}")))?;
    let oid = commit.id().to_string();
    let subject = commit.summary().unwrap_or("").to_owned();
    let patch_id = commit_patch_ids(repo, &[oid.as_str()])
        .remove(&oid)
        .unwrap_or_default();
    Ok((oid, patch_id, subject))
}

/// Lines of `path` in `oid`'s tree (`Side::New`) or its first parent's tree (`Side::Old`).
fn commit_file_lines(repo: &Repository, oid: &str, side: Side, path: &str) -> Vec<String> {
    let Ok(oid) = git2::Oid::from_str(oid) else {
        return vec![];
    };
    let Ok(commit) = repo.find_commit(oid) else {
        return vec![];
    };
    let tree = match side {
        Side::New => commit.tree().ok(),
        Side::Old => commit.parent(0).ok().and_then(|p| p.tree().ok()),
    };
    let Some(tree) = tree else {
        return vec![];
    };
    let Ok(entry) = tree.get_path(Path::new(path)) else {
        return vec![];
    };
    let Ok(blob) = repo.find_blob(entry.id()) else {
        return vec![];
    };
    String::from_utf8_lossy(blob.content())
        .lines()
        .map(str::to_owned)
        .collect()
}

/// How to answer a message about the whole workspace or PR, whose threads `target` selects, and
/// `reply_target` selects for a reply.
pub(crate) fn whole_answer_markdown(target: &str, reply_target: &str, agent_name: &str) -> String {
    format!(
        "\nWhile you work, show your progress in the bottom bar at each step, not only at the start, \
         with what you have done so far, and what you are doing now, on stdin. Each progress \
         replaces the last:\n\n\
         ```sh\n\
         delta tui threads progress {target} --agent {agent_name} <<'EOF'\n\
         <your progress>\n\
         EOF\n\
         ```\n\
         \nTo answer a comment, reply in its thread, with the reply on stdin:\n\n\
         ```sh\n\
         delta tui threads reply <thread-id> {reply_target} --agent {agent_name} <<'EOF'\n\
         <your reply>\n\
         EOF\n\
         ```\n\
         \nTo answer the message itself, reply with no thread id. Your answer shows in the bottom \
         bar, so keep it short:\n\n\
         ```sh\n\
         delta tui threads reply {target} --agent {agent_name} <<'EOF'\n\
         <your answer>\n\
         EOF\n\
         ```\n\
         \nIf you don't answer the message itself, clear the bottom bar when you have finished:\n\n\
         ```sh\n\
         delta tui threads progress {target} --done\n\
         ```\n"
    )
}
