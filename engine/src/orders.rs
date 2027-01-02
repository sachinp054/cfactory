//! An order: one run of a workflow. Everything it has been through is read back from its events.
//!
//! The small tasks of an order: one step lists them in the "Tasks" file box, and the step that reads
//! the box does them one at a time.

use crate::Halt;
use crate::agents::{self, Config, Run, Tool};
use crate::workflow::{self, Flow, Node};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

/// How often a tool at work is looked at.
const LOOK_EVERY: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 5 });

/// What was seen of the one at work: when last, its last sign of life, the files and how much it had printed then,
/// and its steps and repeats up to the last change of a file.
struct Looked {
    at: Instant,
    life: Instant,
    files: u64,
    printed: u64,
    before: (usize, usize),
    asked: Option<Asked>,
}

/// The last time it was asked about, and whether anyone answered.
#[derive(Clone, Copy)]
struct Asked {
    rounds: usize,
    silent: bool,
    answered: bool,
}

/// Where CFactory's own settings, prompts and records are, and who is giving the orders.
#[derive(Clone)]
pub struct Settings {
    pub home: PathBuf,
    pub config: PathBuf,
    /// The saved workflows, for every project.
    pub workflows: PathBuf,
    /// The tools of the factory.
    pub tools: PathBuf,
    /// CFactory's records across projects.
    pub data: PathBuf,
    /// "you" or "autopilot".
    pub by: String,
    /// The cfactory program itself, for starting more of it.
    pub program: PathBuf,
}

impl Settings {
    pub fn from_env() -> Self {
        let home = env::var_os("CFACTORY_HOME").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."), PathBuf::from);
        let config = env::var_os("CFACTORY_CONFIG").map_or_else(|| home.join("config/models.json"), PathBuf::from);
        let data = env::var_os("CFACTORY_DATA")
            .map_or_else(|| Path::new(&env::var_os("HOME").unwrap_or_default()).join(".cfactory"), PathBuf::from);
        let by = env::var("CFACTORY_BY").unwrap_or_else(|_| "you".into());
        let program = env::current_exe().unwrap_or_else(|_| "cfactory".into());
        let workflows = env::var_os("CFACTORY_WORKFLOWS").map_or_else(|| home.join("workflows"), PathBuf::from);
        let tools = env::var_os("CFACTORY_TOOLS").map_or_else(|| home.join("tools"), PathBuf::from);
        Settings { home, config, workflows, tools, data, by, program }
    }

    /// Keeps the list of projects that have had an order.
    pub(crate) fn register(&self, project: &Path) -> Result<(), Halt> {
        fs::create_dir_all(&self.data)?;
        let (list, line) = (self.data.join("projects"), project.display().to_string());
        if !fs::read_to_string(&list).unwrap_or_default().lines().any(|l| l == line) {
            writeln!(fs::OpenOptions::new().create(true).append(true).open(list)?, "{line}")?;
        }
        Ok(())
    }

    /// Whether this is a folder orders can be worked in: a git one, or one that has had an order.
    pub(crate) fn works_in(&self, folder: &Path) -> bool {
        // Your home folder holds CFactory's own records, and is no project.
        env::var_os("HOME").is_none_or(|home| folder != Path::new(&home))
            && (folder.join(".cfactory").is_dir() || folder.join(".git").exists())
    }

    /// The shell commands agents may run: those in config/allow.json, and any you add for a project
    /// in your own allow.json, which no project can write to.
    pub(crate) fn allowed(&self, project: &Path) -> Result<Vec<String>, Halt> {
        fn read<T: serde::de::DeserializeOwned + Default>(file: PathBuf) -> Result<T, Halt> {
            let Ok(text) = fs::read_to_string(&file) else {
                return Ok(T::default());
            };
            serde_json::from_str(&text).map_err(|e| Halt::Broken(format!("{}: {e}", file.display())))
        }
        let mut all: Vec<String> = read(self.home.join("config/allow.json"))?;
        let mut own: HashMap<PathBuf, Vec<String>> = read(self.data.join("allow.json"))?;
        all.extend(own.remove(project).unwrap_or_default());
        Ok(all)
    }

    /// The one file that holds CFactory's shell.
    pub(crate) fn shell(&self) -> PathBuf {
        self.home.join("config/commands.sh")
    }

    pub(crate) fn models(&self) -> Result<Config, Halt> {
        let broken = |why: String| Halt::Broken(format!("{}: {why}", self.config.display()));
        let text = fs::read_to_string(&self.config).map_err(|e| broken(e.to_string()))?;
        let mut config: Config = serde_json::from_str(&text).map_err(|e| broken(e.to_string()))?;
        // A program given by a relative path is one of CFactory's own, wherever the step runs.
        let programs = config.tools.iter_mut().flat_map(|t| [t.command.first_mut(), t.before.first_mut()]).flatten();
        for program in programs.filter(|p| p.contains('/')) {
            *program = self.home.join(&*program).display().to_string(); // joining keeps a full path as it is
        }
        config.fence = self.home.join("config/fence.sb");
        Ok(config)
    }
}

/// The file box, and the file, for what later orders should know.
const LESSONS: &str = "lessons";

/// A step is told only the newest lessons, this many characters of them.
const LESSONS_KEPT: usize = 8000;

/// How often autopilot may resume a failed order before the owner has to.
const REPAIRS: u32 = 3;

/// Does a step's work and gives back the reply.
pub type Agent<'a> = dyn FnMut(&Order, &Node, &str) -> Result<String, Halt> + 'a;

pub struct Order {
    pub project: PathBuf,
    pub id: String,
    pub folder: PathBuf,
    pub flow: Flow,
    settings: Settings,
}

impl Order {
    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn open(settings: &Settings, project: &Path, id: &str) -> Result<Order, Halt> {
        if !workflow::plain(id) {
            return Err(Halt::Refused("That is not an order id".into()));
        }
        let folder = project.join(".cfactory/orders").join(id);
        if !folder.is_dir() {
            return Err(Halt::Refused(format!("No such order: {id}")));
        }
        let flow = workflow::load(&folder.join("workflow.json"))?;
        Ok(Order { project: project.into(), id: id.into(), folder, flow, settings: settings.clone() })
    }

    pub fn create(settings: &Settings, project: &Path, name: &str, description: &str) -> Result<Order, Halt> {
        let flow = workflow::load(&workflow::path_of(&settings.workflows, name, "json")?)?;
        let errors = workflow::runnable(&flow);
        if !errors.is_empty() {
            return Err(Halt::Refused(errors.join(". ")));
        }
        let template = workflow::path_of(&settings.workflows, name, "md")?;
        let template =
            fs::read_to_string(template).map_err(|_| Halt::Refused(format!("{name}.md is missing; save the workflow in the canvas")))?;
        let mut random = [0u8; 2];
        fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let id = format!("{}{:02x}{:02x}", chrono::Local::now().format("%Y%m%d-%H%M%S-"), random[0], random[1]);
        let orders = project.join(".cfactory/orders");
        fs::create_dir_all(&orders)?;
        fs::create_dir(orders.join(&id))?;
        // Its own copy, so that editing the workflow does not change a running order.
        let copy = serde_json::to_string_pretty(&flow).map_err(|e| Halt::Broken(e.to_string()))?;
        fs::write(orders.join(&id).join("workflow.json"), copy)?;
        fs::write(orders.join(&id).join("order.md"), template.replace("{{ORDER_DESCRIPTION}}", description))?;
        let order = Order::open(settings, project, &id)?;
        order.emit("order.queued", json!({"workflow": name, "description": description}))?;
        settings.register(project)?;
        Ok(order)
    }

    // --- events and control ----------------------------------------------

    pub fn emit(&self, event: &str, fields: Value) -> Result<(), Halt> {
        let mut entry = json!({"ts": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(), "event": event});
        let mut said = event.to_string();
        for (key, value) in fields.as_object().into_iter().flatten() {
            entry[key] = value.clone();
            if ["step", "outcome", "reason"].contains(&key.as_str()) {
                said += &format!(" {key}={}", value.as_str().unwrap_or_default());
            }
        }
        let mut log = fs::OpenOptions::new().create(true).append(true).open(self.folder.join("events.jsonl"))?;
        log.write_all(format!("{entry}\n").as_bytes())?;
        writeln!(std::io::stdout(), "{said}").ok(); // nobody may be listening
        Ok(())
    }

    pub fn events(&self) -> Result<Vec<Value>, Halt> {
        let text = fs::read_to_string(self.folder.join("events.jsonl"))?;
        Ok(text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect())
    }

    pub fn control(&self) -> String {
        fs::read_to_string(self.folder.join("control")).unwrap_or_default().trim().into()
    }

    pub fn ask_to(&self, what: &str) -> Result<(), Halt> {
        Ok(fs::write(self.folder.join("control"), format!("{what}\n"))?)
    }

    /// Whoever drives an order holds a lock on its pid file, which goes when they do, however they go.
    pub fn running(&self) -> bool {
        let pid = fs::File::open(self.folder.join("pid"));
        pid.is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    }

    pub fn state(&self) -> Result<String, Halt> {
        let events = self.events()?;
        let last = events.iter().rev().filter_map(|e| e["event"].as_str()).find(|e| e.starts_with("order."));
        Ok(match last {
            Some("order.started" | "order.resumed") if self.running() => "running".into(),
            Some("order.started" | "order.resumed") => "interrupted".into(),
            other => other.and_then(|e| e.strip_prefix("order.")).unwrap_or_default().into(),
        })
    }

    pub fn next_step(&self) -> Result<Option<String>, Halt> {
        let events = self.events()?;
        Ok(match events.iter().rev().find(|e| e["event"] == "step.done" && e["after_failure"] != true) {
            Some(done) => done["next"].as_str().map(String::from),
            None => workflow::entries(&self.flow).first().map(|n| n.id.clone()),
        })
    }

    /// What an approval step is waiting to be told, if the order waits for that.
    pub fn waiting(&self) -> Result<Option<Value>, Halt> {
        let events = self.events()?;
        let last =
            events.into_iter().rev().find(|e| e["event"].as_str().is_some_and(|k| k.starts_with("approval.") || k.starts_with("step.")));
        Ok(last.filter(|e| e["event"] == "approval.waiting"))
    }

