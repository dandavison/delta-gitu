//! The file view: a file whole, as committed, opened with `.`, whose lines take comments. They are
//! kept in the branch's files review, apart from its PR, for an agent to answer.

use super::local_pr::{answer_as_printed, init_app, review_cli, setup};
use super::*;

/// `setup`, with `notes.md` committed on `feature`.
fn setup_notes(ctx: &mut TestContext) {
    setup(ctx);
    commit(&ctx.dir, "notes.md", "# Notes\nhello world\nthe end\n");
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

/// Where `ctx.dir`'s workspace threads are recorded.
fn files_review(ctx: &TestContext) -> serde_json::Value {
    let path = crate::threads::workspace::store_path_for_root(&ctx.dir);
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// `.` on a line of a diff opens its file whole, as committed, at that line.
#[test]
fn dot_on_a_diff_line_opens_the_file_whole_at_the_line() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("RR/new<enter>"));

    ctx.update(&mut app, keys("."));

    let screen = ctx.redact_buffer();
    assert!(cursor_row(&ctx).contains("new"), "{screen}");
    assert!(!screen.contains("added.txt"), "{screen}");
}

/// `.` anywhere else opens a picker of the files git tracks, and the one picked opens.
#[test]
fn dot_elsewhere_picks_a_file_to_open() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("."));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Open file"), "{screen}");
    assert!(screen.contains("notes.md"), "{screen}");
    assert!(screen.contains("lines.txt"), "{screen}");

    ctx.update(&mut app, keys(".notes<enter>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("hello world"), "{screen}");
}

/// In the file view, `.` picks another file.
#[test]
fn dot_in_the_file_view_picks_a_file() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>"));

    ctx.update(&mut app, keys("."));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("Open file"), "{screen}");
}

/// The file view shows the working tree version of the file, including uncommitted edits,
/// without a synthetic `@@` hunk header.
#[test]
fn the_file_view_shows_working_tree_changes_without_hunk_header() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(ctx.dir.join("notes.md"), "# Notes\nchanged in worktree\n").unwrap();
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>"));

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("changed in worktree"), "{screen}");
    assert!(!screen.contains("hello world"), "{screen}");
    assert!(!screen.contains("@@"), "{screen}");
}

/// Comments in the file view follow their line when the working tree file is edited without
/// committing.
#[test]
fn file_view_comments_follow_working_tree_edits() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ifix this<ctrl+s>"),
    );

    // Insert two lines above "hello world" in the working tree (no commit).
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nline a\nline b\nhello world\nthe end\n",
    )
    .unwrap();

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(
        shown.contains("## notes.md:4"),
        "expected comment to follow line 2 -> line 4:\n{shown}"
    );
    assert!(shown.contains("fix this"), "{shown}");
}

/// `delta tui <file>` opens the file directly in the file view.
#[test]
fn cli_file_argument_opens_file_directly() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(ctx.dir.join("draft.md"), "# Draft\nuntracked content\n").unwrap();

    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        ["gitu", "draft.md"],
    )
    .unwrap();
    assert_eq!(args.file.as_deref(), Some(std::path::Path::new("draft.md")));
    assert!(args.command.is_none());

    let mut app = ctx.init_app_with_args(ctx.dir.clone(), args);
    ctx.update(&mut app, vec![]);
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("untracked content"), "{screen}");
    assert!(!screen.contains("@@"), "{screen}");
}

/// A comment on a line of the file view is local-only, in the branch's files review: there is no
/// PR to post it to.
#[test]
fn a_comment_in_the_file_view_is_local_only_in_the_files_review() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>"));

    ctx.update(&mut app, keys("imake it louder<ctrl+s>"));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("make it louder"), "{screen}");
    let file = files_review(&ctx);
    let thread = &file["threads"][0];
    assert_eq!(thread["anchor"]["path"], "notes.md", "{file}");
    assert_eq!(thread["anchor"]["line"], 2, "{file}");
    assert!(thread["comments"][0]["review"].is_null(), "{file}");

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md:2"), "{shown}");
    assert!(shown.contains("make it louder"), "{shown}");
}

/// A comment in the files review can't move to a draft review: there is no PR to post it to.
#[test]
fn a_comment_in_the_files_review_stays_local_only() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>imake it louder<ctrl+s>/louder<enter>"),
    );

    ctx.update(&mut app, keys("p"));

    let screen = super::pr::screen_text(&ctx);
    assert!(
        screen.contains("A comment on a file is local-only"),
        "{screen}"
    );
    assert!(files_review(&ctx)["threads"][0]["comments"][0]["review"].is_null());
}

/// `@` in the file view sends a message that `listen` prints, saying how to answer it: with
/// `--base` the branch, which is the files review's.
#[test]
fn at_in_the_file_view_sends_a_message_listen_prints_with_how_to_answer() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>imake it louder<ctrl+s>/louder<enter>"),
    );
    let thread = files_review(&ctx)["threads"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    ctx.update(&mut app, keys("@<enter>"));

    let printed = review_cli(&ctx.dir, &["listen"]);
    assert!(printed.contains("on workspace "), "{printed}");
    assert!(printed.contains("--workspace"), "{printed}");
    assert!(printed.contains(&thread), "{printed}");
    assert!(printed.contains("## notes.md:2"), "{printed}");
}

/// The command a message from the file view says to answer with replies in the files review.
#[test]
fn a_message_from_the_file_view_says_how_to_answer_it() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>imake it louder<ctrl+s>/louder<enter>@<enter>"),
    );
    let printed = review_cli(&ctx.dir, &["listen"]);

    answer_as_printed(&ctx.dir, &printed, "", "🤖 louder now").unwrap();

    let file = files_review(&ctx);
    let reply = &file["threads"][0]["comments"][1];
    assert_eq!(reply["body"], "🤖 louder now", "{file}");
    assert_eq!(reply["agent"], "bot", "{file}");
}

/// The files review is not a PR: the branch's PR opens as before.
#[test]
fn the_files_review_is_not_a_pr() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>imake it louder<ctrl+s>"),
    );

    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("added: added.txt"), "{screen}");
}

/// On the base branch, which has no PR, the file view takes comments too.
#[test]
fn the_file_view_takes_comments_on_the_base_branch() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    run(&ctx.dir, &["git", "checkout", "main"]);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".lines<enter>/old<enter>ifix this<ctrl+s>"));

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## lines.txt:2"), "{shown}");
    assert!(shown.contains("fix this"), "{shown}");
}

/// The files review has nothing to do with GitHub: an agent answers a comment in it whatever
/// GitHub has of the branch, as when GitHub's `main` is at a commit this repository hasn't fetched.
#[test]
fn an_agent_answers_in_the_files_review_whatever_github_has() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    run(&ctx.dir, &["git", "checkout", "main"]);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".lines<enter>/old<enter>ifix this<ctrl+s>"));
    let file = files_review(&ctx);
    let thread = file["threads"][0]["id"].as_str().unwrap().to_owned();

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["reply", &thread, "--workspace", "--agent", "claude"],
        "Done.\n",
    )
    .unwrap();

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("Done."), "{shown}");
}

