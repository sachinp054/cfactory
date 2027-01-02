//! Loads every project's files into a database, so that each list the screen shows is a query in config/views.sql.

use std::time::UNIX_EPOCH;
use std::{cell::RefCell, collections::BTreeSet, collections::HashMap, fs, path::Path, path::PathBuf, rc::Rc};

use rusqlite::{Connection, params, types::ValueRef};
use serde_json::{Value, json};

use crate::Halt;
use crate::orders::{Order, Settings};
use crate::{agents, workflow};

impl From<rusqlite::Error> for Halt {
    fn from(error: rusqlite::Error) -> Self {
        Halt::Broken(error.to_string())
    }
}

/// What a view gives. Columns whose name starts with _ are for opening a row, not for showing.
pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn inside(folder: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
}

fn lines(file: &Path) -> Vec<String> {
    String::from_utf8_lossy(&fs::read(file).unwrap_or_default()).lines().map(String::from).collect()
}

/// The projects that have had an order and still exist.
pub fn projects(settings: &Settings) -> Vec<PathBuf> {
    let listed: BTreeSet<String> = lines(&settings.data.join("projects")).into_iter().collect();
    listed.into_iter().map(PathBuf::from).filter(|p| p.join(".cfactory").is_dir() && settings.works_in(p)).collect()
}

/// The part of config/views.sql that starts at "-- view: NAME".
pub(crate) fn sql(settings: &Settings, name: &str) -> Result<String, Halt> {
    let all = fs::read_to_string(settings.home.join("config/views.sql"))?;
    let mut parts = all.split("\n-- view: ").filter_map(|part| part.split_once('\n'));
    let found = parts.find(|(title, _)| *title == name).map(|(_, query)| query.to_string());
    found.ok_or_else(|| Halt::Broken(format!("config/views.sql has no view called {name}")))
}

/// How many files an order's folder held when it was read, their bytes, and the newest change.
type Stamp = (usize, u64, u128);

fn stamp(folder: &Path) -> Stamp {
    inside(folder).filter_map(|(_, at)| fs::metadata(at).ok()).fold((0, 0, 0), |(files, bytes, newest), file| {
        let changed = file.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |t| t.as_nanos());
        (files + 1, bytes + file.len(), newest.max(changed))
    })
}

/// The database as last filled, and what each order in it was read from: where it lay and how it looked.
struct Cache {
    made_for: (PathBuf, PathBuf, String),
    db: Rc<Connection>,
    read: HashMap<(String, String), (bool, Stamp)>,
}

thread_local!(static CACHE: RefCell<Option<Cache>> = const { RefCell::new(None) });

/// Every project's files as a database. Only orders whose files changed are read again.
pub fn load(settings: &Settings) -> Result<Rc<Connection>, Halt> {
    let made_for = (settings.data.clone(), settings.workflows.clone(), sql(settings, "base")?);
    CACHE.with_borrow_mut(|kept| {
        let mut cache = match kept.take().filter(|c| c.made_for == made_for) {
            Some(cache) => cache,
            None => {
                let db = Connection::open_in_memory()?;
                db.execute_batch(&made_for.2)?;
                Cache { made_for, db: Rc::new(db), read: HashMap::new() }
            }
        };
        // Put back only when whole, so that a failure starts afresh.
        cache.db.execute_batch("BEGIN")?;
        fill(&mut cache, settings)?;
        cache.db.execute_batch("COMMIT")?;
        Ok(kept.insert(cache).db.clone())
    })
}

fn forget(db: &Connection, (project, id): &(String, String)) -> Result<(), Halt> {
    for table in ["orders", "steps", "events", "logs", "calls"] {
        db.prepare_cached(&format!("DELETE FROM {table} WHERE project = ?1 AND id = ?2"))?.execute(params![project, id])?;
    }
    Ok(())
}

