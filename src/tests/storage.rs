//! Where threads, reviews and messages are stored: a SQLite database in the repository's shared
//! git directory for its reviews and its worktrees' threads, and one in delta's data directory
//! for threads on directories outside git.

use super::local_pr::{review_cli, review_cli_with_input, setup};
use super::*;
use std::path::{Path, PathBuf};

fn repository_database(dir: &Path) -> PathBuf {
    dir.join(".git/delta/delta.sqlite3")
}

fn directory_database() -> PathBuf {
    PathBuf::from(std::env::var_os("DELTA_THREADS_DIR").unwrap()).join("delta.sqlite3")
}

/// The bodies of the comments in `database` on threads of the targets `condition` selects, in
/// order.
fn bodies(database: &Path, condition: &str, params: impl rusqlite::Params) -> Vec<String> {
    let db =
        rusqlite::Connection::open_with_flags(database, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap_or_else(|e| panic!("{}: {e}", database.display()));
    let mut statement = db
        .prepare(&format!(
            "SELECT comments.body FROM comments
             JOIN targets ON targets.id = comments.target_id
             JOIN threads ON threads.target_id = comments.target_id
                         AND threads.id = comments.thread_id
             WHERE {condition}
             ORDER BY threads.position, comments.position"
        ))
        .unwrap();
    statement
        .query_map(params, |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn a_review_comment_is_stored_in_the_repositorys_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);

    review_cli_with_input(
        &ctx.dir,
        &["comment", "--path", "lines.txt", "--line", "2"],
        "hello",
    )
    .unwrap();

    assert_eq!(
        bodies(
            &repository_database(&ctx.dir),
            "targets.kind = 'review' AND targets.head = ?1 AND targets.base = ?2",
            ["feature", "main"],
        ),
        ["hello"]
    );
    let review_dir = ctx.dir.join(".git/delta/review");
    let json: Vec<_> = std::fs::read_dir(&review_dir)
        .map(|entries| {
            entries
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
                .collect()
        })
        .unwrap_or_default();
    assert!(json.is_empty(), "{json:?}");
}

#[test]
fn workspace_threads_are_stored_in_the_repositorys_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);

    review_cli_with_input(
        &ctx.dir,
        &[
            "comment",
            "--workspace",
            "--path",
            "lines.txt",
            "--line",
            "1",
        ],
        "on the worktree",
    )
    .unwrap();

    assert_eq!(
        bodies(
            &repository_database(&ctx.dir),
            "targets.kind = 'worktree' AND targets.worktree = ''",
            [],
        ),
        ["on the worktree"]
    );
}

#[test]
fn a_linked_worktrees_threads_survive_moving_it() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    // Relative, as on Windows `ctx.dir` has a prefix git can't create directories under.
    run(
        &ctx.dir,
        &["git", "worktree", "add", "../linked", "-b", "linked"],
    );
    let linked = ctx.dir.parent().unwrap().join("linked");
    review_cli_with_input(
        &linked,
        &[
            "comment",
            "--workspace",
            "--path",
            "lines.txt",
            "--line",
            "1",
        ],
        "before moving",
    )
    .unwrap();

    run(
        &ctx.dir,
        &["git", "worktree", "move", "../linked", "../moved"],
    );

    let moved = ctx.dir.parent().unwrap().join("moved");
    let shown = review_cli(&moved, &["show", "--workspace"]);
    assert!(shown.contains("before moving"), "{shown}");
}

#[test]
fn threads_outside_git_are_stored_in_the_data_directorys_database() {
    // So that the data directory is the tests', not the user's.
    helpers::set_env_vars();
    let dir = temp_dir::TempDir::new().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("notes.md"), "# Notes\nhello\n").unwrap();
    let root_str = root.to_str().unwrap();

    review_cli_with_input(
        &root,
        &[
            "comment", "--root", root_str, "--path", "notes.md", "--line", "2",
        ],
        "outside git",
    )
    .unwrap();

    assert_eq!(
        bodies(
            &directory_database(),
            "targets.kind = 'directory' AND targets.dir = ?1",
            [root_str],
        ),
        ["outside git"]
    );
}

