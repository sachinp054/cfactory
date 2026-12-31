//! The factory on a phone: the screen's commands served as a web page, to this Mac only.
//! Tailscale carries it to the phone. `cfactory-mobile [PORT]`

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
use std::{env, thread};

use cfactory::data;
use cfactory::orders::Settings;
use cfactory::screen::{self, Commands, Part, Place, said};
use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const PORT: u16 = 8787;

type Reply = Response<Box<dyn Read + Send>>;

struct App {
    settings: Settings,
    /// What the phone has to know before it is told or may do anything.
    code: String,
}

fn main() {
    if let Err(why) = run() {
        eprintln!("cfactory-mobile: {why}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut settings = Settings::from_env();
    // Orders are started with cfactory itself, which is built beside this program.
    settings.program = settings.program.with_file_name("cfactory");
    if !settings.home.join("ui/mobile/dist/index.html").is_file() {
        return Err("the page is not built: cd mobile && npm install && npm run build".into());
    }
    let port = match env::args().nth(1) {
        Some(given) => given.parse().map_err(|_| "the port is a number")?,
        None => PORT,
    };
    let code = code(&settings.data).map_err(|e| format!("cannot keep the code: {e}"))?;
    let server = Server::http(("127.0.0.1", port)).map_err(|e| format!("port {port}: {e}"))?;
    println!("CFactory on this Mac: http://127.0.0.1:{port}");
    println!("Code to type on the phone: {code}");
    println!("To reach it from the phone, with Tailscale on both: tailscale serve --bg {port}");
    let app = Arc::new(App { settings, code });
    for request in server.incoming_requests() {
        let app = app.clone();
        thread::spawn(move || app.answer(request));
    }
    Ok(())
}

/// Twelve letters kept between runs, readable only by you.
fn code(folder: &Path) -> io::Result<String> {
    let file = folder.join("mobile.code");
    if let Ok(kept) = fs::read_to_string(&file)
        && kept.trim().len() == 12
    {
        return Ok(kept.trim().to_string());
    }
    let mut random = [0u8; 12];
    fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    // No letters that look alike.
    let letters = b"abcdefghjkmnpqrstuvwxyz23456789";
    let code: String = random.iter().map(|b| letters[*b as usize % letters.len()] as char).collect();
    fs::create_dir_all(folder)?;
    fs::OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(file)?.write_all(code.as_bytes())?;
    Ok(code)
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str())
}

fn reply(status: u16, kind: &str, body: Box<dyn Read + Send>, length: u64) -> Reply {
    let headers = [("Content-Type", kind), ("X-Content-Type-Options", "nosniff"), ("Cache-Control", "no-cache")]
        .iter()
        .filter_map(|(k, v)| Header::from_bytes(k.as_bytes(), v.as_bytes()).ok())
        .collect();
    // A phone plays a video only when it is told its length.
    Response::new(StatusCode(status), headers, body, Some(length as usize), None).with_chunked_threshold(usize::MAX)
}

fn with(mut reply: Reply, name: &str, value: &str) -> Reply {
    if let Ok(header) = Header::from_bytes(name.as_bytes(), value.as_bytes()) {
        reply.add_header(header);
    }
    reply
}

fn send(status: u16, value: Value) -> Reply {
    let body = value.to_string().into_bytes();
    let length = body.len() as u64;
    reply(status, "application/json", Box::new(io::Cursor::new(body)), length)
}

fn refused(status: u16, why: &str) -> Reply {
    send(status, json!({ "error": why }))
}

/// The pairs of a query line, decoded.
fn pairs(query: &str) -> Vec<(String, String)> {
    let decoded = |text: &str| {
        let bytes = text.as_bytes();
        let (mut out, mut at) = (Vec::new(), 0);
        while at < bytes.len() {
            let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16));
            match (bytes[at], hex(bytes.get(at + 1)), hex(bytes.get(at + 2))) {
                (b'%', Some(high), Some(low)) => {
                    out.push((high * 16 + low) as u8);
                    at += 3;
                    continue;
                }
                (b'+', ..) => out.push(b' '),
                (other, ..) => out.push(other),
            }
            at += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    query.split('&').filter_map(|pair| pair.split_once('=')).map(|(k, v)| (decoded(k), decoded(v))).collect()
}

fn value<'a>(query: &'a [(String, String)], name: &str) -> Option<&'a str> {
    query.iter().find(|(k, v)| k == name && !v.is_empty()).map(|(_, v)| v.as_str())
}

