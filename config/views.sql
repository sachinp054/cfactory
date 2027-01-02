-- The tables, then one query for each list the screen shows. Each part starts at its "view:" line.

-- view: base
-- What the loader fills in, one row for each file or line.
CREATE TABLE projects(project TEXT, name TEXT);
CREATE TABLE workflows(workflow TEXT);
CREATE TABLE updates(workflow TEXT, ts INTEGER);
CREATE TABLE tools(tool TEXT, state TEXT, makes TEXT, limits TEXT, speed TEXT);
CREATE TABLE orders(project TEXT, id TEXT, state TEXT);
CREATE TABLE steps(project TEXT, id TEXT, position INTEGER, step TEXT, title TEXT);
CREATE TABLE events(project TEXT, id TEXT, seq INTEGER, data TEXT);
-- task is the small task a call was for; at is when the call began.
CREATE TABLE logs(project TEXT, id TEXT, step TEXT, call INTEGER, seq INTEGER, data TEXT, task INTEGER, at INTEGER);

-- One row for each reply of a tool that says what it cost, picked out once as its log is read.
CREATE TABLE calls(project TEXT, id TEXT, step TEXT, call INTEGER, cost, model TEXT);
CREATE TRIGGER priced AFTER INSERT ON logs WHEN new.data ->> 'type' = 'result' BEGIN
  INSERT INTO calls VALUES (new.project, new.id, new.step, new.call, new.data ->> 'total_cost_usd',
    (SELECT key FROM json_each(new.data, '$.modelUsage') ORDER BY value ->> 'costUSD' DESC LIMIT 1));
END;
CREATE INDEX events_of ON events(project, id, seq);
CREATE INDEX logs_of ON logs(project, id);
CREATE INDEX steps_of ON steps(project, id);
CREATE INDEX calls_of ON calls(project, id, step, call);

-- The picture beside each state.
CREATE VIEW badge(state, mark) AS VALUES
  ('delivered', '✅'), ('done', '✅'), ('answered', '💬'), ('running', '🔄'), ('trying again', '🔁'), ('queued', '⏳'),
  ('waiting for you', '✋'), ('failed', '❌'), ('sent back', '🔁'), ('did not pass', '🔁'), ('gave way', '⚠'), ('cut off', '⚡'), ('interrupted', '⚡'), ('paused', '💤'), ('stopped', '🛑'),
  ('not started', '⚪');

-- What every view builds on.
CREATE VIEW event AS
SELECT project, id, seq,
       unixepoch(data ->> 'ts') AS at, data ->> 'event' AS event, data ->> 'step' AS step,
       data ->> 'outcome' AS outcome, data ->> 'reason' AS reason, data ->> 'workflow' AS workflow,
       data ->> 'description' AS description, data ->> 'loop' AS loop, data ->> 'next' AS next,
       data ->> 'by' AS by, data ->> 'choices' AS choices,
       data ->> 'summary' AS summary, data ->> 'after_failure' AS after_failure
FROM events;

-- One row for each time a step was started: which try it was and how long it ran.
CREATE VIEW tries AS
WITH following AS (
  SELECT *, lead(event) OVER w AS then_event, lead(at) OVER w AS then_at
  FROM event WHERE event NOT IN ('reply.invalid', 'tasks.planned') AND event NOT GLOB 'task.*' AND event NOT GLOB 'tool.*'
  WINDOW w AS (PARTITION BY project, id ORDER BY seq))
SELECT f.project, f.id, f.seq, f.step, f.then_event AS ended,
       row_number() OVER (PARTITION BY f.project, f.id, f.step ORDER BY f.seq) AS n,
       CASE WHEN f.then_event IN ('order.queued', 'order.resumed') THEN 0  -- it was interrupted
            WHEN f.then_event IS NOT NULL THEN f.then_at - f.at
            WHEN o.state = 'running' THEN unixepoch() - f.at
            ELSE 0 END AS seconds
FROM following f JOIN orders o USING (project, id)
WHERE f.event = 'step.started';

-- One row for each order, deleted ones too.
CREATE VIEW facts AS
WITH gathered AS (
  SELECT o.project, p.name AS project_name, o.id, o.state, o.state = 'deleted' AS deleted,
    (SELECT workflow FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND workflow IS NOT NULL ORDER BY seq LIMIT 1) AS workflow,
    (SELECT description FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND description IS NOT NULL ORDER BY seq LIMIT 1) AS description,
    (SELECT event FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND event GLOB 'order.*' ORDER BY seq DESC LIMIT 1) AS last_order,
    (SELECT event FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND (event GLOB 'approval.*' OR event GLOB 'step.*') ORDER BY seq DESC LIMIT 1) AS last_step,
    (SELECT coalesce(sum(seconds), 0) FROM tries t WHERE (t.project, t.id) = (o.project, o.id)) AS seconds,
    (SELECT sum(cost) FROM calls c WHERE (c.project, c.id) = (o.project, o.id)) AS cost,
    (SELECT count(*) FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND event = 'order.completed') > 0 AS delivered,
    (SELECT count(*) FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND event = 'order.queued' AND by = 'you') AS stepped_in,
    (SELECT count(*) FROM event e WHERE (e.project, e.id) = (o.project, o.id) AND (event = 'step.failed' OR loop = 1 OR (event = 'order.queued' AND by IS NOT NULL))) > 0 AS rework,
    (SELECT max(at) FROM event e WHERE (e.project, e.id) = (o.project, o.id)) AS last_at
  FROM orders o JOIN projects p USING (project))