    /// Puts a halted order back in the queue, with the answer it waited for if any.
    pub fn resume(&self, answer: Option<&str>, advice: Option<&str>) -> Result<(), Halt> {
        let state = self.state()?;
        if ["completed", "stopped", "running"].contains(&state.as_str()) {
            return Err(Halt::Refused(format!("Order {} is {state}", self.id)));
        }
        if self.settings.by == "autopilot" {
            self.refuse_autopilot(&state, answer)?;
        }
        if state == "queued" && answer.is_none() {
            return Ok(()); // it only needs the queue to be run
        }
        let waiting = self.waiting()?;
        let choices: Vec<&str> =
            waiting.iter().flat_map(|w| w["choices"].as_array().into_iter().flatten().filter_map(Value::as_str)).collect();
        match answer {
            Some(choice) if waiting.is_some() && choices.contains(&choice) => {
                self.emit(
                    "approval.answered",
                    json!({"step": waiting.as_ref().map(|w| &w["step"]), "choice": choice, "by": self.settings.by}),
                )?;
            }
            Some(_) => {
                let listed = if waiting.is_some() { choices.join(", ") } else { "none".into() };
                return Err(Halt::Refused(format!("Nothing is waiting for that answer. Choices: {listed}")));
            }
            None if waiting.is_some() => {
                return Err(Halt::Refused(format!("This order waits for your answer: cfactory answer {} {}", self.id, choices.join("|"))));
            }
            None => {}
        }
        fs::remove_file(self.folder.join("control")).ok();
        let mut queued = json!({"by": self.settings.by});
        if let Some(advice) = advice {
            queued["advice"] = advice.into();
        }
        self.emit("order.queued", queued)
    }

    /// What autopilot leaves to the owner.
    fn refuse_autopilot(&self, state: &str, answer: Option<&str>) -> Result<(), Halt> {
        let refused = |why: &str| Err(Halt::Refused(format!("{why}; it is for the owner to decide")));
        if answer.is_some() {
            return refused("This answers an approval");
        }
        if !self.control().is_empty() {
            return refused("The order was paused or stopped on request");
        }
        if state != "failed" {
            return Ok(());
        }
        let events = self.events()?;
        let failed =
            events.iter().rev().find(|e| e["event"] == "step.failed" && e["after_failure"] != true).and_then(|e| e["step"].as_str());
        if self.flow.nodes.iter().any(|n| Some(n.id.as_str()) == failed && n.kind == "approval") {
            return refused("An approval was not given");
        }
        // Repairs since the owner last stepped in.
        let (mut repairs, mut after_failure) = (0, false);
        for event in &events {
            match (event["event"].as_str(), event["by"].as_str()) {
                (Some("order.queued"), Some("autopilot")) => repairs += u32::from(after_failure),
                (Some("order.queued"), Some(_)) => repairs = 0,
                _ => {}
            }
            if event["event"].as_str().is_some_and(|k| k.starts_with("order.")) {
                after_failure = event["event"] == "order.failed";
            }
        }
        if repairs >= REPAIRS { refused(&format!("{REPAIRS} repairs have failed")) } else { Ok(()) }
    }

    /// Whether it is in the queue because someone resumed or answered it.
    fn sent_back(&self) -> Result<bool, Halt> {
        Ok(self.events()?.iter().rev().find(|e| e["event"] == "order.queued").is_some_and(|e| e["by"].is_string()))
    }

    // --- running ---------------------------------------------------------

    /// Does a step's work with the AI tools.
    pub fn use_tools(order: &Order, node: &Node, prompt: &str) -> Result<String, Halt> {
        order.ask_tool(node, prompt)
    }

    /// Takes steps until the workflow ends or something halts it. Returns the state.
    pub fn drive(&self, agent: &mut Agent) -> Result<String, Halt> {
        let pid = self.folder.join("pid");
        let mut held = fs::OpenOptions::new().create(true).write(true).truncate(false).open(&pid)?;
        if held.try_lock().is_err() {
            thread::sleep(Duration::from_millis(50)); // someone only looking holds it for a moment
            held.try_lock().map_err(|_| Halt::Refused(format!("Order {} is already running", self.id)))?;
        }
        held.set_len(0)?;
        write!(held, "{}", std::process::id())?;
        let begun = self.events()?.iter().any(|e| e["event"] == "order.started");
        if !begun {
            self.checkpoint()?;
        }
        self.emit(if begun { "order.resumed" } else { "order.started" }, json!({}))?;
        let ended = match self.steps(agent) {
            Err(Halt::Stopped) => self.emit("order.stopped", json!({})),
            Err(Halt::OutOfCredit) => self.emit("order.paused", json!({"reason": "no AI tool has credit"})),
            Err(Halt::Paused) => self.emit("order.paused", json!({})),
            other => other,
        };
        fs::remove_file(pid).ok();
        ended?;
        self.state()
    }

    /// Keeps what the project held before the order touched it. A folder without git has none.
    fn checkpoint(&self) -> Result<(), Halt> {
        let saved = Command::new("/bin/sh")
            .arg(self.settings.shell())
            .args(["checkpoint", &self.id])
            .current_dir(&self.project)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if saved.is_ok_and(|s| s.success()) {
            self.emit("checkpoint.saved", json!({"ref": format!("refs/cfactory/{}", self.id)}))?;
        }
        Ok(())
    }

    fn steps(&self, agent: &mut Agent) -> Result<(), Halt> {
        let mut next = self.next_step()?;
        while let Some(step) = next {
            match self.control().as_str() {
                "pause" => return self.emit("order.paused", json!({})),
                "stop" => return self.emit("order.stopped", json!({})),
                _ => {}
            }
            if !self.take(&step, agent)? {
                return Ok(());
            }
            next = self.next_step()?;
        }
        self.emit("order.completed", json!({}))
    }

    /// One step. False when the order cannot go on for now.
    fn take(&self, step: &str, agent: &mut Agent) -> Result<bool, Halt> {
        let node = self.flow.nodes.iter().find(|n| n.id == step).ok_or_else(|| Halt::Broken(format!("No step {step} in this order")))?;
        let allowed = workflow::choices(&self.flow, step);
        let mut answered = None;
        if node.kind == "approval" {
            let events = self.events()?;
            let last = events
                .into_iter()
                .rev()
                .find(|e| e["step"] == step && e["event"].as_str().is_some_and(|k| k.starts_with("approval.") || k.starts_with("step.")));
            answered = last.filter(|e| e["event"] == "approval.answered").and_then(|e| e["choice"].as_str().map(String::from));
            if answered.is_none() {
                let choices = if allowed.is_empty() { vec!["yes".to_string(), "no".to_string()] } else { allowed };
                self.emit("approval.waiting", json!({"step": step, "choices": choices}))?;
                self.emit("order.paused", json!({"reason": "waiting for your answer"}))?;
                return Ok(false);
            }
        }
        self.emit("step.started", json!({"step": step}))?;
        let done = self.outcome(node, &allowed, answered, agent).and_then(|(outcome, summary)| {
            if matches!(node.kind.as_str(), "command" | "approval") {
                // It writes no reply of its own, so what happened is what it has to say.
                for file in workflow::writes(&self.flow, step) {
                    self.note_down(file, node.name(), &format!("{outcome}. {summary}"))?;
                }
            }
            self.finish(node, &outcome, &summary)
        });
        match done {
            Err(Halt::Failed(reason)) => {
                self.emit("step.failed", json!({"step": step, "reason": reason}))?;
                // The lessons are for what was learnt, not for every failure.
                for file in self.flow.nodes.iter().filter(|n| workflow::is_file(&self.flow, &n.id) && workflow::stem(n) != LESSONS) {
                    self.note_down(file, &format!("{} failed", node.name()), &reason)?;
                }
                self.look_back(step, agent)?;
                self.emit("order.failed", json!({"reason": reason}))?;
                Ok(false)
            }
            other => other.map(|()| true),
        }
    }

    /// Adds what a step has to say to a file the drawing gives it.
    /// What the steps of this order's workflow have learnt, kept in the workflow's folder.
    pub(crate) fn lessons(&self) -> PathBuf {
        let name = self.flow.other.get("name").and_then(Value::as_str).filter(|n| workflow::plain(n)).unwrap_or_default();
        self.settings.workflows.join(name).join(format!("{LESSONS}.md"))
    }

    fn note_down(&self, file: &Node, from: &str, text: &str) -> Result<(), Halt> {
        let stem = workflow::stem(file);
        // Lessons are kept for later orders; every other file is this order's.
        let path = if stem == LESSONS { self.lessons() } else { self.folder.join(format!("{stem}.md")) };
        let mut written = fs::OpenOptions::new().create(true).append(true).open(path)?;
        Ok(writeln!(written, "## {from}\n{}\n", text.trim())?)
    }

    fn handover(&self, node: &Node, outcome: &str, summary: &str) -> Result<(), Halt> {
        Ok(fs::write(self.folder.join(format!("{}.md", node.id)), format!("# {}\n\nOutcome: {outcome}\n\n{summary}\n", node.title))?)
    }

    /// After a failure, a last step that reads a file still runs, to learn from it.
    fn look_back(&self, failed: &str, agent: &mut Agent) -> Result<(), Halt> {
        let learns = |n: &&Node| {
            n.id != failed
                && n.kind != "approval"
                && workflow::out_of(&self.flow, &n.id).is_empty()
                && !workflow::reads(&self.flow, &n.id).is_empty()
        };
        for node in self.flow.nodes.iter().filter(learns) {
            self.emit("step.started", json!({"step": node.id}))?;
            match self.outcome(node, &[], None, agent) {
                Ok((outcome, summary)) => {
                    self.handover(node, &outcome, &summary)?;
                    self.emit("step.done", json!({"step": node.id, "outcome": outcome, "summary": summary, "edge": null, "loop": false, "next": null, "after_failure": true}))?;
                }
                // The order has failed already; this only says that nothing was learnt.
                Err(halt) => {
                    self.emit("step.failed", json!({"step": node.id, "reason": crate::screen::said(halt), "after_failure": true}))?
                }
            }
        }
        Ok(())
    }

    fn outcome(&self, node: &Node, allowed: &[String], answered: Option<String>, agent: &mut Agent) -> Result<(String, String), Halt> {
        match node.kind.as_str() {
            "approval" => {
                let choice = answered.unwrap_or_default();
                if allowed.is_empty() && choice != "yes" {
                    return Err(Halt::Failed("not approved".into()));
                }
                Ok((choice, "Answered by the owner.".into()))
            }
            "command" => self.command(node, allowed),
            _ => self.reply(node, allowed, agent),
        }
    }

    /// A fresh log for every call, so that a loop or a retry overwrites nothing.
    pub(crate) fn new_log(&self, step: &str) -> PathBuf {
        (1..).map(|n| self.folder.join(format!("{step}.{n}.log"))).find(|p| !p.exists()).unwrap_or_default()
    }