fn signed_in(cookies: Option<&str>, code: &str) -> bool {
    cookies.is_some_and(|c| c.split(';').any(|one| one.trim().strip_prefix("cf=") == Some(code)))
}

/// A file or folder of a project, and nothing outside it or hidden inside it.
fn within(project: &Path, relative: &str) -> Option<PathBuf> {
    let open = |path: &Path| path.components().all(|c| matches!(c, Component::Normal(name) if !name.to_string_lossy().starts_with('.')));
    let relative = Path::new(relative);
    if !open(relative) {
        return None;
    }
    let root = project.canonicalize().ok()?;
    let found = root.join(relative).canonicalize().ok()?;
    // Again where a link led: it may point anywhere.
    open(found.strip_prefix(&root).ok()?).then_some(found)
}

/// What a file is to the page, and what to call it on the way there.
fn kind(path: &Path) -> (&'static str, &'static str) {
    match path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase().as_str() {
        "mp4" => ("video", "video/mp4"),
        "mov" => ("video", "video/quicktime"),
        "m4a" => ("audio", "audio/mp4"),
        "mp3" => ("audio", "audio/mpeg"),
        "wav" => ("audio", "audio/wav"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "png" => ("image", "image/png"),
        "webp" => ("image", "image/webp"),
        "gif" => ("image", "image/gif"),
        "pdf" => ("pdf", "application/pdf"),
        // Anything else is shown as it is written, so that a page among the files cannot run here.
        _ => ("text", "text/plain; charset=utf-8"),
    }
}

/// The bytes a "bytes=…" line asks for, first and last, out of this many.
fn range(asked: &str, length: u64) -> Option<(u64, u64)> {
    let (from, to) = asked.strip_prefix("bytes=")?.split_once('-')?;
    let last = length.checked_sub(1)?;
    let (first, end) = match (from.parse::<u64>(), to.parse::<u64>()) {
        (Ok(from), Ok(to)) => (from, to.min(last)),
        (Ok(from), Err(_)) => (from, last),
        (Err(_), Ok(tail)) => (length.saturating_sub(tail), last),
        _ => return None,
    };
    (first <= end).then_some((first, end))
}

fn serve_file(path: &Path, asked: Option<&str>) -> Reply {
    let (_, mime) = kind(path);
    let served = || -> io::Result<Reply> {
        let mut file = fs::File::open(path)?;
        let length = file.metadata()?.len();
        let Some(asked) = asked else {
            return Ok(with(reply(200, mime, Box::new(file), length), "Accept-Ranges", "bytes"));
        };
        let Some((first, last)) = range(asked, length) else {
            return Ok(refused(416, "No such part of the file"));
        };
        file.seek(SeekFrom::Start(first))?;
        let part = reply(206, mime, Box::new(file.take(last - first + 1)), last - first + 1);
        Ok(with(part, "Content-Range", &format!("bytes {first}-{last}/{length}")))
    };
    served().unwrap_or_else(|_| refused(404, "No such file"))
}

/// What is in a folder of a project, or with `deep`, everything down to that many folders below.
fn entries(root: &Path, folder: &Path, deep: usize, found: &mut Vec<Value>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if name.starts_with('.') || ["target", "node_modules"].contains(&name.as_str()) {
            continue;
        }
        let Ok(about) = entry.metadata() else { continue };
        if about.is_dir() && deep > 0 {
            entries(root, &path, deep - 1, found);
            continue;
        }
        let changed = about.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let relative = path.strip_prefix(root).unwrap_or(&path).display().to_string();
        let what = if about.is_dir() { "folder" } else { kind(&path).0 };
        found.push(json!({"name": name, "path": relative, "kind": what, "size": about.len(), "changed": changed}));
    }
}

impl App {
    /// A project that has had orders, and no other folder.
    fn project(&self, given: Option<&str>) -> Option<PathBuf> {
        data::projects(&self.settings).into_iter().find(|p| Some(p.display().to_string().as_str()) == given)
    }

