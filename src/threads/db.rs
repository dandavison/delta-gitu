//! The SQLite databases threads, reviews and messages are stored in: one in each repository's
//! shared git directory (`git rev-parse --git-common-dir`), for its reviews and its worktrees'
//! threads, and one in delta's data directory, for threads on directories outside git. Both have
//! the same schema.
//!
//! A database is migrated when opened, by running the migrations it hasn't had, in one
//! transaction that also sets its `user_version`, the number of migrations it has had. A database
//! migrated by a newer delta is refused.

use super::store::{
    Anchor, CommitAnchor, StoredAnswer, StoredComment, StoredMessage, StoredThread,
};
use super::{Reaction, Side, Subject};
use crate::{Res, error::Error};
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior,
    params, types::Type,
};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::HashMap,
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

/// The name of a database file.
pub(crate) const FILE_NAME: &str = "delta.sqlite3";

/// The schema's migrations, oldest first. A released migration is never edited, removed or
/// squashed, so that a database written by any earlier delta can be migrated. Each released
/// schema version has a fixture in `src/tests/fixtures/schema/`.
const MIGRATIONS: &[&str] = &[include_str!("migrations/1.sql")];

/// How long to wait for another delta to finish writing.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// The repository database of the repository whose shared git directory is `common_dir`.
pub(crate) fn repository_path(common_dir: &Path) -> PathBuf {
    common_dir.join("delta").join(FILE_NAME)
}

/// The database for directories outside git, in delta's data directory.
pub(crate) fn directory_path() -> PathBuf {
    data_dir().join(FILE_NAME)
}

/// delta's data directory: `DELTA_THREADS_DIR`, or `$XDG_DATA_HOME/delta`, or
/// `~/.local/share/delta`.
pub(crate) fn data_dir() -> PathBuf {
    if let Some(dir) = env::var_os("DELTA_THREADS_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(xdg) = env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("delta");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("delta");
    }
    env::temp_dir().join("delta")
}

/// A connection to a database.
pub(crate) struct Db {
    connection: Connection,
    path: PathBuf,
}

impl Db {
    /// Open the database at `path`, creating it if there is none, and migrate it.
    pub fn open(path: &Path) -> Res<Self> {
        if !path.exists() {
            create(path, MIGRATIONS)?;
        }
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| sql_error(path, e))?;
        Self::init(connection, path, MIGRATIONS)
    }

    /// Open the database at `path`, if there is one, or if there are old JSON files for a new
    /// one to take in, and migrate it.
    pub fn open_existing(path: &Path) -> Res<Option<Self>> {
        if !path.exists() && !old_json_exists(path)? {
            return Ok(None);
        }
        Self::open(path).map(Some)
    }

    fn init(mut connection: Connection, path: &Path, migrations: &[&str]) -> Res<Self> {
        let fail = |e| sql_error(path, e);
        connection.busy_timeout(BUSY_TIMEOUT).map_err(fail)?;
        use_wal(&connection, path)?;
        migrate(&mut connection, path, migrations)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(fail)?;
        Ok(Self {
            connection,
            path: path.to_owned(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run `read` in a transaction that sees one version of the database.
    pub fn read<T>(&mut self, read: impl FnOnce(&Transaction) -> Res<T>) -> Res<T> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(|e| sql_error(&self.path, e))?;
        read(&transaction)
    }

    /// Run `write` in a transaction that no other connection can write in until it commits, and
    /// commit it if `write` succeeds.
    pub fn write<T>(&mut self, write: impl FnOnce(&Transaction) -> Res<T>) -> Res<T> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| sql_error(&self.path, e))?;
        let value = write(&transaction)?;
        transaction.commit().map_err(|e| sql_error(&self.path, e))?;
        Ok(value)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        // As SQLite advises for a connection about to close.
        let _ = self.connection.execute_batch("PRAGMA optimize;");
    }
}

