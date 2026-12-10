use super::*;

/// A fake in-process markdown renderer that emits OSC 1717 records for a heading + underline, a
/// blank separator, and body lines.
pub(super) fn fake_markdown_renderer() -> crate::config::MarkdownRenderer {
    crate::config::MarkdownRenderer::new(|_dir, _features, input, _width, file, _subject| {
        Ok(fake_render(input, file))
    })
}

/// What a markdown renderer was asked to draw, and the features it was given, on each call.
pub(super) type MarkdownCalls =
    std::sync::Arc<std::sync::Mutex<Vec<(crate::config::MarkdownSubject, Option<String>)>>>;

/// A [`fake_markdown_renderer`] that records each call in the returned [`MarkdownCalls`].
pub(super) fn recording_markdown_renderer() -> (crate::config::MarkdownRenderer, MarkdownCalls) {
    let calls = MarkdownCalls::default();
    let recorded = std::sync::Arc::clone(&calls);
    let renderer = crate::config::MarkdownRenderer::new(
        move |_dir, features, input, _width, file, subject| {
            recorded
                .lock()
                .unwrap()
                .push((subject, features.map(str::to_owned)));
            Ok(fake_render(input, file))
        },
    );
    (renderer, calls)
}

/// A markdown renderer that always fails with `message`.
pub(super) fn failing_markdown_renderer(message: &'static str) -> crate::config::MarkdownRenderer {
    crate::config::MarkdownRenderer::new(move |_dir, _features, _input, _width, _file, _subject| {
        Err(message.to_owned())
    })
}

pub(super) fn fake_render(input: &str, file: &str) -> String {
    let mut out = String::from("\x1b]1717;1\x1b\\\n");
    for (i, line) in input.lines().enumerate() {
        let n = i + 1;
        if let Some(title) = line.strip_prefix("# ") {
            out.push_str(&format!("\x1b]1717;1;c;{n};;{file}\x1b\\{title}\n"));
            out.push_str(&format!("\x1b]1717;1;c;{n};;{file}\x1b\\═════\n"));
        } else if line.is_empty() {
            out.push('\n');
        } else {
            out.push_str(&format!("\x1b]1717;1;c;{n};;{file}\x1b\\{line}\n"));
        }
    }
    out
}

/// Pressing `#` in `git show` toggles rendering newly added markdown files with
/// `markdown_renderer`, hiding their `@@` hunk header while keeping the file header.
#[test]
fn new_markdown_file_in_git_show_renders_when_toggled() {
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "notes.md", "# Notes\n\nhello world\n");
    ctx.config().general.markdown_renderer = fake_markdown_renderer();
    let mut app = ctx.init_app_as_pager_of(&["git", "show", "--format=%s"]);

    let before = ctx.redact_buffer();
    assert!(before.contains("# Notes"), "{before}");
    assert!(before.contains("@@"), "{before}");
    assert!(!before.contains("═════"), "{before}");

    ctx.update(&mut app, keys("#"));
    let rendered = ctx.redact_buffer();
    assert!(rendered.contains("notes.md"), "{rendered}");
    assert!(rendered.contains("Notes"), "{rendered}");
    assert!(rendered.contains("═════"), "{rendered}");
    assert!(rendered.contains("hello world"), "{rendered}");
    assert!(!rendered.contains("# Notes"), "{rendered}");
    assert!(!rendered.contains("@@"), "{rendered}");

    ctx.update(&mut app, keys("#"));
    let after = ctx.redact_buffer();
    assert!(after.contains("# Notes"), "{after}");
    assert!(after.contains("@@"), "{after}");
    assert!(!after.contains("═════"), "{after}");
}

/// A newly added markdown file in a diff is drawn by a markdown renderer told that it draws an
/// added file, with the features turned on in the session.
#[test]
fn new_markdown_file_is_rendered_as_an_added_file_with_the_sessions_features() {
    use crate::config::MarkdownSubject;
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "notes.md", "# Notes\n\nhello world\n");
    let (renderer, calls) = recording_markdown_renderer();
    ctx.config().general.markdown_renderer = renderer;
    let mut app = ctx.init_app_as_pager_of(&["git", "show", "--format=%s"]);

    ctx.update(&mut app, keys("#"));
    assert_eq!(
        calls.lock().unwrap().last(),
        Some(&(
            MarkdownSubject::AddedFile,
            Some("+render-markdown".to_owned())
        ))
    );
}