    fn start(&self) -> Value {
        let projects: Vec<Value> = data::projects(&self.settings)
            .iter()
            .map(|p| json!({"name": p.file_name().unwrap_or_default().to_string_lossy(), "path": p.display().to_string()}))
            .collect();
        let mut workflows: Vec<String> = fs::read_dir(&self.settings.workflows)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| self.settings.workflows.join(name).join(format!("{name}.json")).is_file())
            .collect();
        workflows.sort();
        json!({"projects": projects, "workflows": workflows})
    }

    fn view(&self, query: &[(String, String)]) -> Result<Reply, String> {
        let known = Commands::load(&self.settings).map_err(said)?;
        let command = value(query, "c").and_then(|c| known.get(c)).filter(|c| !c.views.is_empty()).ok_or("No such list")?;
        let order = value(query, "order").filter(|o| o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        let part =
            value(query, "step").map(|step| Part { step: step.into(), task: value(query, "task").map(String::from), name: String::new() });
        let place = Place { project: self.project(value(query, "project")), order: order.map(String::from), part };
        let tables: Vec<Value> = screen::tables(&self.settings, &command.views, &place)
            .map_err(said)?
            .into_iter()
            .map(|t| json!({"columns": t.columns, "rows": t.rows}))
            .collect();
        let actions: Vec<Value> = known
            .eligible(&self.settings, &place)
            .into_iter()
            .filter(|c| c.place == "order" && !c.run.is_empty())
            .map(|c| json!({"name": c.name, "icon": c.icon, "usage": c.usage, "confirm": c.confirm, "help": c.help}))
            .collect();
        Ok(send(200, json!({"tables": tables, "opens": command.opens, "actions": actions})))
    }

    fn files(&self, query: &[(String, String)]) -> Result<Reply, String> {
        let project = self.project(value(query, "project")).ok_or("No such project")?;
        let root = project.canonicalize().map_err(|e| e.to_string())?;
        let mut found = Vec::new();
        if value(query, "recent").is_some() {
            // What was made is near the top; what it was made from lies deeper.
            entries(&root, &root, 2, &mut found);
            found.retain(|f| ["video", "image", "audio"].iter().any(|k| f["kind"] == *k));
            found.sort_by_key(|f| std::cmp::Reverse(f["changed"].as_u64()));
            found.truncate(30);
        } else {
            let folder = within(&project, value(query, "dir").unwrap_or_default()).ok_or("No such folder")?;
            entries(&root, &folder, 0, &mut found);
            found.sort_by_key(|f| (f["kind"] != "folder", f["name"].as_str().map(str::to_lowercase)));
        }
        Ok(send(200, json!({ "files": found })))
    }

    fn login(&self, request: &mut Request) -> Reply {
        let mut body = String::new();
        let _ = request.as_reader().take(1024).read_to_string(&mut body);
        let given: Value = serde_json::from_str(&body).unwrap_or_default();
        if given["code"].as_str().map(|c| c.trim().to_lowercase()).as_deref() != Some(self.code.as_str()) {
            thread::sleep(Duration::from_secs(1)); // guessing is slow
            return refused(401, "That is not the code");
        }
        let cookie = format!("cf={}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000", self.code);
        with(send(200, json!({})), "Set-Cookie", &cookie)
    }

    /// Starts an order, or does something to one, exactly as the command line would.
    fn act(&self, request: &mut Request) -> Result<Reply, String> {
        let mut body = String::new();
        request.as_reader().take(64 * 1024).read_to_string(&mut body).map_err(|e| e.to_string())?;
        let asked: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let line = asked["line"].as_str().unwrap_or_default();
        let name = line.split_whitespace().next().unwrap_or_default();
        let known = Commands::load(&self.settings).map_err(said)?;
        // Orders only: the other commands open things on the Mac itself.
        if !known.get(name).is_some_and(|c| c.name == "/order" || c.place == "order") {
            return Err(format!("{name} is not done from the phone"));
        }
        let project = self.project(asked["project"].as_str()).ok_or("No such project")?;
        let mut words = vec!["--project".to_string(), project.display().to_string()];
        if let Some(order) = asked["order"].as_str().filter(|o| !o.is_empty()) {
            words.extend(["--order".to_string(), order.to_string()]);
        }
        if asked["yes"] == true {
            words.push("--yes".into());
        }
        words.push(line.to_string());
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let code = screen::command_line(&words, &self.settings, &mut out, &mut errors);
        out.extend(errors);
        Ok(send(200, json!({"done": code == 0, "said": String::from_utf8_lossy(&out)})))
    }

    fn answer(&self, mut request: Request) {
        let url = request.url().to_string();
        let (path, query) = url.split_once('?').unwrap_or((&url, ""));
        let query = pairs(query);
        let done = match (request.method().clone(), path) {
            (Method::Post, "/api/login") => Ok(self.login(&mut request)),
            // The page itself holds no secret; everything it asks for does.
            (Method::Get, page) if !page.starts_with("/api/") && page != "/file" => {
                let page = if page == "/" { "index.html" } else { page.trim_start_matches('/') };
                Ok(within(&self.settings.home.join("ui/mobile/dist"), page).map_or_else(
                    || refused(404, "Nothing here"),
                    |found| match found.extension().and_then(|e| e.to_str()) {
                        Some("html") => own(&found, "text/html; charset=utf-8"),
                        Some("js") => own(&found, "text/javascript"),
                        Some("css") => own(&found, "text/css"),
                        Some("webmanifest") => own(&found, "application/manifest+json"),
                        _ => serve_file(&found, None),
                    },
                ))
            }
            _ if !signed_in(header(&request, "Cookie"), &self.code) => Ok(refused(401, "Type the code shown on your Mac")),
            (Method::Get, "/api/start") => Ok(send(200, self.start())),
            (Method::Get, "/api/view") => self.view(&query),
            (Method::Get, "/api/files") => self.files(&query),
            (Method::Get, "/file") => Ok(self
                .project(value(&query, "project"))
                .and_then(|p| within(&p, value(&query, "path")?))
                .filter(|f| f.is_file())
                .map_or_else(|| refused(404, "No such file"), |f| serve_file(&f, header(&request, "Range")))),
            // The header cannot be sent by another site's page, so it cannot act in your name.
            (Method::Post, "/api/do") if header(&request, "X-CFactory").is_some() => self.act(&mut request),
            _ => Ok(refused(404, "Nothing here")),
        };
        let _ = request.respond(done.unwrap_or_else(|why| refused(400, &why)));
    }
}