/// Whether there are JSON files of threads, as delta stored them before it used SQLite, for a new
/// database at `path` to take in.
fn old_json_exists(path: &Path) -> Res<bool> {
    Ok(crate::pr::local::old_reviews_exist(&old_reviews_dir(path))?
        || super::workspace::old_json_exists(path)?)
}

/// Where delta stored a repository's reviews as JSON files before it used SQLite, beside the
/// repository's database at `path`.
fn old_reviews_dir(path: &Path) -> PathBuf {
    path.with_file_name("review")
}

/// Create the database at `path`, migrated and in WAL mode, with what is in the JSON files delta
/// stored threads in before it used SQLite, unless another delta creates it first. It is made
/// beside `path` and then linked there, so that no other delta can open it before it is whole: a
/// database is made WAL only when no other connection has it open.
fn create(path: &Path, migrations: &[&str]) -> Res<()> {
    static CREATED: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().expect("a database is in a directory");
    let fail = |e: io::Error| Error::Threads(format!("Couldn't create {}: {e}", path.display()));
    fs::create_dir_all(dir).map_err(fail)?;
    let partial = path.with_file_name(format!(
        "{FILE_NAME}.{}.{}.new",
        std::process::id(),
        CREATED.fetch_add(1, Ordering::Relaxed)
    ));
    let made = (|| {
        let mut connection = Connection::open(&partial).map_err(|e| sql_error(&partial, e))?;
        use_wal(&connection, &partial)?;
        migrate(&mut connection, &partial, migrations)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(|e| sql_error(&partial, e))?;
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| sql_error(&partial, e))?;
        crate::pr::local::take_in_old_reviews(&tx, &old_reviews_dir(path))?;
        super::workspace::take_in_old_json(&tx, path)?;
        tx.commit().map_err(|e| sql_error(&partial, e))
    })();
    if let Err(e) = made {
        let _ = fs::remove_file(&partial);
        return Err(e);
    }
    let linked = match fs::hard_link(&partial, path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        linked => linked,
    };
    fs::remove_file(&partial).map_err(fail)?;
    linked.map_err(fail)
}

/// Put the database at `path` in WAL mode, which is kept in the database once it is set.
fn use_wal(connection: &Connection, path: &Path) -> Res<()> {
    let mode = connection
        .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
        .map_err(|e| sql_error(path, e))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(Error::Threads(format!(
            "Couldn't use {}: its journal mode is {mode}, and couldn't be made WAL",
            path.display()
        )));
    }
    Ok(())
}

/// Run the migrations the database at `path` hasn't had. They run with foreign keys off, as
/// SQLite's procedure for changing a table needs, and are checked before they commit.
fn migrate(connection: &mut Connection, path: &Path, migrations: &[&str]) -> Res<()> {
    let fail = |e| sql_error(path, e);
    let version = |connection: &Connection| -> Res<usize> {
        let version: usize = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .map_err(fail)?;
        if version > migrations.len() {
            return Err(newer(path));
        }
        Ok(version)
    };
    let before = version(connection)?;
    if before == migrations.len() {
        return Ok(());
    }
    if before > 0 {
        back_up(connection, path, before)?;
    }
    let tx = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(fail)?;
    // Again, now that no other delta can be migrating it.
    let before = version(&tx)?;
    for migration in &migrations[before..] {
        tx.execute_batch(migration)
            .map_err(|e| Error::Threads(format!("Couldn't migrate {}: {e}", path.display())))?;
    }
    let violations = tx
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut statement| {
            statement
                .query_map([], |_| Ok(()))?
                .collect::<rusqlite::Result<Vec<()>>>()
        })
        .map(|rows| rows.len())
        .map_err(fail)?;
    if violations > 0 {
        return Err(Error::Threads(format!(
            "Couldn't migrate {}: it would break {violations} references between rows",
            path.display()
        )));
    }
    tx.pragma_update(None, "user_version", migrations.len())
        .map_err(fail)?;
    tx.commit().map_err(fail)
}

