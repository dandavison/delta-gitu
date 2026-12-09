//! A markdown file's images, drawn in the file view under the line that links to them alone. The
//! test terminal's cells are 10 pixels wide and 20 high.

use super::local_pr::{init_app, setup};
use super::*;
use crate::term::{TermBackend, TestImage};

/// Write a `width` by `height` PNG at `path` in `ctx.dir`.
fn png(ctx: &TestContext, path: &str, width: u32, height: u32) {
    let path = ctx.dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    image::RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, 255]))
        .save(path)
        .unwrap();
}

fn images(ctx: &TestContext) -> Vec<TestImage> {
    let TermBackend::Test { buffer, .. } = &ctx.term else {
        unreachable!();
    };
    buffer.images.clone()
}

fn sent_images(ctx: &TestContext) -> Vec<TestImage> {
    let TermBackend::Test { buffer, .. } = &ctx.term else {
        unreachable!();
    };
    buffer.sent_images.clone()
}

/// The index of the first row of the screen containing `text`.
fn row_of(screen: &str, text: &str) -> u16 {
    screen
        .lines()
        .position(|line| line.contains(text))
        .unwrap_or_else(|| panic!("no row with {text}:\n{screen}")) as u16
}

fn open(ctx: &mut TestContext, file: &str, contents: &str) -> crate::app::App {
    setup(ctx);
    commit(&ctx.dir, file, contents);
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();
    let mut app = init_app(ctx);
    ctx.update(&mut app, keys(&format!(".{file}<enter>")));
    app
}

/// An image alone on its line is drawn below the line, in blank rows made for it: a 100 by 60
/// pixel image takes 10 columns and 3 rows. Its path is relative to the file and URL-encoded,
/// as Notion's exports write it.
#[test]
fn an_image_alone_on_its_line_is_drawn_below_it() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/pic one.png", 100, 60);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let _app = open(
        &mut ctx,
        "doc.md",
        "# Doc\n\n![diagram](doc/pic%20one.png)\nafter\n",
    );

    let screen = ctx.redact_buffer();
    let link = row_of(&screen, "═════") + 2;
    assert_eq!(
        images(&ctx),
        vec![TestImage {
            x: 1,
            y: link + 1,
            first_row: 0,
            rows: 3,
        }],
        "{screen}"
    );
    assert_eq!(row_of(&screen, "after"), link + 4, "{screen}");
}

/// The line linking to an image that is drawn is blank: the image shows in place of its alt text
/// and path. The line is still a row, so the cursor can stop on it.
#[test]
fn the_line_linking_to_a_drawn_image_is_blank() {
    let mut ctx = setup_clone!();
    png(&ctx, "pic.png", 100, 60);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let _app = open(&mut ctx, "doc.md", "# Doc\n\n![diagram](pic.png)\nafter\n");

    let screen = ctx.redact_buffer();
    assert!(!screen.contains("diagram"), "{screen}");
    let after = row_of(&screen, "after");
    assert_eq!(
        images(&ctx),
        vec![TestImage {
            x: 1,
            y: after - 3,
            first_row: 0,
            rows: 3,
        }],
        "{screen}"
    );
    let line = screen.lines().nth(usize::from(after - 4)).unwrap();
    assert!(!line.chars().any(char::is_alphanumeric), "{screen}");
}

/// `inline-image-max-height` scales an image down to a percentage of the screen's height: a
/// quarter of 20 rows is 5.
#[test]
fn an_image_is_no_higher_than_inline_image_max_height() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/tall.png", 100, 200);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    ctx.config().general.inline_image_max_height = "25%".to_owned();
    let _app = open(
        &mut ctx,
        "doc.md",
        "# Doc\n\n![tall](doc/tall.png)\nafter\n",
    );

    let screen = ctx.redact_buffer();
    let link = row_of(&screen, "═════") + 2;
    assert_eq!(
        images(&ctx),
        vec![TestImage {
            x: 1,
            y: link + 1,
            first_row: 0,
            rows: 5,
        }],
        "{screen}"
    );
}

