//! The terminal screen: a list, a message and a command line. What it can do is in config/commands.json.
//!
//! The commands of config/commands.json, used by the screen and the command line alike.
//!
//! cfactory run|resume|pause|stop|answer|status|watch, or any "/command" of the screen.

use crate::Halt;
use crate::agents;
use crate::data::{self, Table};
use crate::orders::{self, Order, Settings};
use crate::workflow;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::prelude::*;
use ratatui::widgets::Paragraph;
use serde::Deserialize;
use serde_json::json;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, io, panic, thread};
use unicode_width::UnicodeWidthStr;

/// A factory: a chimney, a saw-tooth roof and windows.
const LOGO: [&str; 4] = ["  █       ", "  █ ▗▟▗▟▌ ", "  ███████▌", "  █▄█▄█▄█▌"];
// Only the terminal's own named colours, so the screen follows whatever theme it has.
const ACCENT: Color = Color::Green;
const SECOND: Color = Color::Magenta;
const THIRD: Color = Color::Yellow;
const BAD: Color = Color::Red;
/// A line showing one of these states takes its colour.
const TINTS: [(&str, Color); 6] = [("❌", BAD), ("✋", THIRD), ("🔄", Color::Cyan), ("🔁", THIRD), ("✅", ACCENT), ("⚪", Color::DarkGray)];

/// The bar across the top: a pill like the prompt's, then where you are.
fn title_bar(icon: &str, command: &str, place: &Place) -> Line<'static> {
    let mut bar = vec![
        "\u{e0b6}".fg(ACCENT),
        "🏭 CFactory".fg(ACCENT).reversed().bold(),
        "\u{e0b4}".fg(ACCENT),
        format!("  {icon} {command}").fg(ACCENT).bold(),
    ];
    if let Some(name) = place.project.as_ref().and_then(|p| p.file_name()) {
        bar.push(format!("  📁 {}", name.to_string_lossy()).fg(THIRD).bold());
    }
    if let Some(order) = &place.order {
        bar.push(format!("  🔖 {order}").fg(SECOND));
    }
    if let Some(part) = &place.part {
        bar.push(format!("  📌 {}", part.name).bold());
    }
    Line::from(bar)
}

struct Page {
    command: String,
    place: Place,
}

pub struct App {
    settings: Settings,
    commands: Commands,
    pages: Vec<Page>,
    tables: Vec<Table>,
    selected: usize,
    scroll: usize,
    input: String,
    message: String,
    /// A command waiting for "yes".
    pending: Option<String>,
    /// The row shown on each line of the last drawing.
    lines: Vec<Option<usize>>,
    /// The commands usable here, while one is being typed, and the highlighted one.
    eligible: Vec<String>,
    choice: usize,
    /// Where the last drawing put the menu, and which command is on its first line.
    menu_at: (Rect, usize),
    /// Where it was started.
    folder: PathBuf,
    pub quit: bool,
}

impl App {
    pub fn new(settings: Settings, folder: &Path) -> Result<App, Halt> {
        let commands = Commands::load(&settings)?;
        let command = commands.start.command.clone();
        let pages = vec![Page { command, place: Place::default() }];
        let mut app = App {
            settings,
            commands,
            pages,
            tables: vec![],
            selected: 0,
            scroll: 0,
            input: String::new(),
            message: String::new(),
            pending: None,
            lines: vec![],
            eligible: vec![],
            choice: 0,
            menu_at: Default::default(),
            folder: folder.into(),
            quit: false,
        };
        app.adopt()?;
        app.refresh();
        Ok(app)
    }

    /// The folder it was started in is its project, if orders can be worked there.
    fn adopt(&mut self) -> Result<(), Halt> {
        if self.pages[0].place.project.is_none() && self.settings.works_in(&self.folder) {
            self.pages[0].place.project = Some(self.folder.clone());
        }
        Ok(())
    }

    fn page(&self) -> &Page {
        self.pages.last().expect("there is always a page")
    }

    fn follows(&self) -> bool {
        self.commands.get(&self.page().command).is_some_and(|c| c.follow)
    }

    fn rows(&self) -> usize {
        self.tables.iter().map(|t| t.rows.len()).sum()
    }

    pub fn refresh(&mut self) {
        if let Err(halt) = self.adopt() {
            self.message = said(halt);
        }
        let Some(command) = self.commands.get(&self.page().command) else { return };
        match tables(&self.settings, &command.views, &self.page().place) {
            Ok(tables) => self.tables = tables,
            Err(halt) => self.message = said(halt),
        }
        self.selected = self.selected.min(self.rows().saturating_sub(1));
        self.offer();
    }

    fn offer(&mut self) {
        let typing = self.input.starts_with('/');
        self.eligible = if typing {
            self.commands.eligible(&self.settings, &self.page().place).iter().map(|c| c.name.clone()).collect()
        } else {
            vec![]
        };
    }

    /// The commands that match what has been typed: the exact one, then those for where you are.
    fn menu(&self) -> Vec<&Command> {
        let typed = self.input.as_str();
        if !typed.starts_with('/') || typed.contains(' ') || self.pending.is_some() {
            return vec![];
        }
        let mut found: Vec<&Command> =
            self.eligible.iter().filter(|name| name.starts_with(typed)).filter_map(|name| self.commands.get(name)).collect();
        let near = |c: &Command| ["order", "project"].iter().position(|p| c.place == *p).unwrap_or(2);
        found.sort_by_key(|c| (c.name != typed, near(c)));
        found
    }

    /// Takes the highlighted command: runs it, or writes it out if it is to be told more.
    fn choose(&mut self, run: bool) {
        let menu = self.menu();
        let Some(command) = menu.get(self.choice.min(menu.len().saturating_sub(1))) else { return };
        let (name, usage, wanted, optional) = (command.name.clone(), command.usage.clone(), command.wanted(), command.optional);
        if run && wanted <= usize::from(optional) {
            self.input.clear();
            return self.submit(&name);
        }
        (self.input, self.message) = if wanted > 0 { (format!("{name} "), format!("Use: {usage}")) } else { (name, String::new()) };
    }

    fn go(&mut self, command: String, place: Place) {
        // Going to where you already were steps back to it.
        let same = |p: &Page| p.command == command && p.place.project == place.project && p.place.order == place.order;
        if let Some(at) = self.pages.iter().position(|p| same(p) && p.place.part == place.part) {
            self.pages.truncate(at);
        }
        self.pages.push(Page { command, place });
        (self.selected, self.scroll) = (0, 0);
        self.refresh();
    }

    fn back(&mut self) {
        if self.pages.len() > 1 {
            self.pages.pop();
            (self.selected, self.scroll) = (0, 0);
            self.refresh();
        }
    }

