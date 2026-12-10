//! A PR's review threads, as rows under the diff lines they are on.

use crate::{
    config::ColorMode,
    config_git::{DecorationStyle, parse_delta_style},
    item_data::ItemData,
    items::{Item, ItemId, hash},
    pr::{self, CommentEditor, EditorTarget, OpenThreads, Side, Thread},
    style::{Modifier, Style},
};
use git2::Repository;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// `items`, a PR's diff, under a summary of the PR in `summary_style` and a blank line, and under a warning when
/// HEAD is not the commit the PR's lines are numbered against, and with each of the PR's threads under the line it is on. A thread whose
/// line is not among the rows, as GitHub has it outdated or as its line is outside the diff's
/// hunks, goes under its file's header. A thread on a file not among the rows is not shown, and a
/// row at the top says so for one on a file not in the PR's diff, which can never be shown.
/// While the renderer is still drawing, a thread on a line not yet drawn shows under its file's
/// header until the line is. Comments are wrapped to the width of the panel
/// of the side their line is on (see [`Layout`]).
struct MarkdownContext<'a> {
    renderer: &'a crate::config::MarkdownRenderer,
    cache: &'a std::cell::RefCell<crate::threads::MarkdownCache>,
    errors: Vec<String>,
}

impl MarkdownContext<'_> {
    fn render(
        &mut self,
        text: &str,
        width: usize,
        file_name: &str,
    ) -> Option<Vec<crate::diff_renderer::ParsedLine>> {
        let renderer = self.renderer;
        if !renderer.is_set() || text.trim().is_empty() {
            return None;
        }
        let key = (hash((renderer.features(), text)), width);
        let mut cache = self.cache.borrow_mut();
        let entry = cache.entry(key).or_insert_with(|| {
            let input = if text.ends_with('\n') {
                std::borrow::Cow::Borrowed(text)
            } else {
                std::borrow::Cow::Owned(format!("{text}\n"))
            };
            match crate::diff_renderer::render_markdown(
                renderer,
                &input,
                width,
                file_name,
                crate::config::MarkdownSubject::Comment,
                &[],
            ) {
                Ok(Some(rendered)) => Ok(crate::diff_renderer::parse_ansi_lines(&rendered).lines),
                Ok(None) => Ok(vec![]),
                Err(err) => Err(err),
            }
        });
        match entry {
            Ok(lines) if !lines.is_empty() => Some(lines.clone()),
            Ok(_) => None,
            Err(err) => {
                if !self.errors.contains(err) {
                    self.errors.push(err.clone());
                }
                None
            }
        }
    }
}

fn trim_blank_parsed_lines(
    lines: &[crate::diff_renderer::ParsedLine],
) -> &[crate::diff_renderer::ParsedLine] {
    let start = lines
        .iter()
        .position(|line| !line.text.trim().is_empty())
        .unwrap_or(lines.len());
    let end = lines
        .iter()
        .rposition(|line| !line.text.trim().is_empty())
        .map_or(start, |i| i + 1);
    &lines[start..end]
}

/// The rows `line` is drawn as, each at most `width` columns wide. A markdown renderer leaves
/// some lines, such as HTML, as wide as they are written: such a line is wrapped at spaces, losing
/// its trailing spaces and any indentation.
fn rendered_markdown_rows(
    line: &crate::diff_renderer::ParsedLine,
    base: Style,
    width: usize,
) -> Vec<Row> {
    let mut chars: Vec<(char, (Style, Option<&str>))> = vec![];
    for (range, style) in &line.runs {
        let link = line
            .hyperlinks
            .iter()
            .find(|link| link.range.contains(&range.start))
            .map(|link| link.uri.as_str());
        for c in line.text[range.clone()].chars() {
            let tag = (base.patch(*style), link);
            if c == '\t' {
                chars.extend(std::iter::repeat_n((' ', tag), 4));
            } else {
                chars.push((c, tag));
            }
        }
    }
    let columns =
        |chars: &[(char, _)]| -> usize { chars.iter().map(|(c, _)| c.width().unwrap_or(0)).sum() };
    let rows = if columns(&chars) <= width {
        vec![chars]
    } else {
        while chars.last().is_some_and(|(c, _)| c.is_whitespace()) {
            chars.pop();
        }
        if columns(&chars) <= width {
            vec![chars]
        } else {
            wrap(&chars, width, width)
        }
    };
    rows.into_iter()
        .map(|row| {
            row.chunk_by(|(_, a), (_, b)| a == b)
                .map(|run| {
                    let (style, link) = run[0].1;
                    let text: String = run.iter().map(|(c, _)| c).collect();
                    let text = match link {
                        Some(uri) => crate::ui::osc8_hyperlink(&text, uri),
                        None => text,
                    };
                    (text, style)
                })
                .collect()
        })
        .collect()
}

