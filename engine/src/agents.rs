//! Starting the processes that do a step.
//!
//! The tools of the factory: one folder each in tools/, with a tool.json saying how to call it.

use crate::Halt;
use crate::orders::Settings;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use std::{fs, thread};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub timeout_seconds: f64,
    /// How every tool is judged.
    #[serde(default)]
    pub progress: Progress,
    /// For a level, the tools to try and in which order; all of them, as listed, for a level not here.
    #[serde(default)]
    pub order: HashMap<String, Vec<String>>,
    pub tools: Vec<Tool>,
    /// The rules of the fence, which stand beside this file.
    #[serde(skip)]
    pub fence: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub command: Vec<String>,
    pub model_flag: String,
    #[serde(default)]
    pub models: HashMap<String, String>,
    pub exhausted: String,
    /// How to read what the tool prints; plain text when not said.
    #[serde(default)]
    pub output: String,
    /// The option that allows a shell command without asking, if the tool has one.
    #[serde(default)]
    pub allow_flag: String,
    /// The program behind the command, when the command is CFactory's own shell.
    #[serde(default)]
    pub needs: Option<String>,
    /// A model on this Mac: when it fails, that says nothing about the tools that ran out of credit.
    #[serde(default)]
    pub on_this_mac: bool,
    /// Where it keeps its own state, the only folders outside the project it may use. Worked out from its name when not said.
    #[serde(default)]
    pub home: Vec<String>,
    /// Given inside the fence, in place of the list of allowed commands: its own sandbox and questions are not needed there.
    #[serde(default)]
    pub fenced_args: Vec<String>,
    /// Run first, outside the fence, such as to load a model.
    #[serde(default)]
    pub before: Vec<String>,
    /// False for a tool that cannot work inside the fence.
    #[serde(default = "yes")]
    pub fence: bool,
}

fn yes() -> bool {
    true
}

impl Tool {
    /// Its own folders that are there, as macOS spells them.
    fn homes(&self, home: &Path) -> Vec<PathBuf> {
        let name = &self.name;
        let usual =
            ["~/.", "~/.config/", "~/.cache/", "~/.local/share/", "~/.local/state/", "~/Library/Application Support/", "~/Library/Caches/"];
        let said = if self.home.is_empty() { usual.iter().map(|at| format!("{at}{name}")).collect() } else { self.home.clone() };
        said.iter().filter_map(|f| fs::canonicalize(home.join(f.trim_start_matches("~/"))).ok()).collect()
    }
}

/// When a tool counts as getting nowhere. No tool is ever stopped by the clock while it works.
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase", default)]
pub struct Progress {
    /// Move on after this many repeated steps since a file last changed: it goes in circles.
    pub end_after_repeats: usize,
    /// Ask whether to go on after this many steps since a file last changed, and again after as many more.
    pub ask_after_steps: usize,
    /// Ask as well when it printed and changed nothing for this long; with no answer by the next time, it is taken for dead.
    pub ask_after_silent_seconds: u64,
}

impl Default for Progress {
    fn default() -> Self {
        Progress { end_after_repeats: 10, ask_after_steps: 40, ask_after_silent_seconds: 600 }
    }
}

/// A thought so long that it was cut off, before anything came of it, counts as this many repeated steps.
const CUT_OFF: usize = 5;

/// (steps since a file was last changed in a new way, how many of them it had done before), from a "claude-stream".
pub fn getting_nowhere(printed: &str) -> (usize, usize) {
    let (mut quiet, mut repeats, mut edits, mut seen) = (0, 0, HashSet::new(), HashSet::new());
    for event in printed.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()) {
        let parts = event["message"]["content"].as_array().into_iter().flatten();
        if event["type"] == "user" {
            let cut = parts.filter(|c| c["text"].as_str().is_some_and(|t| t.starts_with("Output token limit hit"))).count();
            repeats += cut * CUT_OFF;
            continue;
        }
        for used in parts.filter(|c| c["type"] == "tool_use") {
            let mut input = used["input"].clone();
            input.as_object_mut().and_then(|i| i.remove("description")); // the same command in other words
            let step = format!("{} {input}", used["name"]);
            if (used["name"] == "Edit" || used["name"] == "Write") && edits.insert(step.clone()) {
                (quiet, repeats) = (0, 0);
                seen.clear(); // running the tests again after a change is not repeating oneself
            } else {
                quiet += 1;
                repeats += usize::from(!seen.insert(step));
            }
        }
    }
    (quiet, repeats)
}