    /// Runs what opening the selected row means.
    fn open(&mut self) {
        let Some(opens) = self.commands.get(&self.page().command).map(|c| c.opens.clone()).filter(|o| !o.is_empty()) else { return };
        let mut at = self.selected;
        for table in &self.tables {
            if let Some(row) = table.rows.get(at) {
                let hidden = |name: &str| table.columns.iter().position(|c| c == name).map(|i| row[i].clone()).filter(|v| !v.is_empty());
                let part = hidden("_step").map(|step| Part { step, task: hidden("_task"), name: row[0].trim().to_string() });
                let place = Place { project: hidden("_project").map(Into::into), order: hidden("_order"), part };
                // A row may lead somewhere of its own.
                return self.go(hidden("_opens").unwrap_or(opens), place);
            }
            at -= table.rows.len();
        }
    }

    fn submit(&mut self, line: &str) {
        if let Some(waiting) = self.pending.take() {
            if line == "yes" {
                self.run(&waiting, false)
            } else {
                self.message = "Cancelled".into()
            }
            return;
        }
        self.run(line, true);
    }

    fn run(&mut self, line: &str, ask: bool) {
        let here = self.page().place.clone();
        let (command, args) = match self.commands.parse(line, &here) {
            Ok(found) => found,
            Err(why) => return self.message = why,
        };
        if command.run.is_empty() {
            let place = match command.keeps.as_str() {
                "part" => here,
                // A command typed out is about the whole order.
                "order" => Place { part: None, ..here },
                "project" => Place { project: here.project, ..Default::default() },
                _ => Place::default(),
            };
            let name = command.name.clone();
            self.message.clear();
            return self.go(name, place);
        }
        if let Err(why) = command_allowed(&self.commands, &self.settings, line, &here) {
            return self.message = why;
        }
        if ask && !command.confirm.is_empty() {
            self.message = format!("{} Type yes to go ahead.", command.confirm);
            return self.pending = Some(line.into());
        }
        let outcome = launch(&self.settings, command, &args, &here);
        // A command that starts an order goes on to show it.
        let started = match &outcome {
            Ok(output) if !command.then.is_empty() => output.lines().find_map(|l| l.strip_prefix("order ")).map(String::from),
            _ => None,
        };
        let then = command.then.clone();
        self.message = outcome.map_or_else(said, |output| gist(&output).to_string());
        if let Some(order) = started {
            return self.go(then, Place { project: here.project, order: Some(order), part: None });
        }
        // A deleted order has no page to stay on.
        while self.pages.len() > 1
            && self
                .page()
                .place
                .order
                .as_ref()
                .is_some_and(|o| !self.page().place.project.as_ref().is_some_and(|p| p.join(".cfactory/orders").join(o).is_dir()))
        {
            self.pages.pop();
        }
        self.refresh();
    }

    pub fn key(&mut self, code: KeyCode, with: KeyModifiers) {
        match code {
            KeyCode::Char('c') if with.contains(KeyModifiers::CONTROL) => self.quit = true,
            KeyCode::Char(typed) => {
                self.input.push(typed);
                self.choice = 0;
                if self.input == "/" {
                    self.message.clear();
                    self.offer();
                }
            }
            KeyCode::Backspace => {
                self.input.pop();
                self.choice = 0;
            }
            KeyCode::Up if !self.menu().is_empty() => self.choice = self.choice.saturating_sub(1),
            KeyCode::Down if !self.menu().is_empty() => self.choice = (self.choice + 1).min(self.menu().len() - 1),
            KeyCode::Tab => self.choose(false),
            KeyCode::Enter if !self.menu().is_empty() => self.choose(true),
            KeyCode::Esc if self.pending.take().is_some() => self.message = "Cancelled".into(),
            KeyCode::Esc if !self.input.is_empty() => self.input.clear(),
            KeyCode::Esc => {
                self.message.clear();
                self.back();
            }
            KeyCode::Up => self.step(-1),
            KeyCode::Down => self.step(1),
            KeyCode::PageUp => self.step(-10),
            KeyCode::PageDown => self.step(10),
            KeyCode::Enter if self.input.is_empty() && self.pending.is_none() => self.open(),
            KeyCode::Enter => {
                let line = std::mem::take(&mut self.input);
                self.submit(line.trim());
            }
            _ => {}
        }
    }

    pub fn step(&mut self, by: isize) {
        if self.follows() {
            self.scroll = self.scroll.saturating_add_signed(-by); // how far above the newest line
        } else {
            self.selected = self.selected.saturating_add_signed(by).min(self.rows().saturating_sub(1));
        }
    }

    /// A click on a row of the list opens it.
    pub fn click(&mut self, line: u16) {
        let (menu, first) = self.menu_at;
        if (menu.top()..menu.bottom()).contains(&line) {
            self.choice = first + usize::from(line - menu.top());
            return self.choose(true);
        }
        if let Some(Some(row)) = self.lines.get(line as usize) {
            self.selected = *row;
            self.open();
        }
    }