    fn command(&self, node: &Node, allowed: &[String]) -> Result<(String, String), Halt> {
        let line = node.detail("command").unwrap_or_default();
        let log = self.new_log(&node.id);
        let timeout = self.settings.models()?.timeout_seconds;
        let (code, output) = agents::execute(Run::Shell(line), &self.project, &log, &|| self.stopped(), timeout, "")?;
        let mut outcome = if code == 0 { "pass" } else { "fail" }.to_string();
        if !allowed.is_empty() {
            let find = |word: &str| allowed.iter().find(|a| a.to_lowercase() == word);
            // Exit code 0 also takes the way without a note; a failure only when another arrow says "pass".
            let rest = || match code {
                0 => find("otherwise").or_else(|| find("done")),
                _ => find("pass").and_then(|_| find("otherwise")),
            };
            let label = find(&outcome).or_else(rest);
            outcome =
                label.cloned().ok_or_else(|| Halt::Failed(format!("the command ended with {outcome}, and no arrow is labelled so")))?;
        } else if code != 0 {
            return Err(Halt::Failed(format!("the command failed with exit code {code}")));
        }
        Ok((outcome, format!("Exit code {code}.\n{}", agents::tail(&output, 2000))))
    }

    fn reply(&self, node: &Node, allowed: &[String], agent: &mut Agent) -> Result<(String, String), Halt> {
        // A step that reads the list of tasks does them one at a time, in place of one large call.
        if let Some((list, done)) = self.pending_tasks(node)? {
            let summary = self.work_through(node, &list, &done, agent)?;
            for file in workflow::writes(&self.flow, &node.id) {
                self.note_down(file, node.name(), &summary)?;
            }
            if allowed.is_empty() {
                return Ok(("done".into(), summary));
            }
        }
        let mut prompt = self.prompt(node, allowed)?;
        let mut wanting = String::new();
        for attempt in 1..=2 {
            wanting = "Your last reply did not end with that JSON line. End with it.".into();
            if let Some((outcome, summary, said)) = agents::answer(&agent(self, node, &prompt)?, allowed) {
                let files = workflow::writes(&self.flow, &node.id);
                let lists = files.iter().any(|f| workflow::stem(f) == TASKS);
                let list = if lists { list(&said[TASKS]) } else { None };
                let permitted = self.settings.allowed(&self.project)?;
                let refused = list.iter().flatten().find(|t| !t.check.is_empty() && !may_run(&t.check, &permitted));
                if lists && list.is_none() {
                    wanting = "\"tasks\" in that JSON line must be an array of objects, each with \"title\" and \"do\".".into();
                } else if let Some(task) = refused {
                    wanting = format!(
                        "The check `{}` cannot be run. A check is one command, with no cd, && or pipe, matching one of: {}. \
                         Give every task such a check, or an empty one if none fits.",
                        task.check,
                        permitted.join(", ")
                    );
                } else {
                    for file in files.into_iter().filter(|f| workflow::stem(f) != TASKS) {
                        match &said[workflow::stem(file).as_str()] {
                            Value::Null => {}
                            Value::String(text) if text.trim().is_empty() => {}
                            Value::String(text) => self.note_down(file, node.name(), text)?,
                            other => self.note_down(file, node.name(), &other.to_string())?,
                        }
                    }
                    if let Some(list) = list {
                        self.plan(node, &list)?;
                    }
                    return Ok((outcome, summary));
                }
            }
            self.emit("reply.invalid", json!({"step": node.id, "attempt": attempt}))?;
            prompt += &format!("\n{wanting}\n");
        }
        Err(Halt::Failed(format!("no valid reply after two tries. {wanting}")))
    }

    fn ask_tool(&self, node: &Node, prompt: &str) -> Result<String, Halt> {
        let level = node.detail("level").unwrap_or("standard");
        let log = self.new_log(&node.id);
        let mut config = self.settings.models()?;
        // A task is small: one that hangs is given up on much sooner than a whole step.
        config.timeout_seconds = agents::NO_LIMIT;
        // Putting right what was sent back is implementation too, though it is no task of the list.
        let implements =
            node.details.contains_key("task") || workflow::reads(&self.flow, &node.id).iter().any(|f| workflow::stem(f) == TASKS);
        let names = turns(&config, level, implements, node.detail("tried").unwrap_or_default(), &resting(&self.events()?));
        config.order.insert(level.to_string(), names);
        fs::remove_file(self.folder.join("verdict")).ok(); // said of an earlier call
        let looked = RefCell::new(self.first_look());
        let at_work = RefCell::new(String::new());
        let begins = |tool: &Tool| {
            if *at_work.borrow() == tool.name {
                return None;
            }
            at_work.replace(tool.name.clone());
            looked.replace(self.first_look());
            self.emit("tool.started", json!({"step": node.id, "tool": tool.name})).err()
        };
        let (reply, used) = agents::ask(
            &config,
            level,
            &self.settings.allowed(&self.project)?,
            prompt,
            &self.project,
            &log,
            &|tool| {
                begins(tool)
                    .or_else(|| self.stopped())
                    .or_else(|| self.nowhere(&node.id, &tool.name, tool.output == "claude-stream", &log, &looked).unwrap_or_else(Some))
            },
            &mut |tool, reason| self.emit("tool.exhausted", json!({"step": node.id, "tool": tool, "reason": reason})),
        )?;
        self.emit("tool.used", json!({"step": node.id, "tool": used.tool, "model": used.model, "fenced": used.fenced}))?;
        Ok(reply)
    }

    fn stopped(&self) -> Option<Halt> {
        (self.control() == "stop").then_some(Halt::Stopped)
    }

    fn first_look(&self) -> Looked {
        Looked { at: Instant::now(), life: Instant::now(), files: self.files_now(), printed: 0, before: (0, 0), asked: None }
    }

    /// What someone who looked at the tool at work wants: "switch" or "keep".
    pub fn say_of_tool(&self, verdict: &str) -> Result<(), Halt> {
        Ok(fs::write(self.folder.join("verdict"), verdict)?)
    }

    /// Why what is at work, a tool or a check, should make way, if it should. Going in circles is plain to see. Many
    /// steps or a long silence may be honest work, so those are asked about and never end it while it shows signs of life.
    fn nowhere(&self, step: &str, name: &str, steps_shown: bool, log: &Path, looked: &RefCell<Looked>) -> Result<Option<Halt>, Halt> {
        let mut looked = looked.borrow_mut();
        if looked.at.elapsed() < LOOK_EVERY {
            return Ok(None);
        }
        looked.at = Instant::now();
        let verdict = fs::read_to_string(self.folder.join("verdict")).unwrap_or_default();
        fs::remove_file(self.folder.join("verdict")).ok();
        let over = |why: String| Ok(Some(Halt::Failed(why)));
        if verdict == "switch" {
            return over("it was told to make way".into());
        }
        let progress = self.settings.models().map(|c| c.progress).unwrap_or_default();
        let counted = if steps_shown { agents::getting_nowhere(&String::from_utf8_lossy(&fs::read(log)?)) } else { (0, 0) };
        // Files also change by a command, which the steps do not show.
        let files = self.files_now();
        let size = |file: &Path| fs::metadata(file).map_or(0, |m| m.len());
        let printed = size(log) + size(&PathBuf::from(format!("{}.did", log.display())));
        if files != looked.files || counted.0 < looked.before.0 {
            looked.before = if files != looked.files { counted } else { (0, 0) };
            looked.asked = None;
        }
        if files != looked.files || printed != looked.printed {
            looked.life = Instant::now();
            looked.asked = looked.asked.filter(|asked| !asked.silent);
        }
        (looked.files, looked.printed) = (files, printed);
        let steps = counted.0 - looked.before.0;
        let repeats = counted.1.saturating_sub(looked.before.1);
        if repeats >= progress.end_after_repeats {
            return over(format!("it went in circles: {repeats} repeated steps since a file last changed"));
        }
        if let (Some(asked), "keep") = (&mut looked.asked, verdict.as_str()) {
            asked.answered = true;
            self.emit("tool.kept", json!({"step": step, "tool": name, "by": self.settings.by}))?;
        }
        let silent = looked.life.elapsed().as_secs();
        let is_silent = silent >= progress.ask_after_silent_seconds;
        let rounds =
            if is_silent { (silent / progress.ask_after_silent_seconds.max(1)) as usize } else { steps / progress.ask_after_steps.max(1) };
        let before = looked.asked.filter(|asked| asked.silent == is_silent);
        if rounds > before.map_or(0, |asked| asked.rounds) {
            let why = if is_silent {
                format!("no sign of work for {} minutes", silent / 60)
            } else {
                format!("{steps} steps without changing a file")
            };
            if is_silent && before.is_some_and(|asked| !asked.answered) {
                return over(format!("{why}, and nobody said to keep it"));
            }
            self.emit("tool.quiet", json!({"step": step, "tool": name, "reason": why}))?;
            looked.asked = Some(Asked { rounds, silent: is_silent, answered: false });
        }
        Ok(None)
    }

    /// A mark that differs whenever a file of the project that git does not ignore has changed, or a commit was made.
    fn files_now(&self) -> u64 {
        let git = |words: &[&str]| {
            let done = Command::new("git").arg("--no-optional-locks").args(words).current_dir(&self.project).stderr(Stdio::null()).output();
            done.map(|d| d.stdout).unwrap_or_default()
        };
        let mut mark = DefaultHasher::new();
        git(&["rev-parse", "HEAD"]).hash(&mut mark);
        for entry in
            git(&["status", "--porcelain", "-z", "-uall", "--", ".", ":(exclude).cfactory"]).split(|b| *b == 0).filter(|e| e.len() > 3)
        {
            entry.hash(&mut mark);
            let file = self.project.join(String::from_utf8_lossy(&entry[3..]).as_ref());
            fs::metadata(file).ok().and_then(|m| m.modified().ok()).hash(&mut mark);
        }
        mark.finish()
    }