/// Adding a comment or reply in the file view says it is local-only, not that it was added to a
/// draft review.
#[test]
fn a_comment_and_reply_in_the_file_view_say_local_only_not_draft_review() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>"));

    ctx.update(&mut app, keys("imake it louder<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("Comment added, local-only"), "{screen}");
    assert!(!screen.contains("draft review"), "{screen}");

    ctx.update(&mut app, keys("/louder<enter>iactually keep it<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("Comment added, local-only"), "{screen}");
    assert!(!screen.contains("draft review"), "{screen}");
}

/// Opening a markdown file in the file view renders it with `markdown_renderer` (keeping blank
/// separator lines), and commenting on rendered lines anchors to their source lines and places
/// threads after continuation rows such as heading underlines.
#[test]
fn markdown_file_uses_markdown_renderer_and_takes_comments_on_source_lines() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", "# Notes\n\nhello world\nthe end\n");
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Notes"), "{screen}");
    assert!(screen.contains("═════"), "{screen}");
    assert!(!screen.contains("# Notes"), "{screen}");
    assert!(screen.contains("hello world"), "{screen}");

    // The blank separator line between the heading underline and the paragraph is preserved.
    let rows: Vec<&str> = screen.lines().collect();
    let underline_i = rows
        .iter()
        .position(|l| l.contains("═════"))
        .expect("underline row");
    let hello_i = rows
        .iter()
        .position(|l| l.contains("hello world"))
        .expect("hello row");
    assert!(
        hello_i > underline_i + 1,
        "expected blank separator between underline and paragraph:\n{screen}"
    );

    // Comment on the heading (source line 1): thread renders below its underline.
    ctx.update(&mut app, keys("/Notes<enter>irename heading<ctrl+s>"));
    let screen = ctx.redact_buffer();
    let rows: Vec<&str> = screen.lines().collect();
    let underline_i = rows
        .iter()
        .position(|l| l.contains("═════"))
        .expect("underline row");
    let comment_i = rows
        .iter()
        .position(|l| l.contains("rename heading"))
        .expect("comment row");
    assert!(
        comment_i > underline_i,
        "comment on heading should appear below its underline:\n{screen}"
    );

    // Comment on the paragraph (source line 3).
    ctx.update(&mut app, keys("/hello<enter>icheck wording<ctrl+s>"));

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md:1"), "{shown}");
    assert!(shown.contains("rename heading"), "{shown}");
    assert!(shown.contains("## notes.md:3"), "{shown}");
    assert!(shown.contains("check wording"), "{shown}");
}

/// With no markdown renderer configured, the file view draws a markdown file with delta, as it
/// does any other file, and runs no markdown renderer.
#[test]
fn markdown_file_is_drawn_by_delta_by_default() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("# Notes"), "{screen}");
    assert!(screen.contains("hello world"), "{screen}");
    assert!(!screen.contains("mdcat"), "{screen}");
    assert!(!screen.contains("renderer"), "{screen}");
}

/// The markdown renderer is told whether it draws a file or a comment, and is given the features
/// turned on in the session, so that it can draw line numbers on a file when `line-numbers` is on.
#[test]
fn markdown_renderer_is_told_what_it_draws_and_the_sessions_features() {
    use crate::config::MarkdownSubject;
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let (renderer, calls) = super::markdown::recording_markdown_renderer();
    ctx.config().general.markdown_renderer = renderer;
    let diff_renderer = &mut ctx.config().general.diff_renderer;
    diff_renderer.features = vec!["line-numbers".into()];
    diff_renderer
        .feature_keys
        .insert("line-numbers".into(), 'L'.into());
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>"));
    assert_eq!(
        calls.lock().unwrap().last(),
        Some(&(MarkdownSubject::File, None))
    );

    ctx.update(&mut app, keys("L"));
    assert_eq!(
        calls.lock().unwrap().last(),
        Some(&(MarkdownSubject::File, Some("+line-numbers".to_owned())))
    );

    ctx.update(&mut app, keys("/hello<enter>i**bold**<ctrl+s>"));
    assert!(
        calls
            .lock()
            .unwrap()
            .iter()
            .any(|(subject, _)| *subject == MarkdownSubject::Comment),
        "{:?}",
        calls.lock().unwrap()
    );
}

/// Non-markdown files in the file view still use `diff_renderer`, not `markdown_renderer`.
#[test]
fn non_markdown_file_ignores_markdown_renderer() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    ctx.config().general.markdown_renderer =
        super::markdown::failing_markdown_renderer("SHOULD_NOT_RUN");
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".lines<enter>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("new"), "{screen}");
    assert!(!screen.contains("SHOULD_NOT_RUN"), "{screen}");
}

/// `delta tui review import` imports structured threads (matching quotes or block context to
/// working-tree lines, or attaching page-level threads to the file), is idempotent on re-import,
/// and preserves local replies.
#[test]
fn review_import_anchors_quotes_is_idempotent_and_shows_in_file_view() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    fs::write(
        ctx.dir.join("doc.md"),
        "# Design\n\nWe should **decouple** streams from workflow tasks.\n\nSecond paragraph.\n",
    )
    .unwrap();

    let payload = serde_json::json!({
        "threads": [
            {
                "id": "notion-disc-1",
                "quote": "decouple streams",
                "context": "We should decouple streams from workflow tasks.",
                "resolved": false,
                "comments": [
                    {
                        "id": "notion-c-1",
                        "author": "Roey Berman",
                        "body": "Agree with decoupling.",
                        "created_at": "2026-11-25T18:33:00Z"
                    }
                ]
            },
            {
                "id": "notion-disc-2",
                "resolved": true,
                "comments": [
                    {
                        "id": "notion-c-2",
                        "author": "Max",
                        "body": "Overall looks good."
                    }
                ]
            }
        ]
    });

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["import", "--path", "doc.md"],
        &payload.to_string(),
    )
    .unwrap();

    // Re-importing with a new reply updates the existing thread without duplicating it.
    let updated = serde_json::json!({
        "threads": [
            {
                "id": "notion-disc-1",
                "quote": "decouple streams",
                "context": "We should decouple streams from workflow tasks.",
                "resolved": false,
                "comments": [
                    {
                        "id": "notion-c-1",
                        "author": "Roey Berman",
                        "body": "Agree with decoupling.",
                        "created_at": "2026-11-25T18:33:00Z"
                    },
                    {
                        "id": "notion-c-3",
                        "author": "Dan Davison",
                        "body": "Sounds good.",
                        "created_at": "2026-11-25T19:00:00Z"
                    }
                ]
            }
        ]
    });
    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["import", "--path", "doc.md"],
        &updated.to_string(),
    )
    .unwrap();

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## doc.md:3"), "{shown}");
    assert_eq!(
        shown.matches("Agree with decoupling.").count(),
        1,
        "{shown}"
    );
    assert!(shown.contains("Roey Berman"), "{shown}");
    assert!(shown.contains("Sounds good."), "{shown}");
    assert!(shown.contains("Overall looks good."), "{shown}");

    // Opens directly in `delta tui doc.md` with the imported thread rendered inline.
    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        ["gitu", "doc.md"],
    )
    .unwrap();
    let mut app = ctx.init_app_with_args(ctx.dir.clone(), args);
    ctx.update(&mut app, keys("/Agree<enter>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("Agree with decoupling."), "{screen}");
    assert!(screen.contains("Roey Berman"), "{screen}");
}

/// A key bound to `comment_editor.comment_submit_and_message` saves the comment and immediately
/// sends a message to the agent for that thread without opening the `@` prompt.
#[test]
fn comment_submit_and_message_saves_comment_and_sends_agent_message() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    ctx.config().bindings.push_test(
        crate::bindings::Binding::parse(
            crate::menu::Menu::CommentEditor,
            "alt+enter",
            crate::ops::Op::CommentSubmitAndMessage,
        )
        .unwrap(),
    );
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>iexplain this<alt+enter>"),
    );

    let review = files_review(&ctx);
    assert_eq!(review["threads"].as_array().unwrap().len(), 1, "{review}");
    let thread_id = review["threads"][0]["id"].as_str().unwrap();
    assert_eq!(
        review["threads"][0]["comments"][0]["body"].as_str(),
        Some("explain this")
    );
    let messages = review["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{review}");
    assert_eq!(messages[0]["thread"].as_str(), Some(thread_id));
    assert_eq!(
        messages[0]["body"].as_str(),
        Some("Please respond to this thread")
    );
}