    /// The start screen's lines, and which of them opens a row.
    fn banner(&self) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
        let cell = |name: &str| {
            let table = self.tables.first();
            table.and_then(|t| Some(t.rows.first()?[t.columns.iter().position(|c| c == name)?].clone())).unwrap_or_default()
        };
        let folder = self.folder.display().to_string();
        let folder = match env::var("HOME") {
            Ok(home) if folder.starts_with(&home) => folder.replacen(&home, "~", 1),
            _ => folder,
        };
        let beside = [
            vec!["CFactory".fg(ACCENT).bold(), format!(" v{}", env!("CARGO_PKG_VERSION")).dim()],
            vec![format!("📦 {}", cell("summary")).fg(SECOND)],
            vec![format!("📂 {folder}").fg(THIRD)],
            vec![],
        ];
        let mut shown: Vec<Line> =
            LOGO.iter().zip(beside).map(|(logo, text)| Line::from_iter([logo.fg(ACCENT), "   ".into()].into_iter().chain(text))).collect();
        shown.push(Line::default());
        let mut rows = vec![None; shown.len()];
        let notice = cell("notice");
        if !notice.is_empty() {
            shown.push(Line::from(vec!["  📬 ".into(), notice.fg(THIRD).bold(), " · ".dim(), "/orders".underlined(), " to open".dim()]));
            rows.push(Some(0));
        }
        (shown, rows)
    }

    /// The current page as lines, and the row each of them shows.
    fn list(&self, width: usize) -> (Vec<Line<'static>>, Vec<Option<usize>>) {
        let command = self.commands.get(&self.page().command);
        if command.is_some_and(|c| c.banner) {
            return self.banner();
        }
        if command.is_some_and(|c| c.lists) {
            let shown: Vec<Line> = self.commands.help().lines().map(|l| Line::from(l.to_string())).collect();
            let rows = vec![None; shown.len()];
            return (shown, rows);
        }
        let (mut shown, mut rows, mut row) = (Vec::new(), Vec::new(), 0);
        for table in &self.tables {
            let (header, body) = lay_out(table, width);
            shown.push(Line::from(header).fg(SECOND).bold().underlined());
            rows.push(None);
            for lines in body {
                for text in lines {
                    let line = Line::from(text);
                    let tint = TINTS.iter().find(|(mark, _)| line.spans.iter().any(|s| s.content.contains(mark)));
                    shown.push(match tint {
                        _ if row == self.selected && !self.follows() => line.fg(ACCENT).reversed(),
                        Some((_, colour)) => line.fg(*colour),
                        None => line,
                    });

                    rows.push(Some(row));
                }
                row += 1;
            }
            shown.push(Line::default());
            rows.push(None);
        }
        (shown, rows)
    }

    pub fn draw(&mut self, frame: &mut Frame) {
        let offered: Vec<Line> = self
            .menu()
            .iter()
            .map(|c| Line::from(format!("  {} {:<32}{}", c.icon, if c.usage.is_empty() { &c.name } else { &c.usage }, c.help)))
            .collect();
        let choice = self.choice.min(offered.len().saturating_sub(1));
        let room = offered.len().min(usize::from(frame.area().height.saturating_sub(5)));
        let [title, list, message, above, input, below, menu] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(room as u16),
        ])
        .areas(frame.area());
        let page = self.page();
        let home = self.commands.get(&page.command).is_some_and(|c| c.banner);
        if !home {
            let icon = self.commands.get(&page.command).map_or("", |c| c.icon.as_str());
            frame.render_widget(title_bar(icon, &page.command, &page.place), title);
        }

        let (shown, rows) = self.list(list.width as usize);
        let height = list.height as usize;
        let top = if self.follows() {
            let last = shown.len().saturating_sub(height);
            self.scroll = self.scroll.min(last);
            last - self.scroll
        } else {
            // Keep the selected row in sight.
            let at = rows.iter().position(|r| *r == Some(self.selected)).unwrap_or(0);
            (at + 1).saturating_sub(height)
        };
        self.lines = std::iter::once(None).chain(rows.into_iter().skip(top).take(height)).collect();
        frame.render_widget(Paragraph::new(shown.into_iter().skip(top).collect::<Vec<_>>()), list);

        if !self.message.is_empty() {
            let colour = if self.message.starts_with("cfactory:") { BAD } else { THIRD };
            frame.render_widget(Line::from(self.message.as_str()).fg(colour), message);
        } else if home {
            frame.render_widget(Line::from("💡 /help ".fg(ACCENT)).right_aligned(), message);
        }
        let rule = "─".repeat(frame.area().width as usize);
        frame.render_widget(rule.as_str().fg(SECOND).dim(), above);
        frame.render_widget(rule.as_str().fg(SECOND).dim(), below);
        let start = &self.commands.start;
        let hint = if self.page().place.project.is_some() { &start.project } else { &start.elsewhere };
        let typed: Span = if self.input.is_empty() { hint.as_str().dim() } else { self.input.as_str().into() };
        frame.render_widget(Line::from(vec!["❯ ".fg(ACCENT).bold(), typed]), input);
        frame.set_cursor_position((input.x + 2 + self.input.chars().count() as u16, input.y));
        let first = (choice + 1).saturating_sub(room);
        let offered = offered.into_iter().enumerate().map(|(i, line)| if i == choice { line.fg(ACCENT).bold() } else { line.dim() });
        frame.render_widget(Paragraph::new(offered.skip(first).collect::<Vec<_>>()), menu);
        self.menu_at = (menu, first);
    }
}

fn command_allowed(commands: &Commands, settings: &Settings, line: &str, place: &Place) -> Result<(), String> {
    let (command, _) = commands.parse(line, place)?;
    commands.allows(settings, command, place)
}

/// Whether the terminal behind this input is gone. One that macOS has revoked is not reported as
/// hung up, only as no longer a terminal. Its POLLNVAL proves nothing: a working /dev/tty gives that too.
fn terminal_gone(fd: libc::c_int) -> bool {
    let mut input = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    let hung_up = unsafe { libc::poll(&mut input, 1, 0) } > 0 && input.revents & (libc::POLLHUP | libc::POLLERR) != 0;
    hung_up || unsafe { libc::isatty(fd) } == 0
}

/// With its terminal gone, reading input spins for ever, so leave.
fn leave_when_the_terminal_closes() {
    thread::spawn(|| {
        loop {
            thread::sleep(Duration::from_millis(500));
            if terminal_gone(0) {
                std::process::exit(0);
            }
        }
    });
}

/// Opens the screen until Ctrl-C.
pub fn run(settings: Settings) -> Result<(), Halt> {
    let mut app = App::new(settings, &env::current_dir()?)?;
    leave_when_the_terminal_closes();
    let mut terminal = ratatui::init(); // also restores the terminal after a crash
    let crashed = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        execute!(io::stdout(), DisableMouseCapture).ok();
        crashed(info);
    }));
    let ended = execute!(io::stdout(), EnableMouseCapture).and_then(|()| {
        let mut loaded = Instant::now();
        while !app.quit && !agents::interrupted() {
            terminal.draw(|frame| app.draw(frame))?;
            if event::poll(Duration::from_millis(200))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => app.key(key.code, key.modifiers),
                    Event::Mouse(mouse) => match mouse.kind {
                        MouseEventKind::Down(MouseButton::Left) => app.click(mouse.row),
                        MouseEventKind::ScrollUp => app.step(-3),
                        MouseEventKind::ScrollDown => app.step(3),
                        _ => {}
                    },
                    _ => {}
                }
            }
            if loaded.elapsed() > Duration::from_secs(2) {
                app.refresh();
                loaded = Instant::now();
            }
        }
        Ok(())
    });
    execute!(io::stdout(), DisableMouseCapture).ok();
    ratatui::restore();
    Ok(ended?)
}

#[derive(Deserialize)]
pub struct Command {
    pub name: String,
    /// "anywhere", "project" or "order".
    #[serde(rename = "where")]
    pub place: String,
    pub help: String,
    /// The picture it is shown with.
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub usage: String,
    /// The queries in config/views.sql it shows.
    #[serde(default)]
    pub views: Vec<String>,
    /// The command that opening one of its rows runs.
    #[serde(default)]
    pub opens: String,
    /// The command that shows the order it starts.
    #[serde(default)]
    pub then: String,
    /// How much of where you are it keeps: "project", "order", "part" (its step or task too) or nothing.
    #[serde(default)]
    pub keeps: String,
    #[serde(default)]
    pub follow: bool,
    /// Drawn as the start screen.
    #[serde(default)]
    pub banner: bool,
    /// Shows the list of commands.
    #[serde(default)]
    pub lists: bool,
    /// The program it starts, with {order}, {cfactory}, {commands} and {1}, {2} filled in.
    #[serde(default)]
    pub run: Vec<String>,
    #[serde(default)]
    pub confirm: String,
    /// The order states it is allowed in; any when empty.
    #[serde(default)]
    pub states: Vec<String>,
    /// The last argument may be left out.
    #[serde(default)]
    pub optional: bool,
}

#[derive(Deserialize)]
pub struct Start {
    pub command: String,
    /// What the empty input line suggests, inside a project and elsewhere.
    pub project: String,
    pub elsewhere: String,
}

#[derive(Deserialize)]
pub struct Commands {
    pub start: Start,
    pub commands: Vec<Command>,
}

/// Where you are.
#[derive(Clone, Default)]
pub struct Place {
    pub project: Option<PathBuf>,
    pub order: Option<String>,
    pub part: Option<Part>,
}

