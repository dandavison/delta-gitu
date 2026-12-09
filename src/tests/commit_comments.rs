//! Commit-level comment threads in log view: creating, replying, agent messaging, re-anchoring
//! across history rewrites (reword, rebase, amend), and reattaching/dismissing unattached threads.

use super::local_pr::{init_app, review_cli, review_cli_with_input};
use super::*;

fn commit_file(dir: &std::path::Path, file: &str, contents: &str, message: &str) {
    fs::write(dir.join(file), contents).unwrap();
    run(dir, &["git", "add", file]);
    run(dir, &["git", "commit", "-m", message]);
}

fn head_oid(dir: &std::path::Path) -> String {
    String::from_utf8(
        std::process::Command::new("git")
            .current_dir(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned()
}

fn workspace_store(ctx: &TestContext) -> serde_json::Value {
    let path = crate::threads::workspace::store_path_for_root(&ctx.dir);
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// Pressing `i` on a commit row in log view creates a commit-level thread under that commit,
/// supports `@` messaging to an agent, and displays replies after refresh.
#[test]
fn i_on_a_commit_in_log_view_creates_a_commit_thread() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "one\n", "add alpha");
    commit_file(&ctx.dir, "beta.txt", "two\n", "add beta");
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys("ll/add beta<enter>iwhy split this commit?<ctrl+s>/why split<enter>@<enter>"),
    );

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("why split this commit?"), "{screen}");

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("add beta"), "{shown}");
    assert!(shown.contains("why split this commit?"), "{shown}");

    let listened = review_cli(&ctx.dir, &["listen"]);
    assert!(listened.contains("why split this commit?"), "{listened}");
    assert!(listened.contains("--workspace"), "{listened}");

    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap();
    review_cli_with_input(
        &ctx.dir,
        &["reply", thread_id, "--workspace", "--agent", "bot"],
        "Kept it separate for review.\n",
    )
    .unwrap();

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("Kept it separate for review."), "{screen}");
}

/// A commit thread survives a reword (same patch-id, new OID and subject), refreshes its stored
/// anchor, and then survives an amend (new OID and patch-id, same subject).
#[test]
fn commit_thread_survives_reword_then_amend() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "v1\n", "original subject");
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys("ll/original subject<enter>icheck this logic<ctrl+s>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("check this logic"), "{screen}");

    // 1. Reword the commit (diff unchanged => patch-id matches).
    run(
        &ctx.dir,
        &["git", "commit", "--amend", "-m", "renamed subject"],
    );
    let reworded_oid = head_oid(&ctx.dir);

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("renamed subject"), "{screen}");
    assert!(screen.contains("check this logic"), "{screen}");
    assert!(!screen.contains("unattached"), "{screen}");

    // Anchor on disk was updated to the reworded commit so a subsequent amend can match by subject.
    let store = workspace_store(&ctx);
    assert_eq!(store["threads"][0]["anchor"]["commit"], reworded_oid);

    // 2. Amend the commit's code while keeping "renamed subject" (subject matches).
    fs::write(ctx.dir.join("alpha.txt"), "v2\n").unwrap();
    run(&ctx.dir, &["git", "add", "alpha.txt"]);
    run(&ctx.dir, &["git", "commit", "--amend", "--no-edit"]);
    let amended_oid = head_oid(&ctx.dir);

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("renamed subject"), "{screen}");
    assert!(screen.contains("check this logic"), "{screen}");
    assert!(!screen.contains("unattached"), "{screen}");
    let store = workspace_store(&ctx);
    assert_eq!(store["threads"][0]["anchor"]["commit"], amended_oid);
}