/// One of the page's own files.
fn own(path: &Path, mime: &str) -> Reply {
    match fs::read(path) {
        Ok(body) => {
            let length = body.len() as u64;
            reply(200, mime, Box::new(io::Cursor::new(body)), length)
        }
        Err(_) => refused(404, "Nothing here"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_projects_own_open_files_are_handed_out() {
        let root = env::temp_dir().join(format!("cfactory-mobile-{}", std::process::id()));
        let project = root.join("project");
        fs::create_dir_all(project.join(".cfactory")).unwrap();
        fs::create_dir_all(project.join("day-1")).unwrap();
        for file in ["project/day-1/final.mp4", "project/.env", "project/.cfactory/log", "secret"] {
            fs::write(root.join(file), "x").unwrap();
        }
        std::os::unix::fs::symlink(root.join("secret"), project.join("outside")).unwrap();
        std::os::unix::fs::symlink(project.join(".env"), project.join("hidden")).unwrap();
        assert!(within(&project, "day-1/final.mp4").is_some());
        for refused in ["../secret", "/etc/hosts", ".env", ".cfactory/log", "day-1/../.env", "outside", "hidden"] {
            assert_eq!(within(&project, refused), None, "{refused}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_player_gets_the_part_of_a_video_it_asks_for() {
        assert_eq!(range("bytes=0-1", 10), Some((0, 1)));
        assert_eq!(range("bytes=4-", 10), Some((4, 9)));
        assert_eq!(range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(range("bytes=8-99", 10), Some((8, 9)));
        assert_eq!(range("bytes=10-", 10), None);
    }

    #[test]
    fn nothing_is_told_without_the_code() {
        assert!(signed_in(Some("a=1; cf=abc"), "abc"));
        for cookies in [None, Some("cf=abcd"), Some("cf="), Some("xcf=abc")] {
            assert!(!signed_in(cookies, "abc"), "{cookies:?}");
        }
    }
}