SELECT *,
  CASE WHEN state = 'completed' THEN 'delivered'
       WHEN state = 'paused' AND last_step = 'approval.waiting' THEN 'waiting for you'
       ELSE state END AS status,
  last_order IN ('order.completed', 'order.failed', 'order.stopped') AS ended,
  -- Its first words, up to where the details begin.
  substr(trim(substr(ltrim(description), 1, min(instr(ltrim(description) || ', ', ', '), instr(ltrim(description) || '. ', '. '),
    instr(ltrim(description) || ': ', ': '), instr(ltrim(description) || char(10), char(10))) - 1)), 1, 80) AS title,
  printf('%d:%02d:%02d', seconds / 3600, seconds % 3600 / 60, seconds % 60) AS time
FROM gathered;

-- The tasks of each order's latest list: where each stands, under the step that works through them.
CREATE VIEW task AS
WITH planned AS (SELECT project, id, max(seq) AS since FROM events WHERE data ->> 'event' = 'tasks.planned' GROUP BY project, id),
listed AS (
  SELECT p.project, p.id, p.since, e.data ->> 'for' AS step, t.key + 1 AS n,
         t.value ->> 'title' AS title, coalesce(t.value ->> 'level', 'local') AS level
  FROM planned p JOIN events e ON (e.project, e.id, e.seq) = (p.project, p.id, p.since), json_each(e.data, '$.tasks') t),
moved AS (
  SELECT l.project, l.id, l.n, e.seq, e.data, unixepoch(e.data ->> 'ts') AS at, e.data ->> 'event' AS event
  FROM listed l JOIN events e USING (project, id)
  WHERE e.seq > l.since AND e.data ->> 'event' GLOB 'task.*' AND e.data ->> 'task' = l.n),
last AS (SELECT *, max(seq) FROM moved GROUP BY project, id, n),
begun AS (SELECT project, id, n, at, max(seq) FROM moved WHERE event = 'task.started' GROUP BY project, id, n),
-- The latest try that says which tool and model it used.
spoke AS (SELECT project, id, n, data, max(seq) FROM moved WHERE data ->> 'tool' IS NOT NULL GROUP BY project, id, n)
SELECT l.project, l.id, l.step, l.n,
  -- Planners often number them too.
  iif(ltrim(l.title, '0') GLOB l.n || ' *', substr(ltrim(l.title, '0'), length(l.n) + 2), l.title) AS title, l.level,
  CASE e.event WHEN 'task.done' THEN 'done' WHEN 'task.failed' THEN 'failed'
               WHEN 'task.started' THEN iif(o.state = 'running', 'running', 'cut off')
               WHEN 'task.retry' THEN iif(o.state = 'running', 'trying again', 'cut off')
               ELSE 'not started' END AS state,
  CASE WHEN e.event IN ('task.done', 'task.failed') THEN e.at - b.at
       WHEN o.state = 'running' THEN unixepoch() - b.at END AS seconds,
  trim(coalesce(s.data ->> 'tool', '') || ' ' || coalesce(s.data ->> 'model', '')) AS used,
  CASE e.event WHEN 'task.done' THEN iif(e.data ->> 'checked', 'check passed: ', 'not checked: ') || (e.data ->> 'summary')
               WHEN 'task.retry' THEN e.data ->> 'reason'
               WHEN 'task.failed' THEN e.data ->> 'reason' END AS detail
FROM listed l
JOIN orders o USING (project, id)
LEFT JOIN last e USING (project, id, n)
LEFT JOIN begun b USING (project, id, n)
LEFT JOIN spoke s USING (project, id, n);

-- view: home
-- The start screen: a line of totals, and what needs you. Inside a project, only its own.
WITH mine AS (SELECT * FROM facts WHERE :project IS NULL OR project = :project),
counted AS (
  SELECT (SELECT count(*) FROM projects) AS projects,
         (SELECT count(*) FROM mine WHERE delivered) AS delivered,
         (SELECT count(*) FROM mine WHERE status = 'waiting for you') AS waiting,
         (SELECT count(*) FROM mine WHERE status IN ('failed', 'interrupted')) AS failed)
SELECT iif(:project IS NULL, projects || iif(projects = 1, ' project', ' projects'),
           coalesce((SELECT name FROM projects WHERE project = :project),
             replace(:project, rtrim(:project, replace(:project, '/', '')), ''))) -- the folder's own name
         || ' · ' || delivered || iif(delivered = 1, ' order', ' orders') || ' delivered' AS summary,
       concat_ws(', ',
         iif(waiting > 0, waiting || iif(waiting = 1, ' order', ' orders') || ' waiting for you', NULL),
         iif(failed > 0, failed || iif(failed = 1, ' order', ' orders') || ' failed', NULL)) AS notice,
       :project AS _project
FROM counted;