#[test]
fn a_database_written_by_a_newer_delta_is_refused() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let database = repository_database(&ctx.dir);
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();
    rusqlite::Connection::open(&database)
        .unwrap()
        .pragma_update(None, "user_version", 1000)
        .unwrap();

    let error = review_cli_with_input(&ctx.dir, &["show", "--workspace"], "")
        .unwrap_err()
        .to_string();

    assert!(error.contains("was written by a newer delta"), "{error}");
    assert!(error.contains("Upgrade delta"), "{error}");
}

#[test]
fn reading_threads_creates_no_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);

    review_cli(&ctx.dir, &["show", "--workspace"]);
    review_cli(&ctx.dir, &["show"]);

    assert!(!repository_database(&ctx.dir).exists());
}

fn common_dir(dir: &Path) -> PathBuf {
    git2::Repository::open(dir)
        .unwrap()
        .commondir()
        .to_path_buf()
}

/// What is recorded of the review of `head` into `base` in the repository at `dir`, as JSON.
pub(super) fn review_store(dir: &Path, head: &str, base: &str) -> serde_json::Value {
    crate::pr::local::recorded_json(&common_dir(dir), head, base)
        .unwrap_or_else(|| panic!("nothing is recorded of {head} into {base}"))
}

/// Whether anything is recorded of the review of `head` into `base` in the repository at `dir`.
pub(super) fn review_recorded(dir: &Path, head: &str, base: &str) -> bool {
    crate::pr::local::recorded_json(&common_dir(dir), head, base).is_some()
}

/// Make `json`, as [`review_store`] gives it, what is recorded of the review of `head` into
/// `base` in the repository at `dir`.
pub(super) fn set_review_store(dir: &Path, head: &str, base: &str, json: serde_json::Value) {
    crate::pr::local::record_json(&common_dir(dir), head, base, json);
}

/// What is recorded of the workspace threads of `root`, as JSON.
pub(super) fn workspace_store(root: &Path) -> serde_json::Value {
    crate::threads::workspace::recorded_json(root)
}

/// The schema of the database at `path`: each table's, index's and trigger's SQL, without the
/// statistics tables SQLite makes for itself.
fn schema(path: &Path) -> Vec<(String, String, Option<String>)> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut statement = db
        .prepare(
            "SELECT type, name, sql FROM sqlite_schema WHERE name NOT LIKE 'sqlite_stat%'
             ORDER BY type, name",
        )
        .unwrap();
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The fixtures of the released schema versions, oldest first: a database at each, with rows in
/// every table.
fn schema_fixtures() -> Vec<(usize, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tests/fixtures/schema");
    let mut fixtures: Vec<(usize, PathBuf)> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let version = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.strip_prefix('v'))
                .and_then(|n| n.parse().ok())
                .unwrap_or_else(|| panic!("not a schema fixture: {}", path.display()));
            (version, path)
        })
        .collect();
    fixtures.sort();
    fixtures
}

/// What users wrote in the fixture database at `path`, at schema version `version`, as the query
/// for that version, `src/tests/fixtures/user-data/v<version>.sql`, selects it: a JSON object for
/// each thread, comment, message, walkthrough and walkthrough step. Each query is written for its
/// version's schema and never changes, so that what users wrote is checked against what delta reads
/// after migrating, without a copy of the data.
fn user_data_in_fixture(path: &Path, version: usize) -> Vec<serde_json::Value> {
    let query = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(format!("src/tests/fixtures/user-data/v{version}.sql"));
    let query =
        std::fs::read_to_string(&query).unwrap_or_else(|e| panic!("{}: {e}", query.display()));
    let db = rusqlite::Connection::open(path).unwrap();
    let mut statement = db.prepare(&query).unwrap();
    let rows: Vec<String> = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let written: Vec<serde_json::Value> = rows
        .iter()
        .map(|row| normalize_times(serde_json::from_str(row).unwrap()))
        .collect();
    assert!(!written.is_empty(), "v{version}: the query selects nothing");
    written
}