pub(crate) fn with_threads(
    items: Vec<Item>,
    pr: &OpenThreads,
    layout: Layout,
    options: &CommentOptions,
    summary_style: Style,
    error_style: Style,
    markdown_renderer: &crate::config::MarkdownRenderer,
) -> Vec<Item> {
    let mut md = MarkdownContext {
        renderer: markdown_renderer,
        cache: &pr.markdown_cache,
        errors: vec![],
    };
    let threads = pr.threads.borrow();
    let now = pr
        .now
        .get()
        .unwrap_or_else(|| chrono::Local::now().fixed_offset());
    let pulses = pulses(&threads, &pr.working.borrow(), now, options.pulse_timeout);
    let pr_pulsing = pr.working.borrow().iter().any(|m| {
        m.thread.is_none()
            && m.delivered
            && (m.label.is_some() || m.progress.is_some())
            && now - m.since < options.pulse_timeout
    });
    pr.pulsing.set(!pulses.is_empty() || pr_pulsing);
    let decoration = |thread: &Thread| match pulses.get(&thread.id) {
        Some(&amount) => DecorationStyle {
            style: mix(
                options.decoration.style,
                options.decoration.style.patch(options.pulse),
                amount,
            ),
            ..options.decoration
        },
        None => options.decoration,
    };
    let mut editor = pr.editor.borrow_mut();
    let editor_path = match editor.as_ref().map(|editor| &editor.target) {
        Some(
            EditorTarget::Line { path, .. }
            | EditorTarget::File { path }
            | EditorTarget::CommitLine { path, .. }
            | EditorTarget::CommitFile { path, .. },
        ) => Some(path.clone()),
        _ => None,
    };
    let paths: HashSet<&str> = threads
        .iter()
        .map(|thread| thread.path.as_str())
        .chain(editor_path.as_deref())
        .collect();
    // Only the files with threads are indexed, as a big PR's rows are built again and again
    // while the renderer draws them.
    let mut lines: HashMap<(String, Side, u32), usize> = HashMap::new();
    let mut files: HashMap<String, usize> = HashMap::new();
    let mut commit_lines: HashMap<(String, String, Side, u32), usize> = HashMap::new();
    let mut commit_files: HashMap<(String, String), usize> = HashMap::new();
    let mut walkthrough_anchors: HashMap<String, usize> = HashMap::new();
    let mut commit_anchors: HashMap<String, usize> = HashMap::new();
    let mut path_of: HashMap<(usize, usize), Option<String>> = HashMap::new();
    let mut unstaged_paths: HashSet<String> = HashSet::new();
    let mut hunk_lines: HashMap<(usize, usize, usize), NumberedLines> = HashMap::new();
    // The hunk (by diff pointer, file and hunk index) of each line row (including wrapped
    // continuation rows) a thread can go under, and the depth of a thread there.
    let mut hunk_of: HashMap<usize, ((usize, usize, usize), usize)> = HashMap::new();
    // Where the right column starts in each hunk the renderer draws side by side: the first column
    // past 0 that a record of one of its rows starts at. A hunk with none is drawn unified.
    let mut split: HashMap<(usize, usize, usize), usize> = HashMap::new();
    /// A line's row: its depth, the depth of a thread on it, its lines and its hunk.
    struct LineRow {
        depth: usize,
        thread_depth: usize,
        keys: Vec<(String, Side, u32)>,
        commit: Option<String>,
        hunk: (usize, usize, usize),
    }
    let mut last_line: Option<LineRow> = None;
    let mut last_walkthrough: Option<(String, usize)> = None;
    let mut last_commit: Option<(String, usize)> = None;
    let mut current_commit: Option<String> = None;
    for (i, item) in items.iter().enumerate() {
        // Advance a walkthrough chapter/step anchor past its immediately following prose box rows
        // (unselectable rows nested under the header) so threads appear below the prose card.
        if let Some((key, box_depth)) = &last_walkthrough {
            if item.unselectable && item.depth == *box_depth {
                walkthrough_anchors.insert(key.clone(), i);
                continue;
            }
            last_walkthrough = None;
        }
        // Advance a commit anchor past its immediately following commit header/message rows
        // (unselectable rows nested one level under the commit row) so commit threads appear
        // below the commit message rather than splitting the commit header.
        if let Some((oid, body_depth)) = &last_commit {
            if item.unselectable && item.depth == *body_depth {
                commit_anchors.insert(oid.clone(), i);
                continue;
            }
            last_commit = None;
        }
        // A row nested under a line's row, as the rest of a line the renderer draws on more rows,
        // is part of the line, so that a thread on the line goes after it.
        if let Some(line) = &last_line
            && item.depth > line.depth
            && !matches!(
                item.data,
                ItemData::HunkLine { .. } | ItemData::Delta { .. }
            )
        {
            for key in &line.keys {
                if let Some(oid) = &line.commit {
                    commit_lines.insert((oid.clone(), key.0.clone(), key.1, key.2), i);
                } else {
                    lines.insert(key.clone(), i);
                }
            }
            hunk_of.insert(i, (line.hunk, line.thread_depth));
            continue;
        }
        last_line = None;
        if let ItemData::Commit { oid, .. } = &item.data {
            commit_anchors.entry(oid.clone()).or_insert(i);
            last_commit = Some((oid.clone(), item.depth + 1));
            current_commit = Some(oid.clone());
            continue;
        }
        if let ItemData::Header(crate::item_data::SectionHeader::Walkthrough {
            chapter_id,
            step,
            ..
        }) = &item.data
        {
            let key = crate::threads::walkthrough_thread_path(chapter_id, *step);
            walkthrough_anchors.insert(key.clone(), i);
            last_walkthrough = Some((key, item.depth + 1));
            continue;
        }
        let (ItemData::Delta { diff, file_i, .. } | ItemData::HunkLine { diff, file_i, .. }) =
            &item.data
        else {
            continue;
        };
        let diff_ptr = Rc::as_ptr(diff) as usize;
        let Some(path) = path_of
            .entry((diff_ptr, *file_i))
            .or_insert_with(|| {
                let path = pr::file_path(diff, *file_i);
                if pr.pr().is_none() {
                    if diff.diff_type == crate::git::diff::DiffType::WorkdirToIndex {
                        unstaged_paths.insert(path.clone());
                    } else if diff.diff_type == crate::git::diff::DiffType::IndexToTree
                        && unstaged_paths.contains(&path)
                    {
                        return None;
                    }
                }
                Some(path).filter(|path| paths.contains(path.as_str()))
            })
            .clone()
        else {
            continue;
        };
        match &item.data {
            ItemData::Delta { .. } => {
                // Keep the first occurrence when a walkthrough splits one file across steps so
                // file-level and outdated threads attach to the first span.
                if pr.commits_only {
                    if let Some(oid) = diff.commit.as_ref().or(current_commit.as_ref()) {
                        commit_files.entry((oid.clone(), path)).or_insert(i);
                    }
                } else {
                    files.entry(path).or_insert(i);
                }
            }
            ItemData::HunkLine {
                hunk_i,
                line_indices,
                record_columns,
                heading,
                ..
            } => {
                let hunk = (diff_ptr, *file_i, *hunk_i);
                if let Some(&column) = record_columns.iter().filter(|&&column| column > 0).min() {
                    split
                        .entry(hunk)
                        .and_modify(|split| *split = (*split).min(column))
                        .or_insert(column);
                }
                let numbered = hunk_lines
                    .entry(hunk)
                    .or_insert_with(|| numbered_lines(diff, *file_i, *hunk_i));
                let mut keys = vec![];
                let line_commit = pr
                    .commits_only
                    .then(|| diff.commit.clone().or_else(|| current_commit.clone()))
                    .flatten();
                for &line_i in line_indices {
                    for &(side, n) in numbered.get(line_i).into_iter().flatten() {
                        if let Some(oid) = &line_commit {
                            commit_lines.insert((oid.clone(), path.clone(), side, n), i);
                        } else {
                            lines.insert((path.clone(), side, n), i);
                        }
                        keys.push((path.clone(), side, n));
                    }
                }
                // A thread on a markdown heading goes in the heading's body (see
                // `items::nest_under_markdown_headings`), so that it folds with it.
                let thread_depth = item.depth + if heading.is_some() { 2 } else { 0 };
                hunk_of.insert(i, (hunk, thread_depth));
                last_line = Some(LineRow {
                    depth: item.depth,
                    thread_depth,
                    keys,
                    commit: line_commit,
                    hunk,
                });
            }
            _ => {}
        }
    }

    let mut review_threads: Vec<&Thread> = Vec::new();
    let mut pr_body_header_threads: Vec<&Thread> = Vec::new();
    let mut pr_body_line_threads: HashMap<u32, Vec<&Thread>> = HashMap::new();
    let mut unattached_commit_threads: Vec<&Thread> = Vec::new();
    let mut under: HashMap<usize, Vec<&Thread>> = HashMap::new();
    for thread in threads.iter() {
        if pr.commits_only {
            if thread.subject == pr::Subject::Commit {
                if let Some(&i) = commit_anchors.get(&thread.path) {
                    under.entry(i).or_default().push(thread);
                } else if pr.show_unattached_commits && pr.is_unattached_commit(&thread.id) {
                    unattached_commit_threads.push(thread);
                }
            } else if let Some(oid) = &thread.commit {
                let on_line = thread.line.and_then(|(side, n)| {
                    commit_lines.get(&(oid.clone(), thread.path.clone(), side, n))
                });
                if let Some(&i) =
                    on_line.or_else(|| commit_files.get(&(oid.clone(), thread.path.clone())))
                {
                    under.entry(i).or_default().push(thread);
                }
            }
            continue;
        }
        if thread.commit.is_some() || thread.subject == pr::Subject::Commit {
            continue;
        }
        if thread.subject == pr::Subject::Review {
            review_threads.push(thread);
            continue;
        }
        if thread.subject == pr::Subject::PrBody {
            match thread.line {
                Some((_, n)) => pr_body_line_threads.entry(n).or_default().push(thread),
                None => pr_body_header_threads.push(thread),
            }
            continue;
        }
        if thread.subject == pr::Subject::Walkthrough {
            if let Some(&i) = walkthrough_anchors.get(&thread.path) {
                under.entry(i).or_default().push(thread);
            } else {
                review_threads.push(thread);
            }
            continue;
        }
        let on_line = thread
            .line
            .and_then(|(side, n)| lines.get(&(thread.path.clone(), side, n)));
        if let Some(&i) = on_line.or_else(|| files.get(&thread.path)) {
            under.entry(i).or_default().push(thread);
        }
    }
    // A new comment goes under its line, after the line's threads, or under its file's header
    // if the line is not among the rows; a reply or an edit goes in its thread's box.
    let editor_under = match editor.as_ref().map(|editor| &editor.target) {
        Some(EditorTarget::Line { path, line }) => lines
            .get(&(path.clone(), line.0, line.1))
            .map(|&i| (i, Some(line.0)))
            .or_else(|| files.get(path).map(|&i| (i, None))),
        Some(EditorTarget::File { path }) => files.get(path).map(|&i| (i, None)),
        Some(EditorTarget::Walkthrough {
            chapter_id, step, ..
        }) => walkthrough_anchors
            .get(&crate::threads::walkthrough_thread_path(chapter_id, *step))
            .map(|&i| (i, None)),
        Some(EditorTarget::Commit { oid }) => commit_anchors.get(oid).map(|&i| (i, None)),
        Some(EditorTarget::CommitLine { oid, path, line }) => commit_lines
            .get(&(oid.clone(), path.clone(), line.0, line.1))
            .map(|&i| (i, Some(line.0)))
            .or_else(|| {
                commit_files
                    .get(&(oid.clone(), path.clone()))
                    .map(|&i| (i, None))
            }),
        Some(EditorTarget::CommitFile { oid, path }) => commit_files
            .get(&(oid.clone(), path.clone()))
            .map(|&i| (i, None)),
        _ => None,
    };

    // Count unresolved comments per `(diff, file_i)` from what actually landed inside each span,
    // so a file split across walkthrough steps only shows counts on the spans holding its comments,
    // and staged/unstaged diffs on the status screen do not collide on `file_i`.
    let mut counts_by_file_i: HashMap<(usize, usize), usize> = HashMap::new();
    for (&idx, placed) in &under {
        let key = match &items[idx].data {
            ItemData::Delta { diff, file_i, .. } | ItemData::HunkLine { diff, file_i, .. } => {
                Some((Rc::as_ptr(diff) as usize, *file_i))
            }
            _ => hunk_of
                .get(&idx)
                .map(|&((diff_ptr, file_i, _), _)| (diff_ptr, file_i)),
        };
        if let Some(key) = key {
            let n: usize = placed
                .iter()
                .filter(|t| !t.resolved)
                .map(|t| t.comments.len())
                .sum();
            if n > 0 {
                *counts_by_file_i.entry(key).or_default() += n;
            }
        }
    }
    let items = with_comment_counts(items, &counts_by_file_i, layout.width, options.count);

    let mut out = Vec::with_capacity(items.len());
    if let Some(pr_state) = pr.pr()
        && let Some(summary) = pr_state.summary.borrow().as_ref()
    {
        for _ in 0..layout.top_margin {
            out.push(Item {
                unselectable: true,
                rendered: Some(Rc::new(vec![])),
                ..Default::default()
            });
        }
        out.push(Item {
            data: ItemData::PrSummary,
            rendered: Some(Rc::new(summary.spans(summary_style, pr_state.asking.get()))),
            ..Default::default()
        });
        let panel = layout.panel(None, None);
        let described = summary.link.as_ref().and_then(|l| l.described.as_ref());
        let pr_title = described
            .and_then(|d| d.title.as_deref())
            .filter(|t| !t.trim().is_empty());
        let pr_body = described
            .and_then(|d| d.body.as_deref())
            .filter(|b| !b.trim().is_empty());
        let has_pr_body_threads = !pr_body_header_threads.is_empty()
            || !pr_body_line_threads.is_empty()
            || matches!(
                editor.as_ref().map(|e| &e.target),
                Some(EditorTarget::PrBody { .. })
            );
        if pr_title.is_some() || pr_body.is_some() || has_pr_body_threads {
            let box_decoration = DecorationStyle {
                boxed: true,
                ..options.decoration
            };
            let frame = Frame::new(panel, &box_decoration);
            let inner_panel = Panel {
                column: 0,
                width: frame.text_width,
            };
            let pad_row = |mut row: Row| -> Row {
                let used: usize = row
                    .iter()
                    .map(|(span, _)| crate::ui::display_text(span).width())
                    .sum();
                if used < frame.text_width {
                    row.push((" ".repeat(frame.text_width - used), options.text));
                }
                frame.row(row)
            };
            let nest = |nested: Vec<Item>| -> Vec<Item> {
                nested
                    .into_iter()
                    .map(|mut item| {
                        if let Some(rendered) = item.rendered.take() {
                            item.rendered = Some(Rc::new(pad_row((*rendered).clone())));
                        }
                        item
                    })
                    .collect()
            };
            let unresolved_body_comments: usize = pr_body_header_threads
                .iter()
                .chain(pr_body_line_threads.values().flatten())
                .filter(|t| !t.resolved)
                .map(|t| t.comments.len())
                .sum();
            out.extend(frame.top(hash("pr_body_top"), 0));
            let header_label = pr_title.unwrap_or("PR description");
            let mut header_spans =
                vec![(header_label.to_owned(), options.text.patch(options.author))];
            if unresolved_body_comments > 0 {
                let word = if unresolved_body_comments == 1 {
                    "comment"
                } else {
                    "comments"
                };
                header_spans.push((
                    format!(" [{unresolved_body_comments} {word}]"),
                    options.text.patch(options.count),
                ));
            }
            out.push(Item {
                id: hash("pr_body_header"),
                depth: 0,
                data: ItemData::PrBodyHeader,
                rendered: Some(Rc::new(pad_row(header_spans))),
                ..Default::default()
            });
            for thread in &pr_body_header_threads {
                let in_thread = editor.as_mut().filter(|editor| match &editor.target {
                    EditorTarget::Reply { thread_id } | EditorTarget::Edit { thread_id, .. } => {
                        *thread_id == thread.id
                    }
                    _ => false,
                });
                out.extend(nest(thread_rows(
                    thread,
                    1,
                    false,
                    false,
                    inner_panel,
                    options,
                    &decoration(thread),
                    pulses.contains_key(&thread.id),
                    in_thread,
                    &mut md,
                    false,
                )));
            }
            if let Some(editor) = editor
                .as_mut()
                .filter(|e| matches!(e.target, EditorTarget::PrBody { line: None }))
            {
                out.extend(nest(editor_rows(editor, 1, inner_panel, options)));
            }
            if let Some(body) = pr_body {
                let rendered_rows: Vec<(u32, Row)> = if let Some(parsed) =
                    md.render(body, frame.text_width, "pr-description.md")
                {
                    let trimmed = trim_blank_parsed_lines(&parsed);
                    let mut current_line = 1u32;
                    trimmed
                        .iter()
                        .flat_map(|parsed_line| {
                            if let Some(rec) = parsed_line.records.iter().find(|r| r.new_line > 0) {
                                current_line = rec.new_line;
                            }
                            let line_no = current_line;
                            rendered_markdown_rows(parsed_line, options.text, frame.text_width)
                                .into_iter()
                                .map(move |row| (line_no, row))
                        })
                        .collect()
                } else {
                    body.lines()
                        .enumerate()
                        .flat_map(|(idx, raw_line)| {
                            let line_no = (idx + 1) as u32;
                            wrap_plain(raw_line, frame.text_width)
                                .into_iter()
                                .map(move |text| (line_no, vec![(text, options.text)]))
                        })
                        .collect()
                };
                if !rendered_rows.is_empty() {
                    out.push(blank_item(hash("pr_body_sep"), 1, pad_row(vec![])));
                    for (row_i, (line_no, row)) in rendered_rows.iter().enumerate() {
                        let line_no = *line_no;
                        out.push(Item {
                            id: hash(("pr_body_line", line_no, row_i)),
                            depth: 1,
                            data: ItemData::PrBodyLine { line: line_no },
                            rendered: Some(Rc::new(pad_row(row.clone()))),
                            ..Default::default()
                        });
                        let is_last_of_line = rendered_rows
                            .get(row_i + 1)
                            .is_none_or(|(next_line, _)| *next_line != line_no);
                        if !is_last_of_line {
                            continue;
                        }
                        if let Some(line_threads) = pr_body_line_threads.remove(&line_no) {
                            for thread in line_threads {
                                let in_thread =
                                    editor.as_mut().filter(|editor| match &editor.target {
                                        EditorTarget::Reply { thread_id }
                                        | EditorTarget::Edit { thread_id, .. } => {
                                            *thread_id == thread.id
                                        }
                                        _ => false,
                                    });
                                out.extend(nest(thread_rows(
                                    thread,
                                    2,
                                    true,
                                    false,
                                    inner_panel,
                                    options,
                                    &decoration(thread),
                                    pulses.contains_key(&thread.id),
                                    in_thread,
                                    &mut md,
                                    false,
                                )));
                            }
                        }
                        if let Some(editor) = editor.as_mut().filter(|e| {
                            matches!(e.target, EditorTarget::PrBody { line: Some(n) } if n == line_no)
                        }) {
                            out.extend(nest(editor_rows(editor, 2, inner_panel, options)));
                        }
                    }
                }
            }
            let mut leftover_lines: Vec<u32> = pr_body_line_threads.keys().copied().collect();
            leftover_lines.sort_unstable();
            for line_no in leftover_lines {
                if let Some(line_threads) = pr_body_line_threads.remove(&line_no) {
                    for thread in line_threads {
                        let in_thread = editor.as_mut().filter(|editor| match &editor.target {
                            EditorTarget::Reply { thread_id }
                            | EditorTarget::Edit { thread_id, .. } => *thread_id == thread.id,
                            _ => false,
                        });
                        out.extend(nest(thread_rows(
                            thread,
                            1,
                            false,
                            false,
                            inner_panel,
                            options,
                            &decoration(thread),
                            pulses.contains_key(&thread.id),
                            in_thread,
                            &mut md,
                            false,
                        )));
                    }
                }
            }
            out.extend(frame.bottom(hash("pr_body_bottom"), 0));
        }
        for thread in &review_threads {
            let in_thread = editor.as_mut().filter(|editor| match &editor.target {
                EditorTarget::Reply { thread_id } | EditorTarget::Edit { thread_id, .. } => {
                    *thread_id == thread.id
                }
                EditorTarget::Line { .. }
                | EditorTarget::File { .. }
                | EditorTarget::Review
                | EditorTarget::Walkthrough { .. }
                | EditorTarget::PrBody { .. }
                | EditorTarget::Commit { .. }
                | EditorTarget::CommitLine { .. }
                | EditorTarget::CommitFile { .. } => false,
            });
            out.extend(thread_rows(
                thread,
                0,
                false,
                false,
                panel,
                options,
                &decoration(thread),
                pulses.contains_key(&thread.id),
                in_thread,
                &mut md,
                false,
            ));
        }
        if let Some(editor) = editor
            .as_mut()
            .filter(|e| matches!(e.target, EditorTarget::Review))
        {
            out.extend(editor_rows(editor, 0, panel, options));
        }
        out.push(Item {
            unselectable: true,
            rendered: Some(Rc::new(vec![])),
            ..Default::default()
        });
    }
    let notices_start = out.len();
    for error in &options.errors {
        out.push(Item {
            unselectable: true,
            rendered: Some(Rc::new(vec![(error.clone(), error_style)])),
            ..Default::default()
        });
    }
    if let Some(pr_state) = pr.pr() {
        if !pr_state.asking.get()
            && let Some(out_of_step) = &*pr_state.out_of_step.borrow()
        {
            out.push(warning_row(out_of_step));
        }
        for error in not_in_diff(&threads, &pr_state.viewed.borrow(), &files) {
            out.push(Item {
                unselectable: true,
                rendered: Some(Rc::new(vec![(error, error_style)])),
                ..Default::default()
            });
        }
    }
    if out.len() > notices_start {
        out.push(Item {
            unselectable: true,
            rendered: Some(Rc::new(vec![])),
            ..Default::default()
        });
    }
    if !unattached_commit_threads.is_empty() {
        let panel = layout.panel(None, None);
        for thread in &unattached_commit_threads {
            let in_thread = editor.as_mut().filter(|editor| match &editor.target {
                EditorTarget::Reply { thread_id } | EditorTarget::Edit { thread_id, .. } => {
                    *thread_id == thread.id
                }
                EditorTarget::Line { .. }
                | EditorTarget::File { .. }
                | EditorTarget::Review
                | EditorTarget::Walkthrough { .. }
                | EditorTarget::PrBody { .. }
                | EditorTarget::Commit { .. }
                | EditorTarget::CommitLine { .. }
                | EditorTarget::CommitFile { .. } => false,
            });
            out.extend(thread_rows(
                thread,
                0,
                false,
                false,
                panel,
                options,
                &decoration(thread),
                pulses.contains_key(&thread.id),
                in_thread,
                &mut md,
                true,
            ));
        }
        out.push(Item {
            unselectable: true,
            rendered: Some(Rc::new(vec![])),
            ..Default::default()
        });
    }
    for (i, item) in items.into_iter().enumerate() {
        let threads = under.remove(&i).unwrap_or_default();
        let line_hunk = hunk_of.get(&i);
        let split = line_hunk.and_then(|(hunk, _)| split.get(hunk)).copied();
        // Under a file's header or commit row a thread is a level down; under a line (including
        // its wrapped continuation rows), beside the line.
        let depth = match (line_hunk, &item.data) {
            (Some(&(_, line_depth)), _) => line_depth,
            (
                None,
                ItemData::Delta { .. }
                | ItemData::Commit { .. }
                | ItemData::Header(crate::item_data::SectionHeader::Walkthrough { .. }),
            ) => item.depth + 1,
            (None, _) => item.depth,
        };
        let on_line = line_hunk.is_some();
        out.push(item);
        for thread in threads {
            let side = thread.line.filter(|_| on_line).map(|(side, _)| side);
            let panel = layout.panel(side, split);
            let in_thread = editor.as_mut().filter(|editor| match &editor.target {
                EditorTarget::Reply { thread_id } | EditorTarget::Edit { thread_id, .. } => {
                    *thread_id == thread.id
                }
                EditorTarget::Line { .. }
                | EditorTarget::File { .. }
                | EditorTarget::Review
                | EditorTarget::Walkthrough { .. }
                | EditorTarget::PrBody { .. }
                | EditorTarget::Commit { .. }
                | EditorTarget::CommitLine { .. }
                | EditorTarget::CommitFile { .. } => false,
            });
            out.extend(thread_rows(
                thread,
                depth,
                on_line,
                pr.pr()
                    .is_some_and(|p| p.unpushable.borrow().contains(&thread.id)),
                panel,
                options,
                &decoration(thread),
                pulses.contains_key(&thread.id),
                in_thread,
                &mut md,
                false,
            ));
        }
        if let (Some((_, side)), Some(editor)) =
            (editor_under.filter(|(at, _)| *at == i), &mut *editor)
        {
            out.extend(editor_rows(
                editor,
                depth,
                layout.panel(side, split),
                options,
            ));
        }
    }
    if !md.errors.is_empty() {
        let mut err_items: Vec<Item> = md
            .errors
            .into_iter()
            .map(|error| Item {
                unselectable: true,
                rendered: Some(Rc::new(vec![(error, error_style)])),
                ..Default::default()
            })
            .collect();
        if notices_start == out.len()
            || !out.get(notices_start).is_some_and(|item| {
                item.unselectable && item.rendered.as_deref().is_some_and(|r| !r.is_empty())
            })
        {
            err_items.push(Item {
                unselectable: true,
                rendered: Some(Rc::new(vec![])),
                ..Default::default()
            });
        }
        out.splice(notices_start..notices_start, err_items);
    }
    out
}