/// Copy the database at `path`, at schema version `version`, beside it before migrating it.
fn back_up(connection: &Connection, path: &Path, version: usize) -> Res<()> {
    let backup = path.with_extension(format!("sqlite3.v{version}.bak"));
    // Written whole and then renamed, so that a backup is never one part written.
    let partial = path.with_extension(format!("sqlite3.v{version}.bak.{}.tmp", std::process::id()));
    let fail = |e: String| {
        Error::Threads(format!(
            "Couldn't back up {} to {} before migrating it: {e}",
            path.display(),
            backup.display()
        ))
    };
    connection
        .execute("VACUUM INTO ?1", [partial.to_string_lossy()])
        .map_err(|e| fail(e.to_string()))?;
    fs::rename(&partial, &backup).map_err(|e| fail(e.to_string()))
}

fn newer(path: &Path) -> Error {
    Error::Threads(format!(
        "{} was written by a newer delta. Upgrade delta (your comments are safe; do not delete \
         the file)",
        path.display()
    ))
}

/// What went wrong reading or writing the database at `path`.
pub(crate) fn sql_error(path: &Path, e: rusqlite::Error) -> Error {
    if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) {
        return Error::Threads(format!(
            "Couldn't write threads: another delta has kept {} locked for over {}s",
            path.display(),
            BUSY_TIMEOUT.as_secs()
        ));
    }
    Error::Threads(format!("Couldn't use {}: {e}", path.display()))
}

/// How often `threads listen` looks for commits to a database by other connections. SQLite tells
/// no other process of a commit, and file events don't say when one can be seen: a commit writes
/// to the `-wal` file before it can be seen, and nothing after. So, as SQLite's maintainers
/// advise, delta keeps a connection open and reads `PRAGMA data_version`: this often in `threads
/// listen`, and on each update in the TUI, whose main loop wakes every 100ms.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// Waits for another connection to commit to one of some databases.
pub(crate) struct Commits {
    databases: Vec<Changes>,
}

impl Commits {
    /// Wait for commits to the databases at `paths`, which need not exist yet. What is committed
    /// before this returns is not waited for.
    pub fn new(paths: impl IntoIterator<Item = PathBuf>) -> Res<Self> {
        let mut databases: Vec<Changes> = vec![];
        for path in paths {
            if !databases.iter().any(|d| d.path() == path) {
                databases.push(Changes::new(path));
            }
        }
        for database in &mut databases {
            database.changed()?;
        }
        Ok(Self { databases })
    }

    /// Wait until another connection commits to one of the databases.
    pub fn wait(&mut self) -> Res<()> {
        loop {
            std::thread::sleep(POLL_INTERVAL);
            let mut changed = false;
            for database in &mut self.databases {
                changed |= database.changed()?;
            }
            if changed {
                return Ok(());
            }
        }
    }
}

/// Notices commits to a database by other connections, in this process or another.
pub(crate) struct Changes {
    path: PathBuf,
    /// How long to wait to look while the database is busy.
    busy_timeout: Duration,
    watching: Option<(Connection, i64)>,
}