-- view: models
-- Which model does better at each step. A try is sent back when it fails or a later step loops back to it.
WITH judged AS (
  SELECT f.workflow, coalesce(nullif(s.title, ''), t.step) AS step, t.seconds,
    (SELECT model FROM calls c WHERE (c.project, c.id, c.step) = (t.project, t.id, t.step) AND c.call <= t.n ORDER BY c.call DESC LIMIT 1) AS model,
    (SELECT cost FROM calls c WHERE (c.project, c.id, c.step) = (t.project, t.id, t.step) AND c.call <= t.n ORDER BY c.call DESC LIMIT 1) AS cost,
    t.ended = 'step.failed' OR EXISTS (
      SELECT 1 FROM event e WHERE (e.project, e.id) = (t.project, t.id) AND e.loop = 1 AND e.next = t.step AND e.seq > t.seq
        AND e.seq < coalesce((SELECT min(seq) FROM tries u WHERE (u.project, u.id, u.step) = (t.project, t.id, t.step) AND u.seq > t.seq), 1e18)) AS sent_back
  FROM tries t
  JOIN facts f USING (project, id)
  LEFT JOIN steps s ON (s.project, s.id, s.step) = (t.project, t.id, t.step))
SELECT workflow AS "workflow", step AS "step", model AS "model", count(*) AS "tries",
       iif(count(*) < 5, 'not enough data', printf('%.0f%%', 100.0 * sum(NOT sent_back) / count(*))) AS "not sent back",
       printf('%.0f s', avg(seconds)) AS "average time",
       printf('$%.4f', avg(cost)) AS "average cost (list price)"
FROM judged WHERE model IS NOT NULL
GROUP BY workflow, step, model
ORDER BY workflow, step, model;

-- view: monitor
-- What happened and what each agent did, in words: the whole order, or one step or task of it. Newest last.
WITH here AS (
  SELECT seq, unixepoch(data ->> 'ts') AS at, data ->> 'event' AS event, data ->> 'step' AS step, data ->> 'task' AS task, data
  FROM events WHERE project = :project AND id = :order),
named AS (SELECT step, coalesce(nullif(title, ''), step) AS title FROM steps WHERE project = :project AND id = :order),
-- What was said and done in each log, one row for each thing.
piece AS (
  SELECT l.step, l.task, l.call, l.at, l.seq, l.data, l.data ->> 'type' AS type, c.key AS part, c.value AS c,
         iif(l.data ->> 'type' = 'item.completed', l.data -> '$.item', NULL) AS item
  FROM logs l LEFT JOIN json_each(iif(json_type(l.data, '$.message.content') = 'array', l.data -> '$.message.content', '[]')) c
  WHERE l.project = :project AND l.id = :order
    AND (:step IS NULL OR l.step = :step) AND (:task IS NULL OR coalesce(l.task, 0) = CAST(:task AS INTEGER))),
used AS (SELECT step, call, c ->> 'id' AS use, c ->> 'name' AS name FROM piece WHERE c ->> 'type' = 'tool_use'),
told AS (
  SELECT *,
    c ->> 'type' AS kind,
    CASE WHEN type = 'assistant' THEN c ->> 'text'
         WHEN type = 'output' THEN data ->> 'text'
         WHEN item ->> 'type' = 'agent_message' THEN item ->> 'text' END AS text,
    CASE WHEN type = 'assistant' THEN c ->> 'thinking' WHEN item ->> 'type' = 'reasoning' THEN item ->> 'text' END AS thought,
    CASE WHEN type = 'user' THEN iif(json_type(c, '$.content') = 'array', c ->> '$.content[0].text', c ->> '$.content') END AS back
  FROM piece),