/// A step of an order, or one task of that step, and what its row was called.
#[derive(Clone, PartialEq)]
pub struct Part {
    pub step: String,
    pub task: Option<String>,
    pub name: String,
}

impl Command {
    /// How many arguments its line takes.
    pub fn wanted(&self) -> usize {
        (1..=9).filter(|n| self.run.iter().any(|part| part.contains(&format!("{{{n}}}")))).count()
    }

    /// Whether it makes sense where you are.
    fn placed(&self, place: &Place) -> Result<(), String> {
        match self.place.as_str() {
            "project" if place.project.is_none() => Err(format!("{} works inside a project: open one first", self.name)),
            "order" if place.order.is_none() => Err(format!("{} works inside an order: open one first", self.name)),
            _ => Ok(()),
        }
    }

    /// Whether whoever is asking may use it on an order with this status.
    fn permitted(&self, settings: &Settings, status: Option<&str>) -> Result<(), String> {
        // A command that asks first is for the owner to decide.
        if settings.by == "autopilot" && !self.confirm.is_empty() {
            return Err(format!("{} is for the owner to decide", self.name));
        }
        match status {
            _ if self.states.is_empty() => Ok(()),
            Some(status) if self.states.iter().any(|s| s == status) => Ok(()),
            Some(status) => Err(format!("{} is not possible while the order is {status}", self.name)),
            None => Err("No such order".into()),
        }
    }
}

fn status(settings: &Settings, place: &Place) -> Result<Option<String>, Halt> {
    place
        .order
        .as_ref()
        .map_or(Ok(None), |_| Ok(tables(settings, &["status".to_string()], place)?.pop().and_then(|t| t.rows.into_iter().next()?.pop())))
}

impl Commands {
    /// The commands that can be used where you are.
    pub fn eligible(&self, settings: &Settings, place: &Place) -> Vec<&Command> {
        let status = status(settings, place).ok().flatten();
        self.commands.iter().filter(|c| c.placed(place).is_ok() && c.permitted(settings, status.as_deref()).is_ok()).collect()
    }

    pub fn load(settings: &Settings) -> Result<Commands, Halt> {
        let file = settings.home.join("config/commands.json");
        let broken = |why: String| Halt::Broken(format!("{}: {why}", file.display()));
        serde_json::from_str(&fs::read_to_string(&file).map_err(|e| broken(e.to_string()))?).map_err(|e| broken(e.to_string()))
    }

    pub fn get(&self, name: &str) -> Option<&Command> {
        self.commands.iter().find(|c| c.name == name)
    }

    pub fn help(&self) -> String {
        let line = |c: &Command| format!("{} {:<28} {} ({})", c.icon, if c.usage.is_empty() { &c.name } else { &c.usage }, c.help, c.place);
        self.commands.iter().map(line).collect::<Vec<_>>().join("\n")
    }

    /// The command a typed line means, with its arguments, or why it cannot be used here.
    pub fn parse(&self, line: &str, place: &Place) -> Result<(&Command, Vec<String>), String> {
        let mut words = line.split_whitespace();
        let first = words.next().unwrap_or_default();
        let name = format!("/{}", first.trim_start_matches('/'));
        let command = self.get(&name).ok_or_else(|| {
            format!("No command {first}. Commands: {}", self.commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" "))
        })?;
        command.placed(place)?;
        // The last argument takes the rest of the line, with any quotes around it removed.
        let wanted = command.wanted();
        let given: Vec<&str> = words.collect();
        if given.len() + usize::from(command.optional) < wanted || (wanted == 0 && !given.is_empty()) {
            return Err(format!("Use: {}", if command.usage.is_empty() { &command.name } else { &command.usage }));
        }
        let mut args: Vec<String> = given[..wanted.saturating_sub(1)].iter().map(|w| unquoted(w)).collect();
        if wanted > 0 && given.len() >= wanted {
            args.push(unquoted(&given[wanted - 1..].join(" ")));
        }
        Ok((command, args))
    }

    /// Refuses a command the order's state does not allow.
    pub fn allows(&self, settings: &Settings, command: &Command, place: &Place) -> Result<(), String> {
        let status = if command.states.is_empty() { None } else { status(settings, place).map_err(said)? };
        command.permitted(settings, status.as_deref())
    }
}

fn unquoted(word: &str) -> String {
    for quote in ['"', '\''] {
        if word.len() > 1 && word.starts_with(quote) && word.ends_with(quote) {
            return word[1..word.len() - 1].into();
        }
    }
    word.into()
}

pub fn said(halt: Halt) -> String {
    match halt {
        Halt::Refused(why) | Halt::Failed(why) | Halt::Broken(why) => why,
        other => format!("{other:?}"),
    }
}

/// The tables of these views, for where you are.
pub fn tables(settings: &Settings, views: &[String], place: &Place) -> Result<Vec<Table>, Halt> {
    let db = data::load(settings)?;
    let project = place.project.as_ref().map(|p| p.display().to_string());
    let part = place.part.as_ref();
    let within = (part.map(|p| p.step.as_str()), part.and_then(|p| p.task.as_deref()));
    views.iter().map(|v| data::view_within(settings, &db, v, project.as_deref(), place.order.as_deref(), within)).collect()
}

