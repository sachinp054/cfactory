//! The CFactory engine: workflows, orders and the tools that do their steps.

pub mod agents;
pub mod data;
pub mod orders;
pub mod screen;
pub mod workflow;

/// Why something did not go on.
#[derive(Debug)]
pub enum Halt {
    /// Something the user has to put right.
    Refused(String),
    /// The step failed.
    Failed(String),
    Stopped,
    /// Paused between two tasks of a step.
    Paused,
    OutOfCredit,
    /// The disk or the system let us down; the order stays resumable.
    Broken(String),
}

impl From<std::io::Error> for Halt {
    fn from(error: std::io::Error) -> Self {
        Halt::Broken(error.to_string())
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path, path::PathBuf, sync::atomic::AtomicUsize, sync::atomic::Ordering};

    use serde_json::{Value, json};

    use crate::Halt;
    use crate::orders::{Order, Settings};

    pub fn step(id: &str) -> Value {
        json!({"id": id, "title": id})
    }

    pub fn arrow(from: &str, to: &str, label: &str) -> Value {
        json!({"id": format!("{from}{to}"), "from": from, "to": to, "label": label})
    }

    /// A folder for one test, removed afterwards.
    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new() -> Self {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let name = format!("cfactory-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::SeqCst));
            let folder = std::env::temp_dir().join(name);
            fs::create_dir_all(&folder).unwrap();
            Scratch(folder.canonicalize().unwrap())
        }

        /// A stand-in AI tool made from a shell script.
        pub fn tool(&self, name: &str, script: &str) -> serde_json::Value {
            let path = self.0.join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            serde_json::json!({"name": name, "command": [path, "-"], "modelFlag": "--model",
                               "models": {"strong": "big"}, "exhausted": "usage limit"})
        }
    }

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    impl Scratch {
        pub fn settings(&self) -> Settings {
            let workflows = self.0.join(".cfactory/workflows");
            let tools = self.0.join("tools");
            Settings {
                home: repo(),
                config: self.0.join("models.json"),
                workflows,
                tools,
                data: self.0.join("data"),
                by: "you".into(),
                program: "cfactory".into(),
            }
        }

        pub fn config(&self, tools: &[Value]) {
            fs::write(self.0.join("models.json"), json!({"timeoutSeconds": 20, "tools": tools}).to_string()).unwrap();
        }

        /// Saves a workflow called "w" in this folder, as the canvas would.
        pub fn save(&self, nodes: &[Value], edges: &[Value]) {
            let folder = self.0.join(".cfactory/workflows/w");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("w.json"), json!({"name": "w", "nodes": nodes, "edges": edges}).to_string()).unwrap();
            fs::write(folder.join("w.md"), "## Order\n{{ORDER_DESCRIPTION}}\n").unwrap();
        }

        pub fn order(&self, nodes: &[Value], edges: &[Value]) -> Result<Order, Halt> {
            self.save(nodes, edges);
            Order::create(&self.settings(), &self.0, "w", "make {it}")
        }

        pub fn review_loop(&self) -> Order {
            let sample = fs::read_to_string(repo().join("examples/review-loop/review-loop.json")).unwrap();
            let flow: Value = serde_json::from_str(&sample).unwrap();
            self.order(flow["nodes"].as_array().unwrap(), flow["edges"].as_array().unwrap()).unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }
}