/// When a commented commit is still in history (just scrolled outside `-n`), its thread does not
/// falsely reattach to another commit with the same subject and does not show as unattached.
#[test]
fn scrolled_off_commit_thread_does_not_reattach_or_show_unattached() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "a.txt", "1\n", "wip");
    commit_file(&ctx.dir, "b.txt", "2\n", "wip");
    let mut app = init_app(&mut ctx);

    // Comment on the older "wip" commit (HEAD~1).
    let older_oid = String::from_utf8(
        std::process::Command::new("git")
            .current_dir(&ctx.dir)
            .args(["rev-parse", "HEAD~1"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    review_cli_with_input(
        &ctx.dir,
        &["comment", "--commit", &older_oid, "--workspace"],
        "note on older wip\n",
    )
    .unwrap();

    // Open log showing only HEAD (-n 1): older_oid is an ancestor of HEAD, not rewritten.
    ctx.update(&mut app, keys("l-n-n1<enter>l"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("note on older wip"), "{screen}");
    assert!(!screen.contains("unattached"), "{screen}");
}

/// When a commit is rewritten so neither OID, patch-id, nor subject matches, its thread appears
/// at the top of log view as unattached, where `a` reattaches it via a commit picker and `K`
/// dismisses the whole thread (even with replies).
#[test]
fn unattached_commit_thread_can_be_reattached_and_dismissed() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "a.txt", "1\n", "first work");
    commit_file(&ctx.dir, "b.txt", "2\n", "second work");
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("ll/second work<enter>irethink this<ctrl+s>"));
    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap().to_owned();
    review_cli_with_input(
        &ctx.dir,
        &["reply", &thread_id, "--workspace", "--agent", "bot"],
        "Agreed, let's rewrite it.\n",
    )
    .unwrap();

    // Rewrite HEAD changing both code and subject so no automatic match is possible.
    fs::write(ctx.dir.join("b.txt"), "completely different\n").unwrap();
    run(&ctx.dir, &["git", "add", "b.txt"]);
    run(
        &ctx.dir,
        &["git", "commit", "--amend", "-m", "totally new commit"],
    );

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("unattached"), "{screen}");
    assert!(screen.contains("rethink this"), "{screen}");

    // Reattach via `a` -> pick "first work".
    ctx.update(&mut app, keys("/rethink this<enter>afirst work<enter>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("unattached"), "{screen}");
    assert!(screen.contains("rethink this"), "{screen}");

    // Now drop "first work" by resetting to initial commit + new commit so it becomes unattached again.
    run(&ctx.dir, &["git", "reset", "--hard", "HEAD~2"]);
    commit_file(&ctx.dir, "c.txt", "3\n", "fresh start");

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("unattached"), "{screen}");

    // Dismiss the whole unattached thread (2 comments) with `K` + `y`.
    ctx.update(&mut app, keys("/rethink this<enter>Ky"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("rethink this"), "{screen}");
    assert!(!screen.contains("unattached"), "{screen}");
}

/// In `git log -p`, pressing `i` on a diff line creates a commit-scoped diff-line comment, and
/// pressing `i` on a commit row creates a commit thread.
#[test]
fn log_p_allows_diff_line_and_commit_comments() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "hello from commit\n", "add alpha");

    let mut app = ctx.init_app_as_pager_of(&["git", "log", "-p"]);
    ctx.update(
        &mut app,
        keys("/hello from commit<enter>iline note<ctrl+s>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("line note"), "{screen}");

    ctx.update(&mut app, keys("gg/add alpha<enter>icommit note<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("commit note"), "{screen}");
}

/// `delta tui threads comment --commit <rev> --workspace` creates a commit thread shown in log view.
#[test]
fn cli_threads_comment_with_commit_creates_commit_thread() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "one\n", "add alpha");

    review_cli_with_input(
        &ctx.dir,
        &["comment", "--commit", "HEAD", "--workspace"],
        "cli commit comment\n",
    )
    .unwrap();

    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("ll"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("cli commit comment"), "{screen}");
}

/// When a commit thread above the viewport grows (progress comment) or changes size (final reply),
/// `redecorate` must keep the viewport and cursor on the exact same commit without jumping.
#[test]
fn log_view_stays_still_when_commit_thread_above_viewport_grows_and_shrinks() {
    let mut ctx = setup_clone!();
    for i in 1..=15 {
        commit_file(
            &ctx.dir,
            &format!("f{i:02}.txt"),
            &format!("line {i}\n"),
            &format!("commit {i:02}"),
        );
    }
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("ll/commit 15<enter>itop question<ctrl+s>"));
    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap().to_owned();

    // Scroll down to commit 03 (well below commit 15's thread).
    ctx.update(&mut app, keys("/commit 03<enter>"));
    let before_cursor_id = app.screen().get_selected_item().id;
    let before_screen = super::pr::screen_text(&ctx);
    assert!(before_screen.contains("commit 03"), "{before_screen}");

    // Add a multi-line progress comment on commit 15's thread and redecorate.
    review_cli_with_input(
        &ctx.dir,
        &["progress", &thread_id, "--workspace", "--agent", "bot"],
        "line 1\nline 2\nline 3\nline 4\n",
    )
    .unwrap();
    app.screen()
        .threads
        .as_ref()
        .unwrap()
        .reread_threads()
        .unwrap();
    app.screen_mut().redecorate();
    ctx.update(&mut app, vec![crossterm::event::Event::FocusGained]);

    assert_eq!(
        app.screen().get_selected_item().id,
        before_cursor_id,
        "cursor jumped after progress comment above viewport"
    );
    assert_eq!(
        super::pr::screen_text(&ctx),
        before_screen,
        "viewport jumped after progress comment above viewport"
    );

    // Replace with a single-line reply (shrinks the thread) and redecorate.
    review_cli_with_input(
        &ctx.dir,
        &["reply", &thread_id, "--workspace", "--agent", "bot"],
        "Done.\n",
    )
    .unwrap();
    app.screen()
        .threads
        .as_ref()
        .unwrap()
        .reread_threads()
        .unwrap();
    app.screen_mut().redecorate();
    ctx.update(&mut app, vec![crossterm::event::Event::FocusGained]);

    assert_eq!(
        app.screen().get_selected_item().id,
        before_cursor_id,
        "cursor jumped after reply shrunk thread above viewport"
    );
    assert_eq!(
        super::pr::screen_text(&ctx),
        before_screen,
        "viewport jumped after reply shrunk thread above viewport"
    );
}