/// Starts a command so that it outlives us, and gives back what it says in its first seconds.
pub fn launch(settings: &Settings, command: &Command, args: &[String], place: &Place) -> Result<String, Halt> {
    let ourselves = settings.program.display().to_string();
    let parts: Vec<String> = command
        .run
        .iter()
        .filter_map(|part| {
            // Whole parts only, so that braces in what you typed stay as they are.
            match part.as_str() {
                "{cfactory}" => Some(ourselves.clone()),
                "{order}" => Some(place.order.clone().unwrap_or_default()),
                "{commands}" => Some(settings.shell().display().to_string()),
                _ => match part.strip_prefix('{').and_then(|p| p.strip_suffix('}')?.parse::<usize>().ok()) {
                    Some(n) => args.get(n - 1).cloned(), // left out, if it was optional and not given
                    None => Some(part.clone()),
                },
            }
        })
        .collect();
    let said = env::temp_dir().join(format!("cfactory-command-{}-{}", std::process::id(), chrono::Utc::now().timestamp_micros()));
    let out = fs::File::create(&said)?;
    let mut process = Process::new(&parts[0]);
    process.args(&parts[1..]).env("CFACTORY_BY", &settings.by).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
    if let Some(project) = &place.project {
        process.current_dir(project);
    }
    unsafe {
        process.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = process.spawn()?;
    for _ in 0..40 {
        if child.try_wait()?.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let output = fs::read_to_string(&said).unwrap_or_default();
    fs::remove_file(said).ok(); // a command still running keeps writing to it unseen
    thread::spawn(move || child.wait());
    Ok(output)
}

/// A table as text: its header, and the lines of each row. Hidden columns are left out.
pub fn lay_out(table: &Table, width: usize) -> (String, Vec<Vec<String>>) {
    let shown: Vec<usize> = (0..table.columns.len()).filter(|i| !table.columns[*i].starts_with('_')).collect();
    // Anything a tool printed may hold control characters, which would upset the terminal.
    let clean = |text: &str| text.chars().map(|c| if c.is_control() && c != '\n' { ' ' } else { c }).collect::<String>();
    // Measured as the terminal draws it: a picture takes two columns.
    let widths: Vec<usize> =
        shown.iter().map(|&i| table.rows.iter().map(|r| r[i].width()).chain([table.columns[i].width()]).max().unwrap_or(0)).collect();
    let line = |cells: Vec<String>| {
        cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!("{c}{}", " ".repeat(w.saturating_sub(c.width()))))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let header = line(shown.iter().map(|&i| table.columns[i].clone()).collect());
    let rows = table.rows.iter().map(|row| {
        if let [only] = shown[..] {
            // A log: keep its lines and wrap the long ones.
            return clean(&row[only]).split('\n').flat_map(|line| wrapped(line, width)).collect();
        }
        vec![line(shown.iter().map(|&i| clean(&row[i]).replace('\n', " ")).collect())]
    });
    (header, rows.collect())
}

/// A long line broken between words; a word longer than the line is cut.
fn wrapped(line: &str, width: usize) -> Vec<String> {
    // Two columns are spared for the pictures, which are drawn wider than one letter.
    let width = width.saturating_sub(2).max(1);
    let (mut broken, mut rest) = (Vec::new(), line.chars().collect::<Vec<_>>());
    while rest.len() > width {
        let space = rest[..width].iter().rposition(|c| *c == ' ').filter(|&at| at > width / 2);
        broken.push(rest.drain(..space.map_or(width, |at| at + 1)).collect::<String>().trim_end().to_string());
    }
    broken.push(rest.iter().collect());
    broken
}

/// The line worth showing from what a command said.
pub fn gist(output: &str) -> &str {
    let lines = || output.lines().filter(|l| !l.is_empty());
    lines().find(|l| l.starts_with("cfactory:") || l.starts_with("order ")).or_else(|| lines().last()).unwrap_or("done")
}

const USAGE: &str = "usage: cfactory [--project DIR] run WORKFLOW DESCRIPTION | pause|stop|status [ORDER] | switch|keep ORDER | resume [ORDER [ADVICE]] | answer ORDER CHOICE | watch [ORDER] | tool NAME | notes|describe < WORKFLOW.json\n       cfactory [--project NAME] [--order ID] [--by WHO] [--yes] \"/command ...\"  (see cfactory /help)";

fn latest(project: &Path) -> Result<String, Halt> {
    let found = fs::read_dir(project.join(".cfactory/orders")).into_iter().flatten().flatten();
    found
        .filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_dir())?, e.file_name().into_string().ok()?)))
        .max_by_key(|(m, _)| (m.ctime(), m.ctime_nsec()))
        .map(|(_, name)| name)
        .ok_or_else(|| Halt::Refused("There are no orders yet".into()))
}

/// Runs the project's queue, then says how this order stands.
fn run_queue(settings: &Settings, order: &Order, out: &mut dyn Write) -> Result<i32, Halt> {
    orders::work(settings, &order.project, &mut Order::use_tools)?;
    let state = order.state()?;
    if state == "queued" {
        writeln!(out, "order {} waits in the queue", order.id).ok();
    }
    Ok(if ["completed", "paused", "queued"].contains(&state.as_str()) { 0 } else { 1 })
}

fn dispatch(settings: &Settings, project: &Path, words: &[&str], out: &mut dyn Write) -> Result<i32, Halt> {
    match words {
        ["run", workflow, description] => {
            let order = Order::create(settings, project, workflow, description)?;
            writeln!(out, "order {}", order.id).ok(); // the order runs even if nobody listens
            run_queue(settings, &order, out)
        }
        [command @ ("resume" | "pause" | "stop" | "status"), rest @ ..] if rest.len() <= 1 || *command == "resume" && rest.len() == 2 => {
            let id = match rest.first() {
                Some(id) => id.to_string(),
                None => latest(project)?,
            };
            let order = Order::open(settings, project, &id)?;
            let state = order.state()?;
            match *command {
                "status" => writeln!(out, "{} {state}", order.id)?,
                "resume" => {
                    order.resume(None, rest.get(1).copied().filter(|a| !a.is_empty()))?;
                    return run_queue(settings, &order, out);
                }
                what => {
                    if ["completed", "stopped"].contains(&state.as_str()) {
                        return Err(Halt::Refused(format!("Order {} is already {state}", order.id)));
                    }
                    order.ask_to(what)?;
                    if !order.running() && (what == "stop" || state == "queued") {
                        order.emit(if what == "stop" { "order.stopped" } else { "order.paused" }, json!({}))?;
                    }
                    if what == "stop" {
                        orders::work(settings, project, &mut Order::use_tools)?; // the queue may be free now
                    }
                }
            }
            Ok(0)
        }
        [verdict @ ("switch" | "keep"), id] => {
            let order = Order::open(settings, project, id)?;
            if !order.running() {
                return Err(Halt::Refused(format!("Order {id} is not running")));
            }
            order.say_of_tool(verdict)?;
            Ok(0)
        }
        ["answer", id, choice] => {
            let order = Order::open(settings, project, id)?;
            order.resume(Some(choice), None)?;
            run_queue(settings, &order, out)
        }
        ["work"] => {
            orders::work(settings, project, &mut Order::use_tools)?;
            Ok(0)
        }
        ["tool", name] => agents::run_tool(settings, name),
        [what @ ("notes" | "describe")] => {
            let drawing = std::io::read_to_string(std::io::stdin())?;
            let answer =
                if *what == "notes" { workflow::questions(settings, &drawing)? } else { workflow::descriptions(settings, &drawing)? };
            writeln!(out, "{}", serde_json::Value::from(answer))?;
            Ok(0)
        }
        _ => Err(Halt::Refused(USAGE.into())),
    }
}

/// A project given by its folder, or by the name of one that has had orders.
fn project_named(settings: &Settings, given: &str) -> Result<PathBuf, Halt> {
    let folder = Path::new(given).canonicalize().ok().filter(|f| f.is_dir());
    if given.contains('/') || given == "." {
        return Ok(folder.unwrap_or_else(|| given.into()));
    }
    let mut named: Vec<PathBuf> = data::projects(settings).into_iter().filter(|p| p.file_name().is_some_and(|n| n == given)).collect();
    match named.len() {
        0 => folder.ok_or_else(|| Halt::Refused(format!("No project called {given}"))),
        1 => Ok(named.remove(0)),
        _ => {
            let listed: Vec<String> = named.iter().map(|p| p.display().to_string()).collect();
            Err(Halt::Refused(format!("Several projects are called {given}; give the folder: {}", listed.join(", "))))
        }
    }
}