done AS (
  SELECT step, call, at, seq, part,
    CASE
      WHEN type = 'silent' THEN '⏳ nothing written: still working, or cut short before it could save'
      WHEN type = 'result' THEN '🏁 finished in ' || ((data ->> 'duration_ms') / 60000) || 'm ' || ((data ->> 'duration_ms') / 1000 % 60) || 's · '
                                || coalesce(data ->> '$.usage.output_tokens', '?') || ' tokens written'
      WHEN thought != '' THEN '💭 ' || substr(replace(thought, char(10), ' '), 1, 200)
                              || iif(length(thought) > 200, ' … (' || length(thought) || ' characters of thinking)', '')
      -- What was said as the reply's last word is shown once, from the reply itself.
      WHEN item ->> 'phase' = 'final_answer' THEN NULL
      -- Its closing line of JSON says what the line that ends the step or task says again.
      WHEN text IS NOT NULL AND instr(text, '{"outcome"') > 0 AND json_valid(substr(text, instr(text, '{"outcome"')))
           AND EXISTS (SELECT 1 FROM here WHERE data ->> 'summary' = (substr(text, instr(text, '{"outcome"')) ->> 'summary')) THEN
        rtrim(substr(text, 1, instr(text, '{"outcome"') - 1), char(10) || ' `json')
      -- Otherwise it is said in words.
      WHEN text IS NOT NULL AND instr(text, '{"outcome"') > 0 AND json_valid(substr(text, instr(text, '{"outcome"'))) THEN
        rtrim(substr(text, 1, instr(text, '{"outcome"') - 1), char(10) || ' `json')
        || iif(instr(text, '{"outcome"') > 1, char(10), '')
        || '🏁 ' || (substr(text, instr(text, '{"outcome"')) ->> 'outcome') || ': ' || coalesce(substr(text, instr(text, '{"outcome"')) ->> 'summary', '')
      -- What Claude Code says about itself on starting a local model.
      WHEN type = 'output' AND (text GLOB '*claude.ai connectors are disabled*' OR text GLOB '[[]claude-code:*') THEN NULL
      WHEN type = 'output' THEN text
      WHEN text != '' THEN '💬 ' || text
      WHEN kind = 'tool_use' THEN CASE c ->> 'name'
        WHEN 'Bash' THEN '💻 $ ' || (c ->> '$.input.command')
        WHEN 'Read' THEN '📖 read ' || (c ->> '$.input.file_path')
        WHEN 'Write' THEN '📝 write ' || (c ->> '$.input.file_path')
        WHEN 'Edit' THEN '📝 change ' || (c ->> '$.input.file_path')
        WHEN 'WebSearch' THEN '🌐 search the web: ' || (c ->> '$.input.query')
        ELSE '🔧 ' || (c ->> 'name') || ' ' || coalesce(c ->> '$.input.pattern', c ->> '$.input.file_path', c ->> '$.input.url', '') END
      -- Of what came back, only failures and the end of what a command printed.
      WHEN type = 'user' AND c ->> 'is_error' THEN iif(back LIKE '%operation not permitted%', '   🚧 blocked: ', '   ✗ ') || substr(back, 1, 400)
      WHEN type = 'user' AND back != '' AND EXISTS (SELECT 1 FROM used u WHERE u.step = told.step AND u.call = told.call
                                                    AND u.use = c ->> 'tool_use_id' AND u.name = 'Bash') THEN '   ↳ ' || substr(back, -300)
      WHEN item ->> 'type' = 'command_execution' THEN
        '💻 $ ' || replace(item ->> 'command', '/bin/zsh -lc ', '')
        || iif(item ->> 'aggregated_output' != '' OR item ->> 'exit_code' != 0,
               char(10) || CASE WHEN item ->> 'exit_code' = 0 THEN '   ↳ ' WHEN item ->> 'aggregated_output' LIKE '%operation not permitted%' THEN '   🚧 blocked: ' ELSE '   ✗ ' END || substr(rtrim(item ->> 'aggregated_output', char(10)), -300), '')
      WHEN item ->> 'type' = 'file_change' THEN
        '📝 change ' || (SELECT group_concat(value ->> 'path', ', ') FROM json_each(item, '$.changes'))
      WHEN item ->> 'type' = 'web_search' THEN '🌐 search the web: ' || (item ->> 'query')
      WHEN item ->> 'type' = 'error' THEN '✗ ' || (item ->> 'message')
    END AS line
  FROM told),
said AS (
  SELECT seq AS at_seq, 0 AS part,
    CASE event
      WHEN 'order.queued' THEN '📥 order queued'
      WHEN 'order.started' THEN '▶ order started'
      WHEN 'order.resumed' THEN '▶ order resumed' || coalesce(' with advice: ' || (data ->> 'advice'), '')
      WHEN 'order.completed' THEN '✅ order delivered'
      WHEN 'order.failed' THEN '❌ order failed: ' || (data ->> 'reason')
      WHEN 'order.paused' THEN '💤 order paused' || coalesce(': ' || (data ->> 'reason'), '')
      WHEN 'order.stopped' THEN '🛑 order stopped'
      WHEN 'step.started' THEN '━━ ' || title || ' ━━'
      WHEN 'step.done' THEN '✅ ' || title || ' done: ' || coalesce(data ->> 'summary', data ->> 'outcome', '')
      WHEN 'step.failed' THEN '❌ ' || title || ' failed: ' || (data ->> 'reason')
      WHEN 'tasks.planned' THEN '📝 ' || json_array_length(data, '$.tasks') || ' tasks listed'
      WHEN 'task.started' THEN '── task ' || task || ': ' || (data ->> 'title') || ' (' || (data ->> 'level') || ') ──'
      WHEN 'task.retry' THEN '🔁 did not pass' || coalesce(' (' || (data ->> 'tool') || ' ' || (data ->> 'model') || ')', '') || ': ' || (data ->> 'reason')
      WHEN 'task.done' THEN '✅ task done' || coalesce(' by ' || (data ->> 'tool') || ' ' || (data ->> 'model'), '') || ': ' || (data ->> 'summary')
      WHEN 'task.failed' THEN '❌ task failed: ' || (data ->> 'reason')
      WHEN 'tool.used' THEN '   by ' || trim((data ->> 'tool') || ' ' || coalesce(data ->> 'model', '')) || iif(data ->> 'fenced' = 0, ' 🚧 without the fence', '')
      WHEN 'tool.exhausted' THEN '⚠ ' || (data ->> 'tool') || ' could not do it' || coalesce(' (' || (data ->> 'reason') || ')', '') || '; the next tool takes over'
      WHEN 'tool.started' THEN '   ' || (data ->> 'tool') || ' takes it on'
      WHEN 'tool.quiet' THEN '👀 is ' || (data ->> 'tool') || ' getting anywhere? ' || (data ->> 'reason')
      WHEN 'tool.kept' THEN '👍 ' || (data ->> 'tool') || ' may go on'
      WHEN 'reply.invalid' THEN '⚠ the reply could not be read; asking again'
      WHEN 'approval.waiting' THEN '✋ waiting for you: ' || (data ->> 'choices')
      ELSE event || coalesce(': ' || coalesce(data ->> 'reason', data ->> 'outcome'), '') END AS line
  FROM here LEFT JOIN named USING (step)
  WHERE (:step IS NULL OR step = :step) AND (:task IS NULL OR coalesce(task, 0) = CAST(:task AS INTEGER) AND event NOT GLOB 'tool.*')
  UNION ALL
  -- A log goes after whatever had happened when its call began.
  SELECT coalesce((SELECT max(seq) FROM here WHERE at <= d.at),
                  (SELECT seq FROM tries t WHERE (t.project, t.id, t.step) = (:project, :order, d.step) AND t.n <= d.call
                   ORDER BY t.n DESC LIMIT 1), 0),
         d.call * 100000000 + d.seq * 10 + coalesce(d.part, 0) + 1,
         '    ' || replace(replace(d.line, :project || '/', ''), char(10), char(10) || '    ')
  FROM done d)