impl Changes {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            busy_timeout: BUSY_TIMEOUT,
            watching: None,
        }
    }

    /// Changes that are looked for without waiting, as by the TUI on each update: while the
    /// database is busy, as while another delta recovers it after a crash, there is said to be no
    /// change, and the next look looks again. What is committed before this returns is not a
    /// change.
    pub fn without_waiting(path: PathBuf) -> Res<Self> {
        let mut changes = Self {
            path,
            busy_timeout: Duration::ZERO,
            watching: None,
        };
        changes.changed()?;
        Ok(changes)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Whether another connection has committed to the database since last asked, or it has
    /// come to exist. Opening the database here keeps it open, so that its `-wal` file isn't
    /// removed and created again as other connections close and open.
    pub fn changed(&mut self) -> Res<bool> {
        let path = &self.path;
        let data_version = |connection: &Connection| match connection.pragma_query_value(
            None,
            "data_version",
            |row| row.get::<_, i64>(0),
        ) {
            Ok(version) => Ok(Some(version)),
            Err(e) if e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => Ok(None),
            Err(e) => Err(sql_error(path, e)),
        };
        match &mut self.watching {
            Some((connection, last)) => {
                let Some(now) = data_version(connection)? else {
                    return Ok(false);
                };
                let changed = now != *last;
                *last = now;
                Ok(changed)
            }
            None => {
                if !path.exists() {
                    return Ok(false);
                }
                let connection = Connection::open_with_flags(
                    path,
                    OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                )
                .map_err(|e| sql_error(path, e))?;
                connection
                    .busy_timeout(self.busy_timeout)
                    .map_err(|e| sql_error(path, e))?;
                let Some(now) = data_version(&connection)? else {
                    return Ok(false);
                };
                self.watching = Some((connection, now));
                Ok(true)
            }
        }
    }
}

/// What threads and messages belong to.
pub(crate) enum Target<'a> {
    /// The branch `head` into the branch `base`.
    Review { head: &'a str, base: &'a str },
    /// A worktree of the repository, by git's id for it: '' for the main worktree.
    Worktree(&'a str),
    /// A directory outside git, by its canonical path.
    Directory(&'a str),
}

impl Target<'_> {
    /// The target's id, if it has been written to.
    pub fn id(&self, tx: &Transaction) -> rusqlite::Result<Option<i64>> {
        let (condition, params): (&str, Vec<&str>) = match self {
            Target::Review { head, base } => (
                "kind = 'review' AND head = ?1 AND base = ?2",
                vec![head, base],
            ),
            Target::Worktree(worktree) => ("kind = 'worktree' AND worktree = ?1", vec![worktree]),
            Target::Directory(dir) => ("kind = 'directory' AND dir = ?1", vec![dir]),
        };
        tx.query_row(
            &format!("SELECT id FROM targets WHERE {condition}"),
            rusqlite::params_from_iter(params),
            |row| row.get(0),
        )
        .optional()
    }

    /// The target's id, recording the target if it hasn't been.
    pub fn id_or_insert(&self, tx: &Transaction) -> rusqlite::Result<i64> {
        if let Some(id) = self.id(tx)? {
            return Ok(id);
        }
        match self {
            Target::Review { head, base } => tx.execute(
                "INSERT INTO targets (kind, head, base) VALUES ('review', ?1, ?2)",
                [head, base],
            ),
            Target::Worktree(worktree) => tx.execute(
                "INSERT INTO targets (kind, worktree) VALUES ('worktree', ?1)",
                [worktree],
            ),
            Target::Directory(dir) => tx.execute(
                "INSERT INTO targets (kind, dir) VALUES ('directory', ?1)",
                [dir],
            ),
        }?;
        Ok(tx.last_insert_rowid())
    }
}

/// The text a value of a unit-variant enum is serialized as.
pub(crate) fn enum_text<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(text)) => text,
        other => unreachable!("an enum's variants serialize as strings: {other:?}"),
    }
}

/// The value of a unit-variant enum serialized as the text in column `i` of `row`.
pub(crate) fn enum_from<T: DeserializeOwned>(row: &Row, i: usize) -> rusqlite::Result<T> {
    let text: String = row.get(i)?;
    serde_json::from_value(serde_json::Value::String(text))
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e)))
}

pub(crate) fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("stored values serialize as JSON")
}

/// The value serialized as JSON in column `i` of `row`.
pub(crate) fn json_from<T: DeserializeOwned>(row: &Row, i: usize) -> rusqlite::Result<T> {
    let text: String = row.get(i)?;
    serde_json::from_str(&text)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(i, Type::Text, Box::new(e)))
}

/// `Some(text)` for non-empty text, as stored for a value whose empty string means none.
fn non_empty(text: &str) -> Option<&str> {
    (!text.is_empty()).then_some(text)
}