/// By default in the comment box, `enter` saves the comment while `shift+enter` and `ctrl+j`
/// insert newlines.
#[test]
fn enter_saves_comment_and_shift_enter_or_ctrl_j_inserts_newline() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>iline one<shift+enter>line two<ctrl+j>line three<enter>"),
    );

    let review = files_review(&ctx);
    assert_eq!(review["threads"].as_array().unwrap().len(), 1, "{review}");
    assert_eq!(
        review["threads"][0]["comments"][0]["body"].as_str(),
        Some("line one\nline two\nline three")
    );
}

/// `esc` closes an empty or unchanged comment box immediately, and asks for confirmation before
/// discarding unsaved text.
#[test]
fn esc_closes_empty_comment_box_and_confirms_discard_when_modified() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    // Empty box closes immediately on esc.
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>i<esc>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("New comment"), "{screen}");

    // Non-empty box asks to confirm; `n` keeps editing, `y` discards.
    ctx.update(&mut app, keys("idraft<esc>n!"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("draft!"), "{screen}");

    ctx.update(&mut app, keys("<esc>y"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("draft!"), "{screen}");
    assert!(!screen.contains("New comment"), "{screen}");

    // Save a comment, then press `e` and `esc` without editing: closes immediately.
    ctx.update(&mut app, keys("isaved<enter>/saved<enter>e<esc>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("Edit comment"), "{screen}");
    assert!(screen.contains("saved"), "{screen}");
}

/// `?` in the file view lists comment and comment-editor keys under `Comments` and
/// `Comment editor`, without GitHub PR-only keys (`Toggle viewed`, `Open in GitHub`, `p`).
#[test]
fn help_in_file_view_shows_comments_and_comment_editor_without_pr_only_keys() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>/hello<enter>"));
    ctx.resize(&mut app, &[(120, 40)]);

    ctx.update(&mut app, keys("?"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Threads"), "{screen}");
    assert!(screen.contains("Write a comment"), "{screen}");
    assert!(screen.contains("Send message"), "{screen}");
    assert!(screen.contains("Comment editor"), "{screen}");
    assert!(screen.contains("Save comment"), "{screen}");
    assert!(screen.contains("Insert newline"), "{screen}");
    assert!(!screen.contains("Toggle viewed"), "{screen}");
    assert!(!screen.contains("Open in GitHub"), "{screen}");

    // On a saved comment, `?` shows Reply, Edit comment, Delete comment, Send message.
    ctx.update(&mut app, keys("<esc>imyremark<enter>/myremark<enter>?"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Threads"), "{screen}");
    assert!(screen.contains("Reply"), "{screen}");
    assert!(screen.contains("Edit comment"), "{screen}");
    assert!(screen.contains("Delete comment"), "{screen}");
    assert!(screen.contains("Send message"), "{screen}");
    assert!(!screen.contains("Toggle viewed"), "{screen}");
    assert!(!screen.contains("Open in GitHub"), "{screen}");
    assert!(!screen.contains("Move between"), "{screen}");
}

/// The CLI separates universal `threads` commands from PR-only `pr` commands, and accepts
/// `--root` / `--workspace` on `threads` commands.
#[test]
fn cli_threads_and_pr_subcommands_parse() {
    let parse = |argv: &[&str]| {
        crate::cli::try_parse_with(
            <crate::cli::Args as clap::CommandFactory>::command(),
            argv.iter().copied(),
        )
    };
    parse(&["gitu", "threads", "show", "--workspace"]).expect("threads show --workspace");
    parse(&["gitu", "threads", "show", "--root", "/tmp/proj"]).expect("threads show --root");
    parse(&[
        "gitu",
        "threads",
        "comment",
        "--path",
        "notes.md",
        "--line",
        "2",
        "--root",
        "/tmp/proj",
    ])
    .expect("threads comment --root");
    parse(&["gitu", "threads", "reply", "t1", "--workspace"]).expect("threads reply --workspace");
    parse(&["gitu", "threads", "listen", "--root", "/tmp/proj"]).expect("threads listen --root");
    parse(&["gitu", "review", "sync"]).expect("review sync");
    parse(&["gitu", "review", "fetch"]).expect("review fetch");
    parse(&["gitu", "review", "move", "c1", "--local"]).expect("review move");
}

/// Workspace file threads are scoped to the worktree, not to a git branch: switching branches
/// preserves threads on working-tree files.
#[test]
fn file_view_threads_persist_across_branch_switches() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter>ikeep across branches<ctrl+s>"),
    );

    run(&ctx.dir, &["git", "checkout", "main"]);
    fs::write(ctx.dir.join("notes.md"), "# Notes\nhello world\nthe end\n").unwrap();

    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys(".notes<enter>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(
        screen.contains("keep across branches"),
        "expected workspace thread to persist after switching branches:\n{screen}"
    );
}

/// Opening a file and commenting on it works in a freshly initialized git repo with no commits.
#[test]
fn file_view_opens_and_takes_comments_without_head_commit() {
    let mut ctx = setup_clone!();
    let empty_repo = ctx.dir.join("empty-repo");
    fs::create_dir_all(&empty_repo).unwrap();
    run(&empty_repo, &["git", "init"]);
    fs::write(empty_repo.join("notes.md"), "# Notes\nhello world\n").unwrap();

    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        ["gitu", "notes.md"],
    )
    .unwrap();
    let mut app = ctx.init_app_with_args(empty_repo, args);
    ctx.update(&mut app, keys("/hello<enter>ifirst comment<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("first comment"), "{screen}");
}

/// `delta tui <file>` and `delta tui threads --root <dir>` work completely outside a git repo.
#[test]
fn file_view_and_threads_cli_work_outside_a_git_repo() {
    let mut ctx = setup_clone!();
    let standalone = std::env::temp_dir().join(format!(
        "gitu-standalone-dir-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&standalone).unwrap();
    let notes = standalone.join("notes.md");
    fs::write(&notes, "# Notes\nhello standalone\n").unwrap();

    let args = crate::cli::try_parse_with(
        <crate::cli::Args as clap::CommandFactory>::command(),
        [
            "gitu",
            notes.to_str().unwrap(),
            "--root",
            standalone.to_str().unwrap(),
        ],
    )
    .unwrap();
    let mut app = ctx.init_app_without_repo(args);
    ctx.update(
        &mut app,
        keys("/standalone<enter>iexplain this<ctrl+s>/explain<enter>@<enter>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("explain this"), "{screen}");

    let root_str = standalone.to_str().unwrap();
    let listened = review_cli(&standalone, &["listen", "--root", root_str]);
    assert!(listened.contains("explain this"), "{listened}");
    assert!(listened.contains("--root "), "{listened}");

    let store_path = crate::threads::workspace::store_path_for_root(&standalone);
    let store: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&store_path).unwrap()).unwrap();
    let thread_id = store["threads"][0]["id"].as_str().unwrap();
    super::local_pr::review_cli_with_input(
        &standalone,
        &["reply", thread_id, "--root", root_str, "--agent", "bot"],
        "Explained.\n",
    )
    .unwrap();

    let shown = review_cli(&standalone, &["show", "--root", root_str]);
    assert!(shown.contains("Explained."), "{shown}");
    let _ = fs::remove_dir_all(&standalone);
}

/// `threads show` and agent messages quote 5 lines of context before and after the anchored line.
#[test]
fn threads_show_and_messages_quote_five_lines_of_context() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let content = (1..=15)
        .map(|n| format!("line-{n:02}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    commit(&ctx.dir, "long.txt", &content);
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".long<enter>/line-08<enter>icheck middle<ctrl+s>"),
    );

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("  line-03\n"), "{shown}");
    assert!(shown.contains("  line-07\n"), "{shown}");
    assert!(shown.contains("> line-08\n"), "{shown}");
    assert!(shown.contains("  line-09\n"), "{shown}");
    assert!(shown.contains("  line-13\n"), "{shown}");
    assert!(!shown.contains("line-02"), "{shown}");
    assert!(!shown.contains("line-14"), "{shown}");
}

/// Pressing `i` on the file header in the file view creates a file-scoped thread (`Subject::File`).
#[test]
fn i_on_a_file_header_creates_a_file_scoped_thread() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>ggioverall file note<ctrl+s>"));

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("overall file note"), "{screen}");
    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md (file)"), "{shown}");
    assert!(shown.contains("overall file note"), "{shown}");
}

/// `delta tui threads comment` without `--line` creates a file-scoped thread.
#[test]
fn threads_comment_without_line_creates_a_file_scoped_thread() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["comment", "--path", "notes.md", "--workspace"],
        "whole file review\n",
    )
    .unwrap();

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md (file)"), "{shown}");
    assert!(shown.contains("whole file review"), "{shown}");
}

/// `git diff` surfaces workspace threads inline on added/context lines and supports commenting,
/// messaging an agent, and receiving replies without committing.
#[test]
fn git_diff_takes_workspace_comments_and_messages_an_agent() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nadded by agent\nthe end\n",
    )
    .unwrap();

    let mut app = ctx.init_app_as_pager_of(&["git", "diff"]);
    ctx.update(
        &mut app,
        keys("/added by agent<enter>irename this<ctrl+s>/rename this<enter>@<enter>"),
    );

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("rename this"), "{screen}");
    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md:3"), "{shown}");
    assert!(shown.contains("rename this"), "{shown}");

    let listened = review_cli(&ctx.dir, &["listen"]);
    assert!(listened.contains("rename this"), "{listened}");
    assert!(listened.contains("--workspace"), "{listened}");

    let file = files_review(&ctx);
    let thread_id = file["threads"][0]["id"].as_str().unwrap();
    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["reply", thread_id, "--workspace", "--agent", "bot"],
        "Done.\n",
    )
    .unwrap();

    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("Done."), "{screen}");
}