SELECT line AS "log" FROM said WHERE line IS NOT NULL AND trim(line) != '' ORDER BY at_seq, part;

-- view: news
-- Orders that ended or need someone. The key changes when anything happens to one again.
WITH last AS (
  SELECT f.*,
    (SELECT max(seq) FROM event e WHERE (e.project, e.id) = (f.project, f.id)) AS seq,
    (SELECT reason FROM event e WHERE (e.project, e.id) = (f.project, f.id) AND reason IS NOT NULL ORDER BY seq DESC LIMIT 1) AS reason,
    (SELECT coalesce(nullif(s.title, ''), s.step) || ': answer with one of ' || e.choices
       FROM event e JOIN steps s USING (project, id, step)
      WHERE (e.project, e.id) = (f.project, f.id) AND e.event = 'approval.waiting' ORDER BY e.seq DESC LIMIT 1) AS question
  FROM facts f
  WHERE NOT f.deleted
    AND (:project IS NULL OR f.project = :project)
    AND (:order IS NULL AND f.last_at >= unixepoch() - 86400 OR f.id = :order))
SELECT project || ' ' || id || ' ' || seq AS _key,
       project_name AS "project", id AS "order", status AS "status", workflow AS "workflow", description AS "what",
       CASE status WHEN 'waiting for you' THEN question WHEN 'delivered' THEN NULL ELSE reason END AS "detail"
FROM last
WHERE status IN ('delivered', 'stopped', 'failed', 'interrupted', 'waiting for you')
   OR status = 'paused' AND reason = 'no AI tool has credit'
UNION ALL
-- A tool at work that may be getting nowhere, until someone answers or anything else happens.
SELECT l.project || ' ' || l.id || ' ' || l.seq, project_name, l.id, 'no progress', l.workflow, l.description, e.reason
FROM last l JOIN event e USING (project, id, seq)
WHERE l.status = 'running' AND e.event = 'tool.quiet';

-- view: order
-- One order on one screen: a line for the whole, then one for each step. A step with tasks opens on them.
WITH chosen AS (SELECT * FROM facts WHERE id = :order AND project = :project),
latest AS (
  SELECT s.position, s.title, s.step, c.status, c.project, c.id,
         (SELECT max(seq) FROM event e WHERE (e.project, e.id, e.step) = (c.project, c.id, s.step)
            AND (event GLOB 'step.*' OR event GLOB 'approval.*')
            -- What a step learnt from a failure is not its turn in the order, once that has gone on.
            AND NOT (after_failure IS 1 AND EXISTS (SELECT 1 FROM event r WHERE (r.project, r.id) = (c.project, c.id)
                                                      AND r.event = 'order.resumed' AND r.seq > e.seq))
            AND NOT (event = 'step.started' AND coalesce((SELECT d.after_failure IS 1 AND c.status != 'failed' FROM event d
                     WHERE (d.project, d.id, d.step) = (c.project, c.id, s.step) AND d.seq > e.seq AND d.event GLOB 'step.*' ORDER BY d.seq LIMIT 1), 0))) AS seq
  FROM chosen c JOIN steps s USING (project, id)),
counted AS (
  SELECT l.*, e.event, e.outcome, e.reason, e.choices, e.loop, e.summary,
    -- How many times it has been its turn: once, and again each time the work came back.
    1 + (SELECT count(*) FROM event d WHERE (d.project, d.id, d.step) = (l.project, l.id, l.step) AND d.event = 'step.done'
           AND d.after_failure IS NOT 1
           AND d.seq < (SELECT max(seq) FROM event b WHERE (b.project, b.id, b.step) = (l.project, l.id, l.step) AND b.event = 'step.started')) AS round,
    (SELECT count(*) FROM task t WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step)) AS tasks,
    (SELECT count(*) FROM task t WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step) AND t.state = 'done') AS finished,
    (SELECT t.n || '. ' || t.title FROM task t WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step)
       AND t.state NOT IN ('done', 'not started') LIMIT 1) AS now,
    (SELECT b.summary FROM event b WHERE (b.project, b.id) = (l.project, l.id) AND b.loop = 1 AND b.next = l.step ORDER BY b.seq DESC LIMIT 1) AS sent_back
  FROM latest l LEFT JOIN event e ON (e.project, e.id, e.seq) = (l.project, l.id, l.seq)),