/// Enabling the `render-markdown` feature in git config renders newly added markdown files in `git diff`
/// immediately without pressing `#`.
#[test]
fn new_markdown_file_in_git_diff_renders_when_enabled_by_config() {
    let mut ctx = setup_clone!();
    fs::write(ctx.dir.join("doc.md"), "# Doc\n\nbody line\n").unwrap();
    run(&ctx.dir, &["git", "add", "doc.md"]);
    ctx.config().general.markdown_renderer = fake_markdown_renderer();
    ctx.config().general.diff_renderer.enabled_features =
        crate::config::EnabledFeatures::new(|_| vec!["render-markdown".to_owned()]);
    let _app = ctx.init_app_as_pager_of(&["git", "diff", "--cached"]);

    let screen = ctx.redact_buffer();
    assert!(screen.contains("doc.md"), "{screen}");
    assert!(screen.contains("Doc"), "{screen}");
    assert!(screen.contains("═════"), "{screen}");
    assert!(screen.contains("body line"), "{screen}");
    assert!(!screen.contains("# Doc"), "{screen}");
    assert!(!screen.contains("@@"), "{screen}");
}

/// Only newly added markdown files are rendered with `markdown_renderer`; modified markdown files
/// and newly added non-markdown files stay as raw diffs.
#[test]
fn modified_markdown_and_non_markdown_files_stay_raw_diff() {
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "existing.md", "# Old\n\nline one\n");
    fs::write(ctx.dir.join("existing.md"), "# Changed\n\nline one\n").unwrap();
    fs::write(ctx.dir.join("new.md"), "# New\n\nfresh body\n").unwrap();
    fs::write(ctx.dir.join("added.rs"), "fn main() {}\n").unwrap();
    run(&ctx.dir, &["git", "add", "."]);
    run(&ctx.dir, &["git", "commit", "-m", "mixed"]);
    ctx.config().general.markdown_renderer = fake_markdown_renderer();
    let mut app = ctx.init_app_as_pager_of(&["git", "show", "--format=%s"]);

    ctx.update(&mut app, keys("#"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("═════"), "{screen}");
    assert!(screen.contains("fresh body"), "{screen}");
    assert!(!screen.contains("# New"), "{screen}");
    assert!(screen.contains("# Old"), "{screen}");
    assert!(screen.contains("# Changed"), "{screen}");
    assert!(screen.contains("fn main() {}"), "{screen}");
}

/// When the markdown renderer fails, pressing `#` reports the error and leaves the diff as delta
/// drew it.
#[test]
fn markdown_renderer_failure_reports_error() {
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "notes.md", "# Notes\n\nhello\n");
    ctx.config().general.markdown_renderer = failing_markdown_renderer("fake renderer failed");
    let mut app = ctx.init_app_as_pager_of(&["git", "show", "--format=%s"]);

    ctx.update(&mut app, keys("#"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("fake renderer failed"), "{screen}");
    assert!(screen.contains("# Notes"), "{screen}");
}

/// Newly added markdown files in `git log -p` also render when `#` is toggled on.
#[test]
fn new_markdown_file_in_git_log_p_renders_when_toggled() {
    let mut ctx = setup_clone!();
    commit(&ctx.dir, "a.txt", "first\n");
    commit(&ctx.dir, "notes.md", "# Log Note\n\ndetails\n");
    ctx.config().general.markdown_renderer = fake_markdown_renderer();
    let mut app = ctx.init_app_as_pager_of(&["git", "log", "-p", "-n", "2"]);

    ctx.update(&mut app, keys("#"));
    let screen = ctx.redact_buffer();
    assert!(screen.contains("Log Note"), "{screen}");
    assert!(screen.contains("═════"), "{screen}");
    assert!(screen.contains("details"), "{screen}");
    assert!(!screen.contains("# Log Note"), "{screen}");
}
