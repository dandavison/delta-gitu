-- A database at schema version 1, with rows in every table. Never edit it: every later delta
-- must migrate and read it.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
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
INSERT INTO targets VALUES(1,'review','feature','main',NULL,NULL);
INSERT INTO targets VALUES(2,'worktree',NULL,NULL,'',NULL);
INSERT INTO targets VALUES(3,'directory',NULL,NULL,NULL,'/notes');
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
INSERT INTO pr_reviews VALUES(1,0,'6316eb65d062','CI','draft',NULL,0,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','','2026-12-10 20:36:46.250013-05:00');
INSERT INTO pr_reviews VALUES(1,1,'R_1','colleague','submitted','PRR_kwDOAAAB',0,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','Looks good overall.','2026-12-10 09:00:00-05:00');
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
INSERT INTO threads VALUES(1,0,'c00342ce6fb1','line',0,NULL,'lines.txt','new',2,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','["new"]','["keep"]','["keep"]',NULL,NULL,NULL);
INSERT INTO threads VALUES(1,1,'8903629762c4','line',0,NULL,'lines.txt','old',2,NULL,'d5760954ce31f9eb647a7618024d215ad1d0bc80','["old"]','["keep"]','["keep"]',NULL,NULL,NULL);
INSERT INTO threads VALUES(1,2,'6c4d376c4f72','file',0,NULL,'added.txt','new',0,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','[]','[]','[]',NULL,NULL,NULL);
INSERT INTO threads VALUES(1,3,'f173252525de','review',0,NULL,'','new',0,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','[]','[]','[]',NULL,NULL,NULL);
INSERT INTO threads VALUES(2,0,'99501494e3f5','line',0,NULL,'lines.txt','new',1,NULL,NULL,'["keep"]','[]','["new","keep"]',NULL,NULL,NULL);
INSERT INTO threads VALUES(2,1,'00237fff097e','commit',0,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','new',0,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','[]','[]','[]','2030bf1ff9b545fcfb7e7d1baac705de0fb84967','9c9b5ac6b21da263ce19bc1c3ed81bced81ca318','add added.txt');
INSERT INTO threads VALUES(1,4,'PRRC_kwDOAAAC','line',1,'PRRC_kwDOAAAC','lines.txt','new',3,1,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','["keep","new","keep"]','[]','[]',NULL,NULL,NULL);
INSERT INTO threads VALUES(1,5,'c0ffee000002','prbody',0,NULL,'','new',1,NULL,NULL,'["The PR description."]','[]','[]',NULL,NULL,NULL);
INSERT INTO threads VALUES(1,6,'c0ffee000004','walkthrough',0,NULL,'0aa7fe478d83','new',0,NULL,NULL,'[]','[]','[]',NULL,NULL,NULL);
INSERT INTO threads VALUES(3,0,'c0ffee000009','line',0,NULL,'notes.md','new',2,NULL,NULL,'["hello"]','["# Notes"]','[]',NULL,NULL,NULL);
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
INSERT INTO comments VALUES(1,'c00342ce6fb1',0,'c796fd83d50f','6316eb65d062','CI',NULL,NULL,'A draft comment on a line.','2026-12-10 20:36:46.250013-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'c00342ce6fb1',1,'7d7a79dcda57',NULL,'CI','bot','%3','An agent''s local-only reply.','2026-12-10 20:36:46.258677-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'c00342ce6fb1',2,'03364751ac46',NULL,'CI','bot',NULL,'An agent''s progress.','2026-12-10 20:36:46.262365-05:00',NULL,NULL,NULL,1);
INSERT INTO comments VALUES(1,'8903629762c4',0,'18df1e193a05','6316eb65d062','CI',NULL,NULL,'On an old line.','2026-12-10 20:36:46.266953-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'6c4d376c4f72',0,'0a416b2d9df6','6316eb65d062','CI',NULL,NULL,'On a whole file.','2026-12-10 20:36:46.271223-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'f173252525de',0,'3a507b7767d3',NULL,'CI',NULL,NULL,'On the whole review.','2026-12-10 20:36:46.275016-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(2,'99501494e3f5',0,'ab37faa76b35',NULL,'CI',NULL,NULL,'On a working-tree line.','2026-12-10 20:36:46.282950-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(2,'00237fff097e',0,'5a5851ab4a3b',NULL,'CI',NULL,NULL,'On a commit.','2026-12-10 20:36:46.294317-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'PRRC_kwDOAAAC',0,'PRRC_kwDOAAAC','R_1','colleague',NULL,NULL,'Why three lines?','2026-12-10 09:00:00-05:00','PRRC_kwDOAAAC','https://github.com/o/r/pull/7#discussion_r2',NULL,0);
INSERT INTO comments VALUES(1,'PRRC_kwDOAAAC',1,'c0ffee000001','6316eb65d062','CI',NULL,NULL,'A draft reply that a sync began posting.','2026-12-10 10:00:00-05:00',NULL,NULL,'2026-12-10 10:05:00-05:00',0);
INSERT INTO comments VALUES(1,'c0ffee000002',0,'c0ffee000003',NULL,'CI',NULL,NULL,'On the description.','2026-12-10 11:00:00-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(1,'c0ffee000004',0,'c0ffee000005',NULL,'CI',NULL,NULL,'On the walkthrough.','2026-12-10 11:30:00-05:00',NULL,NULL,NULL,0);
INSERT INTO comments VALUES(3,'c0ffee000009',0,'c0ffee00000a',NULL,'CI',NULL,NULL,'Outside git.','2026-12-10 14:00:00-05:00',NULL,NULL,NULL,0);
CREATE TABLE viewed (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  reviewer TEXT NOT NULL,
  path TEXT NOT NULL,
  blob TEXT NOT NULL,
  PRIMARY KEY (target_id, reviewer, path)
) STRICT;
INSERT INTO viewed VALUES(1,'CI','added.txt','d81cc0710eb6cf9efd5b920a8453e1e07157b6cd');
INSERT INTO viewed VALUES(1,'colleague','lines.txt','');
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
INSERT INTO messages VALUES(1,0,'c0ffee000006',NULL,'Write a walkthrough.','bot','walkthrough','2030bf1ff9b545fcfb7e7d1baac705de0fb84967','d5760954ce31f9eb647a7618024d215ad1d0bc80','2026-12-10 12:00:00-05:00','2026-12-10 12:00:01-05:00','2026-12-10 12:10:00-05:00','Reading the diff.','Done: one chapter.','bot','2026-12-10 12:09:00-05:00');
INSERT INTO messages VALUES(1,1,'c0ffee000007','c00342ce6fb1','Is this right?',NULL,NULL,'2030bf1ff9b545fcfb7e7d1baac705de0fb84967','d5760954ce31f9eb647a7618024d215ad1d0bc80','2026-12-10 12:30:00-05:00',NULL,NULL,NULL,NULL,NULL,NULL);
INSERT INTO messages VALUES(2,0,'c0ffee000008','99501494e3f5','Explain this line.',NULL,NULL,NULL,NULL,'2026-12-10 13:00:00-05:00','2026-12-10 13:00:01-05:00',NULL,NULL,NULL,NULL,NULL);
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
INSERT INTO walkthroughs VALUES(1,0,'0aa7fe478d83','d5760954ce31f9eb647a7618024d215ad1d0bc80','2030bf1ff9b545fcfb7e7d1baac705de0fb84967','Replaces old with new and adds added.txt.','bot','2026-12-10 20:36:46.280521-05:00');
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
INSERT INTO walkthrough_steps VALUES(1,'0aa7fe478d83',0,'Add added.txt','The new file.','low');
INSERT INTO walkthrough_steps VALUES(1,'0aa7fe478d83',1,NULL,'The changed line.','high');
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
INSERT INTO walkthrough_spans VALUES(1,'0aa7fe478d83',0,0,'added.txt',NULL,NULL,NULL,NULL,3,3);
INSERT INTO walkthrough_spans VALUES(1,'0aa7fe478d83',1,0,'lines.txt',2,2,2,2,1,2);
CREATE TABLE walkthrough_viewed (
  target_id INTEGER NOT NULL REFERENCES targets ON DELETE CASCADE,
  reviewer TEXT NOT NULL,
  span TEXT NOT NULL,
  PRIMARY KEY (target_id, reviewer, span)
) STRICT;
INSERT INTO walkthrough_viewed VALUES(1,'CI','0aa7fe478d83:0:0');
CREATE TABLE github_prs (
  target_id INTEGER PRIMARY KEY REFERENCES targets ON DELETE CASCADE,
  number INTEGER NOT NULL,
  url TEXT NOT NULL,
  state TEXT,
  -- JSON: the rest of what GitHub last said of the PR.
  described TEXT
) STRICT;
INSERT INTO github_prs VALUES(1,7,'https://github.com/o/r/pull/7','OPEN','{"id":"PR_kwDOAAAD","base_ref":"main","base_oid":"d5760954ce31f9eb647a7618024d215ad1d0bc80","head_oid":"2030bf1ff9b545fcfb7e7d1baac705de0fb84967","commits":2,"is_draft":true,"checks":"SUCCESS","mergeable":"MERGEABLE","review_decision":"REVIEW_REQUIRED","title":"Feature","body":"The PR description."}');
CREATE TABLE github_viewed (
  target_id INTEGER PRIMARY KEY REFERENCES targets ON DELETE CASCADE,
  files TEXT NOT NULL
) STRICT;
INSERT INTO github_viewed VALUES(1,'{"added.txt":"viewed","lines.txt":"dismissed"}');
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
INSERT INTO github_reactions VALUES(1,'PRRC_kwDOAAAC',0,0,'+1',3,'[{"login":"me","url":"https://github.com/me"},{"login":"you","url":"https://github.com/you"}]');
INSERT INTO github_reactions VALUES(1,'PRRC_kwDOAAAC',0,1,'eyes',1,'[{"login":"me","url":"https://github.com/me"}]');
ANALYZE sqlite_schema;
INSERT INTO sqlite_stat1 VALUES('targets','directory_targets','0 0');
INSERT INTO sqlite_stat1 VALUES('targets','worktree_targets','0 0');
INSERT INTO sqlite_stat1 VALUES('targets','review_targets','1 1 1');
INSERT INTO sqlite_stat1 VALUES('targets',NULL,'1');
INSERT INTO sqlite_stat1 VALUES('comments','sqlite_autoindex_comments_1','1 1 1 1');
INSERT INTO sqlite_stat1 VALUES('pr_reviews','one_draft','1 1');
INSERT INTO sqlite_stat1 VALUES('pr_reviews','sqlite_autoindex_pr_reviews_2','1 1 1');
INSERT INTO sqlite_stat1 VALUES('pr_reviews','sqlite_autoindex_pr_reviews_1','1 1 1');
INSERT INTO sqlite_stat1 VALUES('threads','sqlite_autoindex_threads_2','1 1 1');
INSERT INTO sqlite_stat1 VALUES('threads','sqlite_autoindex_threads_1','1 1 1');
INSERT INTO sqlite_stat1 VALUES('walkthrough_steps','sqlite_autoindex_walkthrough_steps_1','2 2 2 1');
INSERT INTO sqlite_stat1 VALUES('walkthroughs','sqlite_autoindex_walkthroughs_2','1 1 1');
INSERT INTO sqlite_stat1 VALUES('walkthroughs','sqlite_autoindex_walkthroughs_1','1 1 1');
INSERT INTO sqlite_stat1 VALUES('walkthrough_spans','sqlite_autoindex_walkthrough_spans_1','2 2 2 1 1');
ANALYZE sqlite_schema;
CREATE UNIQUE INDEX review_targets ON targets (head, base) WHERE kind = 'review';
CREATE UNIQUE INDEX worktree_targets ON targets (worktree) WHERE kind = 'worktree';
CREATE UNIQUE INDEX directory_targets ON targets (dir) WHERE kind = 'directory';
CREATE UNIQUE INDEX one_draft ON pr_reviews (target_id) WHERE state = 'draft';
COMMIT;
PRAGMA user_version = 1;