/// Scrolling the viewport past the cursor (`ctrl+e`) while a thread is pulsing must not yank the
/// cursor back on screen or jump the viewport on pulse ticks.
#[test]
fn scrolling_past_cursor_while_thread_pulses_does_not_jump_viewport_or_cursor() {
    let mut ctx = setup_clone!();
    ctx.config().general.send_message_command = Some("cat > /dev/null".to_owned());
    for i in 1..=20 {
        commit_file(
            &ctx.dir,
            &format!("f{i:02}.txt"),
            &format!("line {i}\n"),
            &format!("commit {i:02}"),
        );
    }
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys("ll/commit 20<enter>iquestion<ctrl+s>/question<enter>@go<enter>"),
    );
    assert!(app.screen().threads.as_ref().unwrap().pulsing.get());

    // Scroll the viewport down with ctrl+e until the cursor (on commit 20's thread) is off screen.
    for _ in 0..15 {
        ctx.update(&mut app, keys("<ctrl+e>"));
    }
    let cursor_after_scroll = app.screen().get_selected_item().id;
    let screen_after_scroll = super::pr::screen_text(&ctx);

    // Simulate a pulse tick (Event::None -> is_tick = true -> screen.redecorate()).
    app.update(&mut ctx.term, None).unwrap();

    assert_eq!(
        app.screen().get_selected_item().id,
        cursor_after_scroll,
        "pulse tick yanked cursor after ctrl+e scroll"
    );
    assert_eq!(
        super::pr::screen_text(&ctx),
        screen_after_scroll,
        "pulse tick jumped viewport after ctrl+e scroll"
    );
}

/// Deleting a reply in a commit thread must keep the thread at the same screen row (no jump).
#[test]
fn deleting_a_comment_keeps_thread_at_same_screen_row() {
    let mut ctx = setup_clone!();
    for i in 1..=10 {
        commit_file(
            &ctx.dir,
            &format!("f{i:02}.txt"),
            &format!("line {i}\n"),
            &format!("commit {i:02}"),
        );
    }
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("ll/commit 09<enter>ifirst comment<ctrl+s>"));
    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap().to_owned();
    for j in 1..=3 {
        review_cli_with_input(
            &ctx.dir,
            &["reply", &thread_id, "--workspace", "--agent", "bot"],
            &format!("reply {j}\n"),
        )
        .unwrap();
    }
    ctx.update(&mut app, keys("gr"));
    // Move to reply 3, then scroll so `first comment` is near the top-middle of the screen.
    ctx.update(&mut app, keys("/reply 3<enter>"));
    let row_of = |screen: &str, needle: &str| {
        screen
            .lines()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in:\n{screen}"))
    };
    let before_buf = ctx.redact_buffer();
    let before_first_row = row_of(&before_buf, "first comment");

    // Delete reply 3 (`K` + `y`).
    ctx.update(&mut app, keys("Ky"));
    let after_buf = ctx.redact_buffer();
    let after_first_row = row_of(&after_buf, "first comment");

    assert_eq!(
        after_first_row, before_first_row,
        "thread moved on screen after deleting reply 3:\nBEFORE:\n{before_buf}\nAFTER:\n{after_buf}"
    );
    // Cursor should stay inside the thread (on reply 2), not jump to a commit below.
    let selected = format!("{:?}", app.screen().get_selected_item().data);
    assert!(
        selected.contains("ReviewComment") || selected.contains("ReviewThread"),
        "cursor jumped out of thread to {selected}:\n{after_buf}"
    );
}

