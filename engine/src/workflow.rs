//! Reading and checking a saved workflow. The rules match ui/canvas/src/workflow/model.ts.
//!
//! What an AI is asked about a drawing before it is saved.

use crate::Halt;
use crate::agents;
use crate::orders::Settings;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::{env, fs};

pub const DEFAULT_RETRIES: u32 = 3;

#[derive(Clone, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default = "agent")]
    pub kind: String,
    #[serde(default)]
    pub details: Map<String, Value>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Node {
    pub fn name(&self) -> &str {
        if self.title.is_empty() { &self.id } else { &self.title }
    }

    /// The goal, with the fuller description of how to meet it, if there is one.
    pub fn brief(&self) -> String {
        match self.detail("how") {
            Some(how) => format!("{}\n\n{how}", self.goal),
            None => self.goal.clone(),
        }
    }

    pub fn detail(&self, key: &str) -> Option<&str> {
        self.details.get(key).and_then(Value::as_str).filter(|v| !v.is_empty())
    }
}

fn agent() -> String {
    "agent".into()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Edge {
    pub id: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub label: String,
    #[serde(default, rename = "loop")]
    pub is_loop: bool,
    #[serde(default, rename = "maxRetries", skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    /// A write to a file or a read of it, never the way on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dotted: bool,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Flow {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// A name is a file name, never a path.
pub fn plain(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn path_of(folder: &Path, name: &str, kind: &str) -> Result<PathBuf, Halt> {
    if !plain(name) {
        return Err(Halt::Refused("Use letters, digits, - and _ in a workflow name".into()));
    }
    // A workflow of that name would be saved over its own lessons.
    if name.eq_ignore_ascii_case("lessons") {
        return Err(Halt::Refused("The name lessons is taken: that is where lessons are kept".into()));
    }
    // Each workflow has a folder of its own for everything that belongs to it.
    Ok(folder.join(name).join(format!("{name}.{kind}")))
}

/// A box with a dotted line coming in and no solid one is a file that steps write to, not a step.
pub fn is_file(flow: &Flow, id: &str) -> bool {
    flow.edges.iter().any(|e| e.dotted && e.to == id) && !flow.edges.iter().any(|e| !e.dotted && (e.from == id || e.to == id))
}

/// The boxes that are steps.
pub fn steps(flow: &Flow) -> impl Iterator<Item = &Node> {
    flow.nodes.iter().filter(|n| !is_file(flow, &n.id))
}

/// What a file box is called on disk, without the ".md".
pub fn stem(file: &Node) -> String {
    let words: Vec<&str> = file.name().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() { file.id.clone() } else { words.join("-").to_lowercase() }
}

/// The files a step writes to.
pub fn writes<'a>(flow: &'a Flow, step: &str) -> Vec<&'a Node> {
    let to = |id: &str| flow.edges.iter().any(|e| e.dotted && e.from == step && e.to == id);
    flow.nodes.iter().filter(|n| is_file(flow, &n.id) && to(&n.id)).collect()
}

/// The files a step is given to read.
pub fn reads<'a>(flow: &'a Flow, step: &str) -> Vec<&'a Node> {
    let from = |id: &str| flow.edges.iter().any(|e| e.dotted && e.from == id && e.to == step);
    flow.nodes.iter().filter(|n| is_file(flow, &n.id) && from(&n.id)).collect()
}

/// The steps no arrow leads to; when every step is led to, the first one drawn.
pub fn entries(flow: &Flow) -> Vec<&Node> {
    let targets: HashSet<&str> = flow.edges.iter().filter(|e| !e.dotted).map(|e| e.to.as_str()).collect();
    let free: Vec<&Node> = steps(flow).filter(|n| !targets.contains(n.id.as_str())).collect();
    if free.is_empty() { steps(flow).take(1).collect() } else { free }
}

