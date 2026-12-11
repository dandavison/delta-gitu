-- What users wrote in a database at schema version 1, as a JSON object for each row: each thread,
-- comment, message, walkthrough and walkthrough step. Written for schema version 1 and never
-- edited: every later delta must read all of it unchanged after migrating.
SELECT json_object(
  'thread', threads.id, 'kind', targets.kind, 'head', targets.head, 'base', targets.base,
  'worktree', targets.worktree, 'dir', targets.dir, 'subject', threads.subject,
  'path', threads.path, 'side', threads.side, 'line', threads.line)
FROM threads JOIN targets ON targets.id = threads.target_id
UNION ALL
SELECT json_object(
  'comment', id, 'thread', thread_id, 'author', author, 'agent', agent, 'body', body,
  'created_at', created_at)
FROM comments
UNION ALL
SELECT json_object('message', id, 'thread', thread_id, 'body', body, 'created_at', created_at)
FROM messages
UNION ALL
SELECT json_object('walkthrough', id, 'summary', summary, 'agent', agent)
FROM walkthroughs
UNION ALL
SELECT json_object(
  'walkthrough', walkthrough_id, 'step', position, 'title', title, 'comment', comment)
FROM walkthrough_steps