/// The threads of the target `target`, in order.
pub(crate) fn load_threads(tx: &Transaction, target: i64) -> rusqlite::Result<Vec<StoredThread>> {
    let mut reactions: HashMap<(String, i64), Vec<Reaction>> = HashMap::new();
    let mut statement = tx.prepare(
        "SELECT thread_id, comment_position, emoji, count, people FROM github_reactions
         WHERE target_id = ?1 ORDER BY thread_id, comment_position, position",
    )?;
    let mut rows = statement.query([target])?;
    while let Some(row) = rows.next()? {
        reactions
            .entry((row.get(0)?, row.get(1)?))
            .or_default()
            .push(Reaction {
                emoji: row.get(2)?,
                count: row.get(3)?,
                people: json_from(row, 4)?,
            });
    }

    let mut comments: HashMap<String, Vec<StoredComment>> = HashMap::new();
    let mut statement = tx.prepare(
        "SELECT thread_id, position, id, pr_review_id, author, agent, session, body, created_at,
                github_id, url, posting_since, unfinished
         FROM comments WHERE target_id = ?1 ORDER BY thread_id, position",
    )?;
    let mut rows = statement.query([target])?;
    while let Some(row) = rows.next()? {
        let thread: String = row.get(0)?;
        let position: i64 = row.get(1)?;
        let comment = StoredComment {
            id: row.get(2)?,
            review: row.get(3)?,
            author: row.get(4)?,
            agent: row.get(5)?,
            session: row.get(6)?,
            body: row.get(7)?,
            created_at: row.get(8)?,
            github: row.get(9)?,
            url: row.get(10)?,
            posting_since: row.get(11)?,
            reactions: reactions
                .remove(&(thread.clone(), position))
                .unwrap_or_default(),
            unfinished: row.get(12)?,
        };
        comments.entry(thread).or_default().push(comment);
    }

    let mut statement = tx.prepare(
        "SELECT id, subject, resolved, github_id, path, side, line, start_line, anchor_commit,
                line_text, lines_before, lines_after, commit_oid, commit_patch_id, commit_subject
         FROM threads WHERE target_id = ?1 ORDER BY position",
    )?;
    let mut rows = statement.query([target])?;
    let mut threads = vec![];
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let commit_anchor = match row.get::<_, Option<String>>(12)? {
            Some(oid) => Some(CommitAnchor {
                oid,
                patch_id: row.get(13)?,
                subject: row.get(14)?,
            }),
            None => None,
        };
        threads.push(StoredThread {
            comments: comments.remove(&id).unwrap_or_default(),
            id,
            subject: enum_from::<Subject>(row, 1)?,
            resolved: row.get(2)?,
            github: row.get(3)?,
            anchor: Anchor {
                path: row.get(4)?,
                side: enum_from::<Side>(row, 5)?,
                line: row.get(6)?,
                start_line: row.get(7)?,
                commit: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
                text: json_from(row, 9)?,
                before: json_from(row, 10)?,
                after: json_from(row, 11)?,
                commit_anchor,
            },
        });
    }
    Ok(threads)
}