shown AS (
SELECT 'whole order' AS "step", status AS "state", time AS "time", '' AS "model",
       CASE WHEN cost IS NULL THEN '-' ELSE printf('$%.4f', cost) END AS "cost", title AS "detail", -1 AS _position,
       NULL AS _step, NULL AS _task, NULL AS _opens, NULL AS _name, NULL AS _round, NULL AS _tasks, NULL AS _finished, NULL AS _now,
       description AS _said,
       -- The tool at work, when the last thing that happened is that it began.
       (SELECT data ->> 'tool' FROM events m WHERE (m.project, m.id) = (chosen.project, chosen.id) AND chosen.status = 'running'
          AND m.seq = (SELECT max(seq) FROM event x WHERE (x.project, x.id) = (chosen.project, chosen.id) AND x.event NOT IN ('tool.quiet', 'tool.kept'))
          AND data ->> 'event' = 'tool.started') AS _tool,
       -- Whether someone is asked if the tool at work gets anywhere.
       (SELECT reason FROM event q WHERE (q.project, q.id) = (chosen.project, chosen.id) AND q.event = 'tool.quiet' AND chosen.status = 'running'
          AND q.seq = (SELECT max(seq) FROM event m WHERE (m.project, m.id) = (chosen.project, chosen.id))) AS _asked
FROM chosen
UNION ALL
SELECT coalesce(nullif(title, ''), step) || iif(finished < tasks, ' (' || (tasks - finished) || ' of ' || tasks || ' left)', '')
         || iif(round > 1, ' · round ' || round, ''),
  CASE event WHEN 'step.done' THEN iif(loop = 1, 'sent back', 'done')
             WHEN 'step.failed' THEN 'failed'
             WHEN 'step.started' THEN iif(status = 'running', 'running', 'cut off')
             WHEN 'approval.waiting' THEN 'waiting for you'
             WHEN 'approval.answered' THEN 'answered'
             ELSE 'not started' END,
  (SELECT printf('%d:%02d:%02d', sum(seconds) / 3600, sum(seconds) % 3600 / 60, sum(seconds) % 60)
     FROM tries t WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step) HAVING count(*) > 0),
  -- Several are named without their models, which the tasks tell.
  (SELECT iif(count(DISTINCT used) > 1, group_concat(DISTINCT tool), max(used)) FROM (
     SELECT data ->> 'tool' AS tool, trim((data ->> 'tool') || ' ' || coalesce(data ->> 'model', '')) AS used FROM events u
     WHERE (u.project, u.id) = (l.project, l.id) AND data ->> 'event' = 'tool.used' AND data ->> 'step' = l.step)),
  (SELECT printf('$%.4f', sum(cost)) FROM calls k WHERE (k.project, k.id, k.step) = (l.project, l.id, l.step) HAVING count(cost) > 0),
  CASE event WHEN 'step.done' THEN outcome
             WHEN 'step.failed' THEN reason
             WHEN 'step.started' THEN iif(now IS NOT NULL, 'now ' || now, 'sent back: ' || sent_back)
             WHEN 'approval.waiting' THEN 'answer with one of ' || choices END,
  position, step, NULL,
  iif(tasks > 0, '/tasks', NULL), coalesce(nullif(title, ''), step), round, tasks, finished, now,
  CASE WHEN event = 'step.started' THEN sent_back ELSE coalesce(summary, reason) END,
  NULL, NULL
FROM counted l
)
SELECT "step",
  coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = s."state"), '') || "state" AS "state",
  "time", "model", "cost", "detail", _position,
  -- What opening a row is about, and where it leads when not to the log.
  :project AS _project, :order AS _order, _step, _task, _opens,
  -- For a page that lays the order out itself.
  "state" AS _state, _name, _round, _tasks, _finished, _now, _said, _tool, _asked
FROM shown s
ORDER BY _position;

-- view: tasks
-- The small tasks of a step, or of the whole order: the one at hand, then those still to do, then those done.
-- Work on a step that came back is not one of its tasks, so it has a line of its own, as task 0.
WITH back AS (
  SELECT s.step, s.seq, o.state,
         (SELECT summary FROM event b WHERE (b.project, b.id) = (:project, :order) AND b.loop = 1 AND b.next = s.step AND b.seq < s.seq ORDER BY b.seq DESC LIMIT 1) AS why,
         (SELECT event FROM event e WHERE (e.project, e.id, e.step) = (:project, :order, s.step) AND e.seq > s.seq AND e.event GLOB 'step.*' ORDER BY e.seq LIMIT 1) AS ended,
         (SELECT sum(seconds) FROM tries t WHERE (t.project, t.id, t.step) = (:project, :order, s.step) AND t.seq = s.seq) AS seconds
  FROM (SELECT step, max(seq) AS seq FROM event WHERE project = :project AND id = :order AND event = 'step.started' GROUP BY step) s
  JOIN orders o ON (o.project, o.id) = (:project, :order)
  WHERE EXISTS (SELECT 1 FROM event b WHERE (b.project, b.id) = (:project, :order) AND b.loop = 1 AND b.next = s.step AND b.seq < s.seq)
    -- A new list of tasks is worked through like the first.
    AND NOT EXISTS (SELECT 1 FROM event t WHERE (t.project, t.id, t.step) = (:project, :order, s.step) AND t.event = 'task.started' AND t.seq > s.seq)),
