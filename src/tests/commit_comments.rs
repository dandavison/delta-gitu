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

/// In `git log -p`, pressing `i` on a diff line is refused, while pressing `i` on a commit row
/// creates a commit thread.
#[test]
fn log_p_refuses_diff_line_comments_and_allows_commit_comments() {
    let mut ctx = setup_clone!();
    ctx.config().general.experimental = true;
    commit_file(&ctx.dir, "alpha.txt", "hello from commit\n", "add alpha");

    let mut app = ctx.init_app_as_pager_of(&["git", "log", "-p"]);
    ctx.update(&mut app, keys("/hello from commit<enter>i"));
    let screen = super::pr::screen_text(&ctx);
    assert!(
        screen.contains("commit row") || screen.contains("R R"),
        "expected refusal message on diff line in git log -p:\n{screen}"
    );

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