/// What to say of the threads on files neither in the PR on GitHub, `pr_files`, nor among the
/// rows, `rows`, one line for each file.
fn not_in_diff(
    threads: &[Thread],
    pr_files: &HashMap<String, pr::ViewedState>,
    rows: &HashMap<String, usize>,
) -> Vec<String> {
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    for thread in threads {
        if matches!(
            thread.subject,
            pr::Subject::Review
                | pr::Subject::Walkthrough
                | pr::Subject::PrBody
                | pr::Subject::Commit
        ) {
            continue;
        }
        if !pr_files.contains_key(&thread.path) && !rows.contains_key(&thread.path) {
            *counts.entry(thread.path.as_str()).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .map(|(path, n)| {
            let (threads, are) = if n == 1 {
                ("thread", "is")
            } else {
                ("threads", "are")
            };
            format!("{n} {threads} on {path} {are} not shown: the file is not in the PR's diff")
        })
        .collect()
}

/// `items` with each file's comment count: at the end of the names' column of its line of the
/// diffstat, against the `|`, or, for a file headed by the renderer's row, at the end of that
/// row, which ends with the file's name. `width` is the width the diffstat was laid out in.
fn with_comment_counts(
    mut items: Vec<Item>,
    counts_by_file_i: &HashMap<(usize, usize), usize>,
    width: usize,
    style: Style,
) -> Vec<Item> {
    // Laying out the diffstat again counts every file's lines, which is not done for nothing.
    if counts_by_file_i.is_empty() {
        return items;
    }
    let count = |diff: &crate::git::diff::Diff, file_i: usize| {
        counts_by_file_i
            .get(&(diff as *const crate::git::diff::Diff as usize, file_i))
            .copied()
            .map(|n| {
                let label = match n {
                    1 => "[1 comment]".to_owned(),
                    n => format!("[{n} comments]"),
                };
                (label, style)
            })
    };
    crate::items::label_stat_rows(&mut items, width, count);
    for item in &mut items {
        if let (ItemData::Delta { diff, file_i, .. }, None, Some(rendered)) =
            (&item.data, &item.header, &item.rendered)
            && let Some(label) = count(diff, *file_i)
        {
            let mut row = (**rendered).clone();
            while let Some((text, _)) = row.last_mut() {
                let trimmed = text.trim_end().len();
                if trimmed > 0 {
                    text.truncate(trimmed);
                    break;
                }
                row.pop();
            }
            row.push((" ".to_owned(), Style::new()));
            row.push(label);
            item.rendered = Some(Rc::new(row));
        }
    }
    items
}

/// Each line of a hunk's content, as the lines of the old and new files it is.
type NumberedLines = Vec<Vec<(Side, u32)>>;

/// The lines of a hunk each line of its content is, by side: a removed line is a line of the
/// old file, an added one of the new, and an unchanged one of both. One pass over the hunk.
fn numbered_lines(diff: &crate::git::diff::Diff, file_i: usize, hunk_i: usize) -> NumberedLines {
    let header = &diff.file_diffs[file_i].hunks[hunk_i].header;
    let (mut old, mut new) = (header.old_line_start, header.new_line_start);
    diff.hunk_content(file_i, hunk_i)
        .lines()
        .map(|line| match line.chars().next() {
            Some('-') => {
                old += 1;
                vec![(Side::Old, old - 1)]
            }
            Some('+') => {
                new += 1;
                vec![(Side::New, new - 1)]
            }
            _ => {
                old += 1;
                new += 1;
                vec![(Side::Old, old - 1), (Side::New, new - 1)]
            }
        })
        .collect()
}

fn warning_row(text: &str) -> Item {
    Item {
        unselectable: true,
        rendered: Some(Rc::new(vec![(
            format!("⚠️ {text}"),
            Style {
                fg: Some(crate::style::Color::Yellow),
                ..Style::new()
            },
        )])),
        ..Default::default()
    }
}

/// A delta option gitu draws comments with: its name, what it does, and its default where it has
/// one of its own.
pub(crate) struct CommentOption {
    pub name: &'static str,
    pub description: &'static str,
    pub default: Option<&'static str>,
}

/// The delta options gitu draws comments with. delta's config sets them, as it sets its own,
/// so that a delta feature can.
pub(crate) const OPTIONS: [CommentOption; 15] = [
    CommentOption {
        name: "comment-style",
        description: "A comment: its text, and the background of the box around it. By default, \
                      GitHub's background for comments, for delta's light or dark mode.",
        default: None,
    },
    CommentOption {
        name: "comment-author-style",
        description: "Who wrote a comment.",
        default: Some("bold"),
    },
    CommentOption {
        name: "comment-timestamp-style",
        description: "When a comment was written, which links to it on GitHub.",
        default: Some("dim"),
    },
    CommentOption {
        name: "comment-count-style",
        description: "How many comments a file's unresolved threads have, after its name.",
        default: Some("blue"),
    },
    CommentOption {
        name: "comment-decoration-style",
        description: "What is drawn around a thread, as one of delta's decoration styles: a box, \
                      or a line over or under it. Also the notes on its first row, such as that \
                      it is resolved.",
        default: Some("blue"),
    },
    CommentOption {
        name: "comment-timestamp-format",
        description: "A strftime format for when a comment was written, such as %Y-%m-%d. By \
                      default, how long ago it was.",
        default: None,
    },
    CommentOption {
        name: "comment-editor-style",
        description: "The box a comment is written in. By default, comment-style.",
        default: None,
    },
    CommentOption {
        name: "comment-editor-decoration-style",
        description: "What is drawn around the box a comment is written in. By default, \
                      comment-decoration-style.",
        default: None,
    },
    CommentOption {
        name: "comment-submitted-style",
        description: "A comment in a submitted review, which everyone can see, drawn over \
                      comment-style.",
        default: None,
    },
    CommentOption {
        name: "comment-link-style",
        description: "The text of a markdown link in a comment, which links to its URL, drawn \
                      over the comment's style.",
        default: Some("ul"),
    },
    CommentOption {
        name: "comment-draft-style",
        description: "A comment in the draft review, which sync posts, drawn over comment-style.",
        default: None,
    },
    CommentOption {
        name: "comment-local-only-style",
        description: "A local-only comment, which sync never posts, drawn over comment-style.",
        default: None,
    },
    CommentOption {
        name: "comment-pending-style",
        description: "A comment in your pending review on GitHub, which only you see until you \
                      submit it, drawn over comment-style.",
        default: None,
    },
    CommentOption {
        name: "comment-pulse-style",
        description: "What is drawn around a thread pulses to this, and back, every 2 seconds, \
                      while an agent works on a message about the thread, drawn over \
                      comment-decoration-style. A #rrggbb color fades into another.",
        default: Some("bold"),
    },
    CommentOption {
        name: "comment-pulse-timeout",
        description: "How many seconds a thread pulses for at most, from when an agent starts on \
                      a message about it. It stops sooner when an agent replies in the thread, \
                      or listens for the next message.",
        default: Some("600"),
    },
];

/// The names of [`OPTIONS`], in order.
pub(crate) const OPTION_NAMES: [&str; 15] = {
    let mut names = [""; 15];
    let mut i = 0;
    while i < OPTIONS.len() {
        names[i] = OPTIONS[i].name;
        i += 1;
    }
    names
};

/// comment-style's default: GitHub's background for comments, for a light or a dark background,
/// or none when gitu is not run by delta.
pub(crate) fn comment_style_default(color_mode: Option<ColorMode>) -> &'static str {
    match color_mode {
        Some(ColorMode::Light) => "normal #f6f8fa",
        Some(ColorMode::Dark) => "normal #161b22",
        None => "",
    }
}

/// How comments are drawn, from the delta options in [`OPTION_NAMES`].
pub(crate) struct CommentOptions {
    /// What a comment says.
    pub text: Style,
    /// Who said it.
    pub author: Style,
    /// When.
    pub timestamp: Style,
    /// How many comments a file's unresolved threads have, after its name.
    pub count: Style,
    /// What is drawn around a thread, and the notes on its first row, such as that it is
    /// resolved.
    pub decoration: DecorationStyle,
    /// A strftime format for when a comment was made, or `None` for how long ago.
    pub timestamp_format: Option<String>,
    /// What is written in a comment box, `text` unless set.
    pub editor_text: Style,
    /// What is drawn around a comment box, `decoration` unless set.
    pub editor_decoration: DecorationStyle,
    /// What a local-only comment, which sync never posts, is drawn in over `text`, if set.
    pub local_only: Option<Style>,
    /// What a comment in the draft review, which sync posts, is drawn in over `text`, if set.
    pub draft: Option<Style>,
    /// What a comment in the user's pending review on GitHub, which only they see, is drawn in
    /// over `text`, if set.
    pub pending: Option<Style>,
    /// What a comment in a submitted review, which everyone can see, is drawn in over `text`,
    /// if set.
    pub submitted: Option<Style>,
    /// What a markdown link's text is drawn in over the comment's text.
    pub link: Style,
    /// What the decoration of a thread an agent is working on pulses to, over `decoration`.
    pub pulse: Style,
    /// How long a thread pulses for at most.
    pub pulse_timeout: chrono::Duration,
    /// An option whose value is not a style, as what to tell the user. Its default is used.
    pub errors: Vec<String>,
}

impl CommentOptions {
    /// From the values of [`OPTION_NAMES`], in that order, `None` for one not set, with
    /// `color_mode`, delta's, for the default background of comments: GitHub's, for a light or a
    /// dark background, or none when gitu is not run by delta.
    pub(crate) fn of(values: &[Option<String>], color_mode: Option<ColorMode>) -> Self {
        let mut errors = vec![];
        let mut style = |i: usize, default: &str, decoration: bool| {
            let value = values.get(i).cloned().flatten();
            let parsed = value
                .as_deref()
                .map(|value| parse_delta_style(value, decoration))
                .transpose()
                .unwrap_or_else(|error| {
                    errors.push(format!("{}: {error}", OPTION_NAMES[i]));
                    None
                });
            parsed.unwrap_or_else(|| parse_delta_style(default, decoration).unwrap())
        };
        let default = |i: usize| OPTIONS[i].default.unwrap_or_default();
        let text = style(0, comment_style_default(color_mode), false).style;
        let author = style(1, default(1), false).style;
        let timestamp = style(2, default(2), false).style;
        let count = style(3, default(3), false).style;
        let decoration = style(4, default(4), true);
        let link = style(9, default(9), false).style;
        let pulse = style(13, default(13), false).style;
        let mut set_style = |i: usize, decoration: bool| {
            let value = values.get(i).cloned().flatten()?;
            parse_delta_style(&value, decoration)
                .map_err(|error| errors.push(format!("{}: {error}", OPTION_NAMES[i])))
                .ok()
        };
        let editor_text = set_style(6, false).map_or(text, |parsed| parsed.style);
        let editor_decoration = set_style(7, true).unwrap_or(decoration);
        let submitted = set_style(8, false).map(|parsed| parsed.style);
        let draft = set_style(10, false).map(|parsed| parsed.style);
        let local_only = set_style(11, false).map(|parsed| parsed.style);
        let pending = set_style(12, false).map(|parsed| parsed.style);
        let pulse_timeout = values
            .get(14)
            .cloned()
            .flatten()
            .and_then(|value| match value.parse::<u32>() {
                Ok(seconds) => Some(seconds),
                Err(_) => {
                    errors.push(format!(
                        "{}: {value} is not a whole number of seconds",
                        OPTION_NAMES[14]
                    ));
                    None
                }
            })
            .unwrap_or_else(|| default(14).parse().expect("a number"));
        CommentOptions {
            pulse,
            pulse_timeout: chrono::Duration::seconds(pulse_timeout.into()),
            editor_text,
            editor_decoration,
            local_only,
            draft,
            pending,
            submitted,
            link,
            text,
            author,
            timestamp,
            count,
            decoration,
            timestamp_format: values.get(5).cloned().flatten(),
            errors,
        }
    }
}

impl Default for CommentOptions {
    fn default() -> Self {
        Self::of(&[], None)
    }
}

/// Where a thread's rows go across the screen: from `column`, `width` columns
/// wide, within the width delta draws the diff at.
#[derive(Clone, Copy)]
struct Panel {
    column: usize,
    width: usize,
}

/// The width the renderer draws the diff at.
#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub width: usize,
    pub top_margin: usize,
}