fn fill(cache: &mut Cache, settings: &Settings) -> Result<(), Halt> {
    let db = &cache.db;
    db.execute_batch("DELETE FROM workflows; DELETE FROM updates; DELETE FROM tools; DELETE FROM projects")?;
    for (workflow, folder) in inside(&settings.workflows) {
        if folder.join(format!("{workflow}.json")).is_file() {
            db.execute("INSERT INTO workflows VALUES (?1)", params![workflow])?;
        }
        for line in lines(&folder.join(format!("{workflow}.history.jsonl"))) {
            db.execute("INSERT INTO updates VALUES (?1, ?2 ->> 'ts')", params![workflow, line])?;
        }
    }
    for tool in agents::factory_tools(settings)? {
        db.execute("INSERT INTO tools VALUES (?1, ?2, ?3, ?4, ?5)", params![tool.name, tool.state(), tool.makes, tool.limits, tool.speed])?;
    }
    let mut before = std::mem::take(&mut cache.read);
    for path in projects(settings) {
        let project = path.display().to_string();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        db.execute("INSERT INTO projects VALUES (?1, ?2)", params![project, name])?;
        for (place, deleted) in [("orders", false), ("trash", true)] {
            for (id, folder) in inside(&path.join(".cfactory").join(place)).filter(|(_, folder)| folder.is_dir()) {
                let key = (project.clone(), id.clone());
                let now = (deleted, stamp(&folder));
                if before.remove(&key) == Some(now) {
                    // A driver that died leaves its files as they were.
                    let mut running = db.prepare_cached("SELECT 1 FROM orders WHERE project = ?1 AND id = ?2 AND state = 'running'")?;
                    if running.exists(params![project, id])? {
                        db.execute(
                            "UPDATE orders SET state = ?3 WHERE project = ?1 AND id = ?2",
                            params![project, id, state_of(settings, &path, &id)],
                        )?;
                    }
                } else {
                    forget(db, &key)?;
                    load_order(db, settings, &path, &id, &folder, deleted)?;
                }
                cache.read.insert(key, now);
            }
        }
    }
    for gone in before.keys() {
        forget(db, gone)?;
    }
    Ok(())
}

fn state_of(settings: &Settings, path: &Path, id: &str) -> String {
    Order::open(settings, path, id).and_then(|o| o.state()).unwrap_or_else(|_| "unreadable".into())
}

fn load_order(db: &Connection, settings: &Settings, path: &Path, id: &str, folder: &Path, deleted: bool) -> Result<(), Halt> {
    let project = path.display().to_string();
    let state = if deleted { "deleted".into() } else { state_of(settings, path, id) };
    db.execute("INSERT INTO orders VALUES (?1, ?2, ?3)", params![project, id, state])?;
    for (seq, line) in lines(&folder.join("events.jsonl")).iter().enumerate() {
        if serde_json::from_str::<Value>(line).is_ok() {
            db.execute("INSERT INTO events VALUES (?1, ?2, ?3, ?4)", params![project, id, seq as i64, line])?;
        }
    }
    if let Ok(flow) = workflow::load(&folder.join("workflow.json")) {
        for (position, node) in workflow::steps(&flow).enumerate() {
            db.execute("INSERT INTO steps VALUES (?1, ?2, ?3, ?4, ?5)", params![project, id, position as i64, node.id, node.title])?;
        }
    }
    load_logs(db, &project, id, folder)
}

/// The number of the small task a prompt is for.
fn asked_for(prompt: &str) -> Option<i64> {
    let rest = &prompt[prompt.find("## Your task, ")? + "## Your task, ".len()..];
    rest.split_whitespace().next()?.parse().ok()
}

