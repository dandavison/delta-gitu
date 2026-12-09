//! When the screen is drawn.

use super::*;
use crate::term::TermBackend;

fn frames(ctx: &TestContext) -> usize {
    let TermBackend::Test { buffer, .. } = &ctx.term else {
        unreachable!();
    };
    buffer.frames.len()
}

/// Keys that arrive faster than the screen is drawn, as a held arrow key's do, are all handled
/// before it is drawn again: it shows where they leave the cursor, not each step on the way.
#[test]
fn keys_waiting_are_all_handled_before_the_screen_is_drawn() {
    let mut ctx = setup_clone!();
    for n in 1..=6 {
        commit(&ctx.dir, &format!("file{n}"), "");
    }
    let mut app = ctx.init_app();
    let before = frames(&ctx);

    ctx.update(&mut app, keys("jjjjj"));

    assert_eq!(frames(&ctx) - before, 1, "{}", ctx.redact_buffer());
}
