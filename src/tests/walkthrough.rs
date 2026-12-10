//! Guided walkthroughs and review checkpoints ("since I last looked") on a local PR.

use super::local_pr;
use super::pr::FakeGitHub;
use super::*;
use std::sync::Arc;

/// Run `delta tui pr/threads <args>` in `dir` with `input` on stdin.
fn review_cli(
    dir: &std::path::Path,
    args: &[&str],
    input: &str,
) -> Result<String, crate::error::Error> {
    let github = FakeGitHub::new("", "");
    *github.has_pr.borrow_mut() = false;
    review_cli_with_github(dir, args, input, Arc::new(github))
}

fn review_cli_with_github(
    dir: &std::path::Path,
    args: &[&str],
    input: &str,
    github: Arc<FakeGitHub>,
) -> Result<String, crate::error::Error> {
    use clap::Parser;
    let is_pr_sub = matches!(
        args.first().copied(),
        Some("sync" | "fetch" | "move" | "walkthrough" | "progress")
    );
    let sub = if is_pr_sub { "review" } else { "threads" };
    let parsed = crate::cli::Args::try_parse_from(["gitu", sub].iter().chain(args))
        .unwrap_or_else(|e| panic!("CLI failed to parse {:?}: {e}", args));
    let mut out = vec![];
    match parsed.command {
        Some(crate::cli::Commands::Threads { command }) => crate::pr::cli::run_threads(
            &command,
            git2::Repository::open(dir).ok(),
            github,
            &mut input.as_bytes(),
            &mut out,
        )?,
        Some(crate::cli::Commands::Review { command }) => crate::pr::cli::run_pr(
            &command,
            git2::Repository::open(dir).unwrap(),
            github,
            &mut input.as_bytes(),
            &mut out,
        )?,
        _ => unreachable!(),
    }
    Ok(String::from_utf8(out).unwrap())
}

#[test]
fn walkthrough_set_validates_and_stores_a_full_pr_chapter() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Replaces old line with new and adds added.txt.",
        "steps": [
            {
                "title": "Add added.txt",
                "comment": "Introduces the new file first.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Update lines.txt",
                "comment": "Replaces old with new.",
                "attention": "high",
                "spans": [{
                    "path": "lines.txt",
                    "old_lines": [2, 2],
                    "new_lines": [2, 2],
                    "context_before": 1,
                    "context_after": 1
                }]
            }
        ]
    }"#;

    let out = review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--agent", "claude"],
        manifest,
    )
    .unwrap();
    assert!(out.contains("chapter 1"), "{out}");
    assert!(out.contains("2 steps"), "{out}");

    let shown = review_cli(&ctx.dir, &["walkthrough", "show"], "").unwrap();
    assert!(shown.contains("Replaces old line with new"), "{shown}");
    assert!(shown.contains("Add added.txt"), "{shown}");
    assert!(shown.contains("Update lines.txt"), "{shown}");

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), 1);
    assert_eq!(parsed[0]["agent"], "claude");
    assert_eq!(parsed[0]["steps"].as_array().unwrap().len(), 2);
}

#[test]
fn walkthrough_set_rejects_uncovered_lines() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    // Omits added.txt and lines.txt old line 2.
    let manifest = r#"{
        "summary": "Incomplete walkthrough.",
        "steps": [
            {
                "comment": "Only covers new line 2 of lines.txt.",
                "spans": [{ "path": "lines.txt", "new_lines": [2, 2] }]
            }
        ]
    }"#;

    let err = review_cli(&ctx.dir, &["walkthrough", "set"], manifest)
        .unwrap_err()
        .to_string();
    assert!(err.contains("lines.txt"), "{err}");
    assert!(err.contains("added.txt"), "{err}");
}

#[test]
fn walkthrough_set_rejects_overlapping_lines() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Overlapping walkthrough.",
        "steps": [
            {
                "comment": "Covers added.txt.",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "comment": "Covers added.txt again and lines.txt.",
                "spans": [
                    { "path": "added.txt", "new_lines": [1, 1] },
                    { "path": "lines.txt" }
                ]
            }
        ]
    }"#;

    let err = review_cli(&ctx.dir, &["walkthrough", "set"], manifest)
        .unwrap_err()
        .to_string();
    assert!(err.contains("added.txt"), "{err}");
    assert!(
        err.contains("more than once") || err.contains("overlap"),
        "{err}"
    );
}

#[test]
fn walkthrough_set_from_chains_a_second_chapter() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    // Chapter 1 covers base...C1.
    let chapter1 = r#"{
        "summary": "Initial implementation.",
        "steps": [
            { "comment": "Adds added.txt.", "spans": [{ "path": "added.txt" }] },
            { "comment": "Updates lines.txt.", "spans": [{ "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    // Round 2: agent commits C2 touching only added.txt.
    commit(&ctx.dir, "added.txt", "added\nsecond line\n");

    // Chapter 2 covers only C1..C2 (added.txt new line 2).
    let chapter2 = r#"{
        "summary": "Round 2 fix.",
        "steps": [
            {
                "title": "Append second line",
                "comment": "Addresses feedback on added.txt.",
                "spans": [{ "path": "added.txt", "new_lines": [2, 2] }]
            }
        ]
    }"#;
    let out = review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--from", "HEAD~1"],
        chapter2,
    )
    .unwrap();
    assert!(out.contains("chapter 2"), "{out}");

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let chapters: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 2);
    // Chapter 2 starts where Chapter 1 ended.
    assert_eq!(chapters[1]["from_oid"], chapters[0]["to_oid"]);
}