impl Layout {
    /// Where the rows of a thread on `side` go, in a hunk whose right column starts at `split` if
    /// the renderer draws it side by side: that side's column, and otherwise, or for a thread not
    /// on a line, the whole width.
    fn panel(&self, side: Option<Side>, split: Option<usize>) -> Panel {
        match (split, side) {
            (Some(split), Some(Side::Old)) => Panel {
                column: 0,
                width: split,
            },
            (Some(split), Some(Side::New)) => Panel {
                column: split,
                width: self.width.saturating_sub(split),
            },
            _ => Panel {
                column: 0,
                width: self.width,
            },
        }
    }
}

type Row = Vec<(String, Style)>;

/// The characters a decoration is drawn with: delta's light box-drawing characters, or its
/// heavy ones when the decoration style is bold.
struct Lines {
    horizontal: &'static str,
    vertical: &'static str,
    down_right: &'static str,
    down_left: &'static str,
    up_right: &'static str,
    up_left: &'static str,
}

const LIGHT: Lines = Lines {
    horizontal: "─",
    vertical: "│",
    down_right: "┌",
    down_left: "┐",
    up_right: "└",
    up_left: "┘",
};

const HEAVY: Lines = Lines {
    horizontal: "━",
    vertical: "┃",
    down_right: "┏",
    down_left: "┓",
    up_right: "┗",
    up_left: "┛",
};

/// The columns between a panel's edge and what is drawn there.
const MARGIN: &str = "  ";

/// The fewest columns a comment is wrapped to, however narrow its panel.
const MIN_TEXT_WIDTH: usize = 20;