listed AS (
  SELECT step, n, n || '. ' || title AS title, state, seconds, iif(used != '', used, '(' || level || ')') AS used, detail,
         CASE state WHEN 'done' THEN 3 WHEN 'not started' THEN 2 ELSE 1 END AS part
  FROM task WHERE project = :project AND id = :order
  UNION ALL
  SELECT step, 0, 'Put right what was sent back',
         CASE ended WHEN 'step.done' THEN 'done' WHEN 'step.failed' THEN 'failed' ELSE iif(state = 'running', 'running', 'cut off') END,
         seconds, '', why, 0
  FROM back WHERE EXISTS (SELECT 1 FROM task t WHERE (t.project, t.id, t.step) = (:project, :order, back.step)))
SELECT title AS "step",
  coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = l.state), '') || state AS "state",
  iif(seconds IS NULL, NULL, printf('%d:%02d:%02d', seconds / 3600, seconds % 3600 / 60, seconds % 60)) AS "time",
  used AS "model", detail AS "detail",
  :project AS _project, :order AS _order, step AS _step, n AS _task, state AS _state
FROM listed l
WHERE :step IS NULL OR step = :step
ORDER BY l.step, part, n;

-- view: tries
-- Who had a go at a step, or at one task of it, how each go ended and why. The latest first.
WITH asked AS (  -- the step at hand when none is named
  SELECT coalesce(:step, (SELECT step FROM event WHERE project = :project AND id = :order AND event = 'step.started' ORDER BY seq DESC LIMIT 1)) AS step),
mine AS (
  SELECT e.*, data ->> 'task' AS task, trim(coalesce(data ->> 'tool', '') || ' ' || coalesce(data ->> 'model', '')) AS used
  FROM event e JOIN events d USING (project, id, seq)
  WHERE project = :project AND id = :order AND step = (SELECT step FROM asked)
    AND seq > iif(CAST(:task AS INTEGER) > 0, coalesce((SELECT max(seq) FROM events WHERE project = :project AND id = :order AND data ->> 'event' = 'tasks.planned'), 0), -1)),
-- Each task, from its start to the next one's: what a tool says does not name the task.
spans AS (SELECT *, sum(event = 'task.started') OVER (ORDER BY seq) AS span FROM mine),
told AS (SELECT *, first_value(task) OVER (PARTITION BY span ORDER BY seq) AS about FROM spans),
goes AS (
  SELECT seq, event, used, reason, summary, at - lag(at) OVER (ORDER BY seq) AS seconds
  FROM told WHERE CAST(:task AS INTEGER) > 0 AND about = CAST(:task AS INTEGER)
    AND event IN ('task.started', 'task.retry', 'task.done', 'task.failed', 'tool.exhausted')),
turns AS (
  SELECT t.seq, t.seconds, t.ended,
    (SELECT max(seq) FROM event d WHERE (d.project, d.id, d.step) = (:project, :order, (SELECT step FROM asked)) AND d.event IN ('step.done', 'step.failed')
       AND d.seq > t.seq AND d.seq < coalesce((SELECT min(seq) FROM tries u WHERE (u.project, u.id, u.step) = (:project, :order, (SELECT step FROM asked)) AND u.seq > t.seq), 1e18)) AS end_seq
  FROM tries t WHERE (t.project, t.id, t.step) = (:project, :order, (SELECT step FROM asked)) AND CAST(coalesce(:task, 0) AS INTEGER) = 0
    -- Task 0 is the work after it came back.
    AND (:task IS NULL OR t.seq > (SELECT min(seq) FROM event b WHERE (b.project, b.id) = (:project, :order) AND b.loop = 1 AND b.next = (SELECT step FROM asked)))),
said AS (
  SELECT seq, used, CASE event WHEN 'task.done' THEN 'done' WHEN 'task.retry' THEN 'did not pass' ELSE 'gave way' END AS state, seconds,
         coalesce(summary, iif(reason GLOB used || ': *', substr(reason, length(used) + 3), reason)) AS why
  FROM goes WHERE event = 'task.done' OR event IN ('task.retry', 'tool.exhausted') AND used != ''
  UNION ALL
  -- The go that is on now, if the task is not over.
  SELECT seq + 1, (SELECT used FROM told m WHERE m.seq = g.seq AND m.event = 'tool.started'), 'running', unixepoch() - at, NULL
  FROM told g WHERE CAST(:task AS INTEGER) > 0 AND seq = (SELECT max(seq) FROM told WHERE event NOT IN ('tool.quiet', 'tool.kept')) AND about = CAST(:task AS INTEGER)
    AND event NOT IN ('task.done', 'task.failed') AND event NOT GLOB 'step.*'
    AND (SELECT state FROM orders WHERE project = :project AND id = :order) = 'running'
  UNION ALL
  SELECT t.seq,
    (SELECT used FROM mine m WHERE m.event IN ('tool.used', 'tool.started') AND m.seq > t.seq AND m.seq < coalesce(t.end_seq, 1e18) ORDER BY m.seq DESC LIMIT 1),
    CASE d.event WHEN 'step.done' THEN iif(d.loop = 1, 'sent back', 'done') WHEN 'step.failed' THEN 'failed' ELSE 'running' END,
    t.seconds, coalesce(d.summary, d.reason, d.outcome)
  FROM turns t LEFT JOIN event d ON (d.project, d.id, d.seq) = (:project, :order, t.end_seq)
  WHERE t.end_seq IS NOT NULL OR t.ended IS NULL AND (SELECT state FROM orders WHERE project = :project AND id = :order) = 'running')