/// `git diff HEAD` also surfaces workspace threads (shared with the `.` file view).
#[test]
fn git_diff_head_takes_workspace_comments() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nhead diff line\nthe end\n",
    )
    .unwrap();
    run(&ctx.dir, &["git", "add", "notes.md"]);

    let mut app = ctx.init_app_as_pager_of(&["git", "diff", "HEAD"]);
    ctx.update(&mut app, keys("/head diff line<enter>icheck this<ctrl+s>"));

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("check this"), "{screen}");

    // The same thread shows when opening the file whole with `.`.
    ctx.update(&mut app, keys("."));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("check this"), "{screen}");
}

/// Commenting on a deleted (`-`) line in a working-tree diff is refused with an error, because
/// workspace threads anchor to working-tree files.
#[test]
fn git_diff_refuses_commenting_on_deleted_lines() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nreplaced line\nthe end\n",
    )
    .unwrap();

    let mut app = ctx.init_app_as_pager_of(&["git", "diff"]);
    ctx.update(&mut app, keys("/hello world<enter>i"));

    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("deleted line"), "{screen}");
    assert!(
        app.screen()
            .threads
            .as_ref()
            .unwrap()
            .editor
            .borrow()
            .is_none(),
        "editor should not open on a deleted line"
    );
}

/// `git diff --cached` takes workspace comments when the file matches the working tree, refuses
/// when the file also has unstaged edits, and `git show HEAD` does not attach workspace threads
/// but takes comments of its own.
#[test]
fn git_diff_cached_takes_comments_when_matching_worktree_and_refuses_when_diverged() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nstaged line\nthe end\n",
    )
    .unwrap();
    run(&ctx.dir, &["git", "add", "notes.md"]);

    // Cleanly staged (matches working tree): commenting works.
    let mut app = ctx.init_app_as_pager_of(&["git", "diff", "--cached"]);
    ctx.update(&mut app, keys("/staged line<enter>istaged note<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("staged note"), "{screen}");

    // Add unstaged edits on top: commenting on the staged view is refused.
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nstaged line\nextra unstaged\nthe end\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("/staged line<enter>i"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("unstaged"), "{screen}");
    assert!(
        app.screen()
            .threads
            .as_ref()
            .unwrap()
            .editor
            .borrow()
            .is_none(),
        "editor should not open when staged file has unstaged edits"
    );

    // A commit diff shows no workspace threads; a comment on its lines is the commit's.
    let mut app = ctx.init_app_as_pager_of(&["git", "show", "HEAD"]);
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("staged note"), "{screen}");
    ctx.update(&mut app, keys("/hello world<enter>icommit note<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("commit note"), "{screen}");
}

/// Editing the pager's git command with `:` attaches or detaches workspace threads as the command
/// switches between working-tree diffs and non-working-tree views.
#[test]
fn editing_git_command_updates_workspace_threads() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nnew workdir line\nthe end\n",
    )
    .unwrap();

    let mut app = ctx.init_app_as_pager_of(&["git", "diff"]);
    ctx.update(
        &mut app,
        keys("/new workdir line<enter>iworkdir note<ctrl+s>"),
    );
    assert!(super::pr::screen_text(&ctx).contains("workdir note"));

    // Switch to `git show HEAD`: switches to commit-only threads (working-tree comment hidden).
    ctx.update(&mut app, keys(":<ctrl+u>git show HEAD<enter>"));
    assert!(
        app.screen()
            .threads
            .as_ref()
            .is_some_and(|t| t.commits_only)
    );
    assert!(!super::pr::screen_text(&ctx).contains("workdir note"));

    // Switch to `git diff HEAD~1..HEAD`: workspace threads detach completely.
    ctx.update(&mut app, keys(":<ctrl+u>git diff HEAD~1..HEAD<enter>"));
    assert!(app.screen().threads.is_none());

    // Switch back to `git diff`: workspace threads re-attach and show the comment.
    ctx.update(&mut app, keys(":<ctrl+u>git diff<enter>"));
    assert!(app.screen().threads.is_some());
    assert!(super::pr::screen_text(&ctx).contains("workdir note"));
}