/// The rows of `thread`, in `panel`, decorated as `options` say: with a box, a line under or
/// over it, or, with none of those, a bar down its left. A blank row comes between one comment
/// and the next. The first row is the first comment's first, and folds the rest; a box, or lines over and under, stay around it while it is folded.
/// The thread's first row says whether the thread is resolved or outdated, and when it is not
/// `on_line` though it has a line, which line. A comment in a draft review, or local-only, says so.
/// An agent's unfinished comment says it is being written while the thread is `pulsing`, and
/// otherwise that it is unfinished.
/// `editor`, a box replying to the thread or editing one of its comments, goes in the box: a
/// reply after the last comment, an edit in place of the comment it changes.
#[allow(clippy::too_many_arguments)]
fn thread_rows(
    thread: &Thread,
    depth: usize,
    on_line: bool,
    unpushable: bool,
    panel: Panel,
    options: &CommentOptions,
    decoration: &DecorationStyle,
    pulsing: bool,
    mut editor: Option<&mut CommentEditor>,
    md: &mut MarkdownContext<'_>,
    unattached_commit: bool,
) -> Vec<Item> {
    if thread.comments.is_empty() {
        return vec![];
    }
    let mut notes = vec![];
    match thread.line {
        None if thread.subject == pr::Subject::Review => notes.push("review".to_owned()),
        None if thread.subject == pr::Subject::Walkthrough => notes.push("walkthrough".to_owned()),
        None if thread.subject == pr::Subject::PrBody => notes.push("PR description".to_owned()),
        None if thread.subject == pr::Subject::Commit => {
            if unattached_commit {
                let short = &thread.path[..thread.path.len().min(7)];
                match thread.commit_subject.as_deref().filter(|s| !s.is_empty()) {
                    Some(subj) => notes.push(format!("unattached commit {short} \"{subj}\"")),
                    None => notes.push(format!("unattached commit {short}")),
                }
            } else {
                notes.push("commit".to_owned());
            }
        }
        None if thread.subject == pr::Subject::File => notes.push("file".to_owned()),
        None => notes.push("outdated".to_owned()),
        Some((side, n)) if !on_line => notes.push(match side {
            Side::Old => format!("old line {n}"),
            Side::New => format!("line {n}"),
        }),
        Some(_) => {}
    }
    if thread.anchor_changed {
        notes.push(if thread.subject == pr::Subject::Commit {
            "commit changed".to_owned()
        } else {
            "anchor changed".to_owned()
        });
    }
    if thread.resolved {
        notes.push("resolved".to_owned());
    }
    if thread.deleted_on_github {
        notes.push("thread deleted on GitHub".to_owned());
    }
    // The comment being edited, whose place in the box the editor takes.
    let edited = match editor.as_ref().map(|editor| &editor.target) {
        Some(EditorTarget::Edit { comment_id, .. }) => Some(comment_id.clone()),
        _ => None,
    };

    let frame = Frame::new(panel, decoration);
    let blank = || frame.row(vec![(" ".repeat(frame.text_width), options.text)]);
    let mut items = vec![];
    items.extend(frame.top(hash(("review_thread_top", &thread.id)), depth));
    // The first row of the first comment shown is the thread's row, which the rows after it are
    // under; the editor, when it takes the first comment's place, goes before it.
    let mut headed = false;
    let mut first = true;
    let row_depth = |headed: bool| if headed { depth + 1 } else { depth };
    for (comment_i, comment) in thread.comments.iter().enumerate() {
        if edited.as_deref() == Some(comment.id.as_str())
            && let Some(editor) = editor.as_deref_mut()
        {
            if !first {
                items.push(blank_item(
                    hash(("review_draft_blank", &thread.id)),
                    row_depth(headed),
                    blank(),
                ));
            }
            items.extend(editor_body(editor, &frame, row_depth(headed), options));
            first = false;
            continue;
        }
        let mut notes = if headed { vec![] } else { notes.clone() };
        if comment.pending {
            notes.push("pending".to_owned());
        } else if comment.draft {
            notes.push("draft".to_owned());
        }
        if comment.local_only && unpushable {
            let reason = if thread.subject == pr::Subject::File || thread.exact_line().is_none() {
                pr::local::UNPUSHABLE_FILE
            } else {
                pr::local::UNPUSHABLE
            };
            notes.push(format!("local-only, unpushable: {reason}"));
        } else if comment.local_only {
            notes.push("local-only".to_owned());
        }
        if comment.unfinished {
            notes.push(if pulsing { "writing" } else { "unfinished" }.to_owned());
        }
        let notes = (!notes.is_empty()).then(|| format!("({})", notes.join(", ")));
        let comment_item = |row_i: usize, depth: usize, unselectable: bool, row: Row| Item {
            id: hash(("review_comment", &thread.id, comment_i, row_i)),
            depth,
            unselectable,
            data: ItemData::ReviewComment {
                url: comment.url.clone(),
                thread_id: thread.id.clone(),
                comment_id: comment.id.clone(),
            },
            rendered: Some(Rc::new(row)),
            ..Default::default()
        };
        if !first {
            // A blank row, in the comment style, between one comment and the next. At `depth + 1`
            // (not `depth + 2`) so the previous comment's selection bar stops before it.
            items.push(blank_item(
                hash(("review_comment", &thread.id, comment_i, BLANK_ROW)),
                row_depth(headed),
                blank(),
            ));
        }
        first = false;
        for (row_i, row) in comment_rows(comment, notes.as_deref(), frame.text_width, options, md)
            .into_iter()
            .enumerate()
        {
            let row = frame.row(row);
            if headed {
                let (item_depth, unselectable) = if row_i == 0 {
                    (depth + 1, false)
                } else {
                    (depth + 2, true)
                };
                items.push(comment_item(row_i, item_depth, unselectable, row));
                continue;
            }
            headed = true;
            let header = Rc::new(row);
            items.push(Item {
                id: hash(("review_thread", &thread.id)),
                depth,
                default_collapsed: thread.resolved,
                data: ItemData::ReviewThread {
                    url: comment.url.clone(),
                    thread_id: thread.id.clone(),
                    comment_id: comment.id.clone(),
                },
                rendered: Some(Rc::clone(&header)),
                // Folded, the row stands in for the thread, rather than being followed by the
                // ellipsis that a folded section is, after the decoration's right edge.
                folded: Some(header),
                ..Default::default()
            });
        }
    }
    if let Some(editor) =
        editor.filter(|editor| matches!(editor.target, EditorTarget::Reply { .. }))
    {
        items.push(blank_item(
            hash(("review_draft_blank", &thread.id)),
            row_depth(headed),
            blank(),
        ));
        items.extend(editor_body(editor, &frame, row_depth(headed), options));
    }
    // Beside the first row rather than under it, so that it stays while the thread is folded,
    // as the decoration above it does.
    items.extend(frame.bottom(hash(("review_thread_bottom", &thread.id)), depth));
    items
}

/// A row, `row`, that the cursor does not stop on.
fn blank_item(id: ItemId, depth: usize, row: Row) -> Item {
    Item {
        id,
        depth,
        unselectable: true,
        rendered: Some(Rc::new(row)),
        ..Default::default()
    }
}

/// The thread view: each of `pr`'s threads whose text has each of `pattern`'s words, ignoring case
/// (see [`thread_text`]), under a row in `heading` saying where it is, with the line it is on, and
/// drawn as on the PR's screen. With none matching, a row says so. Words are matched whole, not
/// fuzzily as the picker matches: across all of a thread's comments, fuzzy matching finds the
/// letters of almost any short word.
pub(crate) fn thread_view(
    pr: &OpenThreads,
    repo: Option<&Repository>,
    width: usize,
    options: &CommentOptions,
    heading: Style,
    pattern: &str,
    markdown_renderer: &crate::config::MarkdownRenderer,
) -> Vec<Item> {
    let mut md = MarkdownContext {
        renderer: markdown_renderer,
        cache: &pr.markdown_cache,
        errors: vec![],
    };
    let pattern: Vec<String> = pattern.split_whitespace().map(str::to_lowercase).collect();
    let panel = Panel { column: 0, width };
    let mut items = vec![];
    let threads = pr.threads.borrow();
    let now = pr
        .now
        .get()
        .unwrap_or_else(|| chrono::Local::now().fixed_offset());
    let pulses = pulses(&threads, &pr.working.borrow(), now, options.pulse_timeout);
    let version = pr.pr().and_then(|p| p.version.get());
    for thread in threads.iter() {
        let text = thread_text(thread).to_lowercase();
        if !pattern.iter().all(|word| text.contains(word.as_str())) {
            continue;
        }
        if !items.is_empty() {
            items.push(Item {
                unselectable: true,
                rendered: Some(Rc::new(vec![])),
                ..Default::default()
            });
        }
        items.push(Item {
            id: hash(("thread_view_place", &thread.id)),
            unselectable: true,
            rendered: Some(Rc::new(vec![(place(thread, repo, version), heading)])),
            ..Default::default()
        });
        items.extend(thread_rows(
            thread,
            0,
            true,
            pr.pr()
                .is_some_and(|p| p.unpushable.borrow().contains(&thread.id)),
            panel,
            options,
            &options.decoration,
            pulses.contains_key(&thread.id),
            None,
            &mut md,
            false,
        ));
    }
    if items.is_empty() {
        items.push(Item {
            unselectable: true,
            rendered: Some(Rc::new(vec![("No thread matches".to_owned(), heading)])),
            ..Default::default()
        });
    }
    items
}

/// What the thread view matches a thread by: its file, and each of its comments' author and text,
/// and the states shown with them.
fn thread_text(thread: &Thread) -> String {
    let mut words = vec![thread.path.clone()];
    match thread.line {
        None if thread.subject == pr::Subject::Review => words.push("review".to_owned()),
        None if thread.subject == pr::Subject::Walkthrough => words.push("walkthrough".to_owned()),
        None if thread.subject == pr::Subject::PrBody => words.push("pr description".to_owned()),
        None if thread.subject == pr::Subject::Commit => {
            words.push("commit".to_owned());
            if let Some(subj) = &thread.commit_subject {
                words.push(subj.clone());
            }
        }
        None if thread.subject == pr::Subject::File => words.push("file".to_owned()),
        None => words.push("outdated".to_owned()),
        Some(_) if thread.subject == pr::Subject::PrBody => {
            words.push("pr description".to_owned());
        }
        Some(_) => {}
    }
    if thread.resolved {
        words.push("resolved".to_owned());
    }
    for comment in &thread.comments {
        words.push(
            comment
                .agent
                .clone()
                .unwrap_or_else(|| comment.author.clone()),
        );
        if comment.pending {
            words.push("pending".to_owned());
        } else if comment.draft {
            words.push("draft".to_owned());
        }
        if comment.local_only {
            words.push("local-only".to_owned());
        }
        words.push(comment.body.clone());
    }
    words.join("\n")
}

/// Where `thread` is, as `path:line`, with the text of the line in `version`'s commits, when
/// they say what it is.
fn place(
    thread: &Thread,
    repo: Option<&Repository>,
    version: Option<pr::local::Version>,
) -> String {
    let Some((side, n)) = thread.line else {
        if thread.subject == pr::Subject::Review {
            return "review".to_owned();
        }
        if thread.subject == pr::Subject::Walkthrough {
            return "walkthrough".to_owned();
        }
        if thread.subject == pr::Subject::PrBody {
            return "PR description".to_owned();
        }
        if thread.subject == pr::Subject::Commit {
            let short = &thread.path[..thread.path.len().min(7)];
            return match thread.commit_subject.as_deref().filter(|s| !s.is_empty()) {
                Some(subj) => format!("commit {short}: {subj}"),
                None => format!("commit {short}"),
            };
        }
        let what = match thread.subject {
            pr::Subject::File => "file",
            pr::Subject::Line
            | pr::Subject::Review
            | pr::Subject::Walkthrough
            | pr::Subject::PrBody
            | pr::Subject::Commit => "outdated",
        };
        return format!("{} ({what})", thread.path);
    };
    if thread.subject == pr::Subject::PrBody {
        return format!("PR description:{n}");
    }
    let old = match side {
        Side::Old => " (old side)",
        Side::New => "",
    };
    let commit = version.map(|version| match side {
        Side::Old => version.merge_base,
        Side::New => version.head,
    });
    let text = repo
        .zip(commit)
        .and_then(|(repo, commit)| line_in(repo, commit, &thread.path, n))
        .map(|text| format!("  {}", text.trim()))
        .unwrap_or_default();
    format!("{}:{n}{old}{text}", thread.path)
}