/// Make `threads` the threads of the target `target`.
pub(crate) fn save_threads(
    tx: &Transaction,
    target: i64,
    threads: &[StoredThread],
) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM threads WHERE target_id = ?1", [target])?;
    let mut insert_thread = tx.prepare(
        "INSERT INTO threads (target_id, position, id, subject, resolved, github_id, path, side,
                              line, start_line, anchor_commit, line_text, lines_before,
                              lines_after, commit_oid, commit_patch_id, commit_subject)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
    )?;
    let mut insert_comment = tx.prepare(
        "INSERT INTO comments (target_id, thread_id, position, id, pr_review_id, author, agent,
                               session, body, created_at, github_id, url, posting_since,
                               unfinished)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )?;
    let mut insert_reaction = tx.prepare(
        "INSERT INTO github_reactions (target_id, thread_id, comment_position, position, emoji,
                                       count, people)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for (position, thread) in threads.iter().enumerate() {
        let anchor = &thread.anchor;
        let commit_anchor = anchor.commit_anchor.as_ref();
        insert_thread.execute(params![
            target,
            position,
            thread.id,
            enum_text(&thread.subject),
            thread.resolved,
            thread.github,
            anchor.path,
            enum_text(&anchor.side),
            anchor.line,
            anchor.start_line,
            non_empty(&anchor.commit),
            json_text(&anchor.text),
            json_text(&anchor.before),
            json_text(&anchor.after),
            commit_anchor.map(|c| &c.oid),
            commit_anchor.map(|c| &c.patch_id),
            commit_anchor.map(|c| &c.subject),
        ])?;
        for (comment_position, comment) in thread.comments.iter().enumerate() {
            insert_comment.execute(params![
                target,
                thread.id,
                comment_position,
                comment.id,
                comment.review,
                comment.author,
                comment.agent,
                comment.session,
                comment.body,
                comment.created_at,
                comment.github,
                comment.url,
                comment.posting_since,
                comment.unfinished,
            ])?;
            for (position, reaction) in comment.reactions.iter().enumerate() {
                insert_reaction.execute(params![
                    target,
                    thread.id,
                    comment_position,
                    position,
                    reaction.emoji,
                    reaction.count,
                    json_text(&reaction.people),
                ])?;
            }
        }
    }
    Ok(())
}

/// The messages of the target `target`, in order.
pub(crate) fn load_messages(tx: &Transaction, target: i64) -> rusqlite::Result<Vec<StoredMessage>> {
    let mut statement = tx.prepare(
        "SELECT id, thread_id, body, to_agent, label, head_commit, merge_base, created_at,
                delivered_at, done_at, progress, answer_body, answer_agent, answered_at
         FROM messages WHERE target_id = ?1 ORDER BY position",
    )?;
    let mut rows = statement.query([target])?;
    let mut messages = vec![];
    while let Some(row) = rows.next()? {
        let answer = match row.get::<_, Option<String>>(11)? {
            Some(body) => Some(StoredAnswer {
                body,
                agent: row.get(12)?,
                at: row.get(13)?,
            }),
            None => None,
        };
        messages.push(StoredMessage {
            id: row.get(0)?,
            thread: row.get(1)?,
            body: row.get(2)?,
            to: row.get(3)?,
            label: row.get(4)?,
            commit: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
            merge_base: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
            created_at: row.get(7)?,
            delivered_at: row.get(8)?,
            done_at: row.get(9)?,
            progress: row.get(10)?,
            answer,
        });
    }
    Ok(messages)
}

