// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use std::{
    env, fs, io::Write, path::Path, path::PathBuf, process::Command, process::Stdio, thread, time::Duration, time::SystemTime,
    time::UNIX_EPOCH,
};

use cfactory::{Halt, orders::Order as EngineOrder, orders::Settings, workflow};

/// The project given at launch: CFACTORY_PROJECT, else the first argument.
fn project() -> Result<PathBuf, String> {
    let given = env::var("CFACTORY_PROJECT").ok().or_else(|| env::args().nth(1));
    let project = PathBuf::from(given.ok_or("No project: start with CFACTORY_PROJECT=/path/to/project")?);
    if !project.is_dir() {
        return Err(format!("Project folder not found: {}", project.display()));
    }
    Ok(project)
}

/// Where the workflows are saved, for every project.
fn workflows() -> PathBuf {
    Settings::from_env().workflows
}

/// The path of a workflow's file; the engine refuses a name that is not a plain file name.
fn file(folder: &Path, name: &str, kind: &str) -> Result<PathBuf, String> {
    workflow::path_of(folder, name, kind).map_err(|halt| match halt {
        Halt::Refused(why) => why,
        other => format!("{other:?}"),
    })
}

fn write(folder: &Path, name: &str, json: &str, markdown: &str) -> Result<(), String> {
    let (to_json, to_md) = (file(folder, name, "json")?, file(folder, name, "md")?);
    let history = file(folder, name, "history.jsonl")?;
    fs::create_dir_all(folder.join(name)).map_err(|e| e.to_string())?;
    // A save that changes steps, goals or arrows is an update; the first save and a moved box are not.
    if fs::read_to_string(&to_md).is_ok_and(|old| old != markdown) {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut log = fs::OpenOptions::new().create(true).append(true).open(history).map_err(|e| e.to_string())?;
        writeln!(log, "{{\"ts\": {now}}}").map_err(|e| e.to_string())?;
    }
    fs::write(to_json, json).map_err(|e| e.to_string())?;
    fs::write(to_md, markdown).map_err(|e| e.to_string())
}

#[tauri::command]
fn save_workflow(name: String, json: String, markdown: String) -> Result<(), String> {
    write(&workflows(), &name, &json, &markdown)
}

#[tauri::command]
fn load_workflow(name: String) -> Result<String, String> {
    fs::read_to_string(file(&workflows(), &name, "json")?).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_workflows() -> Result<Vec<String>, String> {
    let Ok(found) = fs::read_dir(workflows()) else {
        return Ok(Vec::new()); // nothing saved yet
    };
    let mut names: Vec<String> = found
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| file(&workflows(), name, "json").is_ok_and(|saved| saved.is_file()))
        .collect();
    names.sort();
    Ok(names)
}

#[derive(serde::Serialize)]
struct Order {
    id: String,
    events: String,
    alive: bool,
}

/// The order of a workflow to show: the running one, else the newest begun, else the newest queued.
/// Order ids start with their time, so the last name is the newest.
#[tauri::command]
fn latest_order(name: String) -> Result<Option<Order>, String> {
    let project = project()?;
    let Ok(found) = fs::read_dir(project.join(".cfactory/orders")) else {
        return Ok(None);
    };
    let wanted = format!("\"name\": \"{name}\"");
    let mine = |o: &PathBuf| fs::read_to_string(o.join("workflow.json")).is_ok_and(|w| w.contains(&wanted));
    let mut orders: Vec<PathBuf> = found.filter_map(|entry| Some(entry.ok()?.path())).filter(mine).collect();
    orders.sort_by(|a, b| b.cmp(a)); // newest first
    let id = |o: &PathBuf| o.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let events = |o: &PathBuf| fs::read_to_string(o.join("events.jsonl")).unwrap_or_default();
    let alive =
        |o: &PathBuf| o.join("pid").exists() && EngineOrder::open(&Settings::from_env(), &project, &id(o)).is_ok_and(|o| o.running());
    let shown =
        orders.iter().find(|o| alive(o)).or_else(|| orders.iter().find(|o| events(o).contains("\"order.started\""))).or(orders.first());
    Ok(shown.map(|o| Order { id: id(o), events: events(o), alive: alive(o) }))
}

/// The engine program: CFACTORY_BIN, else the one built beside this app.
fn program() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("CFACTORY_BIN") {
        return Ok(path.into());
    }
    Ok(env::current_exe().map_err(|e| e.to_string())?.with_file_name("cfactory"))
}

/// What the arrows of a drawing leave unclear, as the engine's JSON.
#[tauri::command]
async fn notes(workflow: String) -> Result<String, String> {
    consult("notes", &workflow)
}

/// Fuller descriptions of the steps the drawing asks for, as the engine's JSON.
#[tauri::command]
async fn describe(workflow: String) -> Result<String, String> {
    consult("describe", &workflow)
}

/// Gives the engine a drawing and waits for what an AI says about it.
fn consult(what: &str, workflow: &str) -> Result<String, String> {
    let mut child = Command::new(program()?)
        .arg(what)
        .current_dir(project()?)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the engine: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(workflow.as_bytes()).map_err(|e| e.to_string())?;
    }
    let done = child.wait_with_output().map_err(|e| e.to_string())?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
    if done.status.success() { Ok(text(&done.stdout)) } else { Err(text(&done.stderr)) }
}

/// Starts the engine and leaves it running. A refusal comes at once and is passed on.
#[tauri::command]
async fn engine(args: Vec<String>) -> Result<(), String> {
    let complaint = env::temp_dir().join(format!("cfactory-{}-{}.err", std::process::id(), args.first().map_or("", String::as_str)));
    let mut child = Command::new(program()?)
        .args(&args)
        .current_dir(project()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(&complaint).map_err(|e| e.to_string())?)
        .spawn()
        .map_err(|e| format!("Could not start the engine: {e}"))?;
    for _ in 0..20 {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            let said = fs::read_to_string(&complaint).unwrap_or_default();
            return if status.success() || said.is_empty() { Ok(()) } else { Err(said.trim().into()) };
        }
        thread::sleep(Duration::from_millis(50));
    }
    thread::spawn(move || child.wait()); // collect it when it ends
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![save_workflow, load_workflow, list_workflows, latest_order, engine, notes, describe])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_both_files_and_refuses_a_path_as_a_name() {
        let project = env::temp_dir().join(format!("cfactory-test-{}", std::process::id()));
        write(&project, "one", "{}", "# one").unwrap();
        let folder = project.join("one");
        assert_eq!(fs::read_to_string(folder.join("one.json")).unwrap(), "{}");
        assert_eq!(fs::read_to_string(folder.join("one.md")).unwrap(), "# one");
        assert!(write(&project, "../out", "", "").is_err());
        let updates = || fs::read_to_string(folder.join("one.history.jsonl")).map_or(0, |h| h.lines().count());
        write(&project, "one", "{\"x\": 1}", "# one").unwrap();
        assert_eq!(updates(), 0, "the first save and a moved box are not updates");
        write(&project, "one", "{}", "# one, changed").unwrap();
        assert_eq!(updates(), 1);
        fs::remove_dir_all(project).unwrap();
    }
}
