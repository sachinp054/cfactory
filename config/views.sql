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
  ('waiting for you', '✋'), ('failed', '❌'), ('cut off', '⚡'), ('interrupted', '⚡'), ('paused', '💤'), ('stopped', '🛑'),
  ('not started', '⚪');

-- What every view builds on.
CREATE VIEW event AS
SELECT project, id, seq,
       unixepoch(data ->> 'ts') AS at, data ->> 'event' AS event, data ->> 'step' AS step,
       data ->> 'outcome' AS outcome, data ->> 'reason' AS reason, data ->> 'workflow' AS workflow,
       data ->> 'description' AS description, data ->> 'loop' AS loop, data ->> 'next' AS next,
       data ->> 'by' AS by, data ->> 'choices' AS choices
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
SELECT l.project, l.id, l.step, l.n, l.title, l.level,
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
    AND (:step IS NULL OR l.step = :step) AND (:task IS NULL OR l.task = CAST(:task AS INTEGER))),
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
      WHEN type = 'user' AND c ->> 'is_error' THEN '   ✗ ' || substr(back, 1, 400)
      WHEN type = 'user' AND back != '' AND EXISTS (SELECT 1 FROM used u WHERE u.step = told.step AND u.call = told.call
                                                    AND u.use = c ->> 'tool_use_id' AND u.name = 'Bash') THEN '   ↳ ' || substr(back, -300)
      WHEN item ->> 'type' = 'command_execution' THEN
        '💻 $ ' || replace(item ->> 'command', '/bin/zsh -lc ', '')
        || iif(item ->> 'aggregated_output' != '' OR item ->> 'exit_code' != 0,
               char(10) || iif(item ->> 'exit_code' = 0, '   ↳ ', '   ✗ ') || substr(rtrim(item ->> 'aggregated_output', char(10)), -300), '')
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
      WHEN 'tool.used' THEN '   by ' || trim((data ->> 'tool') || ' ' || coalesce(data ->> 'model', ''))
      WHEN 'tool.exhausted' THEN '⚠ ' || (data ->> 'tool') || ' could not do it' || coalesce(' (' || (data ->> 'reason') || ')', '') || '; the next tool takes over'
      WHEN 'tool.quiet' THEN '👀 is ' || (data ->> 'tool') || ' getting anywhere? ' || (data ->> 'reason')
      WHEN 'tool.kept' THEN '👍 ' || (data ->> 'tool') || ' may go on'
      WHEN 'reply.invalid' THEN '⚠ the reply could not be read; asking again'
      WHEN 'approval.waiting' THEN '✋ waiting for you: ' || (data ->> 'choices')
      ELSE event || coalesce(': ' || coalesce(data ->> 'reason', data ->> 'outcome'), '') END AS line
  FROM here LEFT JOIN named USING (step)
  WHERE (:step IS NULL OR step = :step) AND (:task IS NULL OR task = CAST(:task AS INTEGER))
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
-- One order: a line for the whole, then one for each step, with its tasks under it: the one at hand,
-- then those still to do, then those done.
WITH chosen AS (SELECT * FROM facts WHERE id = :order AND project = :project),
latest AS (
  SELECT s.position, s.title, s.step, c.status, c.project, c.id,
         (SELECT max(seq) FROM event e WHERE (e.project, e.id, e.step) = (c.project, c.id, s.step)
            AND (event GLOB 'step.*' OR event GLOB 'approval.*')) AS seq
  FROM chosen c JOIN steps s USING (project, id)),
shown AS (
SELECT 'whole order' AS "step", status AS "state", time AS "time", '' AS "model",
       CASE WHEN cost IS NULL THEN '-' ELSE printf('$%.4f', cost) END AS "cost", description AS "detail", -1 AS _position,
       NULL AS _step, NULL AS _task
FROM chosen
UNION ALL
SELECT coalesce(nullif(l.title, ''), l.step)
    || coalesce((SELECT printf(' (%d of %d left)', sum(t.state != 'done'), count(*)) FROM task t
                  WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step) HAVING sum(t.state != 'done') > 0), ''),
  CASE e.event WHEN 'step.done' THEN 'done'
               WHEN 'step.failed' THEN 'failed'
               WHEN 'step.started' THEN iif(l.status = 'running', 'running', 'cut off')
               WHEN 'approval.waiting' THEN 'waiting for you'
               WHEN 'approval.answered' THEN 'answered'
               ELSE 'not started' END,
  (SELECT printf('%d:%02d:%02d', sum(seconds) / 3600, sum(seconds) % 3600 / 60, sum(seconds) % 60)
     FROM tries t WHERE (t.project, t.id, t.step) = (l.project, l.id, l.step) HAVING count(*) > 0),
  (SELECT group_concat(used, ', ') FROM (
     SELECT DISTINCT trim((data ->> 'tool') || ' ' || coalesce(data ->> 'model', '')) AS used FROM events u
     WHERE (u.project, u.id) = (l.project, l.id) AND data ->> 'event' = 'tool.used' AND data ->> 'step' = l.step)),
  (SELECT printf('$%.4f', sum(cost)) FROM calls k WHERE (k.project, k.id, k.step) = (l.project, l.id, l.step) HAVING count(cost) > 0),
  CASE e.event WHEN 'step.done' THEN e.outcome
               WHEN 'step.failed' THEN e.reason
               WHEN 'approval.waiting' THEN 'answer with one of ' || e.choices END,
  l.position,
  l.step, NULL
FROM latest l LEFT JOIN event e ON (e.project, e.id, e.seq) = (l.project, l.id, l.seq)
UNION ALL
SELECT '  ' || coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = t.state), '') || t.n || '. ' || t.title,
  t.state,
  CASE WHEN t.seconds IS NOT NULL THEN printf('%d:%02d:%02d', t.seconds / 3600, t.seconds % 3600 / 60, t.seconds % 60) END,
  CASE WHEN t.used != '' THEN t.used ELSE '(' || t.level || ')' END,
  NULL,
  t.detail,
  l.position + (CASE t.state WHEN 'done' THEN 200000 WHEN 'not started' THEN 100000 ELSE 0 END + t.n) / 1000000.0,
  t.step, t.n
FROM task t JOIN latest l USING (project, id, step)
)
SELECT "step",
  coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = s."state"), '') || "state" AS "state",
  "time", "model", "cost", "detail", _position,
  -- What opening a row is about.
  :project AS _project, :order AS _order, _step, _task
FROM shown s
ORDER BY _position;


-- view: orders
SELECT '📁 ' || project_name AS "project", id AS "order",
       coalesce((SELECT mark || ' ' FROM badge b WHERE b.state = status), '') || status AS "status", workflow AS "workflow", time AS "time",
       substr(description, 1, 60) AS "what", project AS _project, id AS _order
FROM facts
WHERE NOT deleted AND (:project IS NULL OR project = :project)
ORDER BY project_name, project, id DESC;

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
