//! Invariants of pairs of keys on comments. Saving a comment with `enter` leaves the cursor on it,
//! so that `e` edits the comment just saved; closing a comment box with `esc` puts the cursor back
//! where it was when the box was opened.

use super::local_pr::{init_app, review_cli, setup};
use super::*;

/// `setup`, with `notes.md` committed on `feature`.
fn setup_notes(ctx: &mut TestContext) {
    setup(ctx);
    commit(&ctx.dir, "notes.md", "# Notes\nhello world\nthe end\n");
}

/// The bodies of the comments in `ctx.dir`'s workspace threads, thread by thread.
fn workspace_bodies(ctx: &TestContext) -> Vec<Vec<String>> {
    let path = crate::threads::workspace::store_path_for_root(&ctx.dir);
    let store: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    store["threads"]
        .as_array()
        .unwrap()
        .iter()
        .map(|thread| {
            thread["comments"]
                .as_array()
                .unwrap()
                .iter()
                .map(|comment| comment["body"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

/// The row the cursor is on.
fn cursor_row(ctx: &TestContext) -> String {
    let screen = ctx.redact_buffer();
    screen
        .lines()
        .find(|line| line.starts_with('▌'))
        .unwrap_or_else(|| panic!("no cursor:\n{screen}"))
        .to_owned()
}

/// `e` after saving a new comment with `enter` edits that comment.
#[test]
fn e_after_saving_a_new_comment_edits_it() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ialpha<enter>e beta<enter>"),
    );

    assert_eq!(workspace_bodies(&ctx), vec![vec!["alpha beta"]]);
}

/// `e` after saving a comment started with `alt+i` edits that comment.
#[test]
fn e_after_saving_a_comment_starting_with_the_lines_text_edits_it() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter><alt+i>!<enter>e?<enter>"),
    );

    assert_eq!(workspace_bodies(&ctx), vec![vec!["hello world!?"]]);
}

/// `e` after saving a reply with `enter` edits the reply, not the comment replied to.
#[test]
fn e_after_saving_a_reply_edits_the_reply() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ialpha<enter>/alpha<enter>"),
    );

    ctx.update(&mut app, keys("igamma<enter>e delta<enter>"));

    assert_eq!(workspace_bodies(&ctx), vec![vec!["alpha", "gamma delta"]]);
}

/// `e` after saving an edit with `enter` edits the same comment again.
#[test]
fn e_after_saving_an_edit_edits_the_comment_again() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ialpha<enter>/alpha<enter>"),
    );

    ctx.update(&mut app, keys("e beta<enter>e gamma<enter>"));

    assert_eq!(workspace_bodies(&ctx), vec![vec!["alpha beta gamma"]]);
}

/// `e` after saving a comment on a line of a review's diff edits that comment.
#[test]
fn e_after_saving_a_comment_in_a_review_edits_it() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("RR/new<enter>ialpha<enter>e beta<enter>"));

    let shown = review_cli(&ctx.dir, &["show"]);
    assert!(shown.contains("alpha beta"), "{shown}");
    assert_eq!(shown.matches("alpha").count(), 1, "{shown}");
}

/// `esc` on an empty comment box puts the cursor back on the line it was opened on.
#[test]
fn esc_on_a_new_comment_box_returns_to_the_line() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>"));
    let before = cursor_row(&ctx);

    ctx.update(&mut app, keys("i<esc>"));

    assert_eq!(cursor_row(&ctx), before, "{}", ctx.redact_buffer());
}

/// `esc` on an unchanged edit puts the cursor back on the comment, so `e` edits it again.
#[test]
fn e_after_esc_on_an_unchanged_edit_edits_the_comment_again() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ialpha<enter>/alpha<enter>"),
    );

    ctx.update(&mut app, keys("e<esc>e beta<enter>"));

    assert_eq!(workspace_bodies(&ctx), vec![vec!["alpha beta"]]);
}