#[test]
fn walkthrough_set_refuses_duplicate_range_without_replace() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let first = r#"{
        "summary": "First draft.",
        "steps": [
            { "comment": "All changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    let second = r#"{
        "summary": "Second draft.",
        "steps": [
            { "comment": "All changes, again.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], first).unwrap();

    let err = review_cli(&ctx.dir, &["walkthrough", "set"], second)
        .unwrap_err()
        .to_string();
    assert!(err.contains("already exists"), "{err}");
    assert!(err.contains("walkthrough clear"), "{err}");
    assert!(err.contains("--replace"), "{err}");

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let chapters: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 1);
    assert_eq!(chapters[0]["summary"], "First draft.");
}

#[test]
fn walkthrough_set_with_replace_updates_existing_chapter_for_same_range() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let first = r#"{
        "summary": "First draft.",
        "steps": [
            { "comment": "All changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    let revised = r#"{
        "summary": "Revised draft.",
        "steps": [
            { "comment": "All changes, better explained.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], first).unwrap();
    review_cli(&ctx.dir, &["walkthrough", "set", "--replace"], revised).unwrap();

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let chapters: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 1);
    assert_eq!(chapters[0]["summary"], "Revised draft.");
}

#[test]
fn walkthrough_set_refuses_overlapping_range_after_new_commit() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let c1_short = run(&ctx.dir, &["git", "rev-parse", "--short=7", "HEAD"]);
    let c1_short = c1_short.trim();

    let chapter1 = r#"{
        "summary": "Initial implementation.",
        "steps": [
            { "comment": "All initial changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    // Commit a follow-up change, then try to set a full-PR walkthrough without --from or clearing.
    commit(&ctx.dir, "added.txt", "added\nsecond line\n");
    let full_again = r#"{
        "summary": "Full PR again.",
        "steps": [
            { "comment": "Everything.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    let err = review_cli(&ctx.dir, &["walkthrough", "set"], full_again)
        .unwrap_err()
        .to_string();
    assert!(err.contains("already covers commits"), "{err}");
    assert!(err.contains(&format!("--from {c1_short}")), "{err}");
    assert!(err.contains("walkthrough clear"), "{err}");

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let chapters: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 1);
}

#[test]
fn walkthrough_set_refuses_subrange_already_covered_by_existing_chapter() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let full = r#"{
        "summary": "Full branch.",
        "steps": [
            { "comment": "All changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], full).unwrap();

    // HEAD~1..HEAD only touches added.txt, which is already covered by Chapter 1.
    let subrange = r#"{
        "summary": "Just HEAD.",
        "steps": [
            { "comment": "Only added.txt.", "spans": [{ "path": "added.txt" }] }
        ]
    }"#;
    let err = review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--from", "HEAD~1"],
        subrange,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("already covers commits"), "{err}");
    assert!(err.contains("walkthrough clear"), "{err}");
}

#[test]
fn walkthrough_set_refuses_when_existing_chapter_is_superseded() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let chapter1 = r#"{
        "summary": "Before amend.",
        "steps": [
            { "comment": "All changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    // Amend HEAD so Chapter 1's to_oid is no longer an ancestor of HEAD.
    std::fs::write(ctx.dir.join("added.txt"), "amended\n").unwrap();
    run(&ctx.dir, &["git", "add", "added.txt"]);
    run(&ctx.dir, &["git", "commit", "--amend", "-m", "amend added"]);

    let after_amend = r#"{
        "summary": "After amend.",
        "steps": [
            { "comment": "All changes.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    let err = review_cli(&ctx.dir, &["walkthrough", "set"], after_amend)
        .unwrap_err()
        .to_string();
    assert!(err.contains("superseded"), "{err}");
    assert!(err.contains("walkthrough clear"), "{err}");

    // Clearing first lets the new walkthrough succeed.
    review_cli(&ctx.dir, &["walkthrough", "clear"], "").unwrap();
    review_cli(&ctx.dir, &["walkthrough", "set"], after_amend).unwrap();
}

#[test]
fn walkthrough_clear_removes_chapters() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Initial.",
        "steps": [
            { "comment": "All.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();
    review_cli(&ctx.dir, &["walkthrough", "clear"], "").unwrap();

    let json = review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap();
    let chapters: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(chapters.as_array().unwrap().len(), 0);
}

#[test]
fn oo_opens_in_walkthrough_view_with_low_attention_folded_and_w_toggles() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Overview: adds added.txt and updates lines.txt.",
        "steps": [
            {
                "title": "Introduce added.txt",
                "comment": "Step one explains added.txt.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Mechanical lines.txt edit",
                "comment": "Step two is low-attention.",
                "attention": "low",
                "spans": [{ "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));

    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("Overview: adds added.txt"),
        "expected walkthrough summary:\n{screen}"
    );
    assert!(
        screen.contains("[1/2] Introduce added.txt"),
        "expected step 1 header:\n{screen}"
    );
    assert!(
        screen.contains("Step one explains added.txt."),
        "expected step 1 prose:\n{screen}"
    );
    assert!(
        screen.contains("[2/2] Mechanical lines.txt edit"),
        "expected step 2 folded header:\n{screen}"
    );
    // Step 2 is low-attention so its prose should be folded away initially.
    assert!(
        !screen.contains("Step two is low-attention."),
        "low-attention step prose should start folded:\n{screen}"
    );

    // W toggles back to standard full PR diff.
    ctx.update(&mut app, keys("Rw"));
    let standard = ctx.redact_buffer();
    assert!(
        !standard.contains("[1/2] Introduce added.txt"),
        "expected standard diff without walkthrough headers:\n{standard}"
    );
    assert!(standard.contains("lines.txt"), "{standard}");
    assert!(standard.contains("added.txt"), "{standard}");

    // W again returns to Walkthrough view.
    ctx.update(&mut app, keys("Rw"));
    let back = ctx.redact_buffer();
    assert!(back.contains("[1/2] Introduce added.txt"), "{back}");
}

#[test]
fn past_chapters_start_folded_above_the_latest_chapter() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let chapter1 = r#"{
        "summary": "Chapter one initial work.",
        "steps": [
            { "title": "First step", "comment": "Chapter one prose.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    commit(&ctx.dir, "added.txt", "added\nround two line\n");
    let chapter2 = r#"{
        "summary": "Chapter two follow-up.",
        "steps": [
            {
                "title": "Follow-up edit",
                "comment": "Chapter two prose.",
                "spans": [{ "path": "added.txt", "new_lines": [2, 2] }]
            }
        ]
    }"#;
    review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--from", "HEAD~1"],
        chapter2,
    )
    .unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));

    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("Chapter 1") && screen.contains("Chapter one initial work."),
        "expected folded chapter 1 header:\n{screen}"
    );
    assert!(
        !screen.contains("Chapter one prose."),
        "past chapter prose should start folded:\n{screen}"
    );
    assert!(
        screen.contains("Chapter 2") && screen.contains("Chapter two prose."),
        "latest chapter should be unfolded:\n{screen}"
    );
    assert!(
        screen.contains("round two line"),
        "latest chapter diff should be visible:\n{screen}"
    );
}

#[test]
fn review_comments_work_on_lines_inside_walkthrough_view() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Reviewable walkthrough.",
        "steps": [
            { "title": "Add file", "comment": "Adds added.txt.", "spans": [{ "path": "added.txt" }] },
            { "title": "Edit lines", "comment": "Edits lines.txt.", "spans": [{ "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR/new<enter>inice edit<ctrl+s>"));
    let in_walkthrough = ctx.redact_buffer();
    assert!(
        in_walkthrough.contains("nice edit"),
        "comment should render under line in walkthrough:\n{in_walkthrough}"
    );

    ctx.update(&mut app, keys("Rw"));
    let in_standard = ctx.redact_buffer();
    assert!(
        in_standard.contains("nice edit"),
        "comment should also appear in standard diff:\n{in_standard}"
    );
}

#[test]
fn at_slash_opens_prompt_picker_with_builtins_and_sends_walkthrough_prompt() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);

    ctx.update(&mut app, keys("RRgg@/"));
    let picker = ctx.redact_buffer();
    assert!(
        picker.contains("walkthrough"),
        "expected builtin walkthrough:\n{picker}"
    );
    assert!(
        picker.contains("review"),
        "expected builtin review:\n{picker}"
    );
    // Picker shows names only, not the prompt body.
    assert!(
        !picker.contains("delta tui review walkthrough set"),
        "picker should show prompt name, not full body:\n{picker}"
    );

    // Now open @/ and pick `walkthrough` in one update (since pick() runs a nested loop).
    ctx.update(&mut app, keys("@/walkthrough<enter>"));
    let after = ctx.redact_buffer();
    assert!(after.contains("Message sent"), "{after}");
    let listened = review_cli(&ctx.dir, &["listen"], "").unwrap();
    assert!(
        listened.contains("delta tui review walkthrough set"),
        "expected walkthrough prompt sent to agent:\n{listened}"
    );
    assert!(
        !listened.contains("{range}"),
        "expected {{range}} placeholder to be expanded:\n{listened}"
    );
}

#[test]
fn user_agent_prompts_inline_file_and_hotkey_work() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let prompt_file = ctx.dir.join("my-prompt.md");
    std::fs::write(
        &prompt_file,
        "Please audit {range} on branch {head} into {base}.",
    )
    .unwrap();

    ctx.config()
        .general
        .agent_prompts
        .insert("custom-inline".into(), "Check {head} against {base}".into());
    ctx.config()
        .general
        .agent_prompts
        .insert("from-file".into(), format!("@{}", prompt_file.display()));
    ctx.config()
        .general
        .diff_renderer
        .feature_keys
        .insert("from-file".into(), ')'.into());
    let mut app = local_pr::init_app(&mut ctx);

    // 1. Send inline prompt via @/ picker.
    ctx.update(&mut app, keys("RRgg@/custom-inline<enter>"));
    let after1 = ctx.redact_buffer();
    assert!(after1.contains("Message sent"), "{after1}");
    let msg1 = review_cli(&ctx.dir, &["listen"], "").unwrap();
    assert!(
        msg1.contains("Check feature against main"),
        "expected expanded inline prompt:\n{msg1}"
    );

    // 2. Send @<path> prompt via direct hotkey ).
    ctx.update(&mut app, keys(")"));
    let after2 = ctx.redact_buffer();
    assert!(after2.contains("Message sent"), "{after2}");
    let msg2 = review_cli(&ctx.dir, &["listen"], "").unwrap();
    assert!(
        msg2.contains("Please audit") && msg2.contains("on branch feature into main."),
        "expected expanded file prompt via hotkey:\n{msg2}"
    );
    assert!(!msg2.contains("{range}"), "{msg2}");
}

#[test]
fn missing_agent_prompt_file_reports_error_and_sends_nothing() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.config()
        .general
        .agent_prompts
        .insert("broken".into(), "@/nonexistent/path/prompt.md".into());
    ctx.config()
        .general
        .diff_renderer
        .feature_keys
        .insert("broken".into(), ')'.into());
    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RRgg)"));

    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("Couldn't read agent prompt file"),
        "expected missing file error:\n{screen}"
    );
}

#[test]
fn walkthrough_does_not_duplicate_summary_and_wraps_prose_to_readable_width() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.size = (160, 30);

    let long_summary = "Adds async handoff for Standalone Activities so a worker can durably hand off a task to an external system while preserving timeouts and retry budgets across attempts.";
    let manifest = format!(
        r#"{{
        "summary": "{long_summary}",
        "steps": [
            {{
                "title": "Add file",
                "comment": "{long_summary}",
                "spans": [{{ "path": "added.txt" }}, {{ "path": "lines.txt" }}]
            }}
        ]
    }}"#
    );
    review_cli(&ctx.dir, &["walkthrough", "set"], &manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));
    let screen = ctx.redact_buffer();

    // Unfolded chapter header should NOT duplicate the full summary paragraph.
    let chapter_line = screen
        .lines()
        .find(|l| l.contains("Chapter 1"))
        .expect("chapter header");
    assert!(
        !chapter_line.contains("Adds async handoff"),
        "unfolded chapter header should not duplicate summary:\n{screen}"
    );
    // Overview summary should still appear once below the header.
    assert!(
        screen.contains("Adds async handoff"),
        "overview summary should be shown:\n{screen}"
    );
    // Prose lines should be wrapped well under 100 columns even on a 160-col terminal.
    for line in screen.lines() {
        if line.contains("Adds async handoff") {
            let trimmed = line.trim_end_matches([' ', '|']);
            assert!(
                trimmed.chars().count() <= 100,
                "prose line is too wide ({} cols): {trimmed}",
                trimmed.chars().count()
            );
        }
    }
}