/// For a run that is judged by its progress alone.
pub const NO_LIMIT: f64 = u32::MAX as f64;

/// Which tool and model gave a reply.
pub struct Used {
    pub tool: String,
    pub model: String,
    /// Whether it worked inside the fence.
    pub fenced: bool,
}

/// The model that did most of a Claude reply, as its result line says.
fn model_in(printed: &str) -> Option<String> {
    let result = printed.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok()).find(|e| e["type"] == "result")?;
    let tokens = |u: &Value| u["outputTokens"].as_u64().unwrap_or(0);
    result["modelUsage"].as_object()?.iter().max_by_key(|(_, u)| tokens(u)).map(|(model, _)| model.clone())
}

/// A program with its arguments, or one line for the shell.
pub enum Run<'a> {
    Args(&'a [String]),
    Shell(&'a str),
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn interrupt(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::SeqCst);
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// Each step runs in its own session, so Ctrl-C would leave it running: take it down with us.
pub fn watch_for_interrupts() {
    let handler = interrupt as extern "C" fn(libc::c_int) as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
        if libc::signal(libc::SIGHUP, handler) == libc::SIG_IGN {
            libc::signal(libc::SIGHUP, libc::SIG_IGN); // started to outlive its terminal
        }
    }
}

/// Stop what a run left going, such as a test server that would hold its port: the run's own group, and those that
/// left it but carry its log in their environment. macOS shows that for all but its own programs.
fn clean_up(group: libc::pid_t, log: &Path) {
    unsafe { libc::killpg(group, libc::SIGKILL) };
    let Ok(all) = Command::new("/bin/ps").args(["-xwwE", "-o", "pid=,command="]).output() else { return };
    let mark = format!(" CFACTORY_LOG={} ", log.display());
    for line in String::from_utf8_lossy(&all.stdout).lines().filter(|l| format!("{l} ").contains(&mark)) {
        if let Some(pid) = line.split_whitespace().next().and_then(|pid| pid.parse().ok()).filter(|pid| *pid != std::process::id() as i32) {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

/// Run to the end unless stop() gives a reason not to, and leave nothing running. Returns the exit code and everything printed.
pub fn execute(
    run: Run,
    project: &Path,
    log: &Path,
    stop: &dyn Fn() -> Option<Halt>,
    timeout: f64,
    text: &str,
) -> Result<(i32, String), Halt> {
    let given = log.with_extension("in");
    fs::write(&given, text)?;
    let out = fs::File::create(log)?;
    let mut command = match run {
        Run::Args(args) => {
            let mut command = Command::new(&args[0]);
            command.args(&args[1..]);
            command
        }
        Run::Shell(line) => {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", line]);
            command
        }
    };
    // A tool that only answers at the end may keep what it did beside the log.
    command.env("CFACTORY_LOG", log);
    command.current_dir(project).stdin(Stdio::from(fs::File::open(&given)?)).stdout(out.try_clone()?).stderr(out);
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    let halt = loop {
        if let Some(status) = child.try_wait()? {
            clean_up(child.id() as libc::pid_t, log);
            let code = status.code().unwrap_or_else(|| -status.signal().unwrap_or(1));
            return Ok((code, String::from_utf8_lossy(&fs::read(log)?).into_owned()));
        }
        if INTERRUPTED.load(Ordering::SeqCst) {
            break Halt::Broken("interrupted".into());
        }
        if let Some(halt) = stop() {
            break halt;
        }
        if Instant::now() > deadline {
            break Halt::Failed(format!("took longer than {timeout:.0} seconds"));
        }
        thread::sleep(Duration::from_millis(200));
    };
    clean_up(child.id() as libc::pid_t, log);
    child.wait()?;
    Err(halt)
}

fn installed(program: &str) -> bool {
    let runs = |p: PathBuf| fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if program.contains('/') {
        return runs(program.into());
    }
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|folder| runs(folder.join(program))))
}

/// (succeeded, the reply, where to look for the "out of credit" words)
fn read_reply(tool: &Tool, code: i32, printed: String) -> (bool, String, String) {
    if tool.output != "claude-stream" {
        return (code == 0, printed.clone(), printed);
    }
    let (mut result, mut failed, mut said) = (None, false, String::new());
    for line in printed.lines() {
        match serde_json::from_str::<Value>(line) {
            Ok(event) if event["type"] == "result" => {
                result = event["result"].as_str().map(String::from);
                failed = event["is_error"] == true;
            }
            Ok(event) if event.is_object() => {}
            _ => said = said + line + "\n",
        }
    }
    let ok = code == 0 && !failed && result.is_some();
    let reply = result.unwrap_or_default();
    (ok, reply.clone(), said + &reply)
}

/// The command inside the fence of config/fence.sb, which is the same for every tool and for a task's check (no tool).
/// None when this Mac cannot put one up: the work then goes on as it would without.
pub fn fenced(config: &Config, tool: Option<&Tool>, command: &[String], project: &Path, log: &Path) -> Option<Vec<String>> {
    let rules = fs::read_to_string(&config.fence).ok()?;
    let home = fs::canonicalize(std::env::var_os("HOME")?).ok()?;
    let folders = |tools: &mut dyn Iterator<Item = &Tool>, verb: &str| -> String {
        let paths = tools.flat_map(|t| t.homes(&home)).map(|p| format!("(subpath {0:?}) (prefix \"{1}.\")", p, p.display()));
        let paths: Vec<String> = paths.collect();
        if paths.is_empty() { String::new() } else { format!("({verb} file-read* file-write* {})\n", paths.join(" ")) }
    };
    let own = folders(&mut config.tools.iter(), "deny") + &folders(&mut tool.into_iter(), "allow");
    let temp = |name: libc::c_int| {
        let mut buffer = [0u8; 1024];
        let length = unsafe { libc::confstr(name, buffer.as_mut_ptr().cast(), buffer.len()) };
        fs::canonicalize(std::str::from_utf8(buffer.get(..length.checked_sub(1)?)?).ok()?).ok()
    };
    let places = [
        ("PROJECT", fs::canonicalize(project).ok()?),
        ("HOME", home.clone()),
        ("TEMP", temp(libc::_CS_DARWIN_USER_TEMP_DIR)?),
        ("CACHE", temp(libc::_CS_DARWIN_USER_CACHE_DIR)?),
        ("LOG", fs::canonicalize(log.parent()?).ok()?.join(log.file_name()?)),
    ];
    let mut fence = vec!["/usr/bin/sandbox-exec".to_string(), "-p".into(), rules.replace(";; TOOL FOLDERS", &own)];
    fence.extend(places.iter().flat_map(|(name, path)| ["-D".into(), format!("{name}={}", path.display())]));
    // One fence cannot stand inside another, and a later macOS may have none.
    let stands = Command::new(&fence[0]).args(&fence[1..]).arg("/usr/bin/true").stderr(Stdio::null()).status();
    stands.is_ok_and(|s| s.success()).then(|| {
        fence.extend(["/usr/bin/env".into(), "CFACTORY_FENCED=1".into()]);
        fence.extend_from_slice(command);
        fence
    })
}

/// What a tool needs first, outside the fence and the run, as what this starts is to outlive both.
fn prepare(command: &[String], project: &Path) -> Result<(i32, String), Halt> {
    let done = Command::new(&command[0]).args(&command[1..]).current_dir(project).stdin(Stdio::null()).output()?;
    Ok((done.status.code().unwrap_or(1), String::from_utf8_lossy(&done.stdout).into_owned()))
}

/// Added for a tool that takes over from another.
const LEFT_BEHIND: &str = "Another tool began this and did not finish: the folder may hold its changes, and perhaps all of them. \
Run the check before you read on. If it passes, look the changes over, commit them and you are done. If it fails, go on from that failure.";

/// The reply of the first installed AI tool that manages it: one that fails for any reason is passed over.
pub fn ask(
    config: &Config,
    level: &str,
    allowed: &[String],
    prompt: &str,
    project: &Path,
    log: &Path,
    stop: &dyn Fn(&Tool) -> Option<Halt>,
    note: &mut dyn FnMut(&str, &str) -> Result<(), Halt>,
) -> Result<(String, Used), Halt> {
    let mut tools: Vec<&Tool> = match config.order.get(level) {
        Some(names) => names.iter().filter_map(|name| config.tools.iter().find(|t| &t.name == name)).collect(),
        None => config.tools.iter().collect(),
    };
    tools.retain(|t| installed(&t.command[0]) && t.needs.as_deref().is_none_or(installed));
    if tools.is_empty() {
        return Err(Halt::Failed("no AI tool is installed".into()));
    }
    // Why the last tool that broke did; running out of credit is not breaking.
    let (mut broke, mut out_of_credit, mut cloud_broke) = (None, false, false);
    for (at, tool) in tools.iter().enumerate() {
        // The next tool writes over this log, so one that is passed over has its own copy kept.
        let kept = (at + 1 < tools.len()).then(|| PathBuf::from(format!("{}.{}", log.display(), tool.name)));
        let file = kept.as_deref().unwrap_or(log).file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut command = tool.command.clone();
        if let Some(model) = tool.models.get(level) {
            let at = command.len().min(2);
            command.splice(at..at, [tool.model_flag.clone(), model.clone()]);
        }
        let inside: Vec<String> = command.iter().chain(&tool.fenced_args).cloned().collect();
        if !tool.allow_flag.is_empty() && !allowed.is_empty() {
            command.push(tool.allow_flag.clone()); // last, as it takes every argument after it
            command.extend(allowed.iter().map(|line| format!("Bash({line})")));
        }
        let inside = if tool.fenced_args.is_empty() { &command } else { &inside };
        let fence = if tool.fence { fenced(config, Some(tool), inside, project, log) } else { None };
        let stands = fence.is_some();
        let command = fence.unwrap_or(command);
        let given = if at == 0 { prompt.to_string() } else { format!("{prompt}\n{LEFT_BEHIND}\n") };
        let ready = match tool.before.is_empty() {
            true => Ok((0, String::new())),
            false => prepare(&tool.before, project),
        };
        let ran = match ready {
            Ok((0, _)) => execute(Run::Args(&command), project, log, &|| stop(tool), config.timeout_seconds, &given),
            Ok((code, said)) => fs::write(log, &said).map(|_| (code, said)).map_err(Halt::from),
            Err(halt) => Err(halt),
        };
        let why = match ran {
            Ok((code, printed)) => {
                let model = model_in(&printed).or_else(|| tool.models.get(level).cloned()).unwrap_or_default();
                let (ok, reply, said) = read_reply(tool, code, printed);
                if ok {
                    return Ok((reply, Used { tool: tool.name.clone(), model, fenced: stands }));
                }
                let exhausted = regex::RegexBuilder::new(&tool.exhausted)
                    .case_insensitive(true)
                    .build()
                    .map_err(|e| Halt::Broken(format!("bad \"exhausted\" pattern for {}: {e}", tool.name)))?;
                (!exhausted.is_match(tail(&said, 2000))).then(|| {
                    let how = if code == 0 { "reported an error".into() } else { format!("failed with exit code {code}") };
                    format!("{} {how}; see {file}", tool.name)
                })
            }
            Err(Halt::Failed(why)) => Some(format!("{}: {why}", tool.name)), // it hung
            Err(other) => return Err(other),
        };
        let reason = why.clone().unwrap_or_else(|| "it is out of credit".into());
        match why {
            Some(why) => {
                cloud_broke |= !tool.on_this_mac;
                broke = Some(why);
            }
            None => out_of_credit = true,
        }
        if let Some(kept) = kept {
            fs::copy(log, kept)?;
        }
        note(&tool.name, &reason)?;
    }
    // Worth waiting for: a tool only wants credit, and nothing but the model here went wrong.
    if out_of_credit && !cloud_broke {
        return Err(Halt::OutOfCredit);
    }
    Err(broke.map_or(Halt::OutOfCredit, Halt::Failed))
}

/// The last `count` characters.
pub fn tail(text: &str, count: usize) -> &str {
    match text.char_indices().rev().nth(count - 1) {
        Some((start, _)) => &text[start..],
        None => text,
    }
}

/// (outcome, summary) from the last JSON object of a reply, or None when it is not a valid one.
pub fn answer(reply: &str, allowed: &[String]) -> Option<(String, String, Value)> {
    for (start, _) in reply.rmatch_indices('{') {
        let Some(Ok(found)) = serde_json::Deserializer::from_str(&reply[start..]).into_iter::<Value>().next() else {
            continue;
        };
        if found.get("outcome").is_none() {
            continue;
        }
        // A numbered choice may come back as a number or as text.
        let outcome = found["outcome"].as_u64().map(|n| n.to_string()).or_else(|| found["outcome"].as_str().map(str::to_string))?;
        let summary = found.get("summary")?.as_str()?.to_string();
        if allowed.is_empty() {
            return Some((outcome, summary, found));
        }
        let wanted = outcome.trim().to_lowercase();
        let numbered = || wanted.trim_end_matches('.').parse::<usize>().ok().and_then(|n| allowed.get(n.checked_sub(1)?));
        return allowed.iter().find(|a| a.to_lowercase() == wanted).or_else(numbered).map(|a| (a.clone(), summary, found.clone()));
    }
    None
}

#[derive(Deserialize)]
pub struct FactoryTool {
    #[serde(skip)]
    pub name: String,
    #[serde(skip)]
    pub folder: PathBuf,
    pub makes: String,
    /// A shell line. It finds its folder in $TOOL and commands.sh in $COMMANDS; what to make comes in other variables.
    pub command: String,
    /// What must be in its folder.
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub limits: String,
    #[serde(default)]
    pub speed: String,
}

impl FactoryTool {
    /// "ready", or what is not there.
    pub fn state(&self) -> String {
        match self.needs.iter().find(|n| !self.folder.join(n).exists()) {
            Some(missing) => format!("missing {missing}"),
            None => "ready".into(),
        }
    }
}

pub fn factory_tools(settings: &Settings) -> Result<Vec<FactoryTool>, Halt> {
    let mut tools = Vec::new();
    for folder in fs::read_dir(&settings.tools).into_iter().flatten().flatten().map(|e| e.path()) {
        let file = folder.join("tool.json");
        let Ok(text) = fs::read_to_string(&file) else { continue };
        let mut tool: FactoryTool = serde_json::from_str(&text).map_err(|e| Halt::Broken(format!("{}: {e}", file.display())))?;
        tool.name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        tool.folder = folder;
        tools.push(tool);
    }
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tools)
}

/// What agents are told about the tools.
pub fn tool_listing(settings: &Settings) -> Result<String, Halt> {
    let lines: Vec<String> = factory_tools(settings)?
        .iter()
        .map(|t| {
            let about = [&t.makes, &t.limits, &t.speed].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("; ");
            let state = t.state();
            format!("- {}: {about}{}", t.name, if state == "ready" { String::new() } else { format!(" (not usable: {state})") })
        })
        .collect();
    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(format!("\n## Tools of this factory\nSteps that are commands run these; you do not.\n{}\n", lines.join("\n")))
}

/// Runs a tool here, with what it is to make in the environment, and gives its exit code.
pub fn run_tool(settings: &Settings, name: &str) -> Result<i32, Halt> {
    let tool =
        factory_tools(settings)?.into_iter().find(|t| t.name == name).ok_or_else(|| Halt::Refused(format!("No tool called {name}")))?;
    let state = tool.state();
    if state != "ready" {
        return Err(Halt::Refused(format!("The {name} tool is not ready: {state} in {}", tool.folder.display())));
    }
    let done = Command::new("/bin/sh").arg("-c").arg(&tool.command).env("TOOL", &tool.folder).env("COMMANDS", settings.shell()).status()?;
    Ok(done.code().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Scratch;

    /// What a made-up tool, of which the settings say nothing special, and then a task's check can do inside the fence.
    #[test]
    fn any_tool_is_fenced() {
        let folder = Scratch::new();
        let (project, home) = (&folder.0, std::env::var("HOME").unwrap());
        fs::create_dir_all(project.join(".git/hooks")).unwrap();
        fs::create_dir_all(project.join(".cfactory/orders/1")).unwrap();
        let mut config: Config =
            serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": [folder.tool("new", "")]})).unwrap();
        config.fence = Path::new(env!("CARGO_MANIFEST_DIR")).join("../config/fence.sb");
        let log = project.join(".cfactory/orders/1/a.log");
        for tool in [config.tools.first(), None] {
            let can = |line: &str| {
                let command = ["/bin/sh".to_string(), "-c".into(), line.into()];
                let fence = fenced(&config, tool, &command, project, &log)?;
                Some(execute(Run::Args(&fence), project, &log, &|| None, 20.0, "").unwrap().0 == 0)
            };
            let Some(true) = can("echo a > a && cat a") else { return }; // not a Mac, or inside a fence already
            assert_eq!(can("rm \"$(mktemp)\""), Some(true));
            assert_eq!(can("echo a > .cfactory/orders/1/a.log.did"), Some(true), "beside its own log");
            assert_eq!(can("sleep 9 & kill $!"), Some(true), "what it started itself");
            let mut other = Command::new("/bin/sleep").arg("20").spawn().unwrap();
            assert_eq!(can(&format!("/bin/kill {}", other.id())), Some(false), "another program");
            other.kill().unwrap();
            other.wait().unwrap();
            for line in [
                format!("echo a > {home}/.cfactory-fence-test"),
                "echo a > .git/hooks/pre-commit".into(),
                "echo a > .git/config".into(),
                "echo a > .cfactory/orders/1/events.jsonl".into(),
                format!("ls {home}/.cfactory"),
                "/usr/bin/osascript -e 1".into(),
            ] {
                assert_eq!(can(&line), Some(false), "{line}");
            }
        }
    }

    /// Not a test: a program that stays, and no part of macOS.
    #[test]
    #[ignore]
    fn stays() {
        thread::sleep(Duration::from_secs(20));
    }

    #[test]
    fn nothing_a_run_started_stays_behind() {
        if !Command::new("/bin/ps").output().is_ok_and(|o| o.status.success()) {
            return; // inside a fence, where macOS starts no ps
        }
        let folder = Scratch::new();
        let stays = format!(
            "{} --ignored --exact agents::tests::stays >/dev/null 2>&1 & echo $! >>left",
            std::env::current_exe().unwrap().display()
        );
        // One in the run's own group, and one that left it.
        run(&folder, &format!("{stays}; set -m; {stays}; sleep 0.5"), &|| None, 20.0).unwrap();
        thread::sleep(Duration::from_millis(200));
        let left = fs::read_to_string(folder.0.join("left")).unwrap();
        assert_eq!(left.lines().count(), 2);
        for pid in left.lines() {
            assert_ne!(unsafe { libc::kill(pid.parse().unwrap(), 0) }, 0, "{pid} is still there");
        }
    }

    #[test]
    fn a_tool_that_cannot_be_made_ready_is_passed_over() {
        let folder = Scratch::new();
        let mut first = folder.tool("first", "echo first");
        first["before"] = serde_json::json!(["/bin/sh", "-c", "echo no model; exit 3"]);
        let tools = [first, folder.tool("second", "echo second")];
        let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": tools})).unwrap();
        let (reply, used) = ask(&config, "strong", &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).unwrap();
        assert_eq!((reply.trim(), used.tool.as_str()), ("second", "second"));
    }

    #[test]
    fn without_a_fence_the_work_goes_on() {
        let folder = Scratch::new();
        let tools = [folder.tool("first", "echo \"$@\"")];
        let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": tools})).unwrap();
        let log = folder.0.join("a.log");
        let (reply, used) = ask(&config, "strong", &[], "", &folder.0, &log, &|_| None, &mut |_, _| Ok(())).unwrap();
        assert!(reply.contains("--model big") && !used.fenced, "{reply}");
    }

    fn run(folder: &Scratch, line: &str, stop: &dyn Fn() -> Option<Halt>, timeout: f64) -> Result<(i32, String), Halt> {
        execute(Run::Shell(line), &folder.0, &folder.0.join("a.log"), stop, timeout, "")
    }

    #[test]
    fn stop_and_timeout_kill_everything_the_step_started() {
        let folder = Scratch::new();
        let line = "sleep 30 & echo $! > c; mv c child; wait";
        assert!(matches!(run(&folder, line, &|| folder.0.join("child").exists().then_some(Halt::Stopped), 20.0), Err(Halt::Stopped)));
        let child: libc::pid_t = fs::read_to_string(folder.0.join("child")).unwrap().trim().parse().unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_ne!(unsafe { libc::kill(child, 0) }, 0, "the grandchild is still alive");
        assert!(matches!(run(&folder, "sleep 30", &|| None, 0.3), Err(Halt::Failed(why)) if why == "took longer than 0 seconds"));
    }

    #[test]
    fn the_next_tool_takes_over_when_credit_runs_out() {
        let folder = Scratch::new();
        let tools = [folder.tool("first", "echo 'Usage Limit reached'; exit 1"), folder.tool("second", "echo \"$@\"")];
        let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": tools})).unwrap();
        let (mut spent, log) = (Vec::new(), folder.0.join("a.log"));
        let mut note = |tool: &str, _: &str| {
            spent.push(tool.to_string());
            Ok(())
        };
        let reply = ask(&config, "strong", &[], "do it", &folder.0, &log, &|_| None, &mut note).unwrap().0;
        assert_eq!((reply.trim(), spent), ("- --model big", vec!["first".to_string()]));
    }

    #[test]
    fn a_tool_that_breaks_or_hangs_is_passed_over() {
        let folder = Scratch::new();
        for broken in ["echo boom; exit 1", "sleep 30"] {
            let tools = [folder.tool("first", broken), folder.tool("second", "echo saved")];
            let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 1, "tools": tools})).unwrap();
            let reply = ask(&config, "fast", &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).unwrap().0;
            assert_eq!(reply.trim(), "saved", "{broken}");
            assert!(folder.0.join("a.log.first").exists(), "what the broken one said is kept");
        }
    }

    #[test]
    fn thoughts_cut_off_count_as_going_in_circles() {
        let cut = r#"{"type":"user","message":{"content":[{"type":"text","text":"Output token limit hit. Resume directly"}]}}"#;
        assert_eq!(getting_nowhere(&format!("{cut}\n{cut}")), (0, 10));
    }

    #[test]
    fn steps_that_change_nothing_or_repeat_are_counted() {
        let step = |name: &str, input: Value| {
            serde_json::json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": name, "input": input}]}})
                .to_string()
        };
        let test = |why: &str| step("Bash", serde_json::json!({"command": "npm test", "description": why}));
        let edit = |to: &str| step("Edit", serde_json::json!({"file_path": "a", "new_string": to}));
        let count = |steps: &[String]| getting_nowhere(&steps.join("\n"));
        assert_eq!(count(&[test("try"), test("again"), test("once more")]), (3, 2));
        assert_eq!(count(&[test("try"), edit("x"), test("try")]), (1, 0), "testing a change is progress");
        assert_eq!(count(&[edit("x"), edit("x"), edit("x")]), (2, 1), "the same change again is not");
        let read = |file: &str| step("Read", serde_json::json!({"file_path": file}));
        assert_eq!(count(&[read("a"), read("b"), read("a"), read("c"), read("b")]), (5, 2), "circles need not be in a row");
        assert_eq!(count(&["not json".into(), r#"{"type":"user"}"#.into()]), (0, 0));
    }

    #[test]
    fn no_credit_anywhere_and_other_errors_are_told_apart() {
        let folder = Scratch::new();
        let ask_one = |script: &str| {
            let config: Config =
                serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": [folder.tool("only", script)]})).unwrap();
            ask(&config, "fast", &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).map(|(reply, _)| reply)
        };
        assert!(matches!(ask_one("echo 'usage limit reached'; exit 1"), Err(Halt::OutOfCredit)));
        assert!(matches!(ask_one("echo boom; exit 1"), Err(Halt::Failed(why)) if why == "only failed with exit code 1; see a.log"));
    }

    #[test]
    fn each_level_tries_its_own_tools_in_its_own_order() {
        let folder = Scratch::new();
        let tools = [folder.tool("first", "echo from-first"), folder.tool("second", "echo from-second")];
        let config: Config =
            serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "order": {"fast": ["second", "first"]}, "tools": tools}))
                .unwrap();
        let asked =
            |level: &str| ask(&config, level, &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).unwrap().0;
        assert_eq!((asked("fast").trim(), asked("standard").trim()), ("from-second", "from-first"));
    }

    #[test]
    fn a_tool_out_of_credit_is_waited_for_even_when_the_model_here_fails() {
        let folder = Scratch::new();
        let asked = |cloud: &str| {
            let mut absent = folder.tool("absent", "echo never");
            absent["needs"] = "no-such-program".into();
            let mut local = folder.tool("local", "exit 1");
            local["onThisMac"] = true.into();
            let tools = [absent, folder.tool("cloud", cloud), local];
            let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": tools})).unwrap();
            ask(&config, "strong", &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(()))
        };
        assert!(matches!(asked("echo usage limit; exit 1"), Err(Halt::OutOfCredit)));
        assert!(matches!(asked("exit 1"), Err(Halt::Failed(_))), "a tool that broke is still a failure");
    }

    #[test]
    fn allowed_commands_go_last_and_only_to_a_tool_that_takes_them() {
        let folder = Scratch::new();
        let commands = ["npm test".to_string(), "make".to_string()];
        for (flag, printed) in [("--allow", "- --model big --allow Bash(npm test) Bash(make)"), ("", "- --model big")] {
            let mut tool = folder.tool("only", "echo \"$@\"");
            tool["allowFlag"] = flag.into();
            let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": [tool]})).unwrap();
            let reply = ask(&config, "strong", &commands, "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).unwrap().0;
            assert_eq!(reply.trim(), printed);
        }
    }

    #[test]
    fn a_stream_gives_its_result_line_as_the_reply() {
        let folder = Scratch::new();
        let ask_one = |script: &str| {
            let mut tool = folder.tool("only", script);
            tool["output"] = "claude-stream".into();
            let config: Config = serde_json::from_value(serde_json::json!({"timeoutSeconds": 20, "tools": [tool]})).unwrap();
            ask(&config, "fast", &[], "", &folder.0, &folder.0.join("a.log"), &|_| None, &mut |_, _| Ok(())).map(|(reply, _)| reply)
        };
        // Words in earlier lines must not count as running out of credit.
        let chatter = r#"echo '{"type":"assistant","text":"usage limit"}'; "#;
        let done = r#"echo '{"type":"result","is_error":false,"result":"all good"}'"#;
        assert_eq!(ask_one(&format!("{chatter}{done}")).unwrap(), "all good");
        let error = r#"echo '{"type":"result","is_error":true,"result":"boom"}'"#;
        assert!(matches!(ask_one(&format!("{chatter}{error}")), Err(Halt::Failed(_))));
        assert!(matches!(ask_one(chatter), Err(Halt::Failed(_))), "no result line");
        let spent = r#"echo '{"type":"result","is_error":true,"result":"Claude AI usage limit reached"}'; exit 1"#;
        assert!(matches!(ask_one(spent), Err(Halt::OutOfCredit)));
        assert!(matches!(ask_one("echo 'usage limit reached'; exit 1"), Err(Halt::OutOfCredit)));
    }

    #[test]
    fn the_reply_is_the_last_json_line_with_an_outcome() {
        let allowed = vec!["Yes".to_string(), "no".to_string()];
        let reply = "work {\"a\": 1}\n{\"outcome\": \" yes \", \"summary\": \"ok {x}\"}";
        let read = |reply: &str| answer(reply, &allowed).map(|(outcome, summary, _)| (outcome, summary));
        assert_eq!(read(reply), Some(("Yes".into(), "ok {x}".into())));
        assert_eq!(read("{\"outcome\": \"2\", \"summary\": \"\"}"), Some(("no".into(), String::new())));
        assert_eq!(read("{\"outcome\": 2, \"summary\": \"\"}"), Some(("no".into(), String::new())));
        for invalid in [
            "{\"outcome\": 3, \"summary\": \"\"}",
            "{\"outcome\": \"3\",\"summary\": \"\"}",
            "nonsense",
            "{\"outcome\": \"maybe\", \"summary\": \"\"}",
            "{\"outcome\": \"yes\"}",
        ] {
            assert_eq!(read(invalid), None, "{invalid}");
        }
    }
}

#[cfg(test)]
mod tools_tests {
    use super::*;
    use crate::testing::Scratch;

    #[test]
    fn a_tool_runs_from_its_folder_only_when_all_it_needs_is_there() {
        let folder = Scratch::new();
        let tool = folder.0.join("tools/say");
        fs::create_dir_all(&tool).unwrap();
        fs::write(tool.join("tool.json"), r#"{"makes": "a note", "command": "cp \"$TOOL/model\" \"$TOOL/out\"", "needs": ["model"]}"#)
            .unwrap();
        let settings = folder.settings();
        assert!(matches!(run_tool(&settings, "say"), Err(Halt::Refused(why)) if why.contains("missing model")));
        assert!(tool_listing(&settings).unwrap().contains("- say: a note (not usable: missing model)"));
        fs::write(tool.join("model"), "weights").unwrap();
        assert_eq!(run_tool(&settings, "say").unwrap(), 0);
        assert_eq!(fs::read_to_string(tool.join("out")).unwrap(), "weights");
    }
}