/// An `inline-image-max-height` that isn't a percentage is refused.
#[test]
fn an_inline_image_max_height_that_is_not_a_percentage_is_refused() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/pic.png", 100, 60);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    ctx.config().general.inline_image_max_height = "5".to_owned();
    let _app = open(&mut ctx, "doc.md", "# Doc\n\n![pic](doc/pic.png)\nafter\n");

    let screen = ctx.redact_buffer();
    assert!(images(&ctx).is_empty(), "{screen}");
    assert!(screen.contains("inline-image-max-height"), "{screen}");
}

/// An image the screen cuts off is drawn only as far as the screen goes, and never on the
/// terminal's last row, where drawing it would scroll the terminal.
#[test]
fn an_image_at_the_foot_of_the_screen_is_cut_off() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/tall.png", 100, 200);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let filler: String = (1..=12).map(|n| format!("line {n}\n")).collect();
    let _app = open(
        &mut ctx,
        "doc.md",
        &format!("{filler}![tall](doc/tall.png)\nafter\n"),
    );

    let screen = ctx.redact_buffer();
    let link = row_of(&screen, "line 12") + 1;
    let last_row = ctx.size.1 - 1;
    assert!(link + 1 < last_row, "{screen}");
    assert_eq!(
        images(&ctx),
        vec![TestImage {
            x: 1,
            y: link + 1,
            first_row: 0,
            rows: last_row - (link + 1),
        }],
        "{screen}"
    );
}

/// Scrolling past an image's top draws the rest of it, from the row the screen starts at.
#[test]
fn an_image_scrolled_past_its_top_is_drawn_from_the_first_row_shown() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/tall.png", 100, 200);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let after: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    let mut app = open(
        &mut ctx,
        "doc.md",
        &format!("![tall](doc/tall.png)\n{after}"),
    );

    ctx.update(&mut app, keys("<ctrl+e><ctrl+e><ctrl+e><ctrl+e>"));

    let screen = ctx.redact_buffer();
    let shown = images(&ctx);
    assert_eq!(shown.len(), 1, "{screen}");
    assert!(shown[0].first_row > 0, "{shown:?}\n{screen}");
    assert_eq!(shown[0].y, 0, "{shown:?}\n{screen}");
    assert_eq!(
        shown[0].first_row + shown[0].rows,
        10,
        "{shown:?}\n{screen}"
    );
}

/// A frame that leaves an image where it was neither writes over it nor sends it again, so that
/// it doesn't flash as the screen is redrawn, which it is many times a second while an agent's
/// thread pulses.
#[test]
fn an_image_that_stays_put_is_not_drawn_again() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/pic.png", 100, 60);
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let mut app = open(
        &mut ctx,
        "doc.md",
        "# Doc\n\n![diagram](doc/pic.png)\nafter\n",
    );
    let shown = images(&ctx);
    assert_eq!(shown.len(), 1);

    ctx.update(&mut app, keys("/after<enter>"));

    let screen = ctx.redact_buffer();
    assert_eq!(images(&ctx), shown, "{screen}");
    assert_eq!(sent_images(&ctx), vec![], "{screen}");
}

/// An image that can't be read is not drawn, and a row under its line says why.
#[test]
fn an_image_that_cannot_be_read_says_so() {
    let mut ctx = setup_clone!();
    ctx.config().general.inline_images = crate::config::InlineImages::Sixel;
    let _app = open(
        &mut ctx,
        "doc.md",
        "# Doc\n\n![gone](doc/gone.png)\nafter\n",
    );

    let screen = ctx.redact_buffer();
    assert!(images(&ctx).is_empty(), "{screen}");
    let link = row_of(&screen, "![gone]");
    let error = row_of(&screen, "doc/gone.png:");
    assert_eq!(error, link + 1, "{screen}");
}

/// With `inline-images` unset, an image's line is drawn as text alone.
#[test]
fn images_are_not_drawn_by_default() {
    let mut ctx = setup_clone!();
    png(&ctx, "doc/pic.png", 100, 60);
    let _app = open(
        &mut ctx,
        "doc.md",
        "# Doc\n\n![diagram](doc/pic.png)\nafter\n",
    );

    let screen = ctx.redact_buffer();
    assert!(images(&ctx).is_empty(), "{screen}");
    assert_eq!(
        row_of(&screen, "after"),
        row_of(&screen, "![diagram]") + 1,
        "{screen}"
    );
}