#[test]
fn walkthrough_respects_start_folded_and_shift_tab_toggles_step_outline() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.config().general.start_folded = true;

    let manifest = r#"{
        "summary": "Two-step overview.",
        "steps": [
            { "title": "First step", "comment": "First step prose.", "spans": [{ "path": "added.txt" }] },
            { "title": "Second step", "comment": "Second step prose.", "spans": [{ "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));

    // With start_folded = true, overview + both step headers are visible, prose is folded.
    let outline = ctx.redact_buffer();
    assert!(outline.contains("Two-step overview."), "{outline}");
    assert!(outline.contains("[1/2] First step"), "{outline}");
    assert!(outline.contains("[2/2] Second step"), "{outline}");
    assert!(
        !outline.contains("First step prose."),
        "step 1 should start folded when start_folded=true:\n{outline}"
    );
    assert!(
        !outline.contains("Second step prose."),
        "step 2 should start folded when start_folded=true:\n{outline}"
    );

    // Move to step 1, unfold with right, then fold back with left.
    ctx.update(&mut app, keys("/First step<enter><right>"));
    let opened = ctx.redact_buffer();
    assert!(
        opened.contains("First step prose."),
        "right should unfold step 1:\n{opened}"
    );
    ctx.update(&mut app, keys("<left>"));
    let refolded = ctx.redact_buffer();
    assert!(
        !refolded.contains("First step prose."),
        "left should fold step 1 back:\n{refolded}"
    );

    // shift+tab unfolds all steps, and shift+tab again folds back to the step outline.
    ctx.update(&mut app, keys("<backtab>"));
    let all_open = ctx.redact_buffer();
    assert!(all_open.contains("First step prose."), "{all_open}");
    assert!(all_open.contains("Second step prose."), "{all_open}");

    ctx.update(&mut app, keys("<backtab>"));
    let back_to_outline = ctx.redact_buffer();
    assert!(
        back_to_outline.contains("[1/2] First step"),
        "{back_to_outline}"
    );
    assert!(
        back_to_outline.contains("[2/2] Second step"),
        "{back_to_outline}"
    );
    assert!(
        !back_to_outline.contains("First step prose."),
        "shift+tab should fold back to step outline:\n{back_to_outline}"
    );
}

#[test]
fn files_inside_walkthrough_steps_honor_start_folded_diffstat_and_left_right() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.config().general.start_folded = true;
    ctx.config().general.file_header = crate::config::FileHeader::Stat;

    let manifest = r#"{
        "summary": "Overview.",
        "steps": [
            { "title": "Add file", "comment": "Adds added.txt.", "spans": [{ "path": "added.txt" }] },
            { "title": "Edit lines", "comment": "Edits lines.txt.", "spans": [{ "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR/Add file<enter><right>"));
    let step_open = ctx.redact_buffer();
    assert!(step_open.contains("Adds added.txt."), "{step_open}");
    // File starts folded as a diffstat row; its hunk content is hidden until unfolded.
    assert!(
        step_open.contains("added.txt") && step_open.contains("| 1 +"),
        "expected diffstat row for folded file:\n{step_open}"
    );
    assert!(
        !step_open.contains("+added"),
        "file hunks should start folded when start_folded=true:\n{step_open}"
    );

    // Unfold the file with right, then fold file with left, then fold step with left.
    ctx.update(&mut app, keys("/added.txt<enter><right>"));
    let file_open = ctx.redact_buffer();
    assert!(
        file_open.contains("+added"),
        "right should unfold the file:\n{file_open}"
    );

    ctx.update(&mut app, keys("<left>"));
    let file_folded = ctx.redact_buffer();
    assert!(
        !file_folded.contains("+added"),
        "first left should fold the file:\n{file_folded}"
    );
    assert!(
        file_folded.contains("Adds added.txt."),
        "step should still be open after folding file:\n{file_folded}"
    );

    ctx.update(&mut app, keys("<left>"));
    let step_folded = ctx.redact_buffer();
    assert!(
        !step_folded.contains("Adds added.txt."),
        "second left should fold the step:\n{step_folded}"
    );
}

/// Pressing `R R` on a commit row in `l l` opens a review of just that commit (`C~1..C`), and
/// comments written on it appear in the branch's review store.
#[test]
fn rr_on_a_commit_row_reviews_that_commit_only() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);

    // Cursor on HEAD (`add added.txt`): R R reviews just HEAD.
    ctx.update(&mut app, keys("ll/add added.txt<enter>RR"));
    let head_screen = ctx.redact_buffer();
    assert!(head_screen.contains("added.txt"), "{head_screen}");
    assert!(!head_screen.contains("lines.txt"), "{head_screen}");

    // Go back to log, cursor on HEAD~1 (`modify lines.txt`): R R reviews just HEAD~1.
    ctx.update(&mut app, keys("q/modify lines.txt<enter>RR"));
    let prev_screen = ctx.redact_buffer();
    assert!(prev_screen.contains("lines.txt"), "{prev_screen}");
    assert!(!prev_screen.contains("added.txt"), "{prev_screen}");
}

/// The summary row of a review opened with `R R` on a commit row says which commit it shows, not
/// how many commits the branch has.
#[test]
fn rr_on_a_commit_row_says_which_commit_is_reviewed() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);
    let head = run(&ctx.dir, &["git", "rev-parse", "--short=7", "HEAD"]);

    ctx.update(&mut app, keys("ll/add added.txt<enter>RR"));
    let summary = local_pr::line_with(&ctx, "Review into main");
    assert!(
        summary.contains(&format!("Review into main · commit {}", head.trim())),
        "{summary}"
    );
    assert!(!summary.contains("2 commits"), "{summary}");
}

