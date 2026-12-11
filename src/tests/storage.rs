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