/// Line `n` of the file at `path` in `commit`, if it has one.
fn line_in(repo: &Repository, commit: git2::Oid, path: &str, n: u32) -> Option<String> {
    let tree = repo.find_commit(commit).ok()?.tree().ok()?;
    let entry = tree.get_path(std::path::Path::new(path)).ok()?;
    let blob = repo.find_blob(entry.id()).ok()?;
    String::from_utf8_lossy(blob.content())
        .lines()
        .nth((n as usize).checked_sub(1)?)
        .map(str::to_owned)
}

/// How long a thread takes to pulse to comment-pulse-style and back.
const PULSE_PERIOD_SECONDS: f64 = 2.0;

/// How far through its pulse each thread an agent is working on is at `now`, by id, from 0, as
/// comment-decoration-style draws it, to 1, as comment-pulse-style does. A thread pulses from
/// when `listen` prints a message about it to an agent, or, for a message about the whole PR,
/// each unresolved thread whose last comment, other than an agent's unfinished one, is the
/// user's, until an agent comments in it, other than with an unfinished comment, or `timeout`
/// has passed.
fn pulses(
    threads: &[Thread],
    working: &[pr::Working],
    now: chrono::DateTime<chrono::FixedOffset>,
    timeout: chrono::Duration,
) -> HashMap<String, f64> {
    let mut since: HashMap<String, chrono::DateTime<chrono::FixedOffset>> = HashMap::new();
    for message in working
        .iter()
        .filter(|m| m.delivered && now - m.since < timeout)
    {
        for thread in threads {
            let about = match &message.thread {
                Some(id) => *id == thread.id,
                None => {
                    !thread.resolved
                        && thread
                            .comments
                            .iter()
                            .rfind(|c| !c.unfinished)
                            .is_some_and(|c| c.editable && c.agent.is_none())
                }
            };
            let answered = thread
                .comments
                .iter()
                .any(|c| c.agent.is_some() && !c.unfinished && c.created_at > message.since);
            if about && !answered {
                // The latest message's pulse, when several are about the thread.
                let latest = since.entry(thread.id.clone()).or_insert(message.since);
                *latest = (*latest).max(message.since);
            }
        }
    }
    since
        .into_iter()
        .map(|(id, since)| {
            let elapsed = (now - since).as_seconds_f64();
            let angle = std::f64::consts::TAU * elapsed / PULSE_PERIOD_SECONDS;
            (id, (1.0 + angle.cos()) / 2.0)
        })
        .collect()
}

/// Status of the latest PR-wide / workspace-wide agent request, rendered in the 2-row bottom bar.
pub(crate) struct AgentStatus {
    pub label: String,
    pub text: String,
    pub delivered: bool,
    pub pulse_style: Style,
}

/// Status of the latest message about the whole PR or workspace that an agent has not finished
/// and that has not timed out, or else an agent's answer to one that has not timed out or been
/// dismissed.
pub(crate) fn active_agent_status(
    pr: &OpenThreads,
    decoration_style: Style,
    pulse_style: Style,
    timeout: chrono::Duration,
) -> Option<AgentStatus> {
    let working = pr.working.borrow();
    let now = pr
        .now
        .get()
        .unwrap_or_else(|| chrono::Local::now().fixed_offset());
    let Some(latest) = working
        .iter()
        .filter(|m| m.thread.is_none() && now - m.since < timeout)
        .max_by_key(|m| m.since)
    else {
        let dismissed = pr.dismissed_answers.borrow();
        let answers = pr.answers.borrow();
        let answer = answers
            .iter()
            .filter(|a| now - a.at < timeout && !dismissed.contains(&a.message))
            .max_by_key(|a| a.at)?;
        return Some(AgentStatus {
            label: answer.agent.clone().unwrap_or_else(|| "agent".to_owned()),
            text: answer.body.clone(),
            delivered: true,
            pulse_style: decoration_style,
        });
    };
    let label = latest.label.clone().unwrap_or_else(|| "agent".to_owned());
    let text = if !latest.delivered {
        "waiting for agent".to_owned()
    } else if let Some(progress) = &latest.progress {
        progress.clone()
    } else {
        let secs = (now - latest.since).num_seconds().max(0);
        if secs > 0 {
            format!("agent working ({secs}s)")
        } else {
            "agent working".to_owned()
        }
    };
    let style = if latest.delivered {
        let elapsed = (now - latest.since).as_seconds_f64();
        let angle = std::f64::consts::TAU * elapsed / PULSE_PERIOD_SECONDS;
        let amount = (1.0 + angle.cos()) / 2.0;
        mix(
            decoration_style,
            decoration_style.patch(pulse_style),
            amount,
        )
    } else {
        Style {
            add_modifier: Modifier::DIM,
            ..Default::default()
        }
    };
    Some(AgentStatus {
        label,
        text,
        delivered: latest.delivered,
        pulse_style: style,
    })
}

/// `from` moved toward `to` by `amount`, from 0 to 1: each color mixed when both are #rrggbb,
/// and otherwise `to`'s once `amount` is past half, as its attributes are.
fn mix(from: Style, to: Style, amount: f64) -> Style {
    use crate::style::Color;
    let past_half = amount > 0.5;
    let color = |from: Option<Color>, to: Option<Color>| match (from, to) {
        (Some(Color::Rgb(r, g, b)), Some(Color::Rgb(r2, g2, b2))) => {
            let mix = |a: u8, b: u8| {
                (f64::from(a) + (f64::from(b) - f64::from(a)) * amount).round() as u8
            };
            Some(Color::Rgb(mix(r, r2), mix(g, g2), mix(b, b2)))
        }
        _ if past_half => to,
        _ => from,
    };
    Style {
        fg: color(from.fg, to.fg),
        bg: color(from.bg, to.bg),
        ..if past_half { to } else { from }
    }
}

/// The rows of `editor`, a comment being written, in `panel`, in the editor's styles: what it is,
/// then its text, with the cursor drawn in it while it has focus. Records in `editor` the columns
/// its text is wrapped to.
fn editor_rows(
    editor: &mut CommentEditor,
    depth: usize,
    panel: Panel,
    options: &CommentOptions,
) -> Vec<Item> {
    let frame = Frame::new(panel, &options.editor_decoration);
    let mut items = vec![];
    items.extend(frame.top(hash("review_draft_top"), depth));
    items.extend(editor_body(editor, &frame, depth, options));
    items.extend(frame.bottom(hash("review_draft_bottom"), depth));
    items
}

/// The rows of the comment box, without what is drawn above and below them, in `frame`: a row
/// saying what it is, then the text being written.
fn editor_body(
    editor: &mut CommentEditor,
    frame: &Frame,
    depth: usize,
    options: &CommentOptions,
) -> Vec<Item> {
    let width = frame.text_width;
    // The text wraps a column short of the box, so that the cursor, drawn after the end of a full
    // row, stays inside it.
    editor.width = width.saturating_sub(1);
    let text = options.editor_text;
    let padded = |mut row: Row| -> Row {
        let used: usize = row.iter().map(|(span, _)| span.width()).sum();
        row.push((" ".repeat(width.saturating_sub(used)), text));
        frame.row(row)
    };
    let what = match editor.target {
        EditorTarget::Reply { .. } => "Reply".to_owned(),
        EditorTarget::Line {
            line: (Side::New, n),
            ..
        }
        | EditorTarget::CommitLine {
            line: (Side::New, n),
            ..
        } => format!("New comment on line {n}"),
        EditorTarget::Line {
            line: (Side::Old, n),
            ..
        }
        | EditorTarget::CommitLine {
            line: (Side::Old, n),
            ..
        } => format!("New comment on removed line {n}"),
        EditorTarget::File { .. } | EditorTarget::CommitFile { .. } => {
            "New comment on file".to_owned()
        }
        EditorTarget::Review => "New comment on review".to_owned(),
        EditorTarget::Walkthrough { ref label, .. } => format!("New comment on {label}"),
        EditorTarget::PrBody { line: Some(n) } => {
            format!("New comment on PR description line {n}")
        }
        EditorTarget::PrBody { line: None } => "New comment on PR description".to_owned(),
        EditorTarget::Commit { ref oid } => {
            let short = &oid[..oid.len().min(7)];
            format!("New comment on commit {short}")
        }
        EditorTarget::Edit { .. } => "Edit comment".to_owned(),
    };
    let header = vec![
        (what, text.patch(options.author)),
        (" ".to_owned(), text),
        (
            "(editing)".to_owned(),
            text.patch(options.editor_decoration.style),
        ),
    ];

    let chars: Vec<char> = editor.text.value().chars().collect();
    let (cursor_row, cursor_column) = editor.text.cursor_at(editor.width);
    let cursor_style = text.patch(Style {
        add_modifier: Modifier::REVERSED,
        ..Style::new()
    });
    let mut rows = vec![(EDITOR_HEADER, padded(header))];
    for (row_i, range) in editor.text.rows(editor.width).into_iter().enumerate() {
        let row: String = chars[range].iter().collect();
        if row_i != cursor_row {
            rows.push((row_i, padded(vec![(row, text)])));
            continue;
        }
        // The cursor is drawn on the char it is at, or on a space after the row's end.
        let at = row
            .char_indices()
            .scan(0, |column, (byte, c)| {
                let here = *column;
                *column += c.width().unwrap_or(0);
                Some((here, byte, c))
            })
            .find(|(column, _, _)| *column == cursor_column);
        let spans = match at {
            Some((_, byte, c)) => vec![
                (row[..byte].to_owned(), text),
                (c.to_string(), cursor_style),
                (row[byte + c.len_utf8()..].to_owned(), text),
            ],
            None => vec![(row, text), (" ".to_owned(), cursor_style)],
        };
        rows.push((row_i, padded(spans)));
    }

    let mut items = vec![];
    for (row, rendered) in rows {
        items.push(Item {
            id: hash(("review_draft", row)),
            depth,
            data: ItemData::CommentEditor { row },
            rendered: Some(Rc::new(rendered)),
            ..Default::default()
        });
    }
    items
}

/// The row before each comment of a thread after its first, which is blank.
const BLANK_ROW: usize = usize::MAX;

/// The row of a comment box that says what it is, as [`ItemData::CommentEditor`] gives it.
pub(crate) const EDITOR_HEADER: usize = usize::MAX;

/// What is drawn around a thread or a comment box in a panel, as a decoration style says: a box,
/// lines over and under it, or, with none of those, a bar down its left.
struct Frame<'a> {
    decoration: &'a DecorationStyle,
    lines: &'static Lines,
    indent: String,
    /// What goes before and after the text on each row.
    before: String,
    after: String,
    /// The columns of the text on each row.
    text_width: usize,
}