/// (ids of the arrows that close a loop, ids of the steps reached from an entry step).
pub fn walk(flow: &Flow) -> (HashSet<String>, HashSet<String>) {
    fn visit<'a>(flow: &'a Flow, step: &'a str, loops: &mut HashSet<String>, open: &mut HashMap<&'a str, bool>) {
        open.insert(step, true);
        for edge in out_of(flow, step) {
            match open.get(edge.to.as_str()) {
                Some(true) => {
                    loops.insert(edge.id.clone());
                }
                Some(false) => {}
                None => visit(flow, &edge.to, loops, open),
            }
        }
        open.insert(step, false);
    }
    let (mut loops, mut open) = (HashSet::new(), HashMap::new());
    for node in entries(flow).into_iter().rev() {
        // the same order as the canvas
        if !open.contains_key(node.id.as_str()) {
            visit(flow, &node.id, &mut loops, &mut open);
        }
    }
    (loops, open.keys().map(|k| k.to_string()).collect())
}

pub fn validate(flow: &Flow) -> Vec<String> {
    let ids: Vec<&str> = flow.nodes.iter().map(|n| n.id.as_str()).chain(flow.edges.iter().map(|e| e.id.as_str())).collect();
    let mut errors: Vec<String> = Vec::new();
    for id in &ids {
        let error = format!("Duplicate id: {id}");
        if ids.iter().filter(|i| *i == id).count() > 1 && !errors.contains(&error) {
            errors.push(error);
        }
    }
    let known: HashSet<&str> = flow.nodes.iter().map(|n| n.id.as_str()).collect();
    errors.extend(
        flow.edges
            .iter()
            .filter(|e| !known.contains(e.from.as_str()) || !known.contains(e.to.as_str()))
            .map(|e| format!("Arrow {} does not join two steps", e.id)),
    );
    if !errors.is_empty() {
        return errors;
    }
    if entries(flow).is_empty() {
        return vec!["Add a step first".into()];
    }
    let named = |id: &str| flow.nodes.iter().find(|n| n.id == id).map_or("", Node::name);
    errors.extend(flow.edges.iter().filter(|e| e.dotted && is_file(flow, &e.from) == is_file(flow, &e.to)).map(|e| {
        format!(
            "The dotted line from \"{}\" to \"{}\" must join a step and a file (a box with only dotted lines)",
            named(&e.from),
            named(&e.to)
        )
    }));
    for file in flow.nodes.iter().filter(|n| is_file(flow, &n.id)) {
        let name = stem(file);
        // These are taken: by the order itself, by a step's handover, and by the reply.
        if ["order", "outcome", "summary"].contains(&name.as_str()) || steps(flow).any(|n| n.id == name) {
            errors.push(format!("Give \"{}\" another name", file.name()));
        }
    }
    let (_, reached) = walk(flow);
    errors.extend(
        steps(flow).filter(|n| !reached.contains(&n.id)).map(|n| format!("Step \"{}\" cannot be reached from an entry step", n.name())),
    );
    errors
}

pub fn mark_loops(mut flow: Flow) -> Flow {
    let (loops, _) = walk(&flow);
    for edge in &mut flow.edges {
        edge.is_loop = loops.contains(&edge.id);
        if edge.is_loop {
            edge.max_retries.get_or_insert(DEFAULT_RETRIES);
        }
    }
    flow
}

pub fn out_of<'a>(flow: &'a Flow, step: &str) -> Vec<&'a Edge> {
    flow.edges.iter().filter(|e| !e.dotted && e.from == step).collect()
}

/// An arrow's note; one without is taken when no note beside it applies.
pub fn note(edge: &Edge) -> &str {
    let note = edge.label.trim();
    if note.is_empty() { "otherwise" } else { note }
}