/// On the status screen, unstaged changes and cleanly staged changes (with no unstaged edits) take
/// workspace comments, while a staged file that also has unstaged edits refuses commenting on its
/// staged diff.
#[test]
fn status_screen_takes_comments_on_unstaged_and_cleanly_staged_changes() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    commit(&ctx.dir, "staged.txt", "one\ntwo\n");
    commit(&ctx.dir, "both.txt", "alpha\nbeta\n");
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\nhello world\nunstaged edit\nthe end\n",
    )
    .unwrap();
    fs::write(ctx.dir.join("staged.txt"), "one\nstaged edit\n").unwrap();
    run(&ctx.dir, &["git", "add", "staged.txt"]);
    fs::write(ctx.dir.join("both.txt"), "alpha\nstaged both\n").unwrap();
    run(&ctx.dir, &["git", "add", "both.txt"]);
    fs::write(
        ctx.dir.join("both.txt"),
        "alpha\nstaged both\nunstaged both\n",
    )
    .unwrap();

    let mut app = init_app(&mut ctx);
    // Unfold unstaged notes.md, comment on the added line, and message an agent.
    ctx.update(
        &mut app,
        keys("/notes.md<enter><tab>/unstaged edit<enter>ilooks good<ctrl+s>/looks good<enter>@<enter>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("looks good"), "{screen}");
    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## notes.md:3"), "{shown}");
    assert!(shown.contains("looks good"), "{shown}");

    let listened = review_cli(&ctx.dir, &["listen"]);
    assert!(listened.contains("looks good"), "{listened}");

    // Unfold cleanly staged staged.txt under Staged changes and comment: succeeds.
    ctx.update(
        &mut app,
        keys("/staged.txt<enter><tab>/staged edit<enter>istaged comment<ctrl+s>"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("staged comment"), "{screen}");
    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(shown.contains("## staged.txt:2"), "{shown}");
    assert!(shown.contains("staged comment"), "{shown}");

    // Unfold both.txt under Staged changes (which also has unstaged edits) and try to comment:
    // refused because the staged copy diverges from the working tree.
    ctx.update(
        &mut app,
        keys("/Staged changes<enter>/both.txt<enter><tab>/staged both<enter>i"),
    );
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("unstaged"), "{screen}");
    assert!(
        app.screen()
            .threads
            .as_ref()
            .unwrap()
            .editor
            .borrow()
            .is_none(),
        "editor should not open on a staged file with unstaged edits"
    );
}

/// `.` on an untracked file row on the status screen opens that file directly (not the picker),
/// where `i` can comment on its lines.
#[test]
fn dot_on_untracked_file_opens_it_directly() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    fs::write(ctx.dir.join("brand_new.txt"), "first line\nsecond line\n").unwrap();

    let mut app = init_app(&mut ctx);
    ctx.update(&mut app, keys("/brand_new.txt<enter>."));

    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("Open file"), "{screen}");
    assert!(screen.contains("first line"), "{screen}");

    ctx.update(&mut app, keys("/second line<enter>inew file note<ctrl+s>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("new file note"), "{screen}");
}

/// Editing the anchored line in place (e.g. an agent appending to a markdown bullet) keeps the
/// thread under that line with an `anchor changed` annotation instead of floating it to the top as
/// `outdated`. Deleting the line still marks it `outdated`.
#[test]
fn editing_anchored_line_keeps_thread_in_place_with_anchor_changed_annotation() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(
        &ctx.dir,
        "notes.md",
        "# Notes\n- explains what a run is.\n- next bullet.\n",
    );
    let mut app = init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys(".notes<enter>/explains what a run<enter>iexpand this<ctrl+s>"),
    );

    // Agent appends an explanation to the end of the anchored line.
    fs::write(
        ctx.dir.join("notes.md"),
        "# Notes\n- explains what a run is. More detail here.\n- next bullet.\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));

    let screen = ctx.redact_buffer();
    let lines: Vec<&str> = screen.lines().collect();
    let edited_pos = lines
        .iter()
        .position(|l| l.contains("More detail here."))
        .expect("edited line on screen");
    let comment_pos = lines
        .iter()
        .position(|l| l.contains("expand this"))
        .expect("comment on screen");
    assert!(
        comment_pos > edited_pos,
        "expected comment under edited line, got:\n{screen}"
    );
    assert!(screen.contains("anchor changed"), "{screen}");
    assert!(!screen.contains("outdated"), "{screen}");

    let shown = review_cli(&ctx.dir, &["show", "--workspace"]);
    assert!(
        shown.contains("## notes.md:2 (anchor changed)"),
        "expected anchor changed in threads show:\n{shown}"
    );

    // Deleting the line altogether still marks the thread outdated.
    fs::write(ctx.dir.join("notes.md"), "# Notes\n- next bullet.\n").unwrap();
    ctx.update(&mut app, keys("gr"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("outdated"), "{screen}");
}

#[cfg(unix)]
#[test]
fn file_view_uses_cat_command_directly_instead_of_synthetic_diff() {
    let mut ctx = setup_clone!();
    fs::write(ctx.dir.join("code.rs"), "let a = 1;\nlet b = 2;\n").unwrap();

    // A fake `delta cat` that emits OSC 1717 V1 `f` + `c` records (no `h` hunk header)
    // and marks each line with `CAT:` so we can verify `cat_command` rendered the file.
    let script = ctx.dir.join("fake-cat.sh");
    fs::write(
        &script,
        r#"#!/bin/sh
if [ "$1" != "--file-name" ]; then
    echo "expected --file-name, got $1" >&2
    exit 1
fi
name="$2"
path="$3"
printf '\033]1717;1\033\\\n'
printf '\033]1717;1;f;;;%s\033\\CAT_HEADER %s\n' "$name" "$name"
n=1
while IFS= read -r line; do
    printf '\033]1717;1;c;%d;;%s\033\\CAT:%s\n' "$n" "$name" "$line"
    n=$((n + 1))
done < "$path"
"#,
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    ctx.config().general.diff_renderer.cat_command = vec![script.to_string_lossy().into_owned()];
    ctx.resolve_config();
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".code.rs<enter>"));
    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("CAT_HEADER code.rs"),
        "expected file view to render via cat_command:\n{screen}"
    );
    assert!(
        screen.contains("CAT:let a = 1;"),
        "expected content rendered via cat_command:\n{screen}"
    );

    // Commenting on a line rendered by cat_command still works.
    ctx.update(&mut app, keys("/CAT:let b<enter>ion cat line<enter>"));
    let with_comment = ctx.redact_buffer();
    assert!(
        with_comment.contains("on cat line"),
        "expected workspace comment under cat-rendered line:\n{with_comment}"
    );
}