/// A screen command, printed as plain text.
fn slash(settings: &Settings, line: &str, mut place: Place, yes: bool, out: &mut dyn Write) -> Result<i32, Halt> {
    if let Some(order) = &place.order {
        let holds = |p: &PathBuf| p.join(".cfactory/orders").join(order).is_dir();
        place.project = place.project.filter(holds).or_else(|| data::projects(settings).into_iter().find(holds));
        if place.project.is_none() {
            return Err(Halt::Refused(format!("No such order: {order}")));
        }
    }
    let known = Commands::load(settings)?;
    let (command, args) = known.parse(line, &place).map_err(Halt::Refused)?;
    if command.lists {
        writeln!(out, "{}", known.help())?;
    } else if command.run.is_empty() {
        for table in tables(settings, &command.views, &place)? {
            let (header, rows) = lay_out(&table, 200);
            writeln!(out, "{header}\n{}\n", rows.concat().join("\n"))?;
        }
    } else {
        known.allows(settings, command, &place).map_err(Halt::Refused)?;
        if !command.confirm.is_empty() && !yes {
            return Err(Halt::Refused(format!("{} Add --yes to go ahead.", command.confirm)));
        }
        let said = launch(settings, command, &args, &place)?;
        write!(out, "{said}")?;
        return Ok(if said.contains("cfactory:") { 2 } else { 0 });
    }
    Ok(0)
}

/// Waits until an order ends or needs someone, then says which and why.
fn watch(settings: &Settings, project: Option<&str>, order: Option<&str>, out: &mut dyn Write) -> Result<i32, Halt> {
    let reported = settings.data.join("reported");
    loop {
        let news = data::view(settings, &*data::load(settings)?, "news", project, order)?;
        let told = fs::read_to_string(&reported).unwrap_or_default();
        // Asked about one order that has ended, say so again: nothing more will happen to it.
        let ended = |row: &[String]| order.is_some() && row.iter().any(|c| c == "delivered" || c == "stopped");
        let fresh: Vec<&Vec<String>> = news.rows.iter().filter(|row| ended(row) || !told.lines().any(|l| l == row[0])).collect();
        if !fresh.is_empty() {
            fs::create_dir_all(&settings.data)?;
            let mut log = fs::OpenOptions::new().create(true).append(true).open(&reported)?;
            for row in fresh {
                for (column, value) in news.columns.iter().zip(row).skip(1).filter(|(_, v)| !v.is_empty()) {
                    writeln!(out, "{column}: {value}")?;
                }
                writeln!(out)?;
                writeln!(log, "{}", row[0])?;
            }
            return Ok(0);
        }
        if agents::interrupted() {
            return Ok(1);
        }
        thread::sleep(Duration::from_secs(2));
    }
}