/// The outcomes a step may choose between; none when it just moves on.
pub fn choices(flow: &Flow, step: &str) -> Vec<String> {
    let out = out_of(flow, step);
    let single = out.len() == 1 && !out[0].is_loop;
    if out.is_empty() || (single && out[0].label.trim().is_empty()) {
        return Vec::new();
    }
    let mut choices: Vec<String> = out.iter().map(|e| note(e).to_string()).collect();
    if single {
        choices.push("not met".into()); // the only way on, and it has a condition
    } else if out.iter().all(|e| e.is_loop) {
        choices.push("done".into()); // a loop needs a way out
    }
    choices
}

/// What the engine needs beyond a well-formed drawing.
pub fn runnable(flow: &Flow) -> Vec<String> {
    let mut errors = validate(flow);
    if !errors.is_empty() {
        return errors;
    }
    if entries(flow).len() > 1 {
        errors.push("Only one entry step can be run for now".into());
    }
    let marked = mark_loops(flow.clone());
    for node in &flow.nodes {
        if !plain(&node.id) {
            errors.push(format!("Step id {} must be letters, digits, - or _", node.id));
        }
    }
    for node in steps(flow) {
        let out = out_of(&marked, &node.id);
        let wanted: Vec<String> = choices(&marked, &node.id).iter().map(|c| c.to_lowercase()).collect();
        let unclear = if out.iter().any(|e| e.is_loop && e.label.trim().is_empty()) {
            "say on the arrow when to go back"
        } else if out.iter().filter(|e| e.label.trim().is_empty()).count() > 1 {
            "only one arrow leaving it may be without a note"
        } else if wanted.iter().collect::<HashSet<_>>().len() != wanted.len() {
            "two of its ways on have the same note"
        } else {
            ""
        };
        if !unclear.is_empty() {
            errors.push(format!("Step \"{}\": {unclear}", node.name()));
        }
        if node.kind == "command" && node.detail("command").is_none() {
            errors.push(format!("Step \"{}\" is a command step without a command", node.name()));
        }
    }
    errors
}

pub fn load(path: &Path) -> Result<Flow, Halt> {
    let text = fs::read_to_string(path).map_err(|_| Halt::Refused(format!("No such workflow: {}", path.display())))?;
    let flow = serde_json::from_str(&text).map_err(|e| Halt::Refused(format!("{} is not valid JSON: {e}", path.display())))?;
    Ok(mark_loops(flow))
}

fn read(drawing: &str) -> Result<Flow, Halt> {
    serde_json::from_str(drawing).map_err(|e| Halt::Refused(format!("That is not a workflow: {e}")))
}

/// What an AI cannot decide from the notes, as [{"arrow", "question"}].
pub fn questions(settings: &Settings, drawing: &str) -> Result<Vec<Value>, Halt> {
    let mut flow = mark_loops(read(drawing)?);
    // Only the way from step to step can be unclear.
    let files: Vec<String> = flow.nodes.iter().filter(|n| is_file(&flow, &n.id)).map(|n| n.id.clone()).collect();
    flow.nodes.retain(|n| !files.contains(&n.id));
    flow.edges.retain(|e| !e.dotted);
    let marked = serde_json::to_string(&flow).map_err(|e| Halt::Broken(e.to_string()))?;
    let asks = |q: &Value| q["question"].is_string() && flow.edges.iter().any(|e| q["arrow"] == e.id.as_str());
    ask(settings, "notes.md", &marked, "fast", 60.0, asks)
}

/// A "how" for each step the drawing lists under "write", as [{"step", "how"}].
pub fn descriptions(settings: &Settings, drawing: &str) -> Result<Vec<Value>, Halt> {
    let flow = read(drawing)?;
    let describes = |d: &Value| d["how"].is_string() && flow.nodes.iter().any(|n| d["step"] == n.id.as_str());
    ask(settings, "describe.md", drawing, "standard", 180.0, describes)
}