#[test]
fn file_arg_with_line_jumps_cursor_to_that_line() {
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "lines.txt", "one\ntwo\nthree\nfour\n");

    let args = crate::cli::Args {
        file: Some(ctx.dir.join("lines.txt")),
        line: Some(3),
        ..Default::default()
    };
    let _app = ctx.init_app_with_args(ctx.dir.to_path_buf(), args);
    let screen = ctx.redact_buffer();
    let cursor_line = screen
        .lines()
        .find(|l| l.starts_with('▌'))
        .unwrap_or_default();
    assert!(
        cursor_line.contains("three"),
        "expected cursor on line 3 ('three'), got:\n{screen}"
    );
}

#[cfg(unix)]
fn write_cat_line_numbers_script(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("fake-cat-ln.sh");
    // Simulates `[delta "cat"] line-numbers = false`: only draws line numbers when
    // DELTA_FEATURES explicitly enables `line-numbers`.
    fs::write(
        &script,
        r#"#!/bin/sh
name="$2"
path="$3"
ln=0
case " ${DELTA_FEATURES:-} " in
    *" +line-numbers "*|*" line-numbers "*) ln=1 ;;
esac
case " ${DELTA_FEATURES:-} " in
    *" +-line-numbers "*|*" -line-numbers "*) ln=0 ;;
esac
printf '\033]1717;1\033\\\n'
printf '\033]1717;1;f;;;%s\033\\%s\n' "$name" "$name"
n=1
while IFS= read -r line; do
    if [ "$ln" -eq 1 ]; then
        printf '\033]1717;1;c;%d;;%s\033\\LN:%d %s\n' "$n" "$name" "$n" "$line"
    else
        printf '\033]1717;1;c;%d;;%s\033\\%s\n' "$n" "$name" "$line"
    fi
    n=$((n + 1))
done < "$path"
"#,
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[cfg(unix)]
#[test]
fn toggling_line_numbers_on_in_file_view_overrides_cat_mode_config() {
    let mut ctx = setup_clone!();
    fs::write(ctx.dir.join("code.rs"), "let a = 1;\nlet b = 2;\n").unwrap();
    let script = write_cat_line_numbers_script(&ctx.dir);

    let renderer = &mut ctx.config().general.diff_renderer;
    renderer.cat_command = vec![script.to_string_lossy().into_owned()];
    renderer.enabled_features =
        crate::config::EnabledFeatures::new(|_| vec!["line-numbers".into()]);
    renderer.cat_enabled_features = crate::config::EnabledFeatures::new(|_| vec![]);
    ctx.resolve_config();
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".code.rs<enter>"));
    let screen = ctx.redact_buffer();
    assert!(!screen.contains("LN:1 let a = 1;"), "{screen}");

    ctx.update(&mut app, keys("L"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("line-numbers: on"), "{screen}");
    assert!(
        screen.contains("LN:1 let a = 1;"),
        "expected line numbers after pressing L in file view:\n{screen}"
    );

    ctx.update(&mut app, keys("L"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("line-numbers: off"), "{screen}");
    assert!(!screen.contains("LN:1 let a = 1;"), "{screen}");
}

#[cfg(unix)]
#[test]
fn toggling_line_numbers_in_file_view_after_disabling_in_diff_view_turns_them_on() {
    let mut ctx = setup_clone!();
    fs::write(ctx.dir.join("code.rs"), "let a = 1;\nlet b = 2;\n").unwrap();
    let script = write_cat_line_numbers_script(&ctx.dir);

    let renderer = &mut ctx.config().general.diff_renderer;
    renderer.cat_command = vec![script.to_string_lossy().into_owned()];
    renderer.enabled_features =
        crate::config::EnabledFeatures::new(|_| vec!["line-numbers".into()]);
    renderer.cat_enabled_features = crate::config::EnabledFeatures::new(|_| vec![]);
    ctx.resolve_config();
    let mut app = init_app(&mut ctx);

    // Disable line-numbers in diff/status view first (`-line-numbers` in session overlay).
    ctx.update(&mut app, keys("L"));
    assert_eq!(&*app.state.features, ["-line-numbers".to_string()]);

    // Open file view where cat mode also has line-numbers off; pressing L should turn them on
    // with an explicit `line-numbers` entry so DELTA_FEATURES=+line-numbers beats `[delta "cat"]`.
    ctx.update(&mut app, keys(".code.rs<enter>L"));
    assert_eq!(&*app.state.features, ["line-numbers".to_string()]);
    let screen = ctx.redact_buffer();
    assert!(screen.contains("line-numbers: on"), "{screen}");
    assert!(
        screen.contains("LN:1 let a = 1;"),
        "expected line numbers after pressing L in file view:\n{screen}"
    );
}

/// A markdown file with nested headings, one with no text of its own, inline code, a heading in
/// a code block, and text before its first heading.
const OUTLINE: &str = "intro\n# One\nalpha\n## One sub\n`beta`\n```\n# not a heading\n```\n# Two\n## Two sub\ngamma\n";

/// `tab` on a markdown heading in the file view folds the rows up to the next heading of its
/// level or higher, including its subheadings; then, as in org-mode, shows its subheadings
/// folded, without its own text; then shows all of it.
fn assert_markdown_heading_folds(ctx: &mut TestContext, app: &mut crate::app::App) {
    ctx.update(app, keys(".notes<enter>/One<enter>"));
    assert!(cursor_row(ctx).contains("One"), "{}", ctx.redact_buffer());

    ctx.update(app, keys("<tab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("intro"), "{screen}");
    assert!(screen.contains("One"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
    assert!(!screen.contains("One sub"), "{screen}");
    assert!(!screen.contains("beta"), "{screen}");
    assert!(!screen.contains("not a heading"), "{screen}");
    assert!(screen.contains("Two"), "{screen}");
    assert!(screen.contains("gamma"), "{screen}");

    ctx.update(app, keys("<tab>"));
    let screen = ctx.redact_buffer();
    assert!(cursor_row(ctx).contains("One"), "{screen}");
    assert!(screen.contains("One sub"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
    assert!(!screen.contains("beta"), "{screen}");
    assert!(screen.contains("gamma"), "{screen}");

    ctx.update(app, keys("<tab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");
    assert!(screen.contains("beta"), "{screen}");
    assert!(screen.contains("not a heading"), "{screen}");
}

#[test]
fn markdown_headings_fold_in_the_file_view() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);
    assert_markdown_heading_folds(&mut ctx, &mut app);
}

#[test]
fn rendered_markdown_headings_fold_in_the_file_view() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();
    let mut app = init_app(&mut ctx);
    assert_markdown_heading_folds(&mut ctx, &mut app);
    assert!(ctx.redact_buffer().contains("═════"));
}

/// A subheading folds only its own rows.
#[test]
fn a_markdown_subheading_folds_only_its_rows() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/One sub<enter><tab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");
    assert!(screen.contains("One sub"), "{screen}");
    assert!(!screen.contains("beta"), "{screen}");
    assert!(!screen.contains("not a heading"), "{screen}");
    assert!(screen.contains("Two"), "{screen}");
}

/// Comments on a heading and on a line under it fold with the heading, and leave the next
/// section shown.
#[test]
fn comments_in_a_markdown_section_fold_with_it() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/alpha<enter>ion alpha<ctrl+s>/One<enter>N"),
    );
    ctx.update(&mut app, keys("ion heading<ctrl+s><up><tab>"));
    let screen = ctx.redact_buffer();
    assert!(cursor_row(&ctx).contains("One"), "{screen}");
    assert!(!screen.contains("on heading"), "{screen}");
    assert!(!screen.contains("on alpha"), "{screen}");
    assert!(screen.contains("Two"), "{screen}");
    assert!(screen.contains("gamma"), "{screen}");
}

/// A heading in a file that is not markdown does not fold.
#[test]
fn headings_fold_only_in_markdown_files() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.txt", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/One<enter><tab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");
}