    fn prompt(&self, node: &Node, allowed: &[String]) -> Result<String, Halt> {
        let events = self.events()?;
        let done: Vec<&Value> = events.iter().filter(|e| e["event"] == "step.done" && e["after_failure"] != true).collect();
        let mut handovers: Vec<String> = Vec::new();
        for step in done.iter().filter_map(|e| e["step"].as_str()) {
            let line = format!("- .cfactory/orders/{}/{step}.md", self.id);
            if !handovers.contains(&line) {
                handovers.push(line);
            }
        }
        for file in workflow::reads(&self.flow, &node.id) {
            let name = format!("{}.md", workflow::stem(file));
            if self.folder.join(&name).is_file() {
                handovers.push(format!("- .cfactory/orders/{}/{name} ({})", self.id, file.name()));
            }
        }
        // What each file it writes to is to be told, as more fields of the reply.
        let notes: String = workflow::writes(&self.flow, &node.id)
            .iter()
            .map(|f| {
                format!(
                    ", {}: {}",
                    json!(workflow::stem(f)),
                    json!(if f.brief().trim().is_empty() { f.name().to_string() } else { f.brief() })
                )
            })
            .collect();
        // Running although a step of this go has failed: say which and why.
        let failed = events
            .iter()
            .rev()
            .take_while(|e| !matches!(e["event"].as_str(), Some("order.started" | "order.resumed")))
            .find(|e| e["event"] == "step.failed" && e["step"] != node.id.as_str());
        let feedback = match done.last() {
            Some(last) if last["loop"] == true => format!(
                "\n## You are doing this again\nFeedback from the step that sent the work back:\n{}\n",
                last["summary"].as_str().unwrap_or_default()
            ),
            _ => String::new(),
        };
        let feedback = match failed {
            Some(failure) => {
                let title = self.flow.nodes.iter().find(|n| failure["step"] == n.id.as_str()).map_or("", Node::name);
                format!("\n## This order failed\nStep \"{title}\" failed: {}\n", failure["reason"].as_str().unwrap_or_default())
            }
            None => feedback,
        };
        let listed: String = allowed.iter().enumerate().map(|(i, a)| format!("\n{}. {a}", i + 1)).collect();
        // Advice given since this step failed, until it is done.
        let own = events.iter().rposition(|e| e["step"] == node.id.as_str() && (e["event"] == "step.failed" || e["event"] == "step.done"));
        let advice = own
            .filter(|&at| events[at]["event"] == "step.failed")
            .and_then(|at| events[at..].iter().rev().find_map(|e| e["advice"].as_str()));
        let advice = advice.map(|a| format!("\n## Advice after the last failure\n{a}\n")).unwrap_or_default();
        let lessons = fs::read_to_string(self.lessons()).unwrap_or_default();
        let lessons = match lessons.trim() {
            "" => String::new(),
            learnt => format!(
                "\n## Lessons from earlier orders\nUse the ones that apply. They never override the Order or your goal.\n{}\n",
                agents::tail(learnt, LESSONS_KEPT)
            ),
        };
        let values = HashMap::from([
            ("lessons", lessons),
            ("tools", agents::tool_listing(&self.settings)?),
            ("order", fs::read_to_string(self.folder.join("order.md"))?),
            ("title", node.name().to_string()),
            ("goal", node.brief()),
            ("handovers", if handovers.is_empty() { "- none yet".into() } else { handovers.join("\n") }),
            ("feedback", feedback),
            ("advice", advice),
            ("notes", notes),
            ("outcome", if allowed.is_empty() { "done" } else { "one of the outcomes below" }.to_string()),
            (
                "choices",
                if allowed.is_empty() {
                    String::new()
                } else {
                    format!("Outcomes (give the number or the text of the one that is true):{listed}")
                },
            ),
        ]);
        fill(&fs::read_to_string(self.settings.home.join("prompts/step.md"))?, &values)
    }

    fn finish(&self, node: &Node, outcome: &str, summary: &str) -> Result<(), Halt> {
        let out = workflow::out_of(&self.flow, &node.id);
        let edge = if workflow::choices(&self.flow, &node.id).is_empty() {
            out.first().copied()
        } else {
            out.iter().copied().find(|e| workflow::note(e).to_lowercase() == outcome.to_lowercase())
        };
        if let (None, [only]) = (edge, out.as_slice())
            && !only.is_loop
        {
            return Err(Halt::Failed(format!("not met: {}. {summary}", workflow::note(only))));
        }
        if let Some(edge) = edge.filter(|e| e.is_loop) {
            // Rounds count from the last failure, so that a resumed order gets them again.
            let events = self.events()?;
            let since = events.iter().rposition(|e| e["event"] == "order.failed").unwrap_or(0);
            let taken = events[since..].iter().filter(|e| e["event"] == "step.done" && e["edge"] == edge.id.as_str()).count();
            let limit = edge.max_retries.unwrap_or(workflow::DEFAULT_RETRIES);
            if taken >= limit as usize {
                return Err(Halt::Failed(format!("retry limit of {limit} reached. {summary}").trim_end().to_string()));
            }
        }
        self.handover(node, outcome, summary)?;
        self.emit(
            "step.done",
            json!({"step": node.id, "outcome": outcome, "summary": summary, "edge": edge.map(|e| &e.id),
                   "loop": edge.is_some_and(|e| e.is_loop), "next": edge.map(|e| &e.to)}),
        )
    }
}

/// A template with its {holes} filled, in one pass, so that braces in what goes in stay as they are.
pub(crate) fn fill(text: &str, values: &HashMap<&str, String>) -> Result<String, Halt> {
    let holes = regex::Regex::new(r"\{(\w+)\}").map_err(|e| Halt::Broken(e.to_string()))?;
    Ok(holes.replace_all(text, |m: &regex::Captures| values.get(&m[1]).cloned().unwrap_or_else(|| m[0].to_string())).into_owned())
}

fn all(settings: &Settings, project: &Path) -> Vec<Order> {
    let found = fs::read_dir(project.join(".cfactory/orders")).into_iter().flatten().flatten();
    let mut folders: Vec<_> = found.filter_map(|e| Some((e.metadata().ok()?.created().ok()?, e.file_name().into_string().ok()?))).collect();
    folders.sort(); // oldest first
    folders.iter().filter_map(|(_, id)| Order::open(settings, project, id).ok()).collect()
}

/// The order to run now: one that was sent back, else the oldest new one unless an order holds the queue.
fn next_in_line(settings: &Settings, project: &Path) -> Result<Option<Order>, Halt> {
    let (mut held, mut oldest) = (false, None);
    for order in all(settings, project) {
        match order.state()?.as_str() {
            "queued" if order.sent_back()? => return Ok(Some(order)),
            "queued" => oldest = oldest.or(Some(order)),
            "failed" | "paused" | "interrupted" | "running" => held = true,
            _ => {}
        }
    }
    Ok(oldest.filter(|_| !held))
}

/// Runs a project's queue, one order at a time. Returns at once if another process is doing so.
pub fn work(settings: &Settings, project: &Path, agent: &mut Agent) -> Result<(), Halt> {
    loop {
        let lock = fs::File::create(project.join(".cfactory/orders/lock"))?;
        match lock.try_lock() {
            Err(fs::TryLockError::WouldBlock) => return Ok(()),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
            Ok(()) => {}
        }
        while let Some(order) = next_in_line(settings, project)? {
            order.drive(agent)?;
        }
        lock.unlock()?; // a child being started can hold a copy of it for a moment
        // One may have been queued between the last look and letting go.
        if next_in_line(settings, project)?.is_none() {
            return Ok(());
        }
    }
}

/// The file box whose list is worked through.
pub const TASKS: &str = "tasks";

#[derive(Clone, Serialize, Deserialize)]
pub struct Task {
    pub title: String,
    #[serde(rename = "do")]
    pub what: String,
    /// A command that passes when the task is done.
    #[serde(default)]
    pub check: String,
    #[serde(default = "local")]
    pub level: String,
}

fn local() -> String {
    "local".into()
}

/// The list in a reply: an array, or one written out as text.
pub fn list(said: &Value) -> Option<Vec<Task>> {
    let list: Vec<Task> = match said {
        Value::String(text) => serde_json::from_str(text).ok()?,
        other => serde_json::from_value(other.clone()).ok()?,
    };
    (!list.is_empty() && list.iter().all(|t| !t.title.trim().is_empty() && !t.what.trim().is_empty())).then_some(list)
}

/// One go at the task's own level, then by stronger models. Each go is for a tool that has not had one,
/// so a task fails only when Claude, Codex, Antigravity and the model on this Mac have all tried.
fn levels(level: &str) -> [&str; 4] {
    let next = match level {
        "local" | "fast" => "standard",
        _ => "strong",
    };
    [level, next, "strong", "strong"]
}

/// The tools that broke this many times in a row go last for this many calls, then get another chance.
const STRIKES: u32 = 2;
const REST: u32 = 10;

fn resting(events: &[Value]) -> Vec<String> {
    // For each tool: how often in a row it broke, and the calls that others have answered since.
    let mut broke: HashMap<&str, (u32, u32)> = HashMap::new();
    for event in events {
        let tool = event["tool"].as_str().unwrap_or_default();
        match event["event"].as_str() {
            Some("order.resumed") => broke.clear(), // someone may have put it right
            Some("tool.exhausted") => {
                let (times, since) = broke.entry(tool).or_default();
                (*times, *since) = (*times + 1, 0);
            }
            Some("tool.used") => {
                broke.remove(tool);
                broke.values_mut().for_each(|(_, since)| *since += 1);
            }
            _ => {}
        }
    }
    broke.into_iter().filter(|(_, (times, since))| *times >= STRIKES && *since < REST).map(|(tool, _)| tool.to_string()).collect()
}

/// What `order` in models.json calls the tools for implementation, whatever the level.
const IMPLEMENTATION: &str = "implementation";

/// The tools for a call, in their order: those that had their go at the task are left out while others remain.
fn turns(config: &agents::Config, level: &str, implements: bool, tried: &str, resting: &[String]) -> Vec<String> {
    let listed = config.order.get(IMPLEMENTATION).filter(|_| implements).or_else(|| config.order.get(level));
    let mut names = listed.cloned().unwrap_or_else(|| config.tools.iter().map(|t| t.name.clone()).collect());
    let had = |name: &String| tried.split_whitespace().any(|t| t == name);
    if !names.iter().all(had) {
        names.retain(|name| !had(name));
    }
    // The model on this Mac is not put last for getting stuck: each task is a new one.
    let here = |name: &String| config.tools.iter().any(|t| &t.name == name && t.on_this_mac);
    names.sort_by_key(|name| resting.contains(name) && !here(name)); // keeps the order otherwise
    names
}

/// Whether a check is one of the commands agents may run. It is run without a shell.
fn may_run(line: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|pattern| match pattern.strip_suffix('*') {
        Some(start) => line.starts_with(start),
        None => line == pattern,
    })
}

impl Order {
    /// Keeps a new list, for the step that reads the box.
    pub(crate) fn plan(&self, by: &Node, tasks: &[Task]) -> Result<(), Halt> {
        let reader = self.flow.nodes.iter().find(|n| workflow::reads(&self.flow, &n.id).iter().any(|f| workflow::stem(f) == TASKS));
        let written: String = tasks
            .iter()
            .enumerate()
            .map(|(i, t)| format!("{}. {} ({})\n   {}\n   Check: {}\n", i + 1, t.title, t.level, t.what, t.check))
            .collect();
        fs::write(self.folder.join(format!("{TASKS}.md")), written)?;
        self.emit("tasks.planned", json!({"step": by.id, "for": reader.map(|n| &n.id), "tasks": tasks}))
    }