impl<'a> Frame<'a> {
    fn new(panel: Panel, decoration: &'a DecorationStyle) -> Self {
        let lines = if decoration.style.add_modifier.contains(Modifier::BOLD) {
            &HEAVY
        } else {
            &LIGHT
        };
        let bar = !decoration.boxed && !decoration.underline && !decoration.overline;
        let (before, after) = if decoration.boxed || bar {
            (
                format!("{}{} ", MARGIN, lines.vertical),
                format!(" {}", lines.vertical),
            )
        } else {
            (format!("{MARGIN}  "), String::new())
        };
        let chrome = before.width() + if decoration.boxed { after.width() } else { 0 };
        Self {
            decoration,
            lines,
            indent: " ".repeat(panel.column),
            text_width: panel.width.saturating_sub(chrome).max(MIN_TEXT_WIDTH),
            before,
            after,
        }
    }

    /// `content`, `text_width` columns of text, in the frame.
    fn row(&self, content: Row) -> Row {
        let mut row = vec![(
            format!("{}{}", self.indent, self.before),
            self.decoration.style,
        )];
        row.extend(content);
        if self.decoration.boxed {
            row.push((self.after.clone(), self.decoration.style));
        }
        row
    }

    /// The row above the text: a box's top, or a line over it.
    fn top(&self, id: ItemId, depth: usize) -> Option<Item> {
        let lines = self.lines;
        match (self.decoration.boxed, self.decoration.overline) {
            (true, _) => Some(self.border_item(id, depth, lines.down_right, lines.down_left)),
            (false, true) => Some(self.border_item(id, depth, "", "")),
            (false, false) => None,
        }
    }

    /// The row under the text: a box's bottom, or a line under it.
    fn bottom(&self, id: ItemId, depth: usize) -> Option<Item> {
        let lines = self.lines;
        match (self.decoration.boxed, self.decoration.underline) {
            (true, _) => Some(self.border_item(id, depth, lines.up_right, lines.up_left)),
            (false, true) => Some(self.border_item(id, depth, "", "")),
            (false, false) => None,
        }
    }

    fn border_item(&self, id: ItemId, depth: usize, left: &str, right: &str) -> Item {
        let chrome = self.before.width()
            + if self.decoration.boxed {
                self.after.width()
            } else {
                0
            };
        let span = self.text_width + chrome - MARGIN.len() - left.width() - right.width();
        let row = vec![(
            format!(
                "{}{MARGIN}{left}{}{right}",
                self.indent,
                self.lines.horizontal.repeat(span)
            ),
            self.decoration.style,
        )];
        Item {
            id,
            depth,
            unselectable: true,
            rendered: Some(Rc::new(row)),
            ..Default::default()
        }
    }
}

/// When `comment` was made: as `options.timestamp_format` formats it in local time, or how long
/// ago.
fn timestamp(comment: &pr::Comment, options: &CommentOptions) -> String {
    match &options.timestamp_format {
        Some(format) => comment
            .created_at
            .with_timezone(&chrono::Local)
            .format(format)
            .to_string(),
        None => chrono_humanize::HumanTime::from(comment.created_at).to_string(),
    }
}

/// The rows of `comment`, each `width` columns wide: its author's login and when it was made,
/// which links to the comment's page if it has one, with `notes`, then its body wrapped to the
/// width. All of it is drawn over the comment style, so that its background fills the rows.
fn comment_rows(
    comment: &pr::Comment,
    notes: Option<&str>,
    width: usize,
    options: &CommentOptions,
    md: &mut MarkdownContext<'_>,
) -> Vec<Row> {
    // Where the comment is, from where only this repository has it to where everyone sees it.
    let state = if comment.local_only {
        options.local_only
    } else if comment.pending {
        options.pending
    } else if comment.draft {
        options.draft
    } else if comment.submitted {
        options.submitted
    } else {
        None
    };
    let text = state.map_or(options.text, |state| options.text.patch(state));
    let padded = |mut row: Row| -> Row {
        let used: usize = row
            .iter()
            .map(|(span, _)| crate::ui::display_text(span).width())
            .sum();
        row.push((" ".repeat(width.saturating_sub(used)), text));
        row
    };
    let when = timestamp(comment, options);
    let mut header = vec![
        (
            comment
                .agent
                .clone()
                .unwrap_or_else(|| comment.author.clone()),
            text.patch(options.author),
        ),
        (" ".to_owned(), text),
        ("[".to_owned(), text.patch(options.timestamp)),
        (
            match &comment.url {
                Some(url) => crate::ui::osc8_hyperlink(&when, url),
                None => when,
            },
            text.patch(options.timestamp),
        ),
        ("]".to_owned(), text.patch(options.timestamp)),
    ];
    if let Some(notes) = notes {
        header.push((" ".to_owned(), text));
        header.push((notes.to_owned(), text.patch(options.decoration.style)));
    }
    let mut rows = vec![padded(header)];
    if let Some(parsed) = md.render(&comment.body, width, "comment.md") {
        for line in trim_blank_parsed_lines(&parsed) {
            for row in rendered_markdown_rows(line, text, width) {
                rows.push(padded(row));
            }
        }
    } else {
        let link = text.patch(options.link);
        for line in comment.body.lines() {
            for row in wrap(&shown(line), width, width) {
                rows.push(padded(spans(&row, text, link)));
            }
        }
    }
    if !comment.reactions.is_empty() {
        // Linked, but not drawn as links are, which would underline the emoji.
        for row in wrap(&reactions_shown(&comment.reactions), width, width) {
            rows.push(padded(spans(&row, text, text)));
        }
    }
    rows
}

/// A comment's reactions as they are shown: the emoji once for each person who reacted with it,
/// linked to their page, and how many more reacted than GitHub gave.
fn reactions_shown(reactions: &[pr::Reaction]) -> Vec<Shown<'_>> {
    let plain = |out: &mut Vec<Shown>, text: &str| out.extend(text.chars().map(|c| (c, None)));
    let mut out = vec![];
    for (i, reaction) in reactions.iter().enumerate() {
        if i > 0 {
            plain(&mut out, "  ");
        }
        if reaction.people.is_empty() {
            plain(&mut out, &format!("{} {}", reaction.emoji, reaction.count));
            continue;
        }
        for person in &reaction.people {
            out.extend(
                reaction
                    .emoji
                    .chars()
                    .map(|c| (c, Some(person.url.as_str()))),
            );
        }
        let more = reaction.count.saturating_sub(reaction.people.len());
        if more > 0 {
            plain(&mut out, &format!(" +{more}"));
        }
    }
    out
}

/// A character of a comment as it is shown, with the URL of the markdown link whose text it is in,
/// if it is in one.
type Shown<'a> = (char, Option<&'a str>);

/// `line` as it is shown: a markdown link, `[text](url)`, as its text, each character of which
/// has its URL. A link in a code span is code, and is shown as written.
fn shown(line: &str) -> Vec<Shown<'_>> {
    let mut out = vec![];
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        // A code span runs to the next backtick; without one, a backtick is just text.
        if c == '`'
            && let Some(end) = rest[1..].find('`')
        {
            out.extend(rest[..end + 2].chars().map(|c| (c, None)));
            rest = &rest[end + 2..];
            continue;
        }
        if c == '['
            && let Some((text, url, len)) = link_at(rest)
        {
            out.extend(text.chars().map(|c| (c, Some(url))));
            rest = &rest[len..];
            continue;
        }
        out.push((c, None));
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// The markdown link `[text](url)` at the start of `s`, as its text, its URL and its length in
/// bytes. Its text may have code spans, and brackets in pairs; its URL has no spaces, and
/// parentheses only in pairs, so that a link with a title, `[text](url "title")`, is not one.
fn link_at(s: &str) -> Option<(&str, &str, usize)> {
    let mut depth = 0;
    let mut in_code = false;
    let mut close = None;
    for (i, c) in s.char_indices().skip(1) {
        match c {
            '`' => in_code = !in_code,
            '[' if !in_code => depth += 1,
            ']' if !in_code && depth == 0 => {
                close = Some(i);
                break;
            }
            ']' if !in_code => depth -= 1,
            _ => {}
        }
    }
    let close = close?;
    let text = &s[1..close];
    let target = s[close + 1..].strip_prefix('(')?;
    let mut depth = 0;
    for (i, c) in target.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                let url = &target[..i];
                return (!text.is_empty() && !url.is_empty()).then_some((
                    text,
                    url,
                    close + 2 + i + 1,
                ));
            }
            ')' => depth -= 1,
            c if c.is_whitespace() => return None,
            _ => {}
        }
    }
    None
}

/// `row` as spans: its text in `text`, and a link's text in `link`, linked to its URL.
fn spans(row: &[Shown], text: Style, link: Style) -> Row {
    let mut spans: Row = vec![];
    for chunk in row.chunk_by(|a, b| a.1 == b.1) {
        let shown: String = chunk.iter().map(|(c, _)| c).collect();
        spans.push(match chunk[0].1 {
            Some(url) => (crate::ui::osc8_hyperlink(&shown, url), link),
            None => (shown, text),
        });
    }
    spans
}

/// `text` split into rows at spaces, the first at most `first` columns wide and
/// the rest at most `rest`. A word wider than a row is split where the row
/// ends. Each character keeps what it has with it, such as a link.
fn wrap<T: Clone>(text: &[(char, T)], first: usize, rest: usize) -> Vec<Vec<(char, T)>> {
    let width =
        |chars: &[(char, T)]| -> usize { chars.iter().map(|(c, _)| c.width().unwrap_or(0)).sum() };
    let spaces: Vec<&(char, T)> = text.iter().filter(|(c, _)| *c == ' ').collect();
    let mut rows = vec![];
    let mut row = vec![];
    let mut room = first;
    for (i, word) in text.split(|(c, _)| *c == ' ').enumerate() {
        if !row.is_empty() && width(&row) + 1 + width(word) > room {
            rows.push(std::mem::take(&mut row));
            room = rest;
        }
        if !row.is_empty() {
            // The space before the word, which is not the first.
            row.push(spaces[i - 1].clone());
        }
        for c in word {
            if width(&row) + c.0.width().unwrap_or(0) > room {
                rows.push(std::mem::take(&mut row));
                room = rest;
            }
            row.push(c.clone());
        }
    }
    rows.push(row);
    rows
}

/// Maximum box width for walkthrough overview and step prose cards, so text stays readable on
/// wide terminals.
const MAX_WALKTHROUGH_BOX_WIDTH: usize = 90;