/// Logs are named {step}.{call}.log. Beside one may be {call}.log.did, what a tool did while it worked, and
/// {call}.log.{tool}, what a tool that was passed over had said.
fn load_logs(db: &Connection, project: &str, id: &str, folder: &Path) -> Result<(), Halt> {
    let mut calls: Vec<(String, u32, i64, PathBuf)> = inside(folder)
        .filter_map(|(file, at)| {
            let (step, rest) = file.split_once('.')?;
            let (call, kind) = rest.split_once('.')?;
            let order = match kind {
                "log" => 2,
                "log.did" => 1,
                kept if kept.starts_with("log.") => 0,
                _ => return None,
            };
            Some((step.to_string(), call.parse().ok()?, order, at))
        })
        .collect();
    calls.sort();
    let mut before: Option<(String, i64, Option<i64>)> = None; // the last task a step was asked about, and when
    for (step, call, order, at) in calls {
        let given = folder.join(format!("{step}.{call}.in"));
        let prompt = fs::read_to_string(&given).unwrap_or_default();
        let began = fs::metadata(&given)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_secs() as i64);
        // A check is told nothing: it belongs to the task asked about just before, and is shown with it.
        let checks = before.as_ref().filter(|b| prompt.is_empty() && b.0 == step);
        let (task, began) = checks.map_or_else(|| (asked_for(&prompt), began), |b| (Some(b.1), b.2));
        before = task.map(|n| (step.clone(), n, began));
        let mut kept: Vec<String> = lines(&at)
            .into_iter()
            .filter_map(|line| match serde_json::from_str::<Value>(&line) {
                Ok(v) if v.is_object() && v["type"].is_string() => {
                    let said = ["assistant", "result", "item.completed"].iter().any(|t| v["type"] == *t);
                    (said || v["type"] == "user" && line.contains("\"tool_result\"")).then_some(line)
                }
                _ => Some(json!({"type": "output", "text": line}).to_string()), // what a command printed
            })
            .collect();
        if kept.is_empty() && order == 2 && !prompt.is_empty() {
            kept.push(json!({"type": "silent"}).to_string());
        }
        for (seq, line) in kept.into_iter().enumerate() {
            let seq = order * 1_000_000 + seq as i64;
            db.execute(
                "INSERT INTO logs VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![project, id, step, call, seq, line, task, began],
            )?;
        }
    }
    Ok(())
}

/// Runs the view called {name} for the chosen project and order, where the view asks for them.
pub fn view(settings: &Settings, db: &Connection, name: &str, project: Option<&str>, order: Option<&str>) -> Result<Table, Halt> {
    view_within(settings, db, name, project, order, (None, None))
}