SELECT used AS "who", coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = said.state), '') || state AS "result",
  iif(seconds IS NULL, NULL, printf('%d:%02d:%02d', seconds / 3600, seconds % 3600 / 60, seconds % 60)) AS "time", why AS "why", state AS _state
FROM said ORDER BY seq DESC;


-- view: orders
-- Each project's orders as they are worked: what is at hand, then the queue in its order, then what is over.
WITH placed AS (
  SELECT *,
    CASE WHEN ended AND state != 'queued' AND state != 'failed' THEN 2 WHEN state = 'queued' THEN 1 ELSE 0 END AS part,
    -- One that was sent back goes before the new ones.
    (SELECT by FROM event e WHERE (e.project, e.id) = (facts.project, facts.id) AND event = 'order.queued' ORDER BY seq DESC LIMIT 1) IS NOT NULL AS again,
    (SELECT min(at) FROM event e WHERE (e.project, e.id) = (facts.project, facts.id)) AS since
  FROM facts WHERE NOT deleted AND (:project IS NULL OR project = :project)),
lined AS (SELECT *, row_number() OVER (PARTITION BY project, part ORDER BY again DESC, since, id) AS place FROM placed)
SELECT '📁 ' || project_name AS "project",
       CASE WHEN state = 'running' THEN 'now' WHEN part = 1 THEN place || iif(place = 1, ' · next', '') ELSE '' END AS "turn",
       id AS "order",
       coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = status), '') || status AS "status", workflow AS "workflow", time AS "time",
       title AS "what", project AS _project, id AS _order, part AS _part
FROM lined
ORDER BY project_name, project, part, iif(part = 1, place, 0), id DESC;

-- view: projects
SELECT '📁 ' || p.name AS "project",
       coalesce(sum(f.delivered), 0) AS "delivered",
       printf('%d:%02d:%02d', coalesce(sum(f.seconds), 0) / 3600, coalesce(sum(f.seconds), 0) % 3600 / 60, coalesce(sum(f.seconds), 0) % 60) AS "total time",
       p.project AS _project
FROM projects p LEFT JOIN facts f ON f.project = p.project
GROUP BY p.project
ORDER BY p.name, p.project;

-- view: quality
-- The last 30 days against the 30 before, by when each order ended.
WITH ran AS (
  SELECT *, CASE WHEN last_at >= unixepoch() - 30 * 86400 THEN 1 WHEN last_at >= unixepoch() - 60 * 86400 THEN 2 END AS period
  FROM facts WHERE ended),
sums AS (
  SELECT period, count(*) AS ended, sum(delivered) AS delivered, sum(stepped_in) AS stepped,
         sum(delivered AND NOT rework) AS first_time, sum(cost) AS cost
  FROM ran GROUP BY period),
ranked AS (
  SELECT period, time, row_number() OVER (PARTITION BY period ORDER BY seconds) AS n, count(*) OVER (PARTITION BY period) AS total
  FROM ran WHERE delivered),
periods(period) AS (VALUES (1), (2)),
shown AS (
  SELECT p.period,
    iif(s.delivered > 0, printf('%.1f', 1.0 * s.stepped / s.delivered), '-') AS stepped,
    iif(s.ended > 0, printf('%.0f%%', 100.0 * s.delivered / s.ended), '-') AS rate,
    iif(s.delivered > 0, printf('%.0f%%', 100.0 * s.first_time / s.delivered), '-') AS first_time,
    iif(s.delivered > 0 AND s.cost IS NOT NULL, printf('$%.2f', s.cost / s.delivered), '-') AS cost,
    coalesce((SELECT time FROM ranked r WHERE r.period = p.period AND r.n = (r.total + 1) / 2), '-') AS typical
  FROM periods p LEFT JOIN sums s USING (period))
SELECT 'times you stepped in per delivered order' AS "measure",
       max(iif(period = 1, stepped, NULL)) AS "last 30 days", max(iif(period = 2, stepped, NULL)) AS "30 days before" FROM shown
UNION ALL SELECT 'orders delivered, of those that ended', max(iif(period = 1, rate, NULL)), max(iif(period = 2, rate, NULL)) FROM shown
UNION ALL SELECT 'delivered first time', max(iif(period = 1, first_time, NULL)), max(iif(period = 2, first_time, NULL)) FROM shown
UNION ALL SELECT 'cost per delivered order (list price)', max(iif(period = 1, cost, NULL)), max(iif(period = 2, cost, NULL)) FROM shown
UNION ALL SELECT 'typical time to deliver', max(iif(period = 1, typical, NULL)), max(iif(period = 2, typical, NULL)) FROM shown;

-- view: status
SELECT status AS _status FROM facts WHERE id = :order AND project = :project;

-- view: tools
SELECT '🧰 ' || tool AS "tool", state AS "state", makes AS "makes", limits AS "limits", speed AS "speed"
FROM tools
ORDER BY tool;

-- view: workflows
SELECT '🧩 ' || w.workflow AS "workflow",
       (SELECT count(*) FROM facts f WHERE f.workflow = w.workflow AND f.delivered) AS "delivered",
       (SELECT count(*) FROM updates u WHERE u.workflow = w.workflow) AS "updates"
FROM workflows w
ORDER BY w.workflow;