/// Make `messages` the messages of the target `target`.
pub(crate) fn save_messages(
    tx: &Transaction,
    target: i64,
    messages: &[StoredMessage],
) -> rusqlite::Result<()> {
    tx.execute("DELETE FROM messages WHERE target_id = ?1", [target])?;
    let mut insert = tx.prepare(
        "INSERT INTO messages (target_id, position, id, thread_id, body, to_agent, label,
                               head_commit, merge_base, created_at, delivered_at, done_at,
                               progress, answer_body, answer_agent, answered_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
    )?;
    for (position, message) in messages.iter().enumerate() {
        let answer = message.answer.as_ref();
        insert.execute(params![
            target,
            position,
            message.id,
            message.thread,
            message.body,
            message.to,
            message.label,
            non_empty(&message.commit),
            non_empty(&message.merge_base),
            message.created_at,
            message.delivered_at,
            message.done_at,
            message.progress,
            answer.map(|a| &a.body),
            answer.and_then(|a| a.agent.as_ref()),
            answer.map(|a| a.at),
        ])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_database_has_every_migration_and_is_in_wal_mode() {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);

        drop(Db::open(&path).unwrap());

        let connection = Connection::open(&path).unwrap();
        let version: usize = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, MIGRATIONS.len());
        let mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let files: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".new"))
            .collect();
        assert!(files.is_empty(), "{files:?}");
    }

    #[test]
    fn deltas_opening_a_new_database_at_once_all_migrate_it() {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);
        let openers: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || Db::open(&path).map(drop))
            })
            .collect();
        for opener in openers {
            opener.join().unwrap().unwrap();
        }
    }

    /// The schema of a new database, as `src/threads/schema.sql` has it: every table's, index's
    /// and trigger's SQL, in the order the migrations made them.
    fn schema_sql() -> String {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);
        drop(Db::open(&path).unwrap());
        let connection = Connection::open(&path).unwrap();
        let mut statement = connection
            .prepare(
                "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
                 ORDER BY rowid",
            )
            .unwrap();
        let statements: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        format!(
            "-- The schema of delta's databases at schema version {}: what the migrations in\n\
             -- src/threads/migrations/ make of an empty database. Generated by `make db-schema`:\n\
             -- don't edit it.\n\n{};\n",
            MIGRATIONS.len(),
            statements.join(";\n\n")
        )
    }

    /// `src/threads/schema.sql` is the schema the migrations make, so that the schema can be read
    /// in one place, and a change to it shows in a diff. With `DELTA_WRITE_SCHEMA=1`, as
    /// `make db-schema` runs it, this writes it.
    #[test]
    fn the_schema_file_is_the_schema_the_migrations_make() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/threads/schema.sql");
        let schema = schema_sql();
        if env::var_os("DELTA_WRITE_SCHEMA").is_some() {
            fs::write(&file, schema).unwrap();
            return;
        }
        let written = fs::read_to_string(&file).unwrap_or_default();
        assert!(
            written == schema,
            "{} is not the schema the migrations make: run `make db-schema`",
            file.display()
        );
    }

    /// Each released schema version has a fixture, a database at that version with rows in
    /// every table, which every later delta must migrate and read, and a query that selects what
    /// users wrote in it, which every later delta must read unchanged.
    #[test]
    fn every_schema_version_has_a_fixture() {
        for version in 1..=MIGRATIONS.len() {
            for fixture in [
                format!("src/tests/fixtures/schema/v{version}.sql"),
                format!("src/tests/fixtures/user-data/v{version}.sql"),
            ] {
                let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
                assert!(fixture.exists(), "no fixture {}", fixture.display());
            }
        }
    }

    #[test]
    fn waiting_for_commits_wakes_for_another_connections_commit_and_not_its_reads() {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);
        drop(Db::open(&path).unwrap());
        let mut commits = Commits::new([path.clone()]).unwrap();
        let waiting = std::thread::spawn(move || commits.wait());

        for _ in 0..5 {
            Db::open(&path)
                .unwrap()
                .read(|tx| Ok(Target::Directory("/a").id(tx).unwrap()))
                .unwrap();
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(!waiting.is_finished(), "woke without a commit");

        Db::open(&path)
            .unwrap()
            .write(|tx| Ok(Target::Directory("/a").id_or_insert(tx).unwrap()))
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !waiting.is_finished() {
            assert!(
                std::time::Instant::now() < deadline,
                "didn't wake for a commit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        waiting.join().unwrap().unwrap();
    }

    #[test]
    fn a_database_is_backed_up_before_it_is_migrated() {
        let dir = temp_dir::TempDir::new().unwrap();
        let path = dir.path().join(FILE_NAME);
        let first = ["CREATE TABLE a (x INTEGER) STRICT;"];
        let both = [
            "CREATE TABLE a (x INTEGER) STRICT;",
            "CREATE TABLE b (y INTEGER) STRICT;",
        ];
        let connection = Connection::open(&path).unwrap();
        Db::init(connection, &path, &first).unwrap();

        let connection = Connection::open(&path).unwrap();
        Db::init(connection, &path, &both).unwrap();

        let backup = Connection::open(dir.path().join("delta.sqlite3.v1.bak")).unwrap();
        let version: i64 = backup
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 1);
    }
}