/// What delta reads of what users wrote, from `recorded` as `database_json` gives it, as the
/// objects [`user_data_in_fixture`] selects.
fn user_data_read(recorded: &serde_json::Value) -> Vec<serde_json::Value> {
    use serde_json::json;
    let mut read = vec![];
    for target in recorded.as_array().unwrap() {
        let stored = if target["review"].is_null() {
            target
        } else {
            &target["review"]
        };
        for thread in stored["threads"].as_array().unwrap() {
            read.push(json!({
                "thread": thread["id"],
                "kind": target["kind"],
                "head": target["head"],
                "base": target["base"],
                "worktree": target["worktree"],
                "dir": target["dir"],
                "subject": thread["subject"],
                "path": thread["anchor"]["path"],
                "side": thread["anchor"]["side"],
                "line": thread["anchor"]["line"],
            }));
            for comment in thread["comments"].as_array().unwrap() {
                read.push(json!({
                    "comment": comment["id"],
                    "thread": thread["id"],
                    "author": comment["author"],
                    "agent": comment["agent"],
                    "body": comment["body"],
                    "created_at": comment["created_at"],
                }));
            }
        }
        for message in stored["messages"].as_array().unwrap() {
            read.push(json!({
                "message": message["id"],
                "thread": message["thread"],
                "body": message["body"],
                "created_at": message["created_at"],
            }));
        }
        for walkthrough in stored["walkthroughs"].as_array().into_iter().flatten() {
            read.push(json!({
                "walkthrough": walkthrough["id"],
                "summary": walkthrough["summary"],
                "agent": walkthrough["agent"],
            }));
            for (step, s) in walkthrough["steps"].as_array().unwrap().iter().enumerate() {
                read.push(json!({
                    "walkthrough": walkthrough["id"],
                    "step": step,
                    "title": s["title"],
                    "comment": s["comment"],
                }));
            }
        }
    }
    read.into_iter().map(normalize_times).collect()
}

/// `value` with its `created_at`, if it has one, as RFC 3339, however it was written.
fn normalize_times(mut value: serde_json::Value) -> serde_json::Value {
    if let Some(time) = value["created_at"].as_str() {
        let time = chrono::DateTime::parse_from_rfc3339(time)
            .or_else(|_| chrono::DateTime::parse_from_str(time, "%F %T%.f%:z"))
            .unwrap_or_else(|e| panic!("{time}: {e}"));
        value["created_at"] = time.to_rfc3339().into();
    }
    value
}

/// A database at each released schema version is migrated to the schema a new database has, and
/// everything recorded in it is read, by the code that reads it and by `delta tui threads show`.
#[test]
fn a_database_at_each_released_schema_version_is_migrated_and_read() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let new = temp_dir::TempDir::new().unwrap();
    let new = new.path().join("delta.sqlite3");
    drop(crate::threads::db::Db::open(&new).unwrap());
    let database = repository_database(&ctx.dir);
    std::fs::create_dir_all(database.parent().unwrap()).unwrap();

    for (version, fixture) in schema_fixtures() {
        for file in ["delta.sqlite3", "delta.sqlite3-wal", "delta.sqlite3-shm"] {
            let _ = std::fs::remove_file(database.with_file_name(file));
        }
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute_batch(&std::fs::read_to_string(&fixture).unwrap())
            .unwrap();
        let written = user_data_in_fixture(&database, version);

        let recorded = crate::pr::local::database_json(&database);

        let read = user_data_read(&recorded);
        let lost: Vec<_> = written.iter().filter(|w| !read.contains(w)).collect();
        assert!(
            lost.is_empty(),
            "v{version}: not read after migrating: {lost:#?}"
        );

        assert_eq!(schema(&database), schema(&new), "v{version}");
        let db = rusqlite::Connection::open(&database).unwrap();
        let integrity: String = db
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(integrity, "ok", "v{version}");
        let violations = db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |_| Ok(()))
            .unwrap()
            .count();
        assert_eq!(violations, 0, "v{version}");
        insta::assert_snapshot!(
            format!("v{version}"),
            serde_json::to_string_pretty(&recorded).unwrap()
        );
        insta::assert_snapshot!(
            format!("v{version}-review"),
            review_cli(&ctx.dir, &["show", "--head", "feature", "--base", "main"])
        );
        insta::assert_snapshot!(
            format!("v{version}-workspace"),
            review_cli(&ctx.dir, &["show", "--workspace"])
        );
    }
}