/// `b b` with `#<number>` checks out that GitHub PR's branch without auto-opening a review.
#[test]
fn bb_with_pr_number_checks_out_github_pr() {
    let mut ctx = setup_clone!();
    let github = super::pr::setup(&ctx);
    run(&ctx.dir, &["git", "checkout", "main"]);
    let mut app = super::pr::init_app(&mut ctx, &github);

    ctx.update(&mut app, keys("bb#7<enter>"));
    let branch = run(&ctx.dir, &["git", "branch", "--show-current"]);
    assert_eq!(branch.trim(), "feature");
    assert!(
        ctx.redact_buffer().contains("Checked out PR #7"),
        "{}",
        ctx.redact_buffer()
    );
}

/// The bottom of the screen has one message area. A message such as "Message sent" takes it
/// until the next key, and then the agent's status shows there.
#[test]
fn a_message_takes_the_message_area_from_the_agent_status_until_the_next_key() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);

    ctx.update(&mut app, keys("RRgg@/walkthrough<enter>"));
    let sent = ctx.redact_buffer();
    assert!(sent.contains("Message sent"), "{sent}");
    assert!(!sent.contains("waiting for agent"), "{sent}");

    ctx.update(&mut app, keys("j"));
    let after = ctx.redact_buffer();
    assert!(!after.contains("Message sent"), "{after}");
    assert!(after.contains("walkthrough: waiting for agent"), "{after}");
}