/// With the file watcher enabled (as in real use), commenting or deleting a comment in a commit
/// thread writes the workspace threads JSON file. The watcher must only redecorate threads — not
/// trigger a full `git log` refresh that jumps the comment to the bottom of the screen.
#[test]
fn file_watcher_on_workspace_threads_does_not_jump_log_view() {
    let mut ctx = setup_clone!();
    ctx.config().general.refresh_on_file_change.enabled = true;
    for i in 1..=20 {
        commit_file(
            &ctx.dir,
            &format!("f{i:02}.txt"),
            &format!("line {i}\n"),
            &format!("commit {i:02}"),
        );
    }
    let mut app = ctx.init_app_streaming_with_args(Default::default());
    // Wait until the initial screen finishes streaming and the file watcher has started.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.screen().is_drawing()
        || !app
            .state
            .file_watcher
            .as_ref()
            .is_some_and(|w| w.is_watching())
    {
        ctx.update(&mut app, vec![crossterm::event::Event::FocusGained]);
        assert!(
            std::time::Instant::now() < deadline,
            "file watcher did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    ctx.update(&mut app, keys("ll"));
    while app.screen().is_drawing() {
        ctx.update(&mut app, vec![crossterm::event::Event::FocusGained]);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    ctx.update(&mut app, keys("/commit 03<enter>"));
    // Put commit 03 near the top of the screen.
    for _ in 0..8 {
        ctx.update(&mut app, keys("<ctrl+e>"));
    }
    ctx.update(&mut app, keys("ifirst comment<ctrl+s>"));
    let row_of = |screen: &str, needle: &str| {
        screen
            .lines()
            .position(|l| l.contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in:\n{screen}"))
    };
    let before_row = row_of(&ctx.redact_buffer(), "first comment");

    // Let the file watcher notice the workspace threads file write and tick the app until
    // any refresh finishes.
    let wait_until = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < wait_until || app.screen().is_drawing() {
        ctx.update(&mut app, vec![crossterm::event::Event::FocusGained]);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let after_buf = ctx.redact_buffer();
    let after_row = row_of(&after_buf, "first comment");
    assert_eq!(
        after_row, before_row,
        "file watcher jumped the comment from row {before_row} to row {after_row}:\n{after_buf}"
    );
}

/// Writing the workspace threads store file must only set `pending_thread_updates` on the file
/// watcher, never `pending_updates` (which triggers a full `git log` / `git diff` refresh).
#[test]
fn workspace_threads_write_sets_thread_updates_not_repo_updates() {
    let ctx = setup_clone!();
    let repo = git2::Repository::open(&ctx.dir).unwrap();
    let watcher = crate::file_watcher::FileWatcher::new(&repo).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !watcher.is_watching() {
        assert!(
            std::time::Instant::now() < deadline,
            "file watcher did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    // Drain any startup events.
    std::thread::sleep(std::time::Duration::from_millis(50));
    let _ = watcher.pending_updates();
    let _ = watcher.pending_thread_updates();

    let ws = crate::threads::workspace::WorkspaceThreads::for_repo(&repo).unwrap();
    ws.add_comment("file-one", 1, "hello").unwrap();

    let mut saw_thread_update = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        assert!(
            !watcher.pending_updates(),
            "workspace threads write must not trigger full repo refresh (pending_updates)"
        );
        if watcher.pending_thread_updates() {
            saw_thread_update = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(
        saw_thread_update,
        "workspace threads write should trigger pending_thread_updates"
    );
}

/// Pressing `K` on an attached commit thread's first comment dismisses the whole thread (including
/// replies) after confirmation, while pressing `K` on a reply deletes only that reply.
#[test]
fn k_on_attached_commit_thread_dismisses_whole_thread_and_k_on_reply_deletes_only_reply() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "one\n", "add alpha");
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("ll/add alpha<enter>ifirst comment<ctrl+s>"));
    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap().to_owned();
    review_cli_with_input(
        &ctx.dir,
        &["reply", &thread_id, "--workspace", "--agent", "bot"],
        "first reply\n",
    )
    .unwrap();
    review_cli_with_input(
        &ctx.dir,
        &["reply", &thread_id, "--workspace", "--agent", "bot"],
        "second reply\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));

    // `K` on a reply deletes only that reply.
    ctx.update(&mut app, keys("/second reply<enter>Ky"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("second reply"), "{screen}");
    assert!(screen.contains("first comment"), "{screen}");
    assert!(screen.contains("first reply"), "{screen}");

    // `K` on the thread's first comment asks to dismiss the whole thread (2 comments) and removes it.
    ctx.update(&mut app, keys("/first comment<enter>K"));
    let prompt_screen = super::pr::screen_text(&ctx);
    assert!(
        prompt_screen.contains("Dismiss thread (2 comments)?"),
        "{prompt_screen}"
    );
    ctx.update(&mut app, keys("Ky"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("first comment"), "{screen}");
    assert!(!screen.contains("first reply"), "{screen}");
    let store = workspace_store(&ctx);
    assert!(store["threads"].as_array().unwrap().is_empty(), "{store}");
}

/// Navigating inside a comment thread moves comment by comment, highlights the whole selected
/// reply with the left-margin bar, and `/` search on a comment body selects that comment.
#[test]
fn thread_navigation_moves_comment_by_comment_and_highlights_selected_comment() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "one\n", "commit one");
    commit_file(&ctx.dir, "beta.txt", "two\n", "commit two");
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("ll/commit two<enter>"));
    ctx.update(
        &mut app,
        keys("iroot line 1<shift+enter>root line 2<ctrl+s>"),
    );
    let store = workspace_store(&ctx);
    let thread_id = store["threads"][0]["id"].as_str().unwrap().to_owned();
    let root_id = store["threads"][0]["comments"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    review_cli_with_input(
        &ctx.dir,
        &["reply", &thread_id, "--workspace", "--agent", "bot"],
        "reply line 1\nreply line 2\n",
    )
    .unwrap();
    let store = workspace_store(&ctx);
    let reply_id = store["threads"][0]["comments"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ctx.update(&mut app, keys("gr"));

    // Select `commit two`, then step down once onto the thread's root comment.
    ctx.update(&mut app, keys("/commit two<enter>j"));
    assert!(
        matches!(
            &app.screen().get_selected_item().data,
            crate::item_data::ItemData::ReviewThread { comment_id, .. } if comment_id == &root_id
        ),
        "first j from commit should select root comment: {:?}",
        app.screen().get_selected_item().data
    );

    // One more j must jump directly to the reply (skipping root body lines and blank separator).
    ctx.update(&mut app, keys("j"));
    assert!(
        matches!(
            &app.screen().get_selected_item().data,
            crate::item_data::ItemData::ReviewComment { comment_id, .. } if comment_id == &reply_id
        ),
        "second j should jump straight to reply comment: {:?}\n{}",
        app.screen().get_selected_item().data,
        ctx.redact_buffer()
    );

    // The left-margin selection bar must span the reply's header and body, not the root comment.
    let buf = ctx.redact_buffer();
    let rows: Vec<&str> = buf.lines().collect();
    let row_of = |needle: &str| {
        rows.iter()
            .find(|r| r.contains(needle))
            .unwrap_or_else(|| panic!("missing row containing {needle:?} in {rows:#?}"))
    };
    assert!(
        !row_of("root line 1").starts_with('▌'),
        "root body should not have selection bar while reply is selected: {}",
        row_of("root line 1")
    );
    assert!(
        row_of("bot").starts_with('▌'),
        "reply header should have selection bar: {}",
        row_of("bot")
    );
    assert!(
        row_of("reply line 1").starts_with('▌'),
        "reply body line 1 should have selection bar: {}",
        row_of("reply line 1")
    );
    assert!(
        row_of("reply line 2").starts_with('▌'),
        "reply body line 2 should have selection bar: {}",
        row_of("reply line 2")
    );

    // One more j must exit the thread directly onto `commit one`.
    ctx.update(&mut app, keys("j"));
    assert!(
        matches!(
            &app.screen().get_selected_item().data,
            crate::item_data::ItemData::Commit { .. }
        ),
        "j from last comment in thread should jump straight to next commit: {:?}",
        app.screen().get_selected_item().data
    );

    // Searching for text in a comment body must select that comment's selectable header.
    ctx.update(&mut app, keys("/reply line 2<enter>"));
    let selected = app.screen().get_selected_item();
    assert!(
        !selected.unselectable
            && matches!(
                &selected.data,
                crate::item_data::ItemData::ReviewComment { comment_id, .. } if comment_id == &reply_id
            ),
        "search inside reply body should select reply header: {:?} (unselectable={})",
        selected.data,
        selected.unselectable
    );
}

/// Show view supports commenting on added lines, deleted lines, and file headers without creating
/// a review, and keeps those commit-scoped comments out of working-tree views.
#[test]
fn show_view_supports_line_and_file_comments_isolated_from_workdir() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "old line\n", "add alpha");
    commit_file(&ctx.dir, "alpha.txt", "new line\n", "update alpha");
    let mut app = init_app(&mut ctx);

    // Open log view, select `update alpha`, and press enter to open show view.
    ctx.update(&mut app, keys("ll/update alpha<enter><enter>"));

    // Comment on the added line (`+new line`).
    ctx.update(&mut app, keys("/new line<enter>icomment on new<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("comment on new"), "{screen}");

    // Comment on the deleted line (`-old line`).
    ctx.update(&mut app, keys("/old line<enter>icomment on old<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("comment on old"), "{screen}");

    // Comment on the file header (`alpha.txt`).
    ctx.update(&mut app, keys("/alpha.txt<enter>icomment on file<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("comment on file"), "{screen}");

    // Refreshing show view keeps all three comments in place.
    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("comment on new"), "{screen}");
    assert!(screen.contains("comment on old"), "{screen}");
    assert!(screen.contains("comment on file"), "{screen}");

    // Opening the working-tree file view must NOT show commit-scoped show-view comments.
    ctx.update(&mut app, keys("/alpha.txt<enter>."));
    let file_screen = super::pr::screen_text(&ctx);
    assert!(
        !file_screen.contains("comment on new")
            && !file_screen.contains("comment on old")
            && !file_screen.contains("comment on file"),
        "commit-scoped show comments must not leak into working-tree file view:\n{file_screen}"
    );
}

/// Messaging an agent from a show-view diff-line comment exports `DELTA_COMMIT` and quotes the
/// commented line from that commit.
#[test]
fn show_view_line_comment_dispatches_with_delta_commit_and_quote() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "before\n", "add alpha");
    commit_file(&ctx.dir, "alpha.txt", "after\n", "change alpha");
    let head_oid = git2::Repository::open(&ctx.dir)
        .unwrap()
        .head()
        .unwrap()
        .peel_to_commit()
        .unwrap()
        .id()
        .to_string();
    // Relative, as the command runs in the repository's root and `sh` would take a Windows
    // path's backslashes as escapes.
    let out_file = ctx.dir.join(".dispatch-capture");
    let cmd = "printf 'COMMIT=%s\\nTHREAD=%s\\n' \"$DELTA_COMMIT\" \"$DELTA_THREAD\" > .dispatch-capture; cat >> .dispatch-capture".to_owned();
    ctx.config().general.send_message_command = Some(cmd);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("ll/change alpha<enter><enter>"));
    ctx.update(
        &mut app,
        keys("/after<enter>iwhy this?<ctrl+s>/why this<enter>@bot explain<enter>"),
    );

    let captured = std::fs::read_to_string(&out_file).expect("send-message-command should run");
    assert!(
        captured.contains(&format!("COMMIT={head_oid}")),
        "DELTA_COMMIT should be the shown commit's OID:\n{captured}"
    );
    assert!(
        captured.contains("after"),
        "stdin markdown should quote the commented line:\n{captured}"
    );
}

/// Show view still supports diff-line comments when `show-args` uses a custom `--format` that
/// omits the default `commit <oid>` header line.
#[test]
fn show_view_supports_line_comments_with_custom_show_format() {
    let mut ctx = setup_clone!();
    commit_file(&ctx.dir, "alpha.txt", "before\n", "add alpha");
    commit_file(&ctx.dir, "alpha.txt", "after\n", "change alpha");
    ctx.config().general.show_args = vec!["--format=%s".to_owned()];
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("ll/change alpha<enter><enter>"));
    ctx.update(
        &mut app,
        keys("/after<enter>icomment with custom format<ctrl+s>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("comment with custom format"), "{screen}");
}
