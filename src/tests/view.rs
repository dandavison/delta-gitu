//! git commands the user defines in config and binds to keys, opened as views.

use super::*;

/// `ctx` with `command` defined as the view `name`, bound to `key`.
fn with_view(mut ctx: TestContext, name: &str, command: &str, key: char) -> TestContext {
    let config = ctx.config();
    config
        .general
        .views
        .insert(name.to_owned(), command.to_owned());
    config
        .general
        .diff_renderer
        .feature_keys
        .insert(name.to_owned(), key.into());
    ctx
}

/// A view's key opens its git command, filled in from the row under the cursor,
/// on top of the screen it was pressed on; `q` goes back.
#[test]
fn a_view_key_opens_the_git_command_on_the_commit_under_the_cursor() {
    let ctx = setup_clone!();
    commit(&ctx.dir, "a", "");
    let mut ctx = with_view(ctx, "subject", "git show --format=viewed-%s {commit}", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("llt"));
    assert!(
        ctx.redact_buffer().contains("viewed-add a"),
        "{}",
        ctx.redact_buffer()
    );
    let screens = app.state.screens.len();

    ctx.update(&mut app, keys("q"));
    assert_eq!(app.state.screens.len(), screens - 1);
}

/// A view is a git command whose output gitu shows: `git diff`, `git show` or
/// `git log`. Anything else is refused, and nothing is opened.
#[test]
fn a_view_that_is_not_git_diff_show_or_log_is_refused() {
    let ctx = setup_clone!();
    let mut ctx = with_view(ctx, "listing", "ls", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("t"));

    assert_eq!(app.state.screens.len(), 1);
    assert!(
        ctx.redact_buffer().contains("listing"),
        "{}",
        ctx.redact_buffer()
    );
}

/// A view asking for what is not under the cursor is not opened, and says why.
#[test]
fn a_view_needing_a_commit_is_not_opened_off_one() {
    let ctx = setup_clone!();
    let mut ctx = with_view(ctx, "subject", "git show {commit}", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("t"));

    assert_eq!(app.state.screens.len(), 1);
    assert!(
        ctx.redact_buffer().contains("{commit}"),
        "{}",
        ctx.redact_buffer()
    );
}

/// `H` lists features, commands and views in three columns, each under its
/// heading.
#[test]
fn the_feature_list_has_a_column_each_for_features_commands_and_views() {
    let ctx = setup_clone!();
    let mut ctx = with_view(ctx, "subject", "git show {commit}", 't');
    ctx.config()
        .general
        .commands
        .insert("record".to_owned(), "echo > recorded".to_owned());
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("H"));

    let buffer = ctx.redact_buffer();
    let headings = buffer
        .lines()
        .find(|row| row.contains("Features"))
        .unwrap_or_default();
    assert!(
        headings.contains("Commands") && headings.contains("Views"),
        "{buffer}"
    );
    assert!(buffer.contains("t subject"), "{buffer}");
    assert!(!buffer.contains("git show {commit}"), "{buffer}");
}

/// `right` moves to the next column: enter on a command runs it, and on a view
/// opens it.
#[test]
fn right_moves_to_the_commands_and_then_the_views() {
    let ctx = setup_clone!();
    commit(&ctx.dir, "a", "");
    let mut ctx = with_view(ctx, "subject", "git show --format=viewed-%s {commit}", 't');
    ctx.config()
        .general
        .commands
        .insert("record".to_owned(), "echo ran > recorded".to_owned());
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("llH<right><enter>"));
    assert_eq!(
        fs::read_to_string(ctx.dir.join("recorded")).unwrap(),
        "ran\n",
        "{}",
        ctx.redact_buffer()
    );

    ctx.update(&mut app, keys("H<right><right><enter>"));
    assert!(
        ctx.redact_buffer().contains("viewed-add a"),
        "{}",
        ctx.redact_buffer()
    );
}

/// `{command}` is the git command the screen is showing, so a view can change
/// it: here the log, in a format of its own.
#[test]
fn a_view_of_the_command_shown_changes_it() {
    let ctx = setup_clone!();
    commit(&ctx.dir, "a", "");
    let mut ctx = with_view(ctx, "formatted", "{command} --format=viewed-%s", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("llt"));

    assert!(
        ctx.redact_buffer().contains("viewed-add a"),
        "{}",
        ctx.redact_buffer()
    );
}

/// `{command}` is several words, so in a view it is a word of its own.
#[test]
fn a_view_with_the_command_inside_a_word_is_refused() {
    let ctx = setup_clone!();
    let mut ctx = with_view(ctx, "inside", "git log --grep={command}", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("llt"));

    assert_eq!(app.state.screens.len(), 2, "{}", ctx.redact_buffer());
    assert!(
        ctx.redact_buffer().contains("{command}"),
        "{}",
        ctx.redact_buffer()
    );
}

/// The status view is no git command's output, so it has no `{command}`.
#[test]
fn a_view_of_the_command_shown_is_not_opened_off_one() {
    let ctx = setup_clone!();
    let mut ctx = with_view(ctx, "formatted", "{command} --oneline", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("t"));

    assert_eq!(app.state.screens.len(), 1);
    assert!(
        ctx.redact_buffer().contains("{command}"),
        "{}",
        ctx.redact_buffer()
    );
}

/// `{input}` in a view is what is typed at its prompt, as one word.
#[test]
fn a_view_with_input_opens_with_what_is_typed_at_its_prompt() {
    let ctx = setup_clone!();
    commit(&ctx.dir, "a", "a needle\n");
    commit(&ctx.dir, "b", "hay\n");
    let mut ctx = with_view(ctx, "search", "git log --format=found-%s -S {input}", 't');
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("ta needle<enter>"));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("found-add a"), "{screen}");
    assert!(!screen.contains("found-add b"), "{screen}");
}