/// Runs one command and gives the exit code.
pub fn command_line(args: &[String], settings: &Settings, out: &mut dyn Write, errors: &mut dyn Write) -> i32 {
    let mut words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (mut named, mut order, mut by, mut yes) = (None, None, None, false);
    while let Some(first) = words.first().copied() {
        let value = words.get(1).copied();
        match (first, value) {
            ("--yes", _) => yes = true,
            ("--project", Some(value)) => named = Some(value),
            ("--order", Some(value)) => order = Some(value.to_string()),
            ("--by", Some(value)) => by = Some(value),
            _ if first.starts_with("--project=") => named = first.strip_prefix("--project="),
            _ => break,
        }
        words.drain(..if ["--project", "--order", "--by"].contains(&first) { 2 } else { 1 });
    }
    // Flags are often typed after a command; left there they would become part of what it is told.
    while words.len() > 1 && words[0].starts_with('/') {
        match words[..] {
            [.., "--yes"] => yes = true,
            [_, .., "--by", value] => {
                by = Some(value);
                words.pop();
            }
            _ => break,
        }
        words.pop();
    }
    let mut settings = settings.clone();
    if let Some(by) = by {
        settings.by = by.into();
    }
    let settings = &settings;
    let done = named.map(|n| project_named(settings, n)).transpose().and_then(|project| {
        let here = Path::new(".").canonicalize().unwrap_or_else(|_| ".".into());
        match words.as_slice() {
            [first, ..] if first.starts_with('/') => {
                let project = project.or_else(|| settings.works_in(&here).then_some(here));
                slash(settings, &words.join(" "), Place { project, order, part: None }, yes, out)
            }
            ["watch", rest @ ..] if rest.len() <= 1 => {
                let project = project.map(|p| p.display().to_string());
                watch(settings, project.as_deref(), rest.first().copied(), out)
            }
            _ => dispatch(settings, &project.unwrap_or(here), &words, out),
        }
    });
    match done {
        Ok(code) => code,
        Err(Halt::Refused(why)) => {
            writeln!(errors, "cfactory: {why}").ok();
            2
        }
        Err(other) => {
            writeln!(errors, "cfactory: {}", said(other)).ok();
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Scratch, step};
    use ratatui::{Terminal, backend::TestBackend};
    use std::fs;

    /// A project with one queued order, a screen opened in it, and a stand-in cfactory that notes what it is asked.
    fn opened() -> (Scratch, App, String) {
        let folder = Scratch::new();
        let id = folder.order(&[step("a")], &[]).unwrap().id;
        let note = folder.0.join("asked");
        let program = folder.tool("cfactory", &format!("echo \"$@\" >> {}; echo order 123", note.display()));
        let mut settings = folder.settings();
        settings.program = program["command"][0].as_str().unwrap().into();
        let mut app = App::new(settings, &folder.0).unwrap();
        typed(&mut app, "/orders");
        (folder, app, id)
    }

    /// What is on screen, line by line.
    fn drawn(app: &mut App) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..24).map(|y| (0..120).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_string()).collect()
    }

    fn typed(app: &mut App, line: &str) {
        line.chars().for_each(|c| app.key(KeyCode::Char(c), KeyModifiers::NONE));
        app.key(KeyCode::Enter, KeyModifiers::NONE);
    }

    #[test]
    fn the_start_screen_says_what_needs_you_and_leads_there() {
        let (folder, mut app, id) = opened();
        fs::write(folder.0.join(".cfactory/orders").join(&id).join("events.jsonl"), "{\"event\":\"order.failed\"}\n").unwrap();
        app.key(KeyCode::Esc, KeyModifiers::NONE);
        app.refresh();
        let shown = drawn(&mut app);
        assert!(shown[1].contains("CFactory v") && shown[2].contains("0 orders delivered"), "{shown:?}");
        let notice = shown.iter().position(|l| l.contains("1 order failed")).expect("the notice");
        assert!(shown[22].starts_with("❯ Try \"/order "), "{}", shown[22]);
        app.click(notice as u16);
        assert!(drawn(&mut app)[0].contains("/orders"));
        typed(&mut app, "/help");
        assert!(drawn(&mut app).iter().any(|l| l.contains("the start screen")));
    }

    #[test]
    fn a_click_opens_an_order_and_esc_goes_back() {
        let (_folder, mut app, id) = opened();
        let line = drawn(&mut app).iter().position(|l| l.contains(&id)).unwrap();
        app.click(line as u16);
        let shown = drawn(&mut app).join("\n");
        assert!(shown.contains("/show") && shown.contains("whole order"), "{shown}");
        app.key(KeyCode::Esc, KeyModifiers::NONE);
        assert!(drawn(&mut app)[0].contains("/orders"));
        app.key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(drawn(&mut app)[0].contains("/show"), "Enter opens too");
    }

    #[test]
    fn opening_a_row_of_an_order_shows_what_was_done_for_it() {
        let (_folder, mut app, _) = opened();
        app.key(KeyCode::Enter, KeyModifiers::NONE); // the order
        app.key(KeyCode::Down, KeyModifiers::NONE); // its first step
        app.key(KeyCode::Enter, KeyModifiers::NONE);
        let title = drawn(&mut app)[0].clone();
        assert!(title.contains("/monitor") && app.page().place.part.as_ref().is_some_and(|p| p.step == "a"), "{title}");
        app.key(KeyCode::Esc, KeyModifiers::NONE);
        app.key(KeyCode::Up, KeyModifiers::NONE);
        app.key(KeyCode::Enter, KeyModifiers::NONE); // the whole order
        assert!(drawn(&mut app)[0].contains("/monitor") && app.page().place.part.is_none());
    }

    fn offered(app: &mut App) -> Vec<String> {
        let shown = drawn(app);
        let below = shown.iter().position(|l| l.starts_with('❯')).unwrap() + 2;
        shown[below..].iter().filter_map(|l| Some(l.split_whitespace().find(|w| w.starts_with('/'))?.to_string())).collect()
    }

    #[test]
    fn a_slash_offers_only_what_can_be_used_here() {
        let (_folder, mut app, _) = opened();
        app.key(KeyCode::Char('/'), KeyModifiers::NONE);
        let here = offered(&mut app);
        assert!(here.contains(&"/order".into()) && !here.contains(&"/delete".into()), "{here:?}");
        typed(&mut app, "order"); // the exact name wins over /orders, and it is to be told more
        assert_eq!((app.input.as_str(), app.message.as_str()), ("/order ", "Use: /order WORKFLOW what you want"));
        app.key(KeyCode::Esc, KeyModifiers::NONE);
        app.key(KeyCode::Enter, KeyModifiers::NONE); // open the queued order
        app.key(KeyCode::Char('/'), KeyModifiers::NONE);
        let here = offered(&mut app);
        assert!(here.contains(&"/delete".into()) && !here.contains(&"/answer".into()), "{here:?}");
        let line = drawn(&mut app).iter().position(|l| l.contains(" /monitor")).unwrap();
        app.click(line as u16);
        assert!(drawn(&mut app)[0].contains("/monitor") && app.input.is_empty());
    }

    #[test]
    fn a_folder_becomes_a_project_once_orders_can_be_worked_there() {
        let folder = Scratch::new();
        let mut app = App::new(folder.settings(), &folder.0).unwrap();
        typed(&mut app, "/order w go");
        assert_eq!(app.message, "/order works inside a project: open one first");
        folder.save(&[step("a")], &[]); // gives it a .cfactory folder
        app.refresh();
        assert!(app.page().place.project.is_some());
    }

    #[test]
    fn order_starts_the_engine_in_the_project() {
        let (folder, mut app, _) = opened();
        typed(&mut app, "/order w add a page");
        assert_eq!(fs::read_to_string(folder.0.join("asked")).unwrap(), "run w add a page\n");
        assert_eq!(app.message, "order 123");
    }

    #[test]
    fn delete_asks_first_then_moves_the_order_to_the_trash() {
        let (folder, mut app, id) = opened();
        app.key(KeyCode::Enter, KeyModifiers::NONE);
        typed(&mut app, "/delete");
        assert!(app.message.ends_with("Type yes to go ahead."));
        typed(&mut app, "no");
        assert!(folder.0.join(".cfactory/orders").join(&id).is_dir());
        typed(&mut app, "/delete");
        typed(&mut app, "yes");
        assert!(folder.0.join(".cfactory/trash").join(&id).is_dir());
        assert_eq!(fs::read_to_string(folder.0.join("asked")).unwrap(), "work\n");
        assert!(drawn(&mut app)[0].contains("/orders"), "back from the deleted order");
    }

    #[test]
    fn a_command_in_the_wrong_place_or_state_says_why() {
        let (_folder, mut app, _) = opened();
        typed(&mut app, "/monitor");
        assert_eq!(app.message, "/monitor works inside an order: open one first");
        app.key(KeyCode::Enter, KeyModifiers::NONE);
        typed(&mut app, "/answer yes");
        assert_eq!(app.message, "/answer is not possible while the order is queued");
    }

    /// Left running, a screen whose terminal was revoked keeps a processor core busy until someone kills it.
    #[test]
    #[cfg(target_os = "macos")]
    fn knows_when_its_terminal_is_closed_or_revoked() {
        unsafe extern "C" {
            fn revoke(path: *const libc::c_char) -> libc::c_int;
        }
        let open = || {
            let (mut ours, mut screen, none) = (0, 0, std::ptr::null_mut());
            assert_eq!(unsafe { libc::openpty(&mut ours, &mut screen, none, none.cast(), none.cast()) }, 0);
            (ours, screen)
        };
        let (ours, screen) = open();
        assert!(!terminal_gone(screen));
        unsafe { libc::close(ours) };
        assert!(terminal_gone(screen), "closed");
        let (ours, revoked) = open();
        assert_eq!(unsafe { revoke(libc::ttyname(revoked)) }, 0);
        assert!(terminal_gone(revoked), "revoked");
        for fd in [screen, ours, revoked] {
            unsafe { libc::close(fd) };
        }
    }
}

#[cfg(test)]
mod commands_tests {
    #[test]
    fn a_long_log_line_breaks_between_words() {
        assert_eq!(super::wrapped("one two three four", 12), ["one two", "three four"]);
        assert_eq!(super::wrapped("abcdefgh", 6), ["abcd", "efgh"]);
    }

    #[test]
    fn advice_for_resume_may_be_left_out() {
        let folder = crate::testing::Scratch::new();
        let commands = super::Commands::load(&folder.settings()).unwrap();
        let place = super::Place { order: Some("o".into()), ..Default::default() };
        assert_eq!(commands.parse("/resume", &place).unwrap().1, Vec::<String>::new());
        assert_eq!(commands.parse("/resume install it first", &place).unwrap().1, ["install it first"]);
    }

    use super::*;
    use crate::testing::Scratch;

    fn commands() -> Commands {
        Commands::load(&Scratch::new().settings()).unwrap()
    }

    #[test]
    fn a_line_is_refused_in_the_wrong_place_and_takes_the_rest_as_the_last_argument() {
        let commands = commands();
        let nowhere = Place::default();
        let project = Place { project: Some("/p".into()), ..Default::default() };
        let why = |line: &str, place: &Place| commands.parse(line, place).err().unwrap();
        assert!(why("/order w go", &nowhere).contains("inside a project"));
        assert!(why("/monitor", &project).contains("inside an order"));
        assert!(why("/nothing", &nowhere).starts_with("No command /nothing"));
        assert_eq!(why("/order w", &project), "Use: /order WORKFLOW what you want");
        for line in ["/order w \"add a login page\"", "order w add a login page"] {
            let (command, args) = commands.parse(line, &project).unwrap();
            assert_eq!((command.name.as_str(), args), ("/order", vec!["w".to_string(), "add a login page".into()]), "{line}");
        }
    }

