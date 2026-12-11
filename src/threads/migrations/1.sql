-- What threads and messages belong to: a branch review, a worktree of this repository, or a
-- directory outside git.
CREATE TABLE targets (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('review', 'worktree', 'directory')),
  -- A review: the branch `head` into the branch `base`.
  head TEXT,
  base TEXT,
  -- A worktree: git's id for it, the name of its directory under `.git/worktrees/`, or '' for
  -- the main worktree.
  worktree TEXT,
  -- A directory: its canonical path.
  dir TEXT,
  CHECK ((kind = 'review') = (head IS NOT NULL AND base IS NOT NULL)),
  CHECK ((kind = 'worktree') = (worktree IS NOT NULL)),
  CHECK ((kind = 'directory') = (dir IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX review_targets ON targets (head, base) WHERE kind = 'review';
CREATE UNIQUE INDEX worktree_targets ON targets (worktree) WHERE kind = 'worktree';
CREATE UNIQUE INDEX directory_targets ON targets (dir) WHERE kind = 'directory';

-- One author's comments on a PR: the user's local draft, or a copy of a review on GitHub.
CREATE TABLE pr_reviews (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  position INTEGER NOT NULL,
  id TEXT NOT NULL,
  author TEXT NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('draft', 'pending', 'submitted', 'dismissed')),
  github_id TEXT,
  mine INTEGER NOT NULL CHECK (mine IN (0, 1)),
  -- The commit the PR's head was at when the review was started.
  head TEXT NOT NULL,
  body TEXT NOT NULL,
  created_at TEXT NOT NULL,
  PRIMARY KEY (target_id, position),
  UNIQUE (target_id, id)
) STRICT;
CREATE UNIQUE INDEX one_draft ON pr_reviews (target_id) WHERE state = 'draft';

CREATE TABLE threads (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  position INTEGER NOT NULL,
  id TEXT NOT NULL,
  subject TEXT NOT NULL
    CHECK (subject IN ('line', 'file', 'review', 'walkthrough', 'prbody', 'commit')),
  resolved INTEGER NOT NULL CHECK (resolved IN (0, 1)),
  -- The GitHub id of the thread's first comment, once it is on GitHub.
  github_id TEXT,
  -- The anchor: the line, with its text and the lines around it.
  path TEXT NOT NULL,
  side TEXT NOT NULL CHECK (side IN ('old', 'new')),
  line INTEGER NOT NULL,
  start_line INTEGER,
  -- The commit the line is in: none for a thread on a working-tree file.
  anchor_commit TEXT,
  -- JSON arrays of lines.
  line_text TEXT NOT NULL,
  lines_before TEXT NOT NULL,
  lines_after TEXT NOT NULL,
  -- For a thread on a commit, what finds the commit again after a rebase, reword or amend.
  commit_oid TEXT,
  commit_patch_id TEXT,
  commit_subject TEXT,
  CHECK ((commit_oid IS NULL) = (commit_patch_id IS NULL)),
  CHECK ((commit_oid IS NULL) = (commit_subject IS NULL)),
  PRIMARY KEY (target_id, position),
  UNIQUE (target_id, id)
) STRICT;

CREATE TABLE comments (
  target_id INTEGER NOT NULL,
  thread_id TEXT NOT NULL,
  position INTEGER NOT NULL,
  id TEXT NOT NULL,
  -- The PR review the comment is in: none for a local-only comment.
  pr_review_id TEXT,
  author TEXT NOT NULL,
  agent TEXT,
  session TEXT,
  body TEXT NOT NULL,
  created_at TEXT NOT NULL,
  github_id TEXT,
  url TEXT,
  -- For a draft comment, when an attempt to post it began that may not have finished.
  posting_since TEXT,
  -- Whether it is an agent's progress, which the agent's reply replaces.
  unfinished INTEGER NOT NULL CHECK (unfinished IN (0, 1)),
  PRIMARY KEY (target_id, thread_id, position),
  FOREIGN KEY (target_id, thread_id) REFERENCES threads (target_id, id) ON DELETE CASCADE
) STRICT;

-- Each reviewer's ticked files: what the file was at the PR's head when ticked.
CREATE TABLE viewed (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  reviewer TEXT NOT NULL,
  path TEXT NOT NULL,
  blob TEXT NOT NULL,
  PRIMARY KEY (target_id, reviewer, path)
) STRICT;

-- Messages from the user to agents.
CREATE TABLE messages (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  position INTEGER NOT NULL,
  id TEXT NOT NULL,
  -- The thread the message is about: none for the whole target.
  thread_id TEXT,
  body TEXT NOT NULL,
  to_agent TEXT,
  label TEXT,
  -- For a review, the commits its diff was of when the message was sent.
  head_commit TEXT,
  merge_base TEXT,
  created_at TEXT NOT NULL,
  delivered_at TEXT,
  done_at TEXT,
  progress TEXT,
  -- An agent's answer to a message about the whole target.
  answer_body TEXT,
  answer_agent TEXT,
  answered_at TEXT,
  CHECK ((answer_body IS NULL) = (answered_at IS NULL)),
  PRIMARY KEY (target_id, position)
) STRICT;

CREATE TABLE walkthroughs (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  position INTEGER NOT NULL,
  id TEXT NOT NULL,
  from_oid TEXT NOT NULL,
  to_oid TEXT NOT NULL,
  summary TEXT NOT NULL,
  agent TEXT,
  created_at TEXT NOT NULL,
  PRIMARY KEY (target_id, position),
  UNIQUE (target_id, id)
) STRICT;

CREATE TABLE walkthrough_steps (
  target_id INTEGER NOT NULL,
  walkthrough_id TEXT NOT NULL,
  position INTEGER NOT NULL,
  title TEXT,
  comment TEXT NOT NULL,
  attention TEXT NOT NULL CHECK (attention IN ('high', 'normal', 'low')),
  PRIMARY KEY (target_id, walkthrough_id, position),
  FOREIGN KEY (target_id, walkthrough_id) REFERENCES walkthroughs (target_id, id)
    ON DELETE CASCADE
) STRICT;

CREATE TABLE walkthrough_spans (
  target_id INTEGER NOT NULL,
  walkthrough_id TEXT NOT NULL,
  step INTEGER NOT NULL,
  position INTEGER NOT NULL,
  path TEXT NOT NULL,
  old_start INTEGER,
  old_end INTEGER,
  new_start INTEGER,
  new_end INTEGER,
  context_before INTEGER NOT NULL,
  context_after INTEGER NOT NULL,
  CHECK ((old_start IS NULL) = (old_end IS NULL)),
  CHECK ((new_start IS NULL) = (new_end IS NULL)),
  PRIMARY KEY (target_id, walkthrough_id, step, position),
  FOREIGN KEY (target_id, walkthrough_id, step)
    REFERENCES walkthrough_steps (target_id, walkthrough_id, position) ON DELETE CASCADE
) STRICT;

-- Each reviewer's ticked walkthrough spans, as `<walkthrough id>:<step>:<span>`.
CREATE TABLE walkthrough_viewed (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  reviewer TEXT NOT NULL,
  span TEXT NOT NULL,
  PRIMARY KEY (target_id, reviewer, span)
) STRICT;

-- What GitHub last said. A migration may empty these tables, and delta then asks GitHub again.

-- The GitHub PR a review is linked to.
CREATE TABLE github_prs (
  target_id INTEGER PRIMARY KEY REFERENCES targets ON DELETE CASCADE,
  number INTEGER NOT NULL,
  url TEXT NOT NULL,
  state TEXT,
  -- JSON: the rest of what GitHub last said of the PR.
  described TEXT
) STRICT;

-- The linked PR's Viewed checkboxes, as last fetched. JSON: path to state.
CREATE TABLE github_viewed (
  target_id INTEGER PRIMARY KEY REFERENCES targets ON DELETE CASCADE,
  files TEXT NOT NULL
) STRICT;

CREATE TABLE github_reactions (
  target_id INTEGER NOT NULL,
  thread_id TEXT NOT NULL,
  comment_position INTEGER NOT NULL,
  position INTEGER NOT NULL,
  emoji TEXT NOT NULL,
  count INTEGER NOT NULL,
  -- JSON: who reacted, as many as GitHub gave.
  people TEXT NOT NULL,
  PRIMARY KEY (target_id, thread_id, comment_position, position),
  FOREIGN KEY (target_id, thread_id, comment_position)
    REFERENCES comments (target_id, thread_id, position) ON DELETE CASCADE
) STRICT;