    /// The latest list, if this step reads the box and has not yet done all of it, with those done.
    pub(crate) fn pending_tasks(&self, node: &Node) -> Result<Option<(Vec<Task>, HashSet<usize>)>, Halt> {
        if !workflow::reads(&self.flow, &node.id).iter().any(|f| workflow::stem(f) == TASKS) {
            return Ok(None);
        }
        let events = self.events()?;
        let Some(at) = events.iter().rposition(|e| e["event"] == "tasks.planned") else { return Ok(None) };
        let Some(tasks) = list(&events[at]["tasks"]) else { return Ok(None) };
        let done: HashSet<usize> = events[at..]
            .iter()
            .filter(|e| e["event"] == "task.done" && e["step"] == node.id.as_str())
            .filter_map(|e| e["task"].as_u64().map(|n| n as usize))
            .collect();
        Ok((done.len() < tasks.len()).then_some((tasks, done)))
    }

    /// Does the tasks not yet done, in order, and gives what the step has to say about them.
    pub(crate) fn work_through(&self, node: &Node, tasks: &[Task], done: &HashSet<usize>, agent: &mut Agent) -> Result<String, Halt> {
        for (i, task) in tasks.iter().enumerate().filter(|(i, _)| !done.contains(&(i + 1))) {
            match self.control().as_str() {
                "pause" => return Err(Halt::Paused),
                "stop" => return Err(Halt::Stopped),
                _ => {}
            }
            self.one_task(node, tasks, i + 1, task, agent)?;
        }
        let listed: String = tasks.iter().enumerate().map(|(i, t)| format!("\n{}. {}", i + 1, t.title)).collect();
        Ok(format!("All {} tasks are done:{listed}", tasks.len()))
    }

    fn one_task(&self, node: &Node, tasks: &[Task], n: usize, task: &Task, agent: &mut Agent) -> Result<(), Halt> {
        let about = |more: Value| {
            let mut all = json!({"step": node.id, "task": n, "title": task.title});
            for (key, value) in more.as_object().into_iter().flatten() {
                all[key] = value.clone();
            }
            all
        };
        self.emit("task.started", about(json!({"level": task.level})))?;
        if !task.check.is_empty() && !may_run(&task.check, &self.settings.allowed(&self.project)?) {
            let why = format!("its check `{}` is not an allowed command: add it to allow.json, then resume", task.check);
            self.emit("task.failed", about(json!({"reason": why})))?;
            return Err(Halt::Failed(format!("task {n} \"{}\": {why}", task.title)));
        }
        let (mut why, mut tried) = (String::new(), String::new());
        for level in levels(&task.level) {
            let mut at = node.clone();
            at.details.insert("level".into(), level.into());
            at.details.insert("task".into(), n.into());
            at.details.insert("tried".into(), tried.clone().into());
            let prompt = self.task_prompt(tasks, n, &why)?;
            let reply = agent(self, &at, &prompt);
            let events = self.events()?;
            let this_go = || events.iter().rev().take_while(|e| e["event"] != "task.started" && e["event"] != "task.retry");
            let used = this_go().find(|e| e["event"] == "tool.used");
            let (tool, model) = used.map_or((Value::Null, Value::Null), |u| (u["tool"].clone(), u["model"].clone()));
            // One that broke or got nowhere has had its go as well: a stronger model comes before it again.
            for had in this_go().filter(|e| e["event"] == "tool.used" || e["event"] == "tool.exhausted") {
                tried = format!("{tried} {}", had["tool"].as_str().unwrap_or_default());
            }
            why = match reply {
                Err(Halt::Failed(reason)) => reason,
                // Others have had a go, so this is one more that did not work, not a reason to wait.
                Err(Halt::OutOfCredit) if !tried.trim().is_empty() => std::mem::take(&mut why),
                Err(halt) => return Err(halt),
                Ok(reply) => match agents::answer(&reply, &["done".into(), "failed".into()]) {
                    None => format!("the reply did not end with the JSON line. It ended: {}", agents::tail(reply.trim(), 600)),
                    Some((outcome, summary, more)) if outcome == "done" => match self.check(node, task)? {
                        Ok(checked) => {
                            // What it took to get past a failed try is kept for the tasks that follow.
                            if let Some(lesson) = more["lesson"].as_str().filter(|_| !why.is_empty()) {
                                let mut kept = fs::OpenOptions::new().create(true).append(true).open(self.lessons())?;
                                writeln!(kept, "## {}\n{}\n", task.title, lesson.trim())?;
                            }
                            let said = json!({"summary": summary, "tool": tool, "model": model, "checked": checked});
                            return self.emit("task.done", about(said));
                        }
                        Err(output) => format!("`{}` failed:\n{output}", task.check),
                    },
                    Some((_, summary, _)) => summary,
                },
            };
            self.emit("task.retry", about(json!({"reason": why, "tool": tool, "model": model})))?;
        }
        self.emit("task.failed", about(json!({"reason": why})))?;
        Err(Halt::Failed(format!("task {n} \"{}\" failed: {}", task.title, agents::tail(&why, 600))))
    }

    /// Runs the task's check: whether there was one to run, or what it printed when it failed.
    fn check(&self, node: &Node, task: &Task) -> Result<Result<bool, String>, Halt> {
        if task.check.is_empty() {
            return Ok(Ok(false));
        }
        if !may_run(&task.check, &self.settings().allowed(&self.project)?) {
            return Ok(Err("it is no longer an allowed command".into()));
        }
        let words: Vec<String> = task.check.split_whitespace().map(String::from).collect();
        let log = self.new_log(&node.id);
        let config = self.settings().models()?;
        // The same fence the tools work in, so that both see the same result.
        let words = agents::fenced(&config, None, &words, &self.project, &log).unwrap_or(words);
        fs::remove_file(self.folder.join("verdict")).ok();
        let looked = RefCell::new(self.first_look());
        let stop = || self.stopped().or_else(|| self.nowhere(&node.id, "the check", false, &log, &looked).unwrap_or_else(Some));
        let (code, output) = match agents::execute(Run::Args(&words), &self.project, &log, &stop, agents::NO_LIMIT, "") {
            Err(Halt::Failed(why)) => return Ok(Err(format!("the check did not end: {why}"))),
            done => done?,
        };
        Ok(if code == 0 { Ok(true) } else { Err(agents::tail(&output, 1500).to_string()) })
    }

    fn task_prompt(&self, tasks: &[Task], n: usize, why: &str) -> Result<String, Halt> {
        let events = self.events()?;
        let before: Vec<String> = events
            .iter()
            .filter(|e| e["event"] == "task.done")
            .map(|e| format!("- {}: {}", e["title"].as_str().unwrap_or_default(), e["summary"].as_str().unwrap_or_default()))
            .collect();
        // Only the last few, so that a small model is not filled up with history.
        let before = before[before.len().saturating_sub(8)..].join("\n");
        let task = &tasks[n - 1];
        let advice = events.iter().rev().find_map(|e| e["advice"].as_str());
        let mut feedback = String::new();
        if !why.is_empty() {
            feedback = format!("\n## The last try did not pass\n{}\n", agents::tail(why, 1500));
            feedback += "\nIf you get it done, add \"lesson\" to the JSON: one line a smaller model needed to know to do this at once.\n";
        }
        if let Some(advice) = advice {
            feedback += &format!("\n## Advice\n{advice}\n");
        }
        let learnt = fs::read_to_string(self.lessons()).unwrap_or_default();
        // Only the newest, for the same reason.
        let lessons = match learnt.trim() {
            "" => String::new(),
            all => format!("\n## Lessons from earlier work\n{}\n", agents::tail(all, 2000)),
        };
        let values = HashMap::from([
            ("lessons", lessons),
            ("order", fs::read_to_string(self.folder.join("order.md"))?),
            ("number", n.to_string()),
            ("total", tasks.len().to_string()),
            ("title", task.title.clone()),
            ("do", task.what.clone()),
            ("check", if task.check.is_empty() { "none".into() } else { task.check.clone() }),
            ("before", if before.is_empty() { "- nothing yet".into() } else { before }),
            ("feedback", feedback),
        ]);
        fill(&fs::read_to_string(self.settings().home.join("prompts/task.md"))?, &values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scratch, arrow, step};
    use std::collections::VecDeque;

    /// A stand-in agent that gives these outcomes in turn and keeps what it was asked.
    fn says<'a>(
        asked: &'a mut Vec<(String, String)>,
        outcomes: &[Option<&'a str>],
    ) -> impl FnMut(&Order, &Node, &str) -> Result<String, Halt> + 'a {
        let mut left: VecDeque<Option<&str>> = outcomes.iter().copied().collect();
        move |_, node, prompt| {
            asked.push((node.id.clone(), prompt.to_string()));
            Ok(match left.pop_front().expect("asked more often than expected") {
                Some(outcome) => format!("work\n{}", json!({"outcome": outcome, "summary": format!("did {}", node.id)})),
                None => "nonsense".into(),
            })
        }
    }

    fn done(order: &Order) -> Vec<String> {
        order.events().unwrap().iter().filter(|e| e["event"] == "step.done").map(|e| e["step"].as_str().unwrap().into()).collect()
    }

    #[test]
    fn the_order_text_fills_the_template() {
        let folder = Scratch::new();
        let order = folder.order(&[step("a")], &[]).unwrap();
        assert!(fs::read_to_string(order.folder.join("order.md")).unwrap().contains("make {it}"));
    }