/// Assemble the Walkthrough view: past chapters folded at the top, the latest chapter open below
/// it, each step headed by its `[i/N]` title and boxed prose card (reusing the comment `Frame`
/// styling, capped to a readable width), and the delta-rendered diff items nested under each step
/// so folding and review threads both work natively.
pub(crate) fn build_walkthrough_items(
    diff_items: Vec<Item>,
    emitted: &[pr::walkthrough::EmittedSpan],
    chapters: &[pr::walkthrough::Walkthrough],
    pr: &OpenThreads,
    repo: &Repository,
    params: &crate::items::RenderParams,
    options: &CommentOptions,
) -> Vec<Item> {
    use crate::item_data::SectionHeader;
    use pr::walkthrough::Attention;

    let config = &params.config;
    let mut md = MarkdownContext {
        renderer: &config.general.markdown_renderer,
        cache: &pr.markdown_cache,
        errors: vec![],
    };
    let summary_style = Style::from(&config.style.pr_summary);
    let start_folded = config.general.start_folded;
    let box_panel = Panel {
        column: 0,
        width: params.width().min(MAX_WALKTHROUGH_BOX_WIDTH),
    };

    // Group `diff_items` by their `file_i` (each emitted span is one `diff --git` section).
    let mut by_file: HashMap<usize, Vec<Item>> = HashMap::new();
    let mut pending_decor: Vec<Item> = Vec::new();
    let mut current_file: Option<usize> = None;
    for item in diff_items {
        if item.decorates_next && current_file.is_none() {
            pending_decor.push(item);
            continue;
        }
        if let ItemData::Delta { file_i, .. } = item.data {
            current_file = Some(file_i);
            let entry = by_file.entry(file_i).or_default();
            entry.append(&mut pending_decor);
            entry.push(item);
        } else if item.decorates_next {
            pending_decor.push(item);
        } else if let Some(file_i) = current_file {
            let entry = by_file.entry(file_i).or_default();
            entry.append(&mut pending_decor);
            entry.push(item);
        }
    }

    // Index rendered items by `(chapter_i, step_i, span_i)`.
    let mut by_span: HashMap<(usize, usize, usize), Vec<Item>> = HashMap::new();
    for (file_i, span_ref) in emitted.iter().enumerate() {
        if let Some(items) = by_file.remove(&file_i) {
            by_span.insert(
                (span_ref.chapter_i, span_ref.step_i, span_ref.span_i),
                items,
            );
        }
    }

    let head_oid = pr.pr().and_then(|p| p.version.get()).map(|v| v.head);
    let head_str = head_oid.map(|o| o.to_string());
    let bold = Style {
        add_modifier: Modifier::BOLD,
        ..Default::default()
    };
    let dim = Style {
        add_modifier: Modifier::DIM,
        ..Default::default()
    };
    let mut out: Vec<Item> = Vec::new();

    if let (Some(latest), Some(head_s), Some(head)) = (chapters.last(), &head_str, head_oid)
        && latest.to_oid != *head_s
    {
        let to_short = &latest.to_oid[..latest.to_oid.len().min(7)];
        let head_short = pr::walkthrough::short_oid(head);
        out.push(warning_row(&format!(
            "Walkthrough is for {to_short} (HEAD is {head_short}) — R w for full diff, or `delta tui review walkthrough clear`"
        )));
    }

    let chapter_count = chapters.len();
    for (chapter_i, chapter) in chapters.iter().enumerate() {
        let is_past = chapter_i + 1 < chapter_count;
        let from_short = &chapter.from_oid[..chapter.from_oid.len().min(7)];
        let to_short = &chapter.to_oid[..chapter.to_oid.len().min(7)];
        let superseded = match (head_oid, git2::Oid::from_str(&chapter.to_oid).ok()) {
            (Some(head), Some(to)) if to != head => {
                !repo.graph_descendant_of(head, to).unwrap_or(false)
            }
            _ => false,
        };
        let by = chapter
            .agent
            .as_deref()
            .map(|a| format!(" · {a}"))
            .unwrap_or_default();
        let sup = if superseded { " [superseded]" } else { "" };
        let steps_word = if chapter.steps.len() == 1 {
            "step"
        } else {
            "steps"
        };
        let meta = format!(
            "({} {steps_word}, {from_short}..{to_short}{by}){sup}",
            chapter.steps.len()
        );
        let unfolded_label = format!("Chapter {} {meta}", chapter_i + 1);
        let preview = truncate_preview(&chapter.summary, 64);
        let folded_label = format!("Chapter {}: {preview} {meta}", chapter_i + 1);
        let chapter_style = if is_past {
            summary_style.patch(dim)
        } else {
            summary_style.patch(bold)
        };
        out.push(Item {
            id: hash(("walkthrough-chapter", &chapter.id)),
            default_collapsed: is_past,
            depth: 0,
            data: ItemData::Header(SectionHeader::Walkthrough {
                chapter_id: chapter.id.clone(),
                step: None,
                label: unfolded_label.clone(),
            }),
            rendered: Some(Rc::new(vec![(
                format!("▾ {unfolded_label}"),
                chapter_style,
            )])),
            folded: Some(Rc::new(vec![(format!("▸ {folded_label}"), chapter_style)])),
            ..Default::default()
        });

        // Overview prose box (`[0/N]`) at depth 1 using the comment Frame UI.
        out.extend(walkthrough_box(
            hash(("walkthrough-overview", &chapter.id)),
            1,
            &chapter.summary,
            box_panel,
            options,
            &mut md,
        ));

        let total_steps = chapter.steps.len();
        for (step_i, step) in chapter.steps.iter().enumerate() {
            let step_num = step_i + 1;
            let title_text = step
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.trim().to_owned())
                .unwrap_or_else(|| truncate_preview(&step.comment, 72));
            let (suffix, step_style) = match step.attention {
                Attention::High => (" ★", summary_style.patch(bold)),
                Attention::Normal => ("", summary_style.patch(bold)),
                Attention::Low => (" (low)", dim),
            };
            let step_label = format!("[{step_num}/{total_steps}] {title_text}{suffix}");
            out.push(Item {
                id: hash(("walkthrough-step", &chapter.id, step_i)),
                default_collapsed: start_folded || step.attention == Attention::Low,
                depth: 1,
                data: ItemData::Header(SectionHeader::Walkthrough {
                    chapter_id: chapter.id.clone(),
                    step: Some(step_i),
                    label: step_label.clone(),
                }),
                rendered: Some(Rc::new(vec![(format!("▾ {step_label}"), step_style)])),
                folded: Some(Rc::new(vec![(format!("▸ {step_label}"), step_style)])),
                ..Default::default()
            });

            // Step prose card at depth 2 using the comment Frame UI.
            out.extend(walkthrough_box(
                hash(("walkthrough-step-box", &chapter.id, step_i)),
                2,
                &step.comment,
                box_panel,
                options,
                &mut md,
            ));

            // Step diff hunks at depth 2+, with unique ItemIds per (chapter, step, span).
            for span_i in 0..step.spans.len() {
                if let Some(span_items) = by_span.remove(&(chapter_i, step_i, span_i)) {
                    for mut item in span_items {
                        item.depth += 2;
                        item.id = hash(("walkthrough-item", &chapter.id, step_i, span_i, item.id));
                        out.push(item);
                    }
                }
            }
        }
    }

    out
}

/// Draw `text` inside the comment `Frame` box at `depth`, rendering markdown consistently with
/// review thread comments (falling back to wrapped plain text with OSC-8 markdown links when no
/// markdown renderer is configured).
fn walkthrough_box(
    id: ItemId,
    depth: usize,
    text: &str,
    panel: Panel,
    options: &CommentOptions,
    md: &mut MarkdownContext<'_>,
) -> Vec<Item> {
    let frame = Frame::new(panel, &options.decoration);
    let width = frame.text_width;
    let style = options.text;
    let padded = |mut row: Row| -> Row {
        let used: usize = row
            .iter()
            .map(|(span, _)| crate::ui::display_text(span).width())
            .sum();
        row.push((" ".repeat(width.saturating_sub(used)), style));
        row
    };
    let mut items = Vec::new();
    if let Some(top) = frame.top(id, depth) {
        items.push(top);
    }
    let body_rows: Vec<Row> = if let Some(parsed) = md.render(text, width, "comment.md") {
        trim_blank_parsed_lines(&parsed)
            .iter()
            .flat_map(|line| rendered_markdown_rows(line, style, width))
            .map(padded)
            .collect()
    } else {
        let link = style.patch(options.link);
        let mut rows = Vec::new();
        for line in text.lines() {
            for row in wrap(&shown(line), width, width) {
                rows.push(padded(spans(&row, style, link)));
            }
        }
        rows
    };
    for content in body_rows {
        items.push(Item {
            id,
            depth,
            unselectable: true,
            rendered: Some(Rc::new(frame.row(content))),
            ..Default::default()
        });
    }
    if let Some(bottom) = frame.bottom(id, depth) {
        items.push(bottom);
    }
    items
}

/// Short single-line preview of `text`, truncated at a word boundary to at most `max_chars`.
fn truncate_preview(text: &str, max_chars: usize) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    if first.chars().count() <= max_chars {
        return first.to_owned();
    }
    let mut out = String::new();
    for word in first.split_whitespace() {
        let next_len = if out.is_empty() {
            word.chars().count()
        } else {
            out.chars().count() + 1 + word.chars().count()
        };
        if next_len + 1 > max_chars {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out = first.chars().take(max_chars.saturating_sub(1)).collect();
    }
    out.push('…');
    out
}

/// Wrap plain multi-line text to `width` columns per line.
fn wrap_plain(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    for para in text.trim().lines() {
        let trimmed = para.trim();
        if trimmed.is_empty() {
            rows.push(String::new());
            continue;
        }
        let chars: Vec<(char, ())> = trimmed.chars().map(|c| (c, ())).collect();
        for wrapped_row in wrap(&chars, width, width) {
            rows.push(wrapped_row.into_iter().map(|(c, _)| c).collect());
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::{link_at, shown, wrap};

    fn wrapped(text: &str, first: usize, rest: usize) -> Vec<String> {
        let chars: Vec<(char, ())> = text.chars().map(|c| (c, ())).collect();
        wrap(&chars, first, rest)
            .into_iter()
            .map(|row| row.into_iter().map(|(c, _)| c).collect())
            .collect()
    }

    #[test]
    fn wrap_breaks_at_spaces_and_splits_a_word_wider_than_a_row() {
        assert_eq!(wrapped("aa bb cc", 5, 5), ["aa bb", "cc"]);
        assert_eq!(wrapped("aa bb cc", 2, 5), ["aa", "bb cc"]);
        assert_eq!(wrapped("abcdefg", 3, 3), ["abc", "def", "g"]);
        assert_eq!(wrapped("", 3, 3), [""]);
    }

    /// The text shown for a line, with the URL of each run of it that is a link's text.
    fn links(line: &str) -> (String, Vec<(String, &str)>) {
        let shown = shown(line);
        let text = shown.iter().map(|(c, _)| c).collect();
        let links = shown
            .chunk_by(|a, b| a.1 == b.1)
            .filter_map(|run| Some((run.iter().map(|(c, _)| c).collect(), run[0].1?)))
            .collect();
        (text, links)
    }

    #[test]
    fn a_markdown_link_is_shown_as_its_text_with_its_url() {
        assert_eq!(
            links("See [the check](https://e.com/a), here"),
            (
                "See the check, here".to_owned(),
                vec![("the check".to_owned(), "https://e.com/a")]
            )
        );
        assert_eq!(
            links("[`f`](https://e.com/f_(x)) and [`g`](https://e.com/g)"),
            (
                "`f` and `g`".to_owned(),
                vec![
                    ("`f`".to_owned(), "https://e.com/f_(x)"),
                    ("`g`".to_owned(), "https://e.com/g")
                ]
            )
        );
    }

    #[test]
    fn what_is_not_a_markdown_link_is_shown_as_written() {
        for line in [
            "`[text](https://e.com)`",
            "[text](https://e.com \"title\")",
            "[text] (https://e.com)",
            "[](https://e.com)",
            "[text]()",
            "[text](https://e.com",
            "[text",
            "a ` b [text](c",
        ] {
            assert_eq!(links(line), (line.to_owned(), vec![]), "{line}");
        }
        assert_eq!(link_at("[a [b] c](u)"), Some(("a [b] c", "u", 12)));
    }
}