/// The same, asked about one step of the order, or one task of that step.
pub fn view_within(
    settings: &Settings,
    db: &Connection,
    name: &str,
    project: Option<&str>,
    order: Option<&str>,
    (step, task): (Option<&str>, Option<&str>),
) -> Result<Table, Halt> {
    let mut query = db.prepare(&sql(settings, name)?)?;
    for (parameter, value) in [(":project", project), (":order", order), (":step", step), (":task", task)] {
        if let Some(index) = query.parameter_index(parameter)? {
            query.raw_bind_parameter(index, value)?;
        }
    }
    let columns: Vec<String> = query.column_names().into_iter().map(String::from).collect();
    let (mut rows, mut found) = (Vec::new(), query.raw_query());
    while let Some(row) = found.next()? {
        let mut cells = Vec::new();
        for i in 0..columns.len() {
            cells.push(match row.get_ref(i)? {
                ValueRef::Null => String::new(),
                ValueRef::Integer(n) => n.to_string(),
                ValueRef::Real(n) => n.to_string(),
                ValueRef::Text(t) | ValueRef::Blob(t) => String::from_utf8_lossy(t).into_owned(),
            });
        }
        rows.push(cells);
    }
    Ok(Table { columns, rows })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;
    use std::io::Write;

    /// An order written by hand. Each event is (seconds after the order began, event).
    fn order(folder: &Scratch, place: &str, id: &str, events: &[(i64, Value)]) -> PathBuf {
        let at = folder.0.join(".cfactory").join(place).join(id);
        fs::create_dir_all(&at).unwrap();
        let began = chrono::Utc::now() - chrono::Duration::seconds(1000);
        let written: String = events
            .iter()
            .map(|(after, event)| {
                let mut event = event.clone();
                event["ts"] = (began + chrono::Duration::seconds(*after)).format("%Y-%m-%dT%H:%M:%SZ").to_string().into();
                format!("{event}\n")
            })
            .collect();
        fs::write(at.join("events.jsonl"), written).unwrap();
        let nodes = json!({"nodes": [{"id": "a", "title": "Build"}, {"id": "b", "title": "Check"}], "edges": []});
        fs::write(at.join("workflow.json"), nodes.to_string()).unwrap();
        at
    }

    fn call(order: &Path, file: &str, cost: f64) {
        let said = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "looking"}, {"type": "tool_use", "name": "Bash", "input": {"command": "npm test"}}]}});
        let result = json!({"type": "result", "total_cost_usd": cost, "modelUsage": {"small": {"costUSD": 0.0}, "big": {"costUSD": cost}}});
        fs::write(order.join(file), format!("{said}\n{result}\n")).unwrap();
    }

    fn e(event: &str, step: &str) -> Value {
        if step.is_empty() { json!({"event": event}) } else { json!({"event": event, "step": step}) }
    }

    fn queued() -> Value {
        json!({"event": "order.queued", "workflow": "w", "description": "do it"})
    }

    /// One delivered, one that failed twice with a resume by you between, one waiting, one delivered and deleted.
    fn sample() -> Scratch {
        let folder = Scratch::new();
        folder.save(&[], &[]);
        fs::write(folder.0.join(".cfactory/workflows/w/w.history.jsonl"), "{\"ts\": 1}\n").unwrap();
        fs::create_dir_all(folder.0.join("data")).unwrap();
        fs::write(folder.0.join("data/projects"), format!("{0}\n{0}\n/no/such/project\n", folder.0.display())).unwrap();
        let delivered = [
            (0, queued()),
            (0, e("order.started", "")),
            (0, e("step.started", "a")),
            (10, e("step.done", "a")),
            (10, e("step.started", "b")),
            (30, e("step.done", "b")),
            (30, e("order.completed", "")),
        ];
        call(&order(&folder, "orders", "1", &delivered), "a.1.log", 0.5);
        let failed = [
            (0, queued()),
            (0, e("step.started", "a")),
            (5, e("step.failed", "a")),
            (5, e("order.failed", "")),
            (60, json!({"event": "order.queued", "by": "you"})),
            (60, e("order.resumed", "")),
            (60, e("step.started", "a")),
            (65, e("step.failed", "a")),
            (65, e("order.failed", "")),
        ];
        let at = order(&folder, "orders", "2", &failed);
        call(&at, "a.1.log", 0.2);
        call(&at, "a.2.log", 0.1);
        let asked = json!({"event": "approval.waiting", "step": "b", "choices": ["yes", "no"]});
        order(&folder, "orders", "3", &[(0, queued()), (0, asked), (0, e("order.paused", ""))]);
        order(
            &folder,
            "trash",
            "4",
            &[(0, queued()), (0, e("step.started", "a")), (100, e("step.done", "a")), (100, e("order.completed", ""))],
        );
        folder
    }

    fn rows(folder: &Scratch, name: &str, id: Option<&str>) -> Vec<String> {
        let mut settings = folder.settings();
        settings.data = folder.0.join("data");
        let db = load(&settings).unwrap();
        let project = folder.0.display().to_string();
        let table = view(&settings, &db, name, Some(&project), id).unwrap();
        let shown: Vec<usize> = (0..table.columns.len()).filter(|i| !table.columns[*i].starts_with('_')).collect();
        table.rows.iter().map(|r| shown.iter().map(|i| r[*i].as_str()).collect::<Vec<_>>().join(" | ")).collect()
    }

    #[test]
    fn loads_every_listed_project_with_its_orders() {
        let folder = sample();
        let mut settings = folder.settings();
        settings.data = folder.0.join("data");
        let db = load(&settings).unwrap();
        let count = |table: &str| db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0)).unwrap();
        // The listed project once, and not the one that is gone; three orders and a deleted one.
        assert_eq!([count("projects"), count("orders"), count("updates"), count("logs")], [1, 4, 1, 6]);
    }

    #[test]
    fn a_later_load_reads_what_changed_and_forgets_what_is_gone() {
        let folder = sample();
        let mut settings = folder.settings();
        settings.data = folder.0.join("data");
        let count = |table: &str| {
            let db = load(&settings).unwrap();
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get::<_, i64>(0)).unwrap()
        };
        let (orders, events) = (count("orders"), count("events"));
        let changed = fs::read_dir(folder.0.join(".cfactory/orders")).unwrap().next().unwrap().unwrap().path();
        let mut log = fs::OpenOptions::new().append(true).open(changed.join("events.jsonl")).unwrap();
        writeln!(log, "{}", json!({"event": "order.completed"})).unwrap();
        assert_eq!((count("orders"), count("events")), (orders, events + 1));
        fs::remove_dir_all(changed).unwrap();
        assert_eq!(count("orders"), orders - 1);
        assert!(count("events") < events);
    }

    #[test]
    fn projects_count_deleted_orders_too() {
        let folder = sample();
        let name = folder.0.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(rows(&folder, "projects", None), [format!("📁 {name} | 2 | 0:02:20")]);
        assert_eq!(rows(&folder, "workflows", None), ["🧩 w | 2 | 1"]);
    }

    #[test]
    fn orders_leave_deleted_ones_out() {
        let folder = sample();
        let listed: Vec<String> =
            rows(&folder, "orders", None).iter().map(|r| r.split(" | ").skip(1).collect::<Vec<_>>().join(" | ")).collect();
        assert_eq!(
            listed,
            [
                " | 3 | ✋ waiting for you | w | 0:00:00 | do it",
                " | 2 | ❌ failed | w | 0:00:10 | do it",
                " | 1 | ✅ delivered | w | 0:00:30 | do it"
            ]
        );
    }

    #[test]
    fn orders_are_listed_as_they_will_be_worked() {
        let folder = sample();
        for (id, at) in [("7", 20), ("8", 10), ("9", 30)] {
            order(&folder, "orders", id, &[(at, queued())]);
        }
        // One sent back goes before those that were there first.
        order(&folder, "orders", "6", &[(40, queued()), (41, e("order.failed", "")), (50, json!({"event": "order.queued", "by": "you"}))]);
        let turns: Vec<String> =
            rows(&folder, "orders", None).iter().map(|r| r.split(" | ").skip(1).take(2).collect::<Vec<_>>().join(" ")).collect();
        assert_eq!(turns, [" 3", " 2", "1 · next 6", "2 8", "3 7", "4 9", " 1"]);
    }

    #[test]
    fn an_order_shows_its_steps_and_what_it_waits_for() {
        let folder = sample();
        assert_eq!(
            rows(&folder, "order", Some("1")),
            [
                "whole order | ✅ delivered | 0:00:30 |  | $0.5000 | do it",
                "Build | ✅ done | 0:00:10 |  | $0.5000 | ",
                "Check | ✅ done | 0:00:20 |  |  | "
            ]
        );
        assert_eq!(rows(&folder, "order", Some("3"))[2], "Check | ✋ waiting for you |  |  |  | answer with one of [\"yes\",\"no\"]");
    }

    #[test]
    fn an_order_shows_each_task_under_its_step_with_who_did_it_and_how_long_it_took() {
        let folder = sample();
        let planned = json!({"event": "tasks.planned", "step": "a", "for": "b",
            "tasks": [{"title": "one", "do": "x"}, {"title": "two", "do": "y"}, {"title": "three", "do": "z", "level": "standard"}]});
        let task = |event: &str, n: u64, more: Value| {
            let mut all = json!({"event": event, "step": "b", "task": n});
            for (key, value) in more.as_object().into_iter().flatten() {
                all[key] = value.clone();
            }
            all
        };
        order(
            &folder,
            "orders",
            "5",
            &[
                (0, queued()),
                (0, e("order.started", "")),
                (0, e("step.started", "b")),
                (0, planned),
                (10, task("task.started", 1, json!({}))),
                (100, task("task.done", 1, json!({"tool": "local", "model": "qwen", "summary": "made it", "checked": true}))),
                (100, task("task.started", 2, json!({}))),
                (130, task("task.failed", 2, json!({"reason": "no luck"}))),
                (130, json!({"event": "step.failed", "step": "b", "reason": "task 2 failed"})),
                (130, e("order.failed", "")),
            ],
        );
        let shown = rows(&folder, "order", Some("5"));
        assert_eq!(shown[2..], ["Check (2 of 3 left) | ❌ failed | 0:02:10 |  |  | task 2 failed",]);
        assert_eq!(
            rows(&folder, "tasks", Some("5")),
            [
                "2. two | ❌ failed | 0:00:30 | (local) | no luck",
                "3. three | ⚪ not started |  | (standard) | ",
                "1. one | ✅ done | 0:01:30 | local qwen | check passed: made it",
            ]
        );
    }

    #[test]
    fn work_that_came_back_says_which_round_it_is_and_who_had_a_go() {
        let folder = sample();
        let on = |event: &str, step: &str, more: Value| {
            let mut all = json!({"event": event, "step": step});
            for (key, value) in more.as_object().into_iter().flatten() {
                all[key] = value.clone();
            }
            all
        };
        let task = |event: &str, n: u64, more: Value| {
            on(
                event,
                "a",
                [json!({"task": n}), more].iter().fold(json!({}), |mut all, part| {
                    part.as_object().unwrap().iter().for_each(|(k, v)| all[k] = v.clone());
                    all
                }),
            )
        };
        let tasks: Vec<Value> = (1..=11).map(|n| json!({"title": format!("{n:02} make {n}"), "do": "x"})).collect();
        let mut events = vec![
            (0, queued()),
            (0, e("order.started", "")),
            (0, json!({"event": "tasks.planned", "step": "b", "for": "a", "tasks": tasks})),
            (0, e("step.started", "a")),
            (0, task("task.started", 1, json!({}))),
            (5, on("tool.exhausted", "a", json!({"tool": "local", "reason": "local: it went in circles"}))),
            (9, on("tool.used", "a", json!({"tool": "codex"}))),
            (9, task("task.retry", 1, json!({"tool": "codex", "reason": "a test failed"}))),
            (20, task("task.done", 1, json!({"tool": "agy", "summary": "made it", "checked": true}))),
        ];
        events.extend((2..=11).flat_map(|n| {
            [(20, task("task.started", n, json!({}))), (20, task("task.done", n, json!({"tool": "codex", "summary": "ok"})))]
        }));
        events.extend([
            (30, on("step.done", "a", json!({"outcome": "done", "summary": "all made"}))),
            (30, e("step.started", "b")),
            (40, on("step.done", "b", json!({"outcome": "fix it", "summary": "one is wrong", "loop": true, "next": "a"}))),
            (40, e("step.started", "a")),
            (40, e("order.paused", "")),
        ]);
        order(&folder, "orders", "6", &events);
        let shown = rows(&folder, "order", Some("6"));
        assert!(shown[1].starts_with("Build · round 2 | ⚡ cut off"), "{shown:?}");
        assert!(shown[2].starts_with("Check | 🔁 sent back | 0:00:10"), "{shown:?}");
        let listed = rows(&folder, "tasks", Some("6"));
        assert!(listed[0].starts_with("Put right what was sent back | ⚡ cut off") && listed[0].ends_with("one is wrong"), "{listed:?}");
        assert!(listed[2].starts_with("2. make 2") && listed[11].starts_with("11. make 11"), "in number order: {listed:?}");
        let (settings, project) = (folder.settings(), folder.0.display().to_string());
        let db = load(&settings).unwrap();
        let tries = |step: &str, task: Option<&str>| -> Vec<String> {
            let table = view_within(&settings, &db, "tries", Some(&project), Some("6"), (Some(step), task)).unwrap();
            table.rows.iter().map(|row| row[..4].join(" | ")).collect()
        };
        assert_eq!(
            tries("a", Some("1")),
            [
                "agy | ✅ done | 0:00:11 | made it",
                "codex | 🔁 did not pass | 0:00:04 | a test failed",
                "local | ⚠ gave way | 0:00:05 | it went in circles"
            ]
        );
        assert_eq!(tries("b", None), [" | 🔁 sent back | 0:00:10 | one is wrong"]);
    }

    #[test]
    fn monitor_says_in_words_what_an_agent_did_under_its_step() {
        let folder = sample();
        let log = rows(&folder, "monitor", Some("1"));
        assert_eq!(log[2..6], ["━━ Build ━━", "    💬 looking", "    💻 $ npm test", "✅ Build done: "]);
    }

    #[test]
    fn a_task_shows_only_its_own_work_and_says_why_it_was_tried_again() {
        let folder = sample();
        let task =
            |event: &str, n: u64| json!({"event": event, "step": "b", "task": n, "title": "t", "level": "local", "reason": "broke it"});
        let at = order(&folder, "orders", "5", &[(0, queued()), (0, task("task.started", 1)), (0, task("task.retry", 1))]);
        for (call, n, said) in [(1, 1, "first"), (2, 2, "second")] {
            fs::write(at.join(format!("b.{call}.in")), format!("## Your task, {n} of 2: t\n")).unwrap();
            let text = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": said}]}});
            fs::write(at.join(format!("b.{call}.log")), format!("{text}\n")).unwrap();
        }
        // A check of the first task, and what codex kept about the second.
        let did = json!({"type": "item.completed", "item": {"type": "command_execution", "command": "cargo test", "exit_code": 1, "aggregated_output": "boom"}});
        fs::write(at.join("b.2.log.did"), format!("{did}\n")).unwrap();
        let mut settings = folder.settings();
        settings.data = folder.0.join("data");
        let db = load(&settings).unwrap();
        let project = folder.0.display().to_string();
        let shown = |task: &str| {
            let table = view_within(&settings, &db, "monitor", Some(&project), Some("5"), (Some("b"), Some(task))).unwrap();
            table.rows.concat().join("\n")
        };
        let (first, second) = (shown("1"), shown("2"));
        assert!(first.contains("first") && first.contains("did not pass: broke it") && !first.contains("second"), "{first}");
        assert!(second.contains("$ cargo test") && second.contains("✗ boom") && second.contains("second"), "{second}");
    }

    #[test]
    fn quality_compares_the_last_month_with_the_one_before() {
        let folder = sample();
        assert_eq!(
            rows(&folder, "quality", None),
            [
                "times you stepped in per delivered order | 0.5 | -",
                "orders delivered, of those that ended | 67% | -",
                "delivered first time | 100% | -",
                "cost per delivered order (list price) | $0.40 | -",
                "typical time to deliver | 0:00:30 | -",
            ]
        );
        let empty = Scratch::new();
        assert!(rows(&empty, "quality", None).iter().all(|r| r.ends_with("| - | -")));
    }

    #[test]
    fn models_are_judged_only_with_enough_tries() {
        let folder = sample();
        assert_eq!(rows(&folder, "models", None), ["w | Build | big | 3 | not enough data | 7 s | $0.2667"]);
        // Five tries of one step, the first two sent back by a later step.
        let mut events = vec![(0, queued())];
        for n in 0..5 {
            events.extend([(n, e("step.started", "a")), (n, e("step.done", "a"))]);
            events.push((n, json!({"event": "step.done", "step": "b", "loop": n < 2, "next": "a"})));
        }
        let at = order(&folder, "orders", "5", &events);
        (1..=5).for_each(|n| call(&at, &format!("a.{n}.log"), 0.1));
        // Eight tries in all: two failed, two were sent back.
        assert!(rows(&folder, "models", None)[0].starts_with("w | Build | big | 8 | 50% |"), "{:?}", rows(&folder, "models", None));
    }
}