/// `shift+tab` in a markdown file's view steps through org-mode's views: its outermost headings
/// folded; every heading, indented by how deeply it is nested, without the text under it; and
/// all of it.
#[test]
fn shift_tab_folds_a_markdown_files_outermost_headings() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/beta<enter><backtab>"));
    let screen = ctx.redact_buffer();
    assert!(cursor_row(&ctx).contains("One"), "{screen}");
    assert!(screen.contains("intro"), "{screen}");
    assert!(screen.contains("Two"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
    assert!(!screen.contains("One sub"), "{screen}");
    assert!(!screen.contains("gamma"), "{screen}");

    ctx.update(&mut app, keys("<backtab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("intro"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
    assert!(!screen.contains("beta"), "{screen}");
    assert!(!screen.contains("not a heading"), "{screen}");
    assert!(!screen.contains("gamma"), "{screen}");
    assert_eq!(
        column_of(&screen, "## One sub"),
        column_of(&screen, "# One") + 2,
        "{screen}"
    );
    assert_eq!(
        column_of(&screen, "# Two"),
        column_of(&screen, "# One"),
        "{screen}"
    );
    assert_eq!(
        column_of(&screen, "## Two sub"),
        column_of(&screen, "# Two") + 2,
        "{screen}"
    );
    assert!(!row_of(&screen, "# Two").ends_with('…'), "{screen}");
    assert!(row_of(&screen, "## Two sub").ends_with('…'), "{screen}");

    ctx.update(&mut app, keys("<backtab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");
    assert!(screen.contains("beta"), "{screen}");
    assert!(screen.contains("gamma"), "{screen}");
    assert_eq!(
        column_of(&screen, "## One sub"),
        column_of(&screen, "# One"),
        "{screen}"
    );
}

/// The row of `screen` that shows `text`, without the test terminal's right edge.
fn row_of<'a>(screen: &'a str, text: &str) -> &'a str {
    screen
        .lines()
        .find(|row| row.contains(text))
        .unwrap_or_else(|| panic!("no {text:?}:\n{screen}"))
        .trim_end_matches('|')
        .trim_end()
}

/// The column `text` starts at in its row of `screen`.
fn column_of(screen: &str, text: &str) -> usize {
    let row = row_of(screen, text);
    row[..row.find(text).unwrap()].chars().count()
}

/// Every heading of a rendered markdown file shows as its text alone, without the rule under
/// it, when `shift+tab` shows the headings without their text.
#[test]
fn rendered_markdown_headings_show_without_rules_in_the_contents_view() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter><backtab><backtab>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("One"), "{screen}");
    assert!(screen.contains("Two"), "{screen}");
    assert!(!screen.contains("═════"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
}

/// In the view of every heading, `tab` on one shows the text under it and its subheadings, and
/// `right` and `left` show and fold one, as `tab` would.
#[test]
fn tab_and_right_and_left_on_a_heading_in_the_contents_view() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter><backtab><backtab>/One<enter><tab>"),
    );
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");
    assert!(screen.contains("beta"), "{screen}");
    assert!(!screen.contains("gamma"), "{screen}");

    ctx.update(&mut app, keys("/Two<enter><right>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("gamma"), "{screen}");

    ctx.update(&mut app, keys("<left>"));
    let screen = ctx.redact_buffer();
    assert!(cursor_row(&ctx).contains("Two"), "{screen}");
    assert!(!screen.contains("gamma"), "{screen}");
    assert!(screen.contains("alpha"), "{screen}");
}

/// `right` unfolds a folded heading, and `left` folds it again rather than leaving the view, as
/// they do a diff's files.
#[test]
fn right_and_left_unfold_and_fold_a_markdown_heading() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/One<enter><tab><right>"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("alpha"), "{screen}");

    ctx.update(&mut app, keys("<down><left>"));
    let screen = ctx.redact_buffer();
    assert!(cursor_row(&ctx).contains("One"), "{screen}");
    assert!(screen.contains("intro"), "{screen}");
    assert!(!screen.contains("alpha"), "{screen}");
}

/// `alt+down` and `alt+up` step between headings of a level, and `alt+left` goes to the heading
/// a line is under, as they step between a diff's files and hunks.
#[test]
fn alt_arrows_move_between_markdown_headings() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    commit(&ctx.dir, "notes.md", OUTLINE);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/One<enter><alt+down>"));
    assert!(cursor_row(&ctx).contains("Two"), "{}", ctx.redact_buffer());
    ctx.update(&mut app, keys("<alt+up>"));
    assert!(
        cursor_row(&ctx).contains("# One"),
        "{}",
        ctx.redact_buffer()
    );

    ctx.update(&mut app, keys("/beta<enter><alt+left>"));
    assert!(
        cursor_row(&ctx).contains("One sub"),
        "{}",
        ctx.redact_buffer()
    );
    ctx.update(&mut app, keys("<alt+left>"));
    assert!(
        cursor_row(&ctx).contains("# One"),
        "{}",
        ctx.redact_buffer()
    );
}

