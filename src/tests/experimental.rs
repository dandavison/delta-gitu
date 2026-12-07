//! With `experimental` off, as by default, code review and messages to agents are there: their
//! keys, commands and settings. `experimental` turns on no feature now; it is kept for features
//! still being built.

use super::local_pr::{review_cli_with_input, setup};
use super::*;
use clap::Parser;

/// The app in `ctx`, with experimental features off.
fn init_app_off(ctx: &mut TestContext) -> crate::app::App {
    *ctx.config() = crate::config::init_test_config_with(false).unwrap();
    ctx.init_app()
}

/// The help lists the review menu, and `R R` opens the branch's review.
#[test]
fn there_are_review_keys() {
    let mut ctx = setup_clone_wide!();
    setup(&mut ctx);
    let mut app = init_app_off(&mut ctx);

    ctx.update(&mut app, keys("h"));
    let help = ctx.redact_buffer();
    assert!(help.contains("R Review"), "{help}");

    drop(app);
    let mut app = init_app_off(&mut ctx);
    ctx.update(&mut app, keys("RR"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("added: added.txt"), "{screen}");
}

/// `.` opens a file whole, and `i` writes a comment on it.
#[test]
fn dot_opens_a_file_whole_that_takes_comments() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    let mut app = init_app_off(&mut ctx);

    ctx.update(&mut app, keys(".lines<enter>/new<enter>"));
    assert!(
        ctx.redact_buffer().contains("keep"),
        "{}",
        ctx.redact_buffer()
    );
    ctx.update(&mut app, keys("ihello"));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("New comment"), "{screen}");
}

/// The status view shows the branch's review.
#[test]
fn the_status_view_shows_the_review() {
    let mut ctx = setup_clone!();
    setup(&mut ctx);
    review_cli_with_input(
        &ctx.dir,
        &["comment", "--path", "lines.txt", "--line", "2"],
        "hello",
    )
    .unwrap();

    let mut app = init_app_off(&mut ctx);
    ctx.update(&mut app, keys(""));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("Review into main"), "{screen}");
}

/// The agents' flags run.
#[test]
fn review_flags_run() {
    let mut ctx = setup_clone!();
    let config = std::sync::Arc::new(crate::config::init_test_config_with(false).unwrap());
    for args in [
        &["gitu", "--agent-instructions"][..],
        &["gitu", "--pr-state-machine-diagram=d2"],
    ] {
        let args = crate::cli::Args::parse_from(args);
        let result = crate::run(std::sync::Arc::clone(&config), &args, &mut ctx.term);
        assert!(result.is_ok(), "{args:?}: {result:?}");
    }
}

/// `--help` lists the review commands and the agents' flags, and `-h` and `--help` list their
/// settings.
#[test]
fn help_mentions_review() {
    let help = crate::cli::Args::try_parse_from(["gitu", "--help"])
        .unwrap_err()
        .to_string();
    assert!(help.contains("review"), "{help}");
    assert!(help.contains("threads"), "{help}");
    assert!(help.contains("agent-instructions"), "{help}");
    assert!(help.contains("pr-state-machine-diagram"), "{help}");
    for flag in ["-h", "--help"] {
        let help = crate::cli::try_parse_with(
            <crate::cli::Args as clap::CommandFactory>::command(),
            ["gitu", flag],
        )
        .unwrap_err()
        .to_string();
        for name in ["send-message-command", "pr-summary-style", "agent-prompt"] {
            assert!(help.contains(name), "{flag}: {name}: {help}");
        }
    }
}

/// `--show-config` lists their settings, styles and keys.
#[test]
fn show_config_lists_theirs() {
    let mut ctx = setup_clone!();
    *ctx.config() = crate::config::init_test_config_with(false).unwrap();
    let dir = ctx.dir.clone();

    let shown = crate::show_config::settings(ctx.config(), &dir).unwrap();
    let text = crate::show_config::text(&shown, false);

    for name in [
        "comment-style",
        "send-message-command",
        "toggle-viewed",
        "pr-menu",
        "message-agent",
    ] {
        assert!(text.contains(name), "{name}:\n{text}");
    }
}