/// A JSON file as delta stored threads in before it used SQLite.
fn old_json(name: &str) -> String {
    std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/tests/fixtures/json")
            .join(name),
    )
    .unwrap()
}

/// Where delta stored the workspace threads of `root` before it used SQLite: in the data
/// directory, named by the root's directory name and a hash of its path.
fn old_workspace_json_path(root: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let root = root.canonicalize().unwrap();
    let hash = Sha256::digest(root.to_string_lossy().as_bytes());
    let hex: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name: String = root
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    PathBuf::from(std::env::var_os("DELTA_THREADS_DIR").unwrap()).join(format!("{name}-{hex}.json"))
}

#[test]
fn a_review_in_an_old_json_file_is_taken_into_a_new_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let json = ctx.dir.join(".git/delta/review/feature...main.json");
    std::fs::create_dir_all(json.parent().unwrap()).unwrap();
    std::fs::write(&json, old_json("review.json")).unwrap();

    let shown = review_cli(&ctx.dir, &["show"]);

    assert!(
        shown.contains("A draft comment from the JSON days."),
        "{shown}"
    );
    assert!(
        shown.contains("An agent's reply from the JSON days."),
        "{shown}"
    );
    assert!(repository_database(&ctx.dir).exists());
    assert!(json.exists(), "the JSON file is left as it was");
}

#[test]
fn workspace_threads_in_an_old_json_file_are_taken_into_a_new_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let mut stored: serde_json::Value = serde_json::from_str(&old_json("workspace.json")).unwrap();
    stored["root"] = ctx.dir.canonicalize().unwrap().to_str().unwrap().into();
    let json = old_workspace_json_path(&ctx.dir);
    std::fs::create_dir_all(json.parent().unwrap()).unwrap();
    std::fs::write(&json, stored.to_string()).unwrap();

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);

    assert!(
        shown.contains("A workspace comment from the JSON days."),
        "{shown}"
    );
    assert!(json.exists(), "the JSON file is left as it was");
}

#[test]
fn a_linked_worktrees_threads_in_an_old_json_file_are_taken_into_a_new_database() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    // Relative, as on Windows `ctx.dir` has a prefix git can't create directories under.
    run(
        &ctx.dir,
        &["git", "worktree", "add", "../linked", "-b", "linked"],
    );
    let linked = ctx.dir.parent().unwrap().join("linked");
    let mut stored: serde_json::Value = serde_json::from_str(&old_json("workspace.json")).unwrap();
    stored["root"] = linked.canonicalize().unwrap().to_str().unwrap().into();
    let json = old_workspace_json_path(&linked);
    std::fs::create_dir_all(json.parent().unwrap()).unwrap();
    std::fs::write(&json, stored.to_string()).unwrap();

    let shown = review_cli(&linked, &["show", "--workspace"]);

    assert!(
        shown.contains("A workspace comment from the JSON days."),
        "{shown}"
    );
}

#[test]
fn an_old_json_review_of_a_branch_into_itself_is_not_taken_in() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let mut stored: serde_json::Value = serde_json::from_str(&old_json("review.json")).unwrap();
    stored["base"] = "feature".into();
    let dir = ctx.dir.join(".git/delta/review");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("feature...feature.json"), stored.to_string()).unwrap();

    review_cli(&ctx.dir, &["show", "--workspace"]);

    assert!(!review_recorded(&ctx.dir, "feature", "feature"));
}