/// `alt+i` on a line opens a comment box holding the line's text, to edit into what the line
/// should say.
#[test]
fn alt_i_writes_a_comment_starting_with_the_lines_text() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(
        &mut app,
        keys(".notes<enter>/hello<enter><alt+i><ctrl+w>there<enter>"),
    );

    let review = files_review(&ctx);
    assert_eq!(review["threads"][0]["anchor"]["line"], 2, "{review}");
    assert_eq!(
        review["threads"][0]["comments"][0]["body"].as_str(),
        Some("hello there")
    );
}

/// `esc` closes a box that `alt+i` filled with the line's text, as long as it is unchanged.
#[test]
fn esc_closes_an_unchanged_box_holding_the_lines_text() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys(".notes<enter>/hello<enter><alt+i>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(screen.contains("New comment"), "{screen}");

    ctx.update(&mut app, keys("<esc>"));
    let screen = super::pr::screen_text(&ctx);
    assert!(!screen.contains("New comment"), "{screen}");
}

/// `alt+i` on an added line of a review's diff fills the box with the line's text, without the
/// diff's `+`.
#[test]
fn alt_i_on_a_diff_line_writes_a_comment_starting_with_the_lines_text() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    ctx.update(&mut app, keys("RR/new<enter><alt+i>er<enter>"));

    let shown = review_cli(&ctx.dir, &["show"]);
    assert!(shown.contains("## lines.txt:2"), "{shown}");
    assert!(shown.contains("newer"), "{shown}");
    assert!(!shown.contains("+newer"), "{shown}");
}

/// A comment whose rendered markdown has a line wider than the comment box, as a markdown
/// renderer draws an HTML line, is wrapped to the box rather than running past it.
#[test]
fn a_rendered_comment_line_wider_than_the_box_is_wrapped_to_it() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();
    let mut app = init_app(&mut ctx);

    let body = format!("{}last", "word ".repeat(30));
    ctx.update(
        &mut app,
        keys(&format!(".notes<enter>/hello<enter>i{body}<enter>")),
    );

    let screen = ctx.redact_buffer();
    let rows: Vec<&str> = screen
        .lines()
        .filter(|row| row.contains("word") || row.contains("last"))
        .collect();
    assert!(rows.len() > 1, "{screen}");
    assert!(rows.iter().all(|row| row.contains('│')), "{screen}");
    assert!(rows.last().unwrap().contains("last"), "{screen}");
}

/// A message about the whole workspace, sent with `@` on a row with no thread, shows in the bottom
/// bar while the agent works on it, with its progress, until the agent says it is done.
#[test]
fn an_agent_shows_progress_on_a_message_about_the_whole_workspace() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    // `j` clears "Message sent".
    ctx.update(&mut app, keys(".notes<enter>@testing<enter>j"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("agent: waiting for agent"), "{screen}");

    let printed = review_cli(&ctx.dir, &["listen", "--workspace", "--agent", "claude"]);
    assert!(
        printed.contains("delta tui threads progress --workspace --agent <your-name> <<"),
        "{printed}"
    );
    assert!(
        printed.contains("delta tui threads progress --workspace --done"),
        "{printed}"
    );
    ctx.update(&mut app, keys("gr"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("agent working"), "{screen}");

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["progress", "--workspace", "--agent", "claude"],
        "Step 1 of 2\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Step 1 of 2"), "{screen}");

    review_cli(&ctx.dir, &["progress", "--workspace", "--done"]);
    ctx.update(&mut app, keys("gr"));
    let screen = ctx.redact_buffer();
    assert!(!screen.contains("Step 1 of 2"), "{screen}");
    assert!(!screen.contains("agent working"), "{screen}");
}

/// An agent answers a message about the whole workspace with `threads reply` and no thread id, and
/// the answer shows in the bottom message area until the next key.
#[test]
fn an_agents_answer_to_a_message_about_the_whole_workspace_shows_at_the_bottom() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    let mut app = init_app(&mut ctx);

    // `j` clears "Message sent".
    ctx.update(&mut app, keys(".notes<enter>@say hello<enter>j"));
    let printed = review_cli(&ctx.dir, &["listen", "--workspace", "--agent", "claude"]);
    assert!(
        printed.contains("delta tui threads reply --workspace --agent <your-name> <<"),
        "{printed}"
    );

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["reply", "--workspace", "--agent", "claude"],
        "Hello there\nSecond line\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("claude: Hello there"), "{screen}");
    assert!(screen.contains("Second line"), "{screen}");
    assert!(!screen.contains("agent working"), "{screen}");

    ctx.update(&mut app, keys("j"));
    let screen = ctx.redact_buffer();
    assert!(!screen.contains("Hello there"), "{screen}");
}

/// With `refresh_on_file_change`, an agent's pickup, progress and answer to a message about the
/// whole workspace each take the message area from "Message sent" as they arrive, with no key
/// pressed.
#[test]
fn an_agents_updates_take_the_message_area_as_they_arrive() {
    let mut ctx = setup_clone!();
    setup_notes(&mut ctx);
    ctx.config().general.refresh_on_file_change.enabled = true;
    let mut app = init_app(&mut ctx);
    // The watcher starts on a thread of its own.
    std::thread::sleep(std::time::Duration::from_millis(500));
    ctx.update(&mut app, keys(".notes<enter>@say hello<enter>"));
    // Writing the message to the store is not news from the agent, so "Message sent" stays once
    // the watcher has seen that write.
    std::thread::sleep(std::time::Duration::from_millis(500));
    app.update(&mut ctx.term, None).unwrap();
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Message sent"), "{screen}");

    let wait_for = |ctx: &mut TestContext, app: &mut crate::app::App, text: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ctx.redact_buffer().contains(text) {
            assert!(
                std::time::Instant::now() < deadline,
                "{text}:\n{}",
                ctx.redact_buffer()
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
            app.update(&mut ctx.term, None).unwrap();
        }
    };

    review_cli(&ctx.dir, &["listen", "--workspace", "--agent", "claude"]);
    wait_for(&mut ctx, &mut app, "agent working");
    assert!(!ctx.redact_buffer().contains("Message sent"));

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["progress", "--workspace", "--agent", "claude"],
        "Step 1 of 2\n",
    )
    .unwrap();
    wait_for(&mut ctx, &mut app, "Step 1 of 2");

    super::local_pr::review_cli_with_input(
        &ctx.dir,
        &["reply", "--workspace", "--agent", "claude"],
        "Hello there\n",
    )
    .unwrap();
    wait_for(&mut ctx, &mut app, "claude: Hello there");
}