/// Requesting a walkthrough via `@/walkthrough` shows a queued status bar at the bottom of the
/// screen, switches to pulsing progress when the agent posts `review progress`, and clears once
/// `review walkthrough set` finishes.
#[test]
fn walkthrough_request_shows_bottom_agent_status_and_progress_until_set() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);

    // The key clears "Message sent", which takes the message area from the agent's status.
    ctx.update(&mut app, keys("RRgg@/walkthrough<enter>j"));
    let queued = ctx.redact_buffer();
    assert!(
        queued.contains("walkthrough: waiting for agent"),
        "expected queued bottom status bar:\n{queued}"
    );
    assert!(
        !app.screen().threads.as_ref().unwrap().pulsing.get(),
        "queued request should not pulse before an agent picks it up"
    );

    review_cli(
        &ctx.dir,
        &["progress", "--agent", "claude"],
        "Reading 2 changed files...\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let working = ctx.redact_buffer();
    assert!(
        working.contains("walkthrough: Reading 2 changed files..."),
        "expected live progress in bottom status bar:\n{working}"
    );
    assert!(
        app.screen().threads.as_ref().unwrap().pulsing.get(),
        "active progress should pulse the bottom status bar"
    );

    let manifest = r#"{
        "summary": "Replaces old line with new and adds added.txt.",
        "steps": [
            {
                "title": "Add added.txt",
                "comment": "Introduces the new file first.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Update lines.txt",
                "comment": "Replaces old with new.",
                "attention": "normal",
                "spans": [{ "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--agent", "claude"],
        manifest,
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let done = ctx.redact_buffer();
    assert!(
        !done.contains("Reading 2 changed files..."),
        "progress bar should clear once walkthrough is set:\n{done}"
    );
    assert!(
        !done.contains("waiting for agent"),
        "queued bar should clear once walkthrough is set:\n{done}"
    );
}

/// Requesting a review via `@/review` shows a queued status bar, updates with `review progress`,
/// and clears on `review progress --done`.
#[test]
fn review_request_shows_bottom_agent_status_and_clears_on_progress_done() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    let mut app = local_pr::init_app(&mut ctx);

    // The key clears "Message sent", which takes the message area from the agent's status.
    ctx.update(&mut app, keys("RRgg@/review<enter>j"));
    let queued = ctx.redact_buffer();
    assert!(
        queued.contains("review: waiting for agent"),
        "expected queued bottom status bar:\n{queued}"
    );

    review_cli(
        &ctx.dir,
        &["progress", "--agent", "claude", "Checking diff..."],
        "",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let working = ctx.redact_buffer();
    assert!(
        working.contains("review: Checking diff..."),
        "expected live review progress in bottom status bar:\n{working}"
    );
    assert!(
        app.screen().threads.as_ref().unwrap().pulsing.get(),
        "active review progress should pulse the bottom status bar"
    );

    review_cli(&ctx.dir, &["progress", "--done"], "").unwrap();
    ctx.update(&mut app, keys("gr"));
    let done = ctx.redact_buffer();
    assert!(
        !done.contains("Checking diff..."),
        "progress bar should clear on --done:\n{done}"
    );
    assert!(
        !done.contains("waiting for agent"),
        "queued bar should clear on --done:\n{done}"
    );
}

/// Pressing `i` on a walkthrough chapter or step header opens the comment editor and creates a
/// local-only thread anchored to that chapter/step, which supports `threads show`, `threads reply`,
/// and `@` agent messaging just like diff and file threads.
#[test]
fn commenting_on_walkthrough_chapter_and_step_interacts_with_agent() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest = r#"{
        "summary": "Replaces old line with new and adds added.txt.",
        "steps": [
            {
                "title": "Add added.txt",
                "comment": "Introduces the new file first.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Update lines.txt",
                "comment": "Replaces old with new.",
                "attention": "normal",
                "spans": [{ "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--agent", "claude"],
        manifest,
    )
    .unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));

    // Comment on step 1 header.
    ctx.update(
        &mut app,
        keys("/Add added.txt<enter>iWhy add this file first?<enter>"),
    );
    let after_step_comment = ctx.redact_buffer();
    assert!(
        after_step_comment.contains("Why add this file first?"),
        "step comment should appear in walkthrough view:\n{after_step_comment}"
    );

    // Comment on chapter 1 header.
    ctx.update(&mut app, keys("/Chapter 1<enter>iNice overview!<enter>"));
    let after_chapter_comment = ctx.redact_buffer();
    assert!(
        after_chapter_comment.contains("Nice overview!"),
        "chapter comment should appear in walkthrough view:\n{after_chapter_comment}"
    );

    // `threads show` includes both comments with walkthrough context.
    let shown = review_cli(&ctx.dir, &["show"], "").unwrap();
    assert!(shown.contains("Why add this file first?"), "{shown}");
    assert!(shown.contains("Add added.txt"), "{shown}");
    assert!(shown.contains("Nice overview!"), "{shown}");

    // Reply via `threads reply --local` and verify it renders in the walkthrough.
    let json = review_cli(&ctx.dir, &["show", "--format", "json"], "").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let step_thread_id = parsed["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| {
            t["comments"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["body"].as_str() == Some("Why add this file first?"))
        })
        .expect("step thread in json")["id"]
        .as_str()
        .unwrap()
        .to_owned();

    review_cli(
        &ctx.dir,
        &["reply", &step_thread_id, "--local", "--agent", "claude"],
        "Because later steps depend on it.\n",
    )
    .unwrap();
    ctx.update(&mut app, keys("gr"));
    let with_reply = ctx.redact_buffer();
    assert!(
        with_reply.contains("Because later steps depend on it."),
        "agent reply should appear in walkthrough view:\n{with_reply}"
    );
}

/// When a walkthrough splits one file across two steps, `[N comments]` only appears on the step
/// whose span actually contains the comment — not on other steps showing different lines of the
/// same file. File-level comments attach to the first span of that file.
#[test]
fn split_file_in_walkthrough_shows_comment_count_only_on_span_holding_the_comment() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.config().general.start_folded = true;
    run(&ctx.dir, &["git", "checkout", "main"]);
    commit(
        &ctx.dir,
        "split.txt",
        "a1\na2\na3\na4\na5\na6\na7\na8\na9\na10\n",
    );
    run(&ctx.dir, &["git", "checkout", "feature"]);
    run(&ctx.dir, &["git", "rebase", "main"]);
    commit(
        &ctx.dir,
        "split.txt",
        "A1\na2\na3\na4\na5\na6\na7\na8\na9\nA10\n",
    );

    let manifest = r#"{
        "summary": "Splits split.txt across two steps.",
        "steps": [
            {
                "title": "Top of split.txt",
                "comment": "Changes line 1.",
                "attention": "normal",
                "spans": [
                    { "path": "split.txt", "old_lines": [1, 1], "new_lines": [1, 1] },
                    { "path": "added.txt" },
                    { "path": "lines.txt" }
                ]
            },
            {
                "title": "Bottom of split.txt",
                "comment": "Changes line 10.",
                "attention": "normal",
                "spans": [
                    { "path": "split.txt", "old_lines": [10, 10], "new_lines": [10, 10] }
                ]
            }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    // Put 2 comments on line 10 (which belongs only to Step 2).
    review_cli(
        &ctx.dir,
        &["comment", "--path", "split.txt", "--line", "10", "--local"],
        "Comment on line 10\n",
    )
    .unwrap();
    let json = review_cli(&ctx.dir, &["show", "--format", "json"], "").unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
    let tid = parsed["threads"][0]["id"].as_str().unwrap().to_owned();
    review_cli(&ctx.dir, &["reply", &tid, "--local"], "Reply on line 10\n").unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    // Open both steps (start_folded folds steps too).
    ctx.update(
        &mut app,
        keys("RR/Top of split.txt<enter><right>/Bottom of split.txt<enter><right>"),
    );
    let screen = ctx.redact_buffer();

    // Find the two `split.txt` file header rows (one in Step 1, one in Step 2).
    let split_headers: Vec<&str> = screen
        .lines()
        .filter(|line| {
            line.contains("split.txt")
                && !line.contains("Top of")
                && !line.contains("Bottom of")
                && !line.contains("Splits")
        })
        .collect();
    assert_eq!(
        split_headers.len(),
        2,
        "expected 2 split.txt headers:\n{screen}"
    );
    assert!(
        !split_headers[0].contains("comment"),
        "step 1's split.txt has no comments on its lines, should not show count:\n{screen}"
    );
    assert!(
        split_headers[1].contains("[2 comments]"),
        "step 2's split.txt has 2 comments on line 10, should show [2 comments]:\n{screen}"
    );
}

/// Replacing an existing walkthrough chapter for the same commit range via `walkthrough set`
/// preserves its `chapter.id`, keeping walkthrough comments attached under the chapter/step
/// instead of orphaning them.
#[test]
fn updating_walkthrough_preserves_chapter_id_and_walkthrough_comments() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let manifest_v1 = r#"{
        "summary": "Version 1 overview.",
        "steps": [
            {
                "title": "Add added.txt",
                "comment": "V1 step 1.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Update lines.txt",
                "comment": "V1 step 2.",
                "attention": "normal",
                "spans": [{ "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest_v1).unwrap();
    let v1_json: serde_json::Value = serde_json::from_str(
        &review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap(),
    )
    .unwrap();
    let v1_id = v1_json[0]["id"].as_str().unwrap().to_owned();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(
        &mut app,
        keys("RR/Add added.txt<enter>iClarify step 1<enter>"),
    );

    let manifest_v2 = r#"{
        "summary": "Version 2 overview.",
        "steps": [
            {
                "title": "Add added.txt (revised)",
                "comment": "V2 step 1.",
                "attention": "normal",
                "spans": [{ "path": "added.txt" }]
            },
            {
                "title": "Update lines.txt",
                "comment": "V2 step 2.",
                "attention": "normal",
                "spans": [{ "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set", "--replace"], manifest_v2).unwrap();
    let v2_json: serde_json::Value = serde_json::from_str(
        &review_cli(&ctx.dir, &["walkthrough", "show", "--format", "json"], "").unwrap(),
    )
    .unwrap();
    let v2_id = v2_json[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(v1_id, v2_id, "replacing a chapter should preserve its id");

    ctx.update(&mut app, keys("gr"));
    let screen = ctx.redact_buffer();
    let step1_pos = screen
        .find("V2 step 1.")
        .expect("V2 step 1 prose on screen");
    let comment_pos = screen
        .find("Clarify step 1")
        .expect("comment still on screen");
    assert!(
        comment_pos > step1_pos,
        "comment should remain anchored under step 1, not orphaned above Chapter 1:\n{screen}"
    );
}

#[test]
fn review_menu_hides_walkthrough_when_none_exists() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let mut app = local_pr::init_app(&mut ctx);

    // Outside a review, the R menu should not list `walkthrough`.
    ctx.update(&mut app, keys("R"));
    let status_menu = ctx.redact_buffer();
    assert!(
        !status_menu.contains("walkthrough"),
        "R menu outside a review should hide walkthrough:\n{status_menu}"
    );
    ctx.update(&mut app, keys("q"));

    // Inside a review with no walkthrough, the R menu hides `walkthrough` and pressing `w`
    // tells the user how to ask an agent for one.
    ctx.update(&mut app, keys("RR"));
    ctx.update(&mut app, keys("R"));
    let review_menu_without = ctx.redact_buffer();
    assert!(
        !review_menu_without.contains("walkthrough"),
        "R menu without a walkthrough should hide walkthrough:\n{review_menu_without}"
    );
    ctx.update(&mut app, keys("w"));
    let error = ctx.redact_buffer();
    assert!(
        error.contains("No walkthrough for this review; use @/ to ask an agent"),
        "expected hint to use @/ when pressing R w with no walkthrough:\n{error}"
    );

    // Once a walkthrough exists, the R menu lists `walkthrough`.
    let manifest = r#"{
        "summary": "Overview.",
        "steps": [
            {
                "title": "Changes",
                "comment": "All changes.",
                "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();
    ctx.update(&mut app, keys("gr"));
    ctx.update(&mut app, keys("R"));
    let review_menu_with = ctx.redact_buffer();
    assert!(
        review_menu_with.contains("walkthrough"),
        "R menu should show walkthrough once one exists:\n{review_menu_with}"
    );
}

#[test]
fn help_in_review_hints_at_agent_mentions_and_prompt_picker() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let mut app = local_pr::init_app(&mut ctx);
    ctx.resize(&mut app, &[(120, 40)]);
    ctx.update(&mut app, keys("RR?"));
    let help = ctx.redact_buffer();
    assert!(
        help.contains("Send message to agent (@name)"),
        "expected @ hint in ? help:\n{help}"
    );
    assert!(
        help.contains("@/") && help.contains("Agent prompts (walkthrough, review)"),
        "expected @/ prompt picker hint in ? help:\n{help}"
    );
}

#[test]
fn user_can_unfold_and_fold_past_walkthrough_chapters_in_tui() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let chapter1 = r#"{
        "summary": "Chapter one initial work.",
        "steps": [
            { "title": "First step", "comment": "Chapter one prose.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    commit(&ctx.dir, "added.txt", "added\nround two line\n");
    let chapter2 = r#"{
        "summary": "Chapter two follow-up.",
        "steps": [
            {
                "title": "Follow-up edit",
                "comment": "Chapter two prose.",
                "spans": [{ "path": "added.txt", "new_lines": [2, 2] }]
            }
        ]
    }"#;
    review_cli(
        &ctx.dir,
        &["walkthrough", "set", "--from", "HEAD~1"],
        chapter2,
    )
    .unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.update(&mut app, keys("RR"));
    let initial = ctx.redact_buffer();
    assert!(!initial.contains("Chapter one prose."), "{initial}");
    assert!(initial.contains("Chapter two prose."), "{initial}");

    // Unfold Chapter 1 with right.
    ctx.update(&mut app, keys("/Chapter 1<enter><right>"));
    let unfolded = ctx.redact_buffer();
    assert!(
        unfolded.contains("Chapter one prose."),
        "expected Chapter 1 prose after unfolding:\n{unfolded}"
    );

    // Fold Chapter 1 back with left.
    ctx.update(&mut app, keys("<left>"));
    let refolded = ctx.redact_buffer();
    assert!(
        !refolded.contains("Chapter one prose."),
        "expected Chapter 1 prose hidden after folding:\n{refolded}"
    );
}

#[test]
fn stale_walkthrough_banner_shows_valid_keys_and_clear_command() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);

    let chapter1 = r#"{
        "summary": "Initial.",
        "steps": [
            { "title": "First", "comment": "Initial prose.", "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }] }
        ]
    }"#;
    review_cli(&ctx.dir, &["walkthrough", "set"], chapter1).unwrap();

    // Advance HEAD so the walkthrough is stale.
    commit(&ctx.dir, "added.txt", "added\nnewer\n");

    let mut app = local_pr::init_app(&mut ctx);
    // Stale walkthrough opens in standard diff; R w switches to walkthrough view.
    ctx.update(&mut app, keys("RRRw"));
    let screen = ctx.redact_buffer();
    assert!(
        screen.contains("Walkthrough is for"),
        "expected stale walkthrough banner:\n{screen}"
    );
    assert!(
        screen.contains("R w") && screen.contains("walkthrough clear"),
        "expected valid key/command hints in banner:\n{screen}"
    );
    assert!(
        !screen.contains("O d") && !screen.contains("O x"),
        "banner should not mention removed O d / O x bindings:\n{screen}"
    );
}

#[test]
fn walkthrough_shows_github_pr_title_and_body_above_chapters() {
    let mut ctx = setup_clone!();
    let github = super::pr::setup(&ctx);
    *github.title.borrow_mut() = Some("Fix caching bug".to_owned());
    *github.body.borrow_mut() =
        Some("First line of description.\nSecond line with detail.".to_owned());

    let manifest = r#"{
        "summary": "Walkthrough overview.",
        "steps": [
            {
                "title": "Update files",
                "comment": "Adds added.txt and updates lines.txt.",
                "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }]
            }
        ]
    }"#;
    review_cli_with_github(&ctx.dir, &["walkthrough", "set"], manifest, github.clone()).unwrap();
    let mut app = super::pr::init_app(&mut ctx, &github);
    ctx.resize(&mut app, &[(100, 40)]);
    ctx.update(&mut app, keys("RR"));
    let screen = ctx.redact_buffer();

    assert!(
        screen.contains("Fix caching bug"),
        "expected PR title in walkthrough view:\n{screen}"
    );
    assert!(
        screen.contains("First line of description."),
        "expected PR body in walkthrough view:\n{screen}"
    );
    assert!(
        screen.contains("Walkthrough overview."),
        "expected walkthrough overview:\n{screen}"
    );
    assert!(
        screen.contains("[1/1] Update files"),
        "expected walkthrough step:\n{screen}"
    );
    let body_pos = screen.find("First line of description.").unwrap();
    let chapter_pos = screen.find("Chapter 1").unwrap();
    assert!(
        body_pos < chapter_pos,
        "PR body should appear above Chapter 1:\n{screen}"
    );
}

/// In walkthrough view, checking a file's checkbox (`x`) ticks only that span locally until all
/// spans of that file in the chapter are checked, at which point all of that file's checkboxes
/// turn green and the file is marked Viewed on GitHub. Unchecking one span unmarks the file on
/// GitHub while keeping the other spans locally checked (no longer green).
#[test]
fn walkthrough_checkboxes_stay_local_until_all_file_spans_checked_then_turn_green_on_github() {
    use crate::style::Color;

    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    run(&ctx.dir, &["git", "checkout", "main"]);
    commit(
        &ctx.dir,
        "split.txt",
        "a1\na2\na3\na4\na5\na6\na7\na8\na9\na10\n",
    );
    run(&ctx.dir, &["git", "checkout", "feature"]);
    run(&ctx.dir, &["git", "rebase", "main"]);
    commit(
        &ctx.dir,
        "split.txt",
        "A1\na2\na3\na4\na5\na6\na7\na8\na9\nA10\n",
    );
    let github = Arc::new(FakeGitHub::new(
        run(&ctx.dir, &["git", "rev-parse", "main"]).trim(),
        run(&ctx.dir, &["git", "rev-parse", "feature"]).trim(),
    ));
    *github.commits.borrow_mut() = 3;
    github
        .viewed
        .borrow_mut()
        .insert("split.txt".to_owned(), crate::pr::ViewedState::Unviewed);

    let manifest = r#"{
        "summary": "Splits split.txt across two steps.",
        "steps": [
            {
                "title": "Top of split.txt",
                "comment": "Changes line 1.",
                "spans": [
                    { "path": "split.txt", "old_lines": [1, 1], "new_lines": [1, 1] },
                    { "path": "added.txt" },
                    { "path": "lines.txt" }
                ]
            },
            {
                "title": "Bottom of split.txt",
                "comment": "Changes line 10.",
                "spans": [
                    { "path": "split.txt", "old_lines": [10, 10], "new_lines": [10, 10] }
                ]
            }
        ]
    }"#;
    review_cli_with_github(&ctx.dir, &["walkthrough", "set"], manifest, github.clone()).unwrap();

    let mut app = super::pr::init_app(&mut ctx, &github);
    ctx.resize(&mut app, &[(100, 40)]);
    ctx.update(&mut app, keys("RR"));

    // Helper: return `(row_text, checkbox_fg_color)` for each `split.txt` file header row on screen.
    let split_rows = |ctx: &TestContext| -> Vec<(String, Color)> {
        let crate::term::TermBackend::Test { buffer: buf, .. } = &ctx.term else {
            unreachable!()
        };
        let mut rows = Vec::new();
        for y in 0..buf.height as usize {
            let row = &buf.cells[y * buf.width as usize..(y + 1) * buf.width as usize];
            let line: String = row.iter().map(|c| c.symbol.as_str()).collect();
            if line.contains("split.txt")
                && !line.contains("Top of")
                && !line.contains("Bottom of")
                && !line.contains("Splits")
            {
                // Column 1 is the `[` of `[ ] ` / `[x] ` (column 0 is the cursor gutter).
                let fg = row[1].fg;
                rows.push((line, fg));
            }
        }
        rows
    };

    // Initially both split.txt spans are unchecked and GitHub is Unviewed.
    let initial = split_rows(&ctx);
    assert_eq!(
        initial.len(),
        2,
        "expected 2 split.txt headers: {initial:?}\n{}",
        ctx.redact_buffer()
    );
    assert!(
        initial[0].0.contains("[ ] "),
        "{initial:?}\n{}",
        ctx.redact_buffer()
    );
    assert!(initial[1].0.contains("[ ] "), "{initial:?}");
    assert_eq!(
        github.viewed.borrow().get("split.txt"),
        Some(&crate::pr::ViewedState::Unviewed)
    );

    // 1. Check only the first split.txt span: stays local (not green), GitHub stays Unviewed.
    ctx.update(&mut app, keys("/Top of split.txt<enter>jx"));
    let after_first = split_rows(&ctx);
    assert_eq!(after_first.len(), 2, "{after_first:?}");
    assert!(after_first[0].0.contains("[x] "), "{after_first:?}");
    assert_ne!(
        after_first[0].1,
        Color::Green,
        "partial local check should not be green: {after_first:?}"
    );
    assert!(
        after_first[1].0.contains("[ ] "),
        "second span should remain unchecked: {after_first:?}"
    );
    assert_eq!(
        github.viewed.borrow().get("split.txt"),
        Some(&crate::pr::ViewedState::Unviewed),
        "GitHub should not be marked Viewed until all spans of the file are checked"
    );

    // 2. Check the second split.txt span: now all spans of split.txt are checked ->
    // both checkboxes turn green and GitHub is marked Viewed.
    ctx.update(&mut app, keys("/Bottom of split.txt<enter>jx"));
    let after_second = split_rows(&ctx);
    assert_eq!(after_second.len(), 2, "{after_second:?}");
    assert!(after_second[0].0.contains("[x] "), "{after_second:?}");
    assert!(after_second[1].0.contains("[x] "), "{after_second:?}");
    assert_eq!(
        after_second[0].1,
        Color::Green,
        "first span should turn green once all spans are checked: {after_second:?}"
    );
    assert_eq!(
        after_second[1].1,
        Color::Green,
        "second span should turn green once all spans are checked: {after_second:?}"
    );
    assert_eq!(
        github.viewed.borrow().get("split.txt"),
        Some(&crate::pr::ViewedState::Viewed),
        "GitHub should be marked Viewed once all spans of the file are checked"
    );

    // 3. Uncheck the first split.txt span: GitHub becomes Unviewed, first span is [ ],
    // second span remains locally [x] (no longer green).
    ctx.update(&mut app, keys("gg/Top of split.txt<enter>jx"));
    let after_uncheck = split_rows(&ctx);
    assert_eq!(after_uncheck.len(), 2, "{after_uncheck:?}");
    assert!(after_uncheck[0].0.contains("[ ] "), "{after_uncheck:?}");
    assert!(
        after_uncheck[1].0.contains("[x] "),
        "second span should stay locally checked: {after_uncheck:?}"
    );
    assert_ne!(
        after_uncheck[1].1,
        Color::Green,
        "second span should no longer be green after unchecking first span: {after_uncheck:?}"
    );
    assert_eq!(
        github.viewed.borrow().get("split.txt"),
        Some(&crate::pr::ViewedState::Unviewed),
        "GitHub should be unmarked when a span is unchecked"
    );
}

#[test]
fn walkthrough_overview_and_step_prose_render_markdown() {
    let mut ctx = setup_clone!();
    local_pr::setup(&mut ctx);
    ctx.config().general.markdown_renderer = super::markdown::fake_markdown_renderer();

    let manifest = r##"{
        "summary": "# Overview Heading\n\nExplains the overall goal.",
        "steps": [
            {
                "title": "Add file",
                "comment": "# Step Heading\n\nAdds `added.txt` and updates `lines.txt`.",
                "spans": [{ "path": "added.txt" }, { "path": "lines.txt" }]
            }
        ]
    }"##;
    review_cli(&ctx.dir, &["walkthrough", "set"], manifest).unwrap();

    let mut app = local_pr::init_app(&mut ctx);
    ctx.resize(&mut app, &[(100, 40)]);
    ctx.update(&mut app, keys("RR"));
    let screen = ctx.redact_buffer();

    assert!(
        screen.contains("Overview Heading") && screen.contains("═════"),
        "expected rendered markdown in walkthrough overview:\n{screen}"
    );
    assert!(
        !screen.contains("# Overview Heading"),
        "raw markdown heading marker should be rendered:\n{screen}"
    );
    assert!(
        screen.contains("Step Heading"),
        "expected rendered markdown in walkthrough step prose:\n{screen}"
    );
    assert!(
        !screen.contains("# Step Heading"),
        "raw markdown heading marker in step prose should be rendered:\n{screen}"
    );
}
