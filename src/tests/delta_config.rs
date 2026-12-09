//! The TUI's settings in delta's config, which change as the features in force do.

use super::*;
use crate::{cli::Args, term::TermBackend};

/// `ctx`'s config resolved from git config holding `gitconfig`, as delta would resolve it.
pub(super) fn with_delta_config(mut ctx: TestContext, gitconfig: &str) -> TestContext {
    let path = ctx.dir.join(".git").join("delta.gitconfig");
    fs::write(&path, format!("[delta]\n{gitconfig}")).unwrap();
    crate::config::told_about(ctx.config(), path);
    let dir = ctx.dir.clone();
    let resolved = ctx.config().resolved(&dir, None).unwrap();
    *ctx.config() = resolved;
    ctx.debug = false;
    ctx
}

/// `[delta "cmds"]` defines the command `hello`, run by `t`, and `w` turns `cmds` on and off.
const CMDS: &str = "[delta]\n\
                    \tfeature-key = cmds w\n\
                    \tfeature-key = hello t\n\
                    [delta \"cmds\"]\n\
                    \tcommand = hello touch hello-ran\n";

#[test]
fn a_command_in_a_feature_runs_once_the_features_key_turns_it_on() {
    let mut ctx = with_delta_config(setup_clone!(), CMDS);
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("t"));
    assert!(
        !ctx.dir.join("hello-ran").exists(),
        "ran while cmds was off"
    );

    ctx.update(&mut app, keys("wt"));
    assert!(
        ctx.dir.join("hello-ran").exists(),
        "{}",
        ctx.redact_buffer()
    );
}

#[test]
fn a_command_in_a_feature_does_not_run_once_the_feature_is_turned_off() {
    let mut ctx = with_delta_config(
        setup_clone!(),
        &format!("{CMDS}[delta]\n\tfeatures = cmds\n"),
    );
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("wt"));

    assert!(
        !ctx.dir.join("hello-ran").exists(),
        "ran while cmds was off"
    );
}

/// `g r` re-reads git config and applies the updated settings to the open screens.
#[test]
fn g_r_reloads_git_config() {
    let mut ctx = with_delta_config(setup_clone!(), "");
    let mut app = ctx.init_app();
    ctx.update(&mut app, keys(""));
    assert!(
        ctx.redact_buffer().contains("Branch: main"),
        "{}",
        ctx.redact_buffer()
    );

    let path = ctx.dir.join(".git").join("delta.gitconfig");
    fs::write(&path, "[delta]\n\tverbose-branch-status = false\n").unwrap();
    ctx.update(&mut app, keys("gr"));

    let screen = ctx.redact_buffer();
    assert!(!screen.contains("Branch: main"), "{screen}");
    assert!(screen.contains("main"), "{screen}");
}

fn mouse_captured(ctx: &TestContext) -> bool {
    let TermBackend::Test { buffer, .. } = &ctx.term else {
        unreachable!();
    };
    buffer.mouse_captured
}

/// `m` turns on and off `mouse`, which turns on mouse support.
const MOUSE: &str = "[delta]\n\
                     \tfeature-key = mouse m\n\
                     [delta \"mouse\"]\n\
                     \tmouse-support = true\n";

#[test]
fn a_feature_turning_on_mouse_support_captures_the_mouse() {
    let mut ctx = with_delta_config(setup_clone!(), MOUSE);
    let mut app = ctx.init_app();
    ctx.update(&mut app, keys(""));
    assert!(!mouse_captured(&ctx));

    ctx.update(&mut app, keys("m"));
    assert!(mouse_captured(&ctx));

    ctx.update(&mut app, keys("m"));
    assert!(!mouse_captured(&ctx));
}

/// The terminal is given back without mouse capture, though mouse support was off at startup.
#[test]
fn the_mouse_captured_by_a_feature_turned_on_in_session_is_released_on_exit() {
    let mut ctx = with_delta_config(setup_clone!(), MOUSE);
    let mut app = ctx.init_app();
    ctx.update(&mut app, keys("m"));
    assert!(mouse_captured(&ctx));

    let _ = crate::run_with_app(&mut app, &Args::default(), false, &mut ctx.term);

    assert!(!mouse_captured(&ctx));
}

#[test]
fn a_feature_turning_on_read_only_stops_writes() {
    let mut ctx = with_delta_config(
        setup_clone!(),
        "[delta]\n\
         \tfeature-key = ro w\n\
         [delta \"ro\"]\n\
         \tread-only = true\n",
    );
    run(&ctx.dir, &["touch", "new-file"]);
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("wjs"));

    assert_eq!(
        run(&ctx.dir, &["git", "status", "--porcelain"]),
        "?? new-file\n"
    );
}

#[test]
fn a_feature_turning_off_refresh_on_file_change_stops_watching_files() {
    let mut ctx = with_delta_config(
        setup_clone!(),
        "[delta]\n\
         \tfeature-key = nowatch w\n\
         [delta \"nowatch\"]\n\
         \trefresh-on-file-change-enabled = false\n",
    );
    let mut app = ctx.init_app();
    assert!(app.state.file_watcher.is_some());

    ctx.update(&mut app, keys("w"));
    assert!(app.state.file_watcher.is_none());

    ctx.update(&mut app, keys("w"));
    assert!(app.state.file_watcher.is_some());
}

#[test]
fn a_feature_with_conflicting_bindings_says_so_when_turned_on() {
    let mut ctx = with_delta_config(
        setup_clone!(),
        "[delta]\n\
         \tfeature-key = clash w\n\
         [delta \"clash\"]\n\
         \tbind = root.stage -\n\
         \tbind = root.unstage -\n",
    );
    let mut app = ctx.init_app();

    ctx.update(&mut app, keys("w"));

    let screen = ctx.redact_buffer();
    assert!(screen.contains("Fix these key bindings"), "{screen}");
}