/// Asks, and takes the JSON list in the reply once everything in it passes.
fn ask(
    settings: &Settings,
    prompt: &str,
    drawing: &str,
    level: &str,
    seconds: f64,
    passes: impl Fn(&Value) -> bool,
) -> Result<Vec<Value>, Halt> {
    let prompt = fs::read_to_string(settings.home.join("prompts").join(prompt))?.replace("{workflow}", drawing);
    // In an empty folder of its own, so that it can touch no project.
    let folder = env::temp_dir().join(format!("cfactory-ask-{}", std::process::id()));
    fs::create_dir_all(&folder)?;
    let mut tools = settings.models()?;
    tools.timeout_seconds = seconds; // saving should not hang
    let reply = agents::ask(&tools, level, &[], &prompt, &folder, &folder.join("ask.log"), &|_| None, &mut |_, _| Ok(()));
    fs::remove_dir_all(&folder).ok();
    let (reply, _) = reply?;
    let answered = reply.match_indices('[').find_map(|(start, _)| {
        let found: Vec<Value> = serde_json::Deserializer::from_str(&reply[start..]).into_iter().next()?.ok()?;
        found.iter().all(&passes).then_some(found)
    });
    answered.ok_or_else(|| Halt::Failed("the check gave no usable answer".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_rules_as_the_canvas() {
        let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/validation.json");
        let cases: Vec<Value> = serde_json::from_str(&fs::read_to_string(samples).unwrap()).unwrap();
        for case in cases {
            let nodes: Vec<Value> = case["steps"].as_str().unwrap().chars().map(|k| json!({"id": k, "title": k})).collect();
            let edges: Vec<Value> = case["arrows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| {
                    let ends: Vec<char> = a.as_str().unwrap().chars().collect();
                    json!({"id": a, "from": ends[0], "to": ends[ends.len() - 1], "dotted": ends[1] == '~'})
                })
                .collect();
            let flow: Flow = serde_json::from_value(json!({"nodes": nodes, "edges": edges})).unwrap();
            let name = &case["case"];
            assert_eq!(json!(validate(&flow)), case["errors"], "{name}");
            if let Some(loops) = case.get("loops") {
                let marked = mark_loops(flow);
                let found: Vec<&str> = marked.edges.iter().filter(|e| e.is_loop).map(|e| e.id.as_str()).collect();
                assert_eq!(&json!(found), loops, "{name}");
            }
        }
    }

    #[test]
    fn keeps_fields_it_does_not_know() {
        let text = json!({"name": "w", "nodes": [{"id": "a", "x": 4}], "edges": []});
        let flow: Flow = serde_json::from_value(text).unwrap();
        let back = serde_json::to_value(mark_loops(flow)).unwrap();
        assert_eq!((&back["name"], &back["nodes"][0]["x"]), (&json!("w"), &json!(4)));
    }
}

#[cfg(test)]
mod notes_tests {
    use super::*;
    use crate::testing::Scratch;

    #[test]
    fn only_questions_about_real_arrows_are_passed_on() {
        let folder = Scratch::new();
        let drawing = r#"{"nodes": [{"id": "a"}, {"id": "b"}], "edges": [{"id": "ab", "from": "a", "to": "b"}]}"#;
        let answer = |reply: &str| {
            folder.config(&[folder.tool("only", &format!("echo '{reply}'"))]);
            questions(&folder.settings(), drawing)
        };
        assert_eq!(answer(r#"Step [1]: [{"arrow": "ab", "question": "When?"}]"#).unwrap()[0]["question"], "When?");
        assert!(answer("[]").unwrap().is_empty());
        for unusable in ["no idea", r#"[{"arrow": "zz", "question": "When?"}]"#] {
            assert!(answer(unusable).is_err(), "{unusable}");
        }
        folder.config(&[folder.tool("only", r#"echo '[{"step": "a", "how": "Read it first."}]'"#)]);
        assert_eq!(descriptions(&folder.settings(), drawing).unwrap()[0]["how"], "Read it first.");
        folder.config(&[folder.tool("only", r#"echo '[{"step": "zz", "how": "x"}]'"#)]);
        assert!(descriptions(&folder.settings(), drawing).is_err());
    }
}