    #[test]
    fn a_branch_follows_the_chosen_label() {
        let folder = Scratch::new();
        let order = folder.order(&[step("a"), step("b"), step("c")], &[arrow("a", "b", "left"), arrow("a", "c", "right")]).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[Some("Right"), Some("done")])).unwrap(), "completed");
        assert_eq!(done(&order), ["a", "c"]);
    }

    #[test]
    fn a_loop_sends_the_work_back_with_feedback() {
        let folder = Scratch::new();
        let order = folder.review_loop();
        let mut asked = vec![];
        let outcomes = ["done", "done", "changes requested", "done", "approved", "done"].map(Some);
        assert_eq!(order.drive(&mut says(&mut asked, &outcomes)).unwrap(), "completed");
        assert_eq!(done(&order), ["plan", "build", "review", "build", "review", "ship"]);
        assert!(asked[3].1.contains("did review"));
        assert!(!asked[1].1.contains("doing this again"));
    }

    #[test]
    fn the_retry_limit_fails_the_step() {
        let folder = Scratch::new();
        let order = folder.review_loop();
        let mut outcomes = vec![Some("done")];
        outcomes.extend([Some("done"), Some("changes requested")].repeat(4));
        assert_eq!(order.drive(&mut says(&mut vec![], &outcomes)).unwrap(), "failed");
        assert_eq!(done(&order).iter().filter(|s| *s == "build").count(), 4); // once, then three retries
        assert!(order.events().unwrap().last().unwrap()["reason"].as_str().unwrap().contains("retry limit"));
        order.resume(None, None).unwrap(); // and it gets its rounds again
        let again = ["changes requested", "done", "approved", "done"].map(Some);
        assert_eq!(order.drive(&mut says(&mut vec![], &again)).unwrap(), "completed");
    }

    #[test]
    fn an_invalid_reply_is_asked_again_once() {
        let folder = Scratch::new();
        let (nodes, edges) = ([step("a"), step("b"), step("c")], [arrow("a", "b", "yes"), arrow("a", "c", "no")]);
        let order = folder.order(&nodes, &edges).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[Some("maybe"), Some("yes"), Some("done")])).unwrap(), "completed");
        let order = folder.order(&nodes, &edges).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[None, Some("maybe")])).unwrap(), "failed");
    }

    #[test]
    fn arrows_to_choose_between_need_labels() {
        let folder = Scratch::new();
        let refused = folder.order(&[step("a"), step("b"), step("c")], &[arrow("a", "b", ""), arrow("a", "c", "")]);
        assert!(matches!(refused, Err(Halt::Refused(why)) if why.contains("without a note")));
    }

    #[test]
    fn a_note_on_the_only_arrow_decides_whether_to_move_on() {
        let folder = Scratch::new();
        let (nodes, edges) = ([step("a"), step("b")], [arrow("a", "b", "the tests pass")]);
        for (reply, state) in [("the tests pass", "completed"), ("2", "failed")] {
            let order = folder.order(&nodes, &edges).unwrap();
            let mut asked = vec![];
            assert_eq!(order.drive(&mut says(&mut asked, &[Some(reply), Some("done")])).unwrap(), state);
            assert!(asked[0].1.contains("1. the tests pass\n2. not met"));
        }
        let order = folder.order(&nodes, &edges).unwrap();
        order.drive(&mut says(&mut vec![], &[Some("not met")])).unwrap();
        assert!(order.events().unwrap().last().unwrap()["reason"].as_str().unwrap().starts_with("not met: the tests pass"));
    }

    #[test]
    fn the_arrow_without_a_note_is_the_otherwise_way() {
        let folder = Scratch::new();
        let order = folder.order(&[step("a"), step("b"), step("c")], &[arrow("a", "b", "it is urgent"), arrow("a", "c", "")]).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[Some("otherwise"), Some("done")])).unwrap(), "completed");
        assert_eq!(done(&order), ["a", "c"]);
    }

    #[test]
    fn a_step_with_only_a_loop_can_also_finish() {
        let folder = Scratch::new();
        let order = folder.order(&[step("a"), step("b")], &[arrow("a", "b", ""), arrow("b", "a", "tests fail")]).unwrap();
        let outcomes = ["done", "tests fail", "done", "done"].map(Some);
        assert_eq!(order.drive(&mut says(&mut vec![], &outcomes)).unwrap(), "completed");
        assert_eq!(done(&order), ["a", "b", "a", "b"]);
    }

    #[test]
    fn unclear_arrows_are_refused() {
        let folder = Scratch::new();
        let nodes = [step("a"), step("b"), step("c")];
        for (edges, why) in [
            (vec![arrow("a", "b", ""), arrow("b", "a", "")], "when to go back"),
            (vec![arrow("a", "b", ""), arrow("a", "c", "")], "may be without a note"),
            (vec![arrow("a", "b", "Yes"), arrow("a", "c", "yes ")], "the same note"),
        ] {
            let used: Vec<Value> =
                nodes.iter().filter(|n| edges.iter().any(|e| e["from"] == n["id"] || e["to"] == n["id"])).cloned().collect();
            assert!(matches!(folder.order(&used, &edges), Err(Halt::Refused(said)) if said.contains(why)), "{why}");
        }
    }

    #[test]
    fn a_command_takes_the_way_without_a_note_when_it_passes() {
        let folder = Scratch::new();
        folder.config(&[]);
        for (line, state, steps) in [("true", "completed", vec!["a", "b"]), ("false", "failed", vec!["a", "a", "a"])] {
            let nodes = [json!({"id": "a", "kind": "command", "details": {"command": line}}), step("b")];
            let order = folder.order(&nodes, &[arrow("a", "b", ""), arrow("a", "a", "fail")]).unwrap();
            assert_eq!(order.drive(&mut says(&mut vec![], &[Some("done")])).unwrap(), state, "{line}");
            assert_eq!(done(&order), steps, "{line}"); // a failure loops back three times, then gives up
        }
    }

    /// Works the queue, noting which order each call was for. An order in `failing` never replies properly.
    fn work_queue(folder: &Scratch, failing: &[&str]) -> Vec<String> {
        let mut ran = vec![];
        work(&folder.settings(), &folder.0, &mut |order, _, _| {
            ran.push(order.id.clone());
            Ok(if failing.contains(&order.id.as_str()) { "nonsense".into() } else { r#"{"outcome": "done", "summary": ""}"#.into() })
        })
        .unwrap();
        ran.dedup();
        ran
    }

    #[test]
    fn the_queue_runs_orders_one_after_another() {
        let folder = Scratch::new();
        let ids: Vec<String> = (0..3).map(|_| folder.order(&[step("a")], &[]).unwrap().id).collect();
        assert_eq!(work_queue(&folder, &[]), ids);
        assert!(all(&folder.settings(), &folder.0).iter().all(|o| o.state().unwrap() == "completed"));
        let listed = fs::read_to_string(folder.0.join("data/projects")).unwrap();
        assert_eq!(listed, format!("{}\n", folder.0.display()), "the project is listed once");
    }

    #[test]
    fn a_failed_order_holds_the_queue_until_it_is_resumed_or_stopped() {
        let folder = Scratch::new();
        let ids: Vec<String> = (0..3).map(|_| folder.order(&[step("a")], &[]).unwrap().id).collect();
        let open = |i: usize| Order::open(&folder.settings(), &folder.0, &ids[i]).unwrap();
        assert_eq!(work_queue(&folder, &[&ids[0]]), ids[..1]);
        assert_eq!((open(0).state().unwrap(), open(1).state().unwrap()), ("failed".into(), "queued".into()));
        // Sent back, it runs even though another order holds the queue.
        open(1).emit("order.failed", json!({})).unwrap();
        open(0).resume(None, None).unwrap();
        assert_eq!(work_queue(&folder, &[]), ids[..1]);
        assert_eq!(open(2).state().unwrap(), "queued");
        open(1).emit("order.stopped", json!({})).unwrap();
        assert_eq!(work_queue(&folder, &[]), ids[2..]);
    }

    #[test]
    fn each_project_has_its_own_queue() {
        let (busy, free) = (Scratch::new(), Scratch::new());
        let waiting = busy.order(&[step("a")], &[]).unwrap();
        let running = free.order(&[step("a")], &[]).unwrap();
        let lock = fs::File::create(busy.0.join(".cfactory/orders/lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(work_queue(&busy, &[]).is_empty());
        assert_eq!(work_queue(&free, &[]), [running.id]);
        assert_eq!(waiting.state().unwrap(), "queued");
    }

    #[test]
    fn pause_and_resume_at_a_step_boundary() {
        let folder = Scratch::new();
        let order = folder.order(&[step("a"), step("b")], &[arrow("a", "b", "")]).unwrap();
        let mut asked = vec![];
        let mut agent = says(&mut asked, &[Some("done")]);
        let state = order.drive(&mut |order, node, prompt| {
            order.ask_to("pause")?;
            agent(order, node, prompt)
        });
        assert_eq!((state.unwrap().as_str(), done(&order)), ("paused", vec!["a".to_string()]));
        // A new object, as after a restart.
        let order = Order::open(&folder.settings(), &folder.0, &order.id).unwrap();
        order.resume(None, None).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[Some("done")])).unwrap(), "completed");
        assert_eq!(done(&order), ["a", "b"]);
    }

    #[test]
    fn stop_ends_a_running_command_and_stays_stopped() {
        let folder = Scratch::new();
        folder.config(&[]);
        let line = "for o in .cfactory/orders/*/; do echo stop > \"$o/control\"; done; sleep 30";
        let order = folder.order(&[json!({"id": "a", "kind": "command", "details": {"command": line}})], &[]).unwrap();
        assert_eq!(order.drive(&mut Order::use_tools).unwrap(), "stopped");
        assert!(matches!(order.resume(None, None), Err(Halt::Refused(_))));
    }

    #[test]
    fn a_command_chooses_by_its_exit_code() {
        let folder = Scratch::new();
        folder.config(&[]);
        let nodes = [json!({"id": "a", "kind": "command", "details": {"command": "false"}}), step("b"), step("c")];
        let order = folder.order(&nodes, &[arrow("a", "b", "pass"), arrow("a", "c", "fail")]).unwrap();
        assert_eq!(order.drive(&mut says(&mut vec![], &[Some("done")])).unwrap(), "completed");
        assert_eq!(done(&order), ["a", "c"]);
    }

    #[test]
    fn approval_waits_for_yes_or_no() {
        for (choice, state, steps) in [("yes", "completed", vec!["a", "b"]), ("no", "failed", vec![])] {
            let folder = Scratch::new();
            let order = folder.order(&[json!({"id": "a", "kind": "approval"}), step("b")], &[arrow("a", "b", "")]).unwrap();
            assert_eq!(order.drive(&mut says(&mut vec![], &[])).unwrap(), "paused");
            assert!(done(&order).is_empty());
            assert!(order.resume(None, None).is_err(), "resumed without the answer");
            assert!(order.resume(Some("perhaps"), None).is_err());
            order.resume(Some(choice), None).unwrap();
            assert_eq!(order.drive(&mut says(&mut vec![], &[Some("done")])).unwrap(), state);
            assert_eq!(done(&order), steps);
        }
    }

    #[test]
    fn the_next_tool_takes_over_when_credit_runs_out() {
        let folder = Scratch::new();
        let first = folder.tool("first", "echo 'usage limit reached'; exit 1");
        let second = folder.tool("second", r#"echo "$@" > args; echo '{"outcome": "done", "summary": "ok"}'"#);
        folder.config(&[first, second]);
        let order = folder.order(&[json!({"id": "a", "details": {"level": "strong"}})], &[]).unwrap();
        assert_eq!(order.drive(&mut Order::use_tools).unwrap(), "completed");
        assert_eq!(fs::read_to_string(folder.0.join("args")).unwrap().trim(), "- --model big");
        assert!(order.events().unwrap().iter().any(|e| e["event"] == "tool.exhausted"));
    }

    #[test]
    fn what_is_learnt_is_told_to_every_later_order() {
        let folder = Scratch::new();
        let file = json!({"id": "f", "title": "Lessons", "goal": "what to remember"});
        let edge = json!({"id": "a-f", "from": "a", "to": "f", "dotted": true});
        let mut asked = Vec::new();
        for _ in 0..2 {
            let order = folder.order(&[step("a"), file.clone()], std::slice::from_ref(&edge)).unwrap();
            let mut agent = |_: &Order, _: &Node, prompt: &str| -> Result<String, Halt> {
                asked.push(prompt.to_string());
                Ok(json!({"outcome": "done", "summary": "s", "lessons": "Read the logs first."}).to_string())
            };
            order.drive(&mut agent).unwrap();
            assert!(!order.folder.join("lessons.md").exists());
        }
        assert!(!asked[0].contains("## Lessons from earlier orders"));
        assert!(asked[1].contains("## Lessons from earlier orders") && asked[1].contains("Read the logs first."));
    }

    #[test]
    fn a_project_gets_the_shared_commands_and_those_you_listed_for_it() {
        let folder = Scratch::new();
        let settings = folder.settings();
        fs::create_dir_all(&settings.data).unwrap();
        fs::write(settings.data.join("allow.json"), json!({"/work/app": ["npm test"]}).to_string()).unwrap();
        let other = settings.allowed(Path::new("/work/other")).unwrap();
        assert!(other.contains(&"git commit *".to_string()) && !other.iter().any(|c| c.contains("push")));
        assert_eq!(settings.allowed(Path::new("/work/app")).unwrap().len(), other.len() + 1);
        fs::write(settings.data.join("allow.json"), "{").unwrap();
        assert!(settings.allowed(Path::new("/work/app")).is_err(), "a broken list is reported, not ignored");
    }

    #[test]
    fn every_call_keeps_its_own_log() {
        let folder = Scratch::new();
        folder.config(&[folder.tool("only", "echo nonsense")]);
        let order = folder.order(&[step("a")], &[]).unwrap();
        assert_eq!(order.drive(&mut Order::use_tools).unwrap(), "failed");
        assert!(order.folder.join("a.1.log").is_file() && order.folder.join("a.2.log").is_file());
    }

    #[test]
    fn no_credit_anywhere_pauses_and_other_errors_fail() {
        for (script, state) in [("echo 'usage limit reached'; exit 1", "paused"), ("echo boom; exit 1", "failed")] {
            let folder = Scratch::new();
            folder.config(&[folder.tool("only", script)]);
            assert_eq!(folder.order(&[step("a")], &[]).unwrap().drive(&mut Order::use_tools).unwrap(), state);
        }
    }

    /// An order whose only step has failed, resumed as autopilot.
    fn failed_order(folder: &Scratch) -> (Order, Order) {
        let order = folder.order(&[step("a")], &[]).unwrap();
        order.drive(&mut says(&mut vec![], &[None, None])).unwrap();
        let mut settings = folder.settings();
        settings.by = "autopilot".into();
        let autopilot = Order::open(&settings, &folder.0, &order.id).unwrap();
        (order, autopilot)
    }

    fn why(refused: Result<(), Halt>) -> String {
        match refused {
            Err(Halt::Refused(why)) => why,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn autopilot_repairs_three_times_and_its_advice_reaches_the_step() {
        let folder = Scratch::new();
        let (order, autopilot) = failed_order(&folder);
        for round in 1..=3 {
            let advice = format!("try {round}");
            autopilot.resume(None, Some(&advice)).unwrap();
            let mut asked = vec![];
            order.drive(&mut says(&mut asked, &[None, None])).unwrap();
            assert!(asked[0].1.contains(&format!("## Advice after the last failure\n{advice}\n")), "{}", asked[0].1);
        }
        assert!(why(autopilot.resume(None, None)).starts_with("3 repairs have failed"));
        order.resume(None, None).unwrap(); // the owner may, and that gives autopilot new tries
        order.drive(&mut says(&mut vec![], &[None, None])).unwrap();
        autopilot.resume(None, None).unwrap();
    }

    #[test]
    fn autopilot_leaves_pauses_and_approvals_to_the_owner() {
        let folder = Scratch::new();
        let (order, autopilot) = failed_order(&folder);
        order.ask_to("pause").unwrap();
        assert!(why(autopilot.resume(None, None)).starts_with("The order was paused"));
        assert!(why(autopilot.resume(Some("yes"), None)).starts_with("This answers an approval"));
        let release = folder.order(&[json!({"id": "a", "title": "Release", "kind": "approval"})], &[]).unwrap();
        release.drive(&mut says(&mut vec![], &[])).unwrap();
        release.resume(Some("no"), None).unwrap();
        release.drive(&mut says(&mut vec![], &[])).unwrap();
        let asked_again = Order::open(&autopilot.settings, &folder.0, &release.id).unwrap();
        assert!(why(asked_again.resume(None, None)).starts_with("An approval was not given"));
    }

    fn dotted(from: &str, to: &str) -> Value {
        json!({"id": format!("{from}{to}"), "from": from, "to": to, "dotted": true})
    }

    #[test]
    fn dotted_lines_write_and_read_a_file_and_the_last_step_still_learns_from_a_failure() {
        let folder = Scratch::new();
        let signals = json!({"id": "s", "title": "Signals", "goal": "what worked"});
        let nodes = [step("a"), step("b"), signals, step("r")];
        let edges = [arrow("a", "b", ""), arrow("b", "r", ""), dotted("a", "s"), dotted("b", "s"), dotted("s", "r")];
        let order = folder.order(&nodes, &edges).unwrap();
        let file = format!(".cfactory/orders/{}/signals.md", order.id);
        let mut asked: Vec<(String, String)> = vec![];
        let mut fine = false;
        let mut agent = |_: &Order, node: &Node, prompt: &str| {
            asked.push((node.id.clone(), prompt.to_string()));
            Ok(match node.id.as_str() {
                "b" if !std::mem::replace(&mut fine, true) || asked.len() < 4 => "no reply line".into(),
                _ => json!({"outcome": "done", "summary": "ok", "signals": format!("seen by {}", node.id)}).to_string(),
            })
        };
        assert_eq!(order.drive(&mut agent).unwrap(), "failed");
        assert_eq!(order.next_step().unwrap().as_deref(), Some("b"), "the look back moves nothing on");
        order.resume(None, None).unwrap();
        assert_eq!(order.drive(&mut agent).unwrap(), "completed");

        let ids: Vec<&str> = asked.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "b", "r", "b", "r"], "the file is never run as a step");
        let prompt = |n: usize| asked[n].1.as_str();
        assert!(prompt(0).contains(r#", "signals": "what worked"}"#) && !prompt(0).contains(&file), "{}", prompt(0));
        assert!(!prompt(1).contains(&file), "only a reader is told of the file");
        assert!(prompt(3).contains(&file) && prompt(3).contains("## This order failed\nStep \"b\" failed"), "{}", prompt(3));
        assert!(!prompt(4).contains("This order failed") && !prompt(5).contains("This order failed"));
        let written = fs::read_to_string(order.folder.join("signals.md")).unwrap();
        assert!(written.starts_with("## a\nseen by a\n\n## b failed\n") && written.contains("## b\nseen by b"), "{written}");
    }
}

#[cfg(test)]
mod tasks_tests {
    use super::*;
    use crate::testing::{Scratch, arrow, step};

    /// plan, then build, which reads the list plan writes to the Tasks box.
    fn order(folder: &Scratch) -> Order {
        let nodes = [step("plan"), step("build"), json!({"id": "t", "title": "Tasks"})];
        let dotted = |from: &str, to: &str| json!({"id": format!("{from}{to}"), "from": from, "to": to, "label": "", "dotted": true});
        folder.order(&nodes, &[arrow("plan", "build", ""), dotted("plan", "t"), dotted("t", "build")]).unwrap()
    }

    fn done(summary: &str) -> Result<String, Halt> {
        Ok(json!({"outcome": "done", "summary": summary}).to_string())
    }

    fn planned() -> Result<String, Halt> {
        let tasks = json!([{"title": "one", "do": "make one"}, {"title": "two", "do": "make two", "level": "standard"}]);
        Ok(json!({"outcome": "done", "summary": "planned", "tasks": tasks}).to_string())
    }

    #[test]
    fn implementation_always_begins_with_the_model_on_this_mac() {
        let tool = |name: &str| json!({"name": name, "command": [name], "modelFlag": "-m", "exhausted": "x"});
        let mut local = tool("local");
        local["onThisMac"] = json!(true);
        let config: agents::Config = serde_json::from_value(json!({
            "timeoutSeconds": 1,
            "order": {"implementation": ["local", "codex", "agy"], "standard": ["codex", "agy", "local"]},
            "tools": [tool("codex"), tool("agy"), local]
        }))
        .unwrap();
        let resting = ["local".to_string(), "codex".to_string()];
        assert_eq!(turns(&config, "standard", true, "", &[]), ["local", "codex", "agy"]);
        assert_eq!(turns(&config, "standard", true, "", &resting), ["local", "agy", "codex"], "being stuck before does not bench it");
        assert_eq!(turns(&config, "standard", true, "local", &[]), ["codex", "agy"], "the next takes over a task it was stuck on");
        assert_eq!(turns(&config, "standard", false, "", &[]), ["codex", "agy", "local"], "planning and review keep their own");
    }

    #[test]
    fn tasks_are_done_one_at_a_time_at_their_level_and_a_resume_skips_the_done_ones() {
        let folder = Scratch::new();
        let order = order(&folder);
        let mut asked = vec![];
        // The second task fails all four goes; the list reply comes first without a list.
        let mut replies = vec![done("no list"), planned(), done("made one")];
        replies.extend((0..4).map(|_| Err(Halt::Failed("broke".into()))));
        replies.reverse();
        let state = order.drive(&mut |_, node, prompt| {
            asked.push((node.id.clone(), node.detail("level").unwrap_or("-").to_string(), prompt.to_string()));
            replies.pop().expect("asked more often than expected")
        });
        assert_eq!(state.unwrap(), "failed");
        let levels: Vec<&str> = asked[2..].iter().map(|a| a.1.as_str()).collect();
        assert_eq!(levels, ["local", "standard", "strong", "strong", "strong"]);
        assert!(asked[2].2.contains("make one") && !asked[2].2.contains("make two"));
        assert!(asked[3].2.contains("- one: made one"), "a task is told what was done before it");

        order.resume(None, Some("try harder")).unwrap();
        let mut again = vec![];
        let mut replies = vec![done("made two")];
        let state = order.drive(&mut |_, _, prompt| {
            again.push(prompt.to_string());
            replies.pop().expect("only the task left")
        });
        assert_eq!(state.unwrap(), "completed");
        assert!(again[0].contains("make two") && again[0].contains("try harder"));
    }

    #[test]
    fn a_task_fails_only_after_every_tool_has_had_a_go() {
        let folder = Scratch::new();
        let order = order(&folder);
        // They answer and say that they could not do it, except the last, which has no credit.
        let gives_up = r#"cat >/dev/null; echo '{"outcome": "failed", "summary": "too hard"}'"#;
        folder.config(&[
            folder.tool("a", gives_up),
            folder.tool("b", gives_up),
            folder.tool("c", gives_up),
            folder.tool("d", "echo usage limit; exit 1"),
        ]);
        let mut planned = vec![planned(), done("no list")];
        let state = order.drive(&mut |order, node, prompt| match planned.pop() {
            Some(reply) => reply,
            None => Order::use_tools(order, node, prompt),
        });
        assert_eq!(state.unwrap(), "failed");
        let events = order.events().unwrap();
        let tools = |kind: &str| -> Vec<String> {
            let of_kind = events.iter().filter(|e| e["event"] == kind);
            of_kind.map(|e| e["tool"].as_str().unwrap_or_default().to_string()).collect()
        };
        assert_eq!((tools("tool.used"), tools("tool.exhausted")), (vec!["a".into(), "b".into(), "c".into()], vec!["d".to_string()]));
        let failed = events.iter().find(|e| e["event"] == "task.failed").unwrap();
        assert_eq!(failed["reason"], "too hard", "the real reason is kept");
    }

    #[test]
    fn a_tool_that_broke_on_a_task_has_had_its_go() {
        let folder = Scratch::new();
        let order = order(&folder);
        let gives_up = r#"cat >/dev/null; echo '{"outcome": "failed", "summary": "too hard"}'"#;
        folder.config(&[folder.tool("a", "exit 1"), folder.tool("b", gives_up), folder.tool("c", gives_up)]);
        let mut planned = vec![planned(), done("no list")];
        let state = order.drive(&mut |order, node, prompt| match planned.pop() {
            Some(reply) => reply,
            None => Order::use_tools(order, node, prompt),
        });
        assert_eq!(state.unwrap(), "failed");
        let events = order.events().unwrap();
        let first = events.iter().skip_while(|e| e["event"] != "task.started").take_while(|e| e["event"] != "task.failed");
        let asked: Vec<&str> =
            first.filter(|e| e["event"] == "tool.used" || e["event"] == "tool.exhausted").filter_map(|e| e["tool"].as_str()).collect();
        assert_eq!(asked[..3], ["a", "b", "c"], "not a again before c");
    }

    /// What becomes of a first tool that is this script, with a second one behind it.
    fn judged(script: &str, progress: Value) -> Vec<String> {
        let folder = Scratch::new();
        let order = folder.order(&[json!({"id": "a", "title": "a"})], &[]).unwrap();
        for words in [vec!["init", "-q"], vec!["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "a"]] {
            assert!(Command::new("git").args(words).current_dir(&folder.0).status().unwrap().success());
        }
        let reply = r#"echo '{"outcome": "done", "summary": "ok"}'"#;
        let mut first = folder.tool("first", &format!("{script}\n{reply}"));
        if script.contains("assistant") {
            first["output"] = "claude-stream".into();
        }
        let config = json!({"timeoutSeconds": 1, "progress": progress, "tools": [first, folder.tool("next", reply)]});
        fs::write(folder.0.join("models.json"), config.to_string()).unwrap();
        assert_eq!(order.drive(&mut Order::use_tools).unwrap(), "completed");
        let events = order.events().unwrap();
        let told = events.iter().filter(|e| ["tool.quiet", "tool.exhausted", "tool.used"].contains(&e["event"].as_str().unwrap()));
        told.map(|e| format!("{} {}", e["tool"].as_str().unwrap(), e["reason"].as_str().unwrap_or("done"))).collect()
    }

    #[test]
    fn only_circles_and_a_dead_tool_end_a_turn_never_the_clock() {
        // Longer than every limit in the settings, silent, but changing files all the while.
        let works = "for n in 1 2 3 4 5 6 7 8 9 10 11 12; do echo $n > made; sleep 0.25; done";
        assert_eq!(judged(works, json!({"askAfterSilentSeconds": 2})), ["first done"]);
        let step =
            json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read", "input": {"file_path": "a"}}]}});
        let circles = judged(&format!("for n in 1 2 3 4 5; do echo '{step}'; done; sleep 20"), json!({"endAfterRepeats": 4}));
        assert_eq!(circles, ["first first: it went in circles: 4 repeated steps since a file last changed", "next done"]);
        let dead = judged("sleep 20", json!({"askAfterSilentSeconds": 1}));
        assert_eq!(dead.len(), 3, "asked about first: {dead:?}");
        assert!(dead[1].ends_with("nobody said to keep it") && dead[2] == "next done", "{dead:?}");
    }

    /// A tool that takes three steps and waits, then three more, and then answers; and what someone said after the alarm.
    fn watched(verdict: Option<&str>) -> Vec<Value> {
        let folder = Scratch::new();
        let order = folder.order(&[json!({"id": "a", "title": "a"})], &[]).unwrap();
        let step = |n: u32| json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "Read", "input": {"file_path": n}}]}});
        let some = |from: u32| (from..from + 3).map(|n| format!("echo '{}'; ", step(n))).collect::<String>();
        let reply = json!({"type": "result", "is_error": false, "result": r#"{"outcome": "done", "summary": "ok"}"#});
        let mut slow = folder.tool("slow", &format!("{}sleep 2; {}sleep 2; echo '{reply}'", some(0), some(3)));
        slow["output"] = "claude-stream".into();
        let next = folder.tool("next", r#"echo '{"outcome": "done", "summary": "ok"}'"#);
        let config = json!({"timeoutSeconds": 20, "progress": {"askAfterSteps": 3}, "tools": [slow, next]});
        fs::write(folder.0.join("models.json"), config.to_string()).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                let (begun, mut told) = (Instant::now(), 0);
                while begun.elapsed() < Duration::from_secs(4) {
                    let alarms = order.events().unwrap().iter().filter(|e| e["event"] == "tool.quiet").count();
                    if let Some(verdict) = verdict.filter(|_| alarms > told) {
                        order.say_of_tool(verdict).unwrap();
                        told = alarms;
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            });
            assert_eq!(order.drive(&mut Order::use_tools).unwrap(), "completed");
        });
        order
            .events()
            .unwrap()
            .into_iter()
            .filter(|e| e["event"].as_str().unwrap().starts_with("tool.") && e["event"] != "tool.started")
            .collect()
    }

    #[test]
    fn a_tool_that_gets_nowhere_is_asked_about_and_makes_way_unless_it_is_kept() {
        let kinds = |events: &[Value]| events.iter().map(|e| e["event"].as_str().unwrap()[5..].to_string()).collect::<Vec<_>>().join(" ");
        let switched = watched(Some("switch"));
        assert_eq!(kinds(&switched), "quiet exhausted used");
        assert_eq!((&switched[1]["reason"], &switched[2]["tool"]), (&json!("slow: it was told to make way"), &json!("next")));
        let kept = watched(Some("keep"));
        assert_eq!(kinds(&kept), "quiet kept quiet kept used");
        assert_eq!(kept[4]["tool"], "slow", "it was left to finish");
        let unanswered = watched(None);
        assert_eq!(kinds(&unanswered), "quiet quiet used", "steps are signs of life: without an answer it works on");
    }

    #[test]
    fn a_tool_that_keeps_breaking_goes_last_for_a_while() {
        let broke = || json!({"event": "tool.exhausted", "tool": "slow"});
        let used = |tool: &str| json!({"event": "tool.used", "tool": tool});
        assert!(resting(&[broke(), used("slow"), broke()]).is_empty(), "only when it broke twice in a row");
        let mut events = vec![broke(), used("other"), broke()];
        assert_eq!(resting(&events), ["slow"]);
        assert!(resting(&[events.clone(), vec![json!({"event": "order.resumed"})]].concat()).is_empty());
        events.extend((0..REST).map(|_| used("other")));
        assert!(resting(&events).is_empty(), "it gets another chance");
        events.push(broke());
        assert_eq!(resting(&events), ["slow"], "and one more failure is enough to rest it again");
    }

    #[test]
    fn what_it_took_to_rescue_a_task_is_told_to_the_tasks_that_follow() {
        let folder = Scratch::new();
        let order = order(&folder);
        let rescued = Ok(json!({"outcome": "done", "summary": "made one", "lesson": "Next takes no type."}).to_string());
        let mut replies = vec![done("made two"), rescued, Err(Halt::Failed("broke".into())), planned()];
        let mut asked = vec![];
        let state = order.drive(&mut |_, _, prompt| {
            asked.push(prompt.to_string());
            replies.pop().expect("asked more often than expected")
        });
        assert_eq!(state.unwrap(), "completed");
        // The plan, a try that breaks, the try that rescues it, then the next task.
        assert!(asked[2].contains("add \"lesson\"") && !asked[1].contains("add \"lesson\""));
        assert!(asked[3].contains("Next takes no type."));
    }

    #[test]
    fn a_check_that_cannot_be_run_is_sent_back_to_the_planner() {
        let folder = Scratch::new();
        let order = order(&folder);
        let tasks = json!([{"title": "one", "do": "make one", "check": "cd ui && npm test"}]);
        let unrunnable = Ok(json!({"outcome": "done", "summary": "planned", "tasks": tasks}).to_string());
        let mut replies = vec![done("made two"), done("made one"), planned(), unrunnable];
        let mut asked = vec![];
        let state = order.drive(&mut |_, _, prompt| {
            asked.push(prompt.to_string());
            replies.pop().expect("asked more often than expected")
        });
        assert_eq!(state.unwrap(), "completed");
        assert!(asked[1].contains("cannot be run"), "{}", asked[1]);
    }

    #[test]
    fn a_process_id_left_behind_does_not_make_an_order_running() {
        let folder = Scratch::new();
        let order = order(&folder);
        // As after a crash, with the number since given to another process: this one.
        fs::write(order.folder.join("pid"), std::process::id().to_string()).unwrap();
        assert!(!order.running());
    }

    #[test]
    fn a_check_must_pass_and_must_be_an_allowed_command() {
        let allowed = vec!["cargo test".to_string(), "cargo test *".to_string()];
        assert!(may_run("cargo test", &allowed) && may_run("cargo test links", &allowed));
        assert!(!may_run("cargo testing", &allowed) && !may_run("rm -rf .", &allowed) && !may_run("", &allowed));
    }
}