    #[test]
    fn every_view_and_opening_named_in_the_file_exists() {
        let (commands, settings) = (commands(), Scratch::new().settings());
        for command in &commands.commands {
            for view in &command.views {
                assert!(data::sql(&settings, view).is_ok(), "{view}");
            }
            assert!(command.opens.is_empty() || commands.get(&command.opens).is_some(), "{}", command.opens);
            assert!(command.then.is_empty() || commands.get(&command.then).is_some(), "{}", command.then);
        }
        assert!(commands.get(&commands.start.command).is_some());
    }

    #[test]
    fn what_you_type_is_never_read_as_a_placeholder_or_by_a_shell() {
        let folder = Scratch::new();
        let command: Command = serde_json::from_value(
            serde_json::json!({"name": "/x", "where": "anywhere", "help": "", "run": ["/bin/echo", "{1}", "{order}"]}),
        )
        .unwrap();
        let place = Place { project: Some(folder.0.clone()), order: Some("o1".into()), part: None };
        let output = launch(&folder.settings(), &command, &["{order}; rm -rf /".to_string()], &place).unwrap();
        assert_eq!(output, "{order}; rm -rf / o1\n");
    }
}

#[cfg(test)]
mod cli_tests {
    use super::*;
    use crate::testing::{Scratch, step};

    /// What `cfactory` with these arguments says, with its records kept in the folder.
    fn call(folder: &Scratch, words: &[&str]) -> (i32, String) {
        let mut settings = folder.settings();
        settings.data = folder.0.join("data");
        let args: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        let (mut out, mut errors) = (Vec::new(), Vec::new());
        let code = command_line(&args, &settings, &mut out, &mut errors);
        (code, String::from_utf8(out).unwrap() + &String::from_utf8(errors).unwrap())
    }

    #[test]
    fn a_project_is_found_by_name_and_a_shared_name_is_refused() {
        let (one, two) = (Scratch::new(), Scratch::new());
        for (folder, under) in [(&one, "x/app"), (&two, "y/app")] {
            fs::create_dir_all(folder.0.join(under).join(".cfactory/workflows")).unwrap();
        }
        fs::create_dir_all(one.0.join("data")).unwrap();
        let listed = |projects: &[PathBuf]| {
            let text: String = projects.iter().map(|p| format!("{}\n", p.display())).collect();
            fs::write(one.0.join("data/projects"), text).unwrap();
        };
        listed(&[one.0.join("x/app")]);
        let (code, said) = call(&one, &["--project", "app", "/orders"]);
        assert!(code == 0 && said.starts_with("project"), "{said}");
        listed(&[one.0.join("x/app"), two.0.join("y/app")]);
        let (code, said) = call(&one, &["--project", "app", "/orders"]);
        assert!(code == 2 && said.contains("Several projects are called app"), "{said}");
        assert_eq!(call(&one, &["--project", "nothing", "/orders"]).0, 2);
    }

    #[test]
    fn delete_needs_yes_and_watch_reports_a_waiting_order_once() {
        let folder = Scratch::new();
        folder.save(&[json!({"id": "a", "title": "Release", "kind": "approval"})], &[]);
        folder.config(&[]);
        let project = folder.0.display().to_string();
        fs::create_dir_all(folder.0.join("data")).unwrap();
        fs::write(folder.0.join("data/projects"), &project).unwrap();
        call(&folder, &["--project", &project, "run", "w", "ship it"]);
        let (code, said) = call(&folder, &["watch"]);
        let id = said.lines().find_map(|l| l.strip_prefix("order: ")).unwrap().to_string();
        assert!(code == 0 && said.contains("status: waiting for you") && said.contains("detail: Release: answer with one of"), "{said}");
        let (code, said) = call(&folder, &["--order", &id, "/delete"]);
        assert!(code == 2 && said.contains("Add --yes"), "{said}");
        assert!(folder.0.join(".cfactory/orders").join(&id).is_dir());
        let (code, said) = call(&folder, &["--order", &id, "/answer yes", "--yes"]);
        assert_eq!(code, 0, "{said}");
        // Told once: a second watch of everything would wait, so look at what it would report.
        let told = fs::read_to_string(folder.0.join("data/reported")).unwrap();
        assert_eq!(told.lines().count(), 1);
    }

    #[test]
    fn delete_is_refused_to_autopilot_unless_the_owner_said_so() {
        let folder = Scratch::new();
        folder.config(&[]);
        let order = folder.order(&[json!({"id": "a", "title": "Release", "kind": "approval"})], &[]).unwrap();
        fs::create_dir_all(folder.0.join("data")).unwrap();
        fs::write(folder.0.join("data/projects"), folder.0.display().to_string()).unwrap();
        let delete = ["--order", order.id.as_str(), "/delete", "--yes"];
        let (code, said) = call(&folder, &[&["--by", "autopilot"], &delete[..]].concat());
        assert!(code == 2 && said.contains("/delete is for the owner to decide"), "{said}");
        assert!(order.folder.is_dir());
        // The stand-in program is missing, so only the refusal is what matters here.
        let (_, said) = call(&folder, &[&delete[..], &["--by", "you"]].concat());
        assert!(!said.contains("for the owner to decide"), "{said}");
    }

    #[test]
    fn answers_an_approval_and_refuses_what_cannot_be_done() {
        let folder = Scratch::new();
        folder.save(&[json!({"id": "a", "kind": "approval"}), step("b")], &[crate::testing::arrow("a", "b", "")]);
        folder.config(&[folder.tool("only", r#"echo '{"outcome": "done", "summary": "ok"}'"#)]);
        let project = format!("--project={}", folder.0.display());
        let call = |words: &[&str]| {
            let args: Vec<String> = std::iter::once(project.as_str()).chain(words.iter().copied()).map(String::from).collect();
            let (mut out, mut errors) = (Vec::new(), Vec::new());
            let code = command_line(&args, &folder.settings(), &mut out, &mut errors);
            (code, String::from_utf8(out).unwrap() + &String::from_utf8(errors).unwrap())
        };
        assert_eq!(call(&["status"]), (2, "cfactory: There are no orders yet\n".into()));
        let (code, said) = call(&["run", "w", "go"]);
        let id = said.trim().strip_prefix("order ").unwrap().to_string();
        assert_eq!(code, 0);
        let (code, said) = call(&["resume"]);
        assert!(code == 2 && said.contains(&format!("cfactory answer {id} yes|no")), "{said}");
        assert_eq!(call(&["answer", &id, "yes"]).0, 0);
        assert_eq!(call(&["status"]).1, format!("{id} completed\n"));
        for refused in [["stop", id.as_str()], ["resume", id.as_str()], ["status", "../out"]] {
            assert_eq!(call(&refused).0, 2, "{refused:?}");
        }
    }
}
