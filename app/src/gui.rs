// SPDX-License-Identifier: MIT
//! Admin window: Events / Services / Tasks views over virtual lists.

use crate::events::{self, Ev, Messages};
use crate::export::{self, Data};
use crate::tasks::{self, Task};
use lbf_i18n::{Arg, num, tr, tr_args};
use lbf_ui::dialogs::{self, Icon};
use lbf_ui::layout::Rect;
use lbf_ui::listview::Align;
use lbf_ui::theme::TextColor;
use lbf_ui::tray;
use lbf_ui::window::{self, WindowSpec};
use lbf_ui::{Ctl, EditOpts, Flow, Handler, ListView, NMHDR, Win};
use lbf_win::services::{self, Action, Svc};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{
    LIST_VIEW_ITEM_STATE_FLAGS, LVIS_FOCUSED, LVIS_SELECTED, LVITEMW, LVM_GETITEMRECT, LVM_GETTOPINDEX, LVM_SCROLL, LVM_SETITEMSTATE, LVN_GETDISPINFOW,
    LVN_ITEMCHANGED,
};
use windows::Win32::UI::WindowsAndMessaging::{EN_CHANGE, GWL_STYLE, GetWindowLongW, SendMessageW, SetWindowLongW};

const ID_VIEW_BASE: u16 = 100; // 3 views
const ID_SEARCH: u16 = 110;
const ID_LOG: u16 = 111;
const ID_LEVEL: u16 = 112;
const ID_REFRESH: u16 = 113;
const ID_ADMIN: u16 = 114;
const ID_LIST: u16 = 115;
const ID_DETAIL: u16 = 116;
const ID_A1: u16 = 120;
const ID_A2: u16 = 121;
const ID_A3: u16 = 122;
const ID_A4: u16 = 123;
const ID_STATUS: u16 = 130;
const ID_LIVE: u16 = 117;
const ID_EXPORT: u16 = 118;
const TIMER_LIVE: usize = 1;
const MSG_LIVE: u32 = lbf_ui::WM_TOOL + 5;
const MSG_EXPORTED: u32 = lbf_ui::WM_TOOL + 6;
const MSG_EVENTS: u32 = lbf_ui::WM_TOOL + 1;
const MSG_SERVICES: u32 = lbf_ui::WM_TOOL + 2;
const MSG_TASKS: u32 = lbf_ui::WM_TOOL + 3;
const MSG_DONE: u32 = lbf_ui::WM_TOOL + 4;
const MSG_PROGRESS: u32 = lbf_ui::WM_TOOL + 7;
const MSG_LIVE_FAILED: u32 = lbf_ui::WM_TOOL + 8;
const LOGS: [&str; 4] = ["System", "Application", "Setup", "Security"];
const MAX_EVENTS: usize = 200_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Events,
    Services,
    Tasks,
}

struct Ui {
    views: Vec<Ctl>,
    search: Ctl,
    log: Ctl,
    level: Ctl,
    refresh: Ctl,
    live: Ctl,
    export: Ctl,
    admin: Option<Ctl>,
    list: ListView,
    detail: Ctl,
    actions: [Ctl; 4],
    status: Ctl,
}

/// What the buttons do to a service or a task, by its name: rows may move while a question is open.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Act {
    Start(String),
    Stop(String),
    Restart(String),
    StartType(String, u32),
    EnableTask(String, bool),
    RunTask(String),
}

fn perform(a: &Act) -> Result<(), String> {
    let _com = lbf_win::com::ComGuard::sta();
    match a {
        Act::Start(s) => services::control(s, Action::Start),
        Act::Stop(s) => services::control(s, Action::Stop),
        Act::Restart(s) => services::control(s, Action::Restart),
        Act::StartType(s, t) => services::set_start(s, *t),
        Act::EnableTask(p, on) => tasks::set_enabled(p, *on),
        Act::RunTask(p) => tasks::run(p),
    }
}

/// Identity of a row that survives reloads and new rows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Key {
    /// Number and time.
    Event(u64, u64),
    Name(String),
}

struct Exporting {
    cancel: Arc<AtomicBool>,
    worker: std::thread::JoinHandle<()>,
}

struct App {
    view: View,
    ui: Option<Ui>,
    log: usize,
    /// 0 all, 1 errors, 2 errors + warnings
    level: u8,
    events: Vec<Ev>,
    services: Vec<Svc>,
    tasks: Vec<Task>,
    rows: Vec<usize>,
    generation: Arc<AtomicU64>,
    loading: bool,
    /// A list of services or tasks is on its way: a slow one is not asked for again and again.
    pending: bool,
    /// To select again when it was read (events come in parts).
    wanted: Option<Key>,
    /// Events that Live brought while the log is still being read: they are in both.
    early: HashSet<u64>,
    initial: String,
    /// What the text below the list belongs to.
    shown: Option<Key>,
    exporting: Option<Exporting>,
    /// Replaced in tests.
    perform: fn(&Act) -> Result<(), String>,
    ask: fn(Win, &str) -> bool,
    /// Follow new events / refresh services and tasks every few seconds.
    live: bool,
    live_gen: Arc<AtomicU64>,
}

fn new_app(view: String) -> App {
    App {
        view: View::Events,
        ui: None,
        log: 0,
        level: 0,
        events: vec![],
        services: vec![],
        tasks: vec![],
        rows: vec![],
        generation: Arc::new(AtomicU64::new(0)),
        loading: false,
        pending: false,
        wanted: None,
        early: HashSet::new(),
        initial: view,
        shown: None,
        exporting: None,
        perform,
        ask: |w, text| dialogs::ask_yes_no(Some(w.hwnd), text, &tr("app-title")),
        live: false,
        live_gen: Arc::new(AtomicU64::new(0)),
    }
}

pub fn run(view: String) {
    let app = new_app(view);
    let spec = WindowSpec {
        class: "LBF.Admin.Main".into(),
        title: tr("app-title"),
        width: 1080,
        height: 700,
        min_width: 720,
        min_height: 460,
        accept_files: false,
        main: true,
        popup: false,
    };
    if let Ok(w) = window::create(spec, Box::new(app)) {
        window::show(w);
        lbf_ui::run();
    }
}

fn ole_date(d: f64) -> String {
    if d <= 1.0 {
        return String::new();
    }
    // OLE automation date: days since 1899-12-30.
    let days = d.floor() as i64;
    // Whole seconds first (the fraction is not exact), then without them, like a clock.
    let seconds = ((d - d.floor()) * 86400.0).round() as i64;
    let jdn = 2_415_019 + days + seconds / 86400;
    let (h, m) = (seconds / 3600 % 24, seconds / 60 % 60);
    if lbf_i18n::lang() == "fa" {
        let j = lbf_calendar::jdn_to_jalali(jdn);
        num(format!("{}/{:02}/{:02} {h:02}:{m:02}", j.year, j.month, j.day))
    } else {
        let g = lbf_calendar::jdn_to_gregorian(jdn);
        format!("{}-{:02}-{:02} {h:02}:{m:02}", g.year, g.month, g.day)
    }
}

/// Local date and time of an event; empty if it has none.
fn filetime(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    // UTC FILETIME → local time via the system.
    let mut local = windows::Win32::Foundation::SYSTEMTIME::default();
    let f = windows::Win32::Foundation::FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut st = windows::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: plain conversions.
    let r = unsafe {
        windows::Win32::System::Time::FileTimeToSystemTime(&f, &mut st)
            .and_then(|_| windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime(None, &st, &mut local))
    };
    if r.is_err() {
        return String::new();
    }
    if lbf_i18n::lang() == "fa" {
        let jdn = lbf_calendar::gregorian_to_jdn(lbf_calendar::Date::new(local.wYear as i64, local.wMonth as u32, local.wDay as u32));
        let j = lbf_calendar::jdn_to_jalali(jdn);
        num(format!("{}/{:02}/{:02} {:02}:{:02}:{:02}", j.year, j.month, j.day, local.wHour, local.wMinute, local.wSecond))
    } else {
        format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute, local.wSecond)
    }
}

fn level_text(l: u8) -> String {
    tr(match l {
        1 => "lv-critical",
        2 => "lv-error",
        3 => "lv-warning",
        5 => "lv-verbose",
        _ => "lv-info",
    })
}

fn state_text(s: u32) -> String {
    tr(match s {
        1 => "svc-stopped",
        2 => "svc-starting",
        3 => "svc-stopping",
        4 => "svc-running",
        7 => "svc-paused",
        _ => "svc-pending",
    })
}

fn start_text(s: u32) -> String {
    tr(match s {
        2 => "start-auto",
        3 => "start-manual",
        4 => "start-disabled",
        _ => "start-system",
    })
}

fn task_state(s: i32) -> String {
    tr(match s {
        1 => "task-disabled",
        2 => "task-queued",
        3 => "task-ready",
        4 => "task-running",
        _ => "unknown",
    })
}

pub fn event_cell(e: &Ev, col: i32) -> String {
    match col {
        0 => filetime(e.time),
        1 => level_text(e.level),
        2 => e.provider.to_string(),
        3 => num(e.id),
        _ => String::new(),
    }
}

pub fn service_cell(s: &Svc, col: i32) -> String {
    match col {
        0 => s.display.clone(),
        1 => s.name.clone(),
        2 => state_text(s.state),
        // Without a program the settings of the service could not be read.
        3 if s.binary.is_empty() => tr("unknown"),
        3 => start_text(s.start),
        4 if s.pid > 0 => num(s.pid),
        5 => s.binary.clone(),
        _ => String::new(),
    }
}

pub fn task_cell(t: &Task, col: i32) -> String {
    match col {
        0 => t.name.clone(),
        1 => t.folder.clone(),
        2 => task_state(t.state),
        3 => ole_date(t.last_run),
        4 => ole_date(t.next_run),
        5 if t.last_run > 1.0 => format!("0x{:X}", t.last_result),
        _ => String::new(),
    }
}

/// Which events are shown.
struct EventFilter {
    level: u8,
    text: String,
    /// Whether the source matches; asked once per source, not per event.
    sources: HashMap<Arc<str>, bool>,
}

impl EventFilter {
    fn matches(&mut self, e: &Ev) -> bool {
        let level = match self.level {
            1 => matches!(e.level, 1 | 2),
            2 => matches!(e.level, 1..=3),
            _ => true,
        };
        if !level || self.text.is_empty() {
            return level;
        }
        let source = match self.sources.get(&e.provider) {
            Some(m) => *m,
            None => {
                let m = lbf_text::fold(&e.provider).contains(&self.text);
                self.sources.insert(Arc::clone(&e.provider), m);
                m
            }
        };
        source || e.id.to_string() == self.text
    }
}

/// Windows refused for want of rights.
fn is_denied(e: &str) -> bool {
    let denied = windows::core::Error::from(windows::Win32::Foundation::ERROR_ACCESS_DENIED.to_hresult());
    e.trim() == denied.message().trim()
}

fn error_text(e: &str) -> String {
    if is_denied(e) && !lbf_win::process::is_elevated() { format!("{}\n\n{}", lines_ltr(e.trim()), tr("needs-admin")) } else { lines_ltr(e.trim()) }
}

/// A message with CRLF line ends. Lines in other scripts than Persian stay left-to-right, so that their full stop does too.
fn lines_ltr(text: &str) -> String {
    let rtl = |c: char| matches!(c, '\u{590}'..='\u{8FF}');
    text.lines().map(|l| if l.contains(rtl) { l.to_string() } else { lbf_i18n::ltr(l) }).collect::<Vec<_>>().join("\r\n")
}

/// List view messages the SDK has no function for.
fn list_message(list: ListView, msg: u32, w: usize, l: isize) -> isize {
    // SAFETY: callers pass what the message asks for.
    unsafe { SendMessageW(list.0, msg, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}

/// Selects only `row` (none: nothing) without scrolling to it.
fn select(list: ListView, row: Option<usize>) {
    let both = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
    let mut item = LVITEMW { stateMask: both, ..Default::default() };
    list_message(list, LVM_SETITEMSTATE, usize::MAX, &item as *const _ as isize);
    if let Some(r) = row {
        item.state = both;
        list_message(list, LVM_SETITEMSTATE, r, &item as *const _ as isize);
    }
}

impl App {
    fn ui(&self) -> &Ui {
        self.ui.as_ref().expect("created")
    }

    fn load(&mut self, w: Win) {
        self.load_with(w, false);
    }

    /// `quiet`: a live refresh (no "Loading…" flash).
    fn load_with(&mut self, w: Win, quiet: bool) {
        let g = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        let h = w.handle();
        self.loading = !quiet;
        self.pending = self.view != View::Events;
        if !quiet {
            self.status(&tr("loading"), TextColor::Muted);
        }
        match self.view {
            View::Events => {
                self.wanted = self.selected_key();
                self.events.clear();
                self.rows.clear();
                self.early.clear();
                self.fill();
                let log = LOGS[self.log].to_string();
                let (ready, attached) = std::sync::mpsc::channel::<()>();
                if self.live {
                    let lg = self.live_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    let (live_gen, gen_, log) = (Arc::clone(&self.live_gen), Arc::clone(&self.generation), log.clone());
                    std::thread::spawn(move || {
                        let keep = || live_gen.load(Ordering::Relaxed) == lg && gen_.load(Ordering::Relaxed) == g;
                        let r = events::follow(&log, move || drop(ready), &keep, &mut |batch| {
                            h.post(MSG_LIVE, (lg, batch));
                        });
                        if let Err(e) = r {
                            h.post(MSG_LIVE_FAILED, (lg, e));
                        }
                    });
                } else {
                    drop(ready);
                }
                let gen_ = Arc::clone(&self.generation);
                std::thread::spawn(move || {
                    // First follow, then read: an event written in between is found twice and not missed.
                    let _ = attached.recv();
                    let keep = || gen_.load(Ordering::Relaxed) == g;
                    let r = events::load(&log, MAX_EVENTS, &keep, &mut |batch| {
                        h.post(MSG_EVENTS, (g, batch, None::<Result<(), String>>));
                    });
                    h.post(MSG_EVENTS, (g, Vec::<Ev>::new(), Some(r.map(|_| ()))));
                });
            }
            View::Services => {
                std::thread::spawn(move || {
                    h.post(MSG_SERVICES, (g, services::list()));
                });
            }
            View::Tasks => {
                std::thread::spawn(move || {
                    let _com = lbf_win::com::ComGuard::sta();
                    h.post(MSG_TASKS, (g, tasks::list()));
                });
            }
        }
    }

    fn status(&self, text: &str, color: TextColor) {
        if let Some(ui) = &self.ui {
            ui.status.set_text(text);
            ui.status.set_color(Some(color));
        }
    }

    fn key_of(&self, i: usize) -> Key {
        match self.view {
            View::Events => Key::Event(self.events[i].record, self.events[i].time),
            View::Services => Key::Name(self.services[i].name.clone()),
            View::Tasks => Key::Name(self.tasks[i].path.clone()),
        }
    }

    fn is_at(&self, key: &Key, i: usize) -> bool {
        match (self.view, key) {
            (View::Events, Key::Event(record, time)) => self.events[i].record == *record && self.events[i].time == *time,
            (View::Services, Key::Name(n)) => self.services[i].name == *n,
            (View::Tasks, Key::Name(n)) => self.tasks[i].path == *n,
            _ => false,
        }
    }

    fn selected_key(&self) -> Option<Key> {
        self.selected().map(|i| self.key_of(i))
    }

    fn event_filter(&self) -> EventFilter {
        EventFilter { level: self.level, text: self.query(), sources: HashMap::new() }
    }

    fn query(&self) -> String {
        self.ui.as_ref().map(|ui| lbf_text::fold(&ui.search.text()).trim().to_string()).unwrap_or_default()
    }

    /// The filter changed: the selected item stays selected if it is still there. The list view itself only knows
    /// row numbers, and would then have another item selected.
    fn fill(&mut self) {
        let keep = self.selected_key();
        self.fill_keep(keep);
    }

    /// Recomputes the visible rows and selects `keep` again, or nothing if it is not there any more. Call
    /// `selected_key` before the items change.
    fn fill_keep(&mut self, keep: Option<Key>) {
        let Some(ui) = &self.ui else { return };
        let list = ui.list;
        let q = self.query();
        self.rows = match self.view {
            View::Events => {
                let mut f = self.event_filter();
                self.events.iter().enumerate().filter(|(_, e)| f.matches(e)).map(|(i, _)| i).collect()
            }
            View::Services => {
                let hit = |s: &Svc| q.is_empty() || lbf_text::fold(&format!("{} {}", s.name, s.display)).contains(&q);
                self.services.iter().enumerate().filter(|(_, s)| hit(s)).map(|(i, _)| i).collect()
            }
            View::Tasks => self.tasks.iter().enumerate().filter(|(_, t)| q.is_empty() || lbf_text::fold(&t.path).contains(&q)).map(|(i, _)| i).collect(),
        };
        list.set_item_count(self.rows.len());
        let row = keep.and_then(|k| self.rows.iter().position(|&i| self.is_at(&k, i)));
        if row != list.selected().first().map(|r| *r as usize) {
            select(list, row);
        }
        self.show_detail();
        self.show_count();
    }

    fn show_count(&self) {
        let total = match self.view {
            View::Events => self.events.len(),
            View::Services => self.services.len(),
            View::Tasks => self.tasks.len(),
        };
        let n = |n: usize| Arg::Str(lbf_i18n::count(n as u64));
        let mut s = tr_args("shown", &[("shown", n(self.rows.len())), ("total", n(total))]);
        if self.loading {
            s = format!("{s} · {}", tr("loading"));
        }
        self.status(&s, TextColor::Muted);
    }

    /// Adds older events at the end. Only looks at the new ones: a long log comes in hundreds of parts.
    fn append(&mut self, mut batch: Vec<Ev>) {
        if !self.early.is_empty() {
            batch.retain(|e| !self.early.contains(&e.record));
        }
        batch.truncate(MAX_EVENTS.saturating_sub(self.events.len()));
        let mut f = self.event_filter();
        let start = self.events.len();
        let first_row = self.rows.len();
        self.rows.extend(batch.iter().enumerate().filter(|(_, e)| f.matches(e)).map(|(i, _)| start + i));
        self.events.extend(batch);
        self.ui().list.set_item_count(self.rows.len());
        if let Some(k) = &self.wanted
            && let Some(r) = (first_row..self.rows.len()).find(|&r| self.is_at(k, self.rows[r]))
        {
            // Unless something else was selected meanwhile.
            if self.selected().is_none() {
                self.ui().list.select_only(r as i32);
                self.show_detail();
            }
            self.wanted = None;
        }
        self.show_count();
    }

    /// New events from Live (oldest first) go to the top; what is on the screen stays where it is.
    fn prepend(&mut self, batch: Vec<Ev>) {
        // By time too: after a log was cleared the numbers can start again.
        let newest = self.events.first().map(|e| (e.record, e.time)).unwrap_or((0, 0));
        let mut new: Vec<Ev> = batch.into_iter().filter(|e| e.record > newest.0 || e.time > newest.1).rev().collect();
        if new.is_empty() {
            return;
        }
        if self.loading {
            self.early.extend(new.iter().map(|e| e.record));
        }
        let keep = self.selected_key();
        let list = self.ui().list;
        let top = list_message(list, LVM_GETTOPINDEX, 0, 0);
        let before = self.rows.len();
        new.append(&mut self.events);
        let cut = new.len().saturating_sub(MAX_EVENTS);
        new.truncate(MAX_EVENTS);
        self.events = new;
        self.fill_keep(keep);
        let more = (self.rows.len() + cut).saturating_sub(before) as isize;
        if top > 0 && more > 0 {
            let mut r = windows::Win32::Foundation::RECT::default();
            list_message(list, LVM_GETITEMRECT, top as usize, &mut r as *mut _ as isize);
            list_message(list, LVM_SCROLL, 0, more * (r.bottom - r.top) as isize);
        }
    }

    /// The text of a cell as it is shown.
    fn cell(&self, row: usize, col: i32) -> String {
        let Some(&i) = self.rows.get(row) else { return String::new() };
        // Names, paths and codes stay left-to-right in a right-to-left window.
        match self.view {
            View::Events if col == 2 => lbf_i18n::ltr(&event_cell(&self.events[i], col)),
            View::Events => event_cell(&self.events[i], col),
            View::Services if col < 2 => lbf_i18n::ltr(&service_cell(&self.services[i], col)),
            View::Services => service_cell(&self.services[i], col),
            View::Tasks if col < 2 || col == 5 => lbf_i18n::ltr(&task_cell(&self.tasks[i], col)),
            View::Tasks => task_cell(&self.tasks[i], col),
        }
    }

    fn set_view(&mut self, w: Win, v: View) {
        self.view = v;
        self.rows.clear();
        self.shown = None;
        let Some(ui) = &self.ui else { return };
        for (i, b) in ui.views.iter().enumerate() {
            b.set_font_kind(w.dpi(), if i == v as usize { lbf_ui::font::FontKind::Bold } else { lbf_ui::font::FontKind::Normal });
        }
        let cols: Vec<(String, i32, Align)> = match v {
            View::Events => vec![
                (tr("col-time"), w.s(160), Align::Start),
                (tr("col-level"), w.s(100), Align::Start),
                (tr("col-source"), w.s(320), Align::Start),
                (tr("col-id"), w.s(70), Align::End),
            ],
            View::Services => vec![
                (tr("col-display"), w.s(360), Align::Start),
                (tr("col-name"), w.s(180), Align::Start),
                (tr("col-status"), w.s(100), Align::Start),
                (tr("col-startup"), w.s(120), Align::Start),
                (tr("col-pid"), w.s(70), Align::End),
            ],
            View::Tasks => vec![
                (tr("col-task"), w.s(260), Align::Start),
                (tr("col-folder"), w.s(260), Align::Start),
                (tr("col-status"), w.s(90), Align::Start),
                (tr("col-last"), w.s(130), Align::Start),
                (tr("col-next"), w.s(130), Align::Start),
                (tr("col-result"), w.s(90), Align::Start),
            ],
        };
        ui.list.set_item_count(0);
        ui.list.set_columns(&cols);
        let labels: [&str; 4] = match v {
            View::Events => ["", "", "", ""],
            View::Services => ["svc-start", "svc-stop", "svc-restart", "svc-startup"],
            View::Tasks => ["task-enable", "task-disable", "task-run", ""],
        };
        for (b, l) in ui.actions.iter().zip(labels) {
            b.show(!l.is_empty());
            if !l.is_empty() {
                b.set_text(&tr(l));
            }
        }
        ui.log.show(v == View::Events);
        ui.level.show(v == View::Events);
        ui.detail.show(v != View::Tasks);
        ui.detail.set_text("");
        ui.search.set_text("");
        let r = w.client_rect();
        self.layout(w, r);
        self.load(w);
    }

    /// Saves the rows currently shown (after filters) as CSV; events include their full message.
    fn export(&mut self, w: Win) {
        if self.exporting.is_some() {
            return;
        }
        let name = match self.view {
            View::Events => format!("{}.csv", LOGS[self.log]),
            View::Services => "services.csv".to_string(),
            View::Tasks => "tasks.csv".to_string(),
        };
        let fname = tr("csv-files");
        let filter: [dialogs::Filter; 1] = [(fname.as_str(), "*.csv")];
        let Some(dst) = dialogs::save_file(Some(w.hwnd), &tr("export"), &name, &filter, "csv") else { return };
        let data = match self.view {
            View::Events => Data::Events(LOGS[self.log].to_string(), self.rows.iter().map(|&i| self.events[i].clone()).collect()),
            View::Services => Data::Services(self.rows.iter().map(|&i| self.services[i].clone()).collect()),
            View::Tasks => Data::Tasks(self.rows.iter().map(|&i| self.tasks[i].clone()).collect()),
        };
        self.start_export(w, data, dst);
    }

    fn start_export(&mut self, w: Win, data: Data, dst: std::path::PathBuf) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (h, stop) = (w.handle(), Arc::clone(&cancel));
        self.ui().export.enable(false);
        self.status(&tr("exporting"), TextColor::Muted);
        let worker = std::thread::spawn(move || {
            let r = export::write(&dst, &data, &stop, &mut |done, total| {
                h.post(MSG_PROGRESS, (done, total));
            });
            h.post(MSG_EXPORTED, r.map(|n| (dst, n)));
        });
        self.exporting = Some(Exporting { cancel, worker });
    }

    fn selected(&self) -> Option<usize> {
        self.ui.as_ref()?.list.selected().first().and_then(|r| self.rows.get(*r as usize).copied())
    }

    /// Shows the selected item below the list, unless it is there already.
    fn show_detail(&mut self) {
        let sel = self.selected();
        let key = sel.map(|i| self.key_of(i));
        if key == self.shown {
            return;
        }
        let text = match (sel, self.view) {
            (Some(i), View::Events) => {
                let e = &self.events[i];
                let msg = Messages::open(LOGS[self.log]).ok().and_then(|mut m| m.get(e)).unwrap_or_else(|| tr("event-gone"));
                let head = [filetime(e.time), level_text(e.level), format!("{} {}", e.provider, e.id)].join("  ·  ");
                format!("{head}\r\n\r\n{}", lines_ltr(&msg))
            }
            (Some(i), View::Services) => format!("{}\r\n{}", lbf_i18n::ltr(&self.services[i].display), lbf_i18n::ltr(&self.services[i].binary)),
            _ => String::new(),
        };
        self.ui().detail.set_text(&text);
        self.shown = key;
    }

    /// What button `k` does to the selected item. Asks before anything that stops something.
    fn act(&self, w: Win, k: usize) -> Option<Act> {
        let i = self.selected()?;
        let sure = |id: &str, name: &str| (self.ask)(w, &tr_args(id, &[("name", Arg::from(lbf_i18n::ltr(name)))]));
        match self.view {
            View::Services => {
                let Svc { name, display, .. } = self.services[i].clone();
                match k {
                    0 => Some(Act::Start(name)),
                    1 => sure("confirm-stop", &display).then_some(Act::Stop(name)),
                    2 => sure("confirm-restart", &display).then_some(Act::Restart(name)),
                    _ => {
                        let opts = [(2u32, "start-auto"), (3, "start-manual"), (4, "start-disabled")];
                        let items: Vec<Option<(u16, String)>> = opts.iter().map(|(v, l)| Some((900 + *v as u16, tr(l)))).collect();
                        let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
                        let start = u32::from(tray::popup_menu(w.hwnd, &refs)? - 900);
                        (start != 4 || sure("confirm-disable", &display)).then_some(Act::StartType(name, start))
                    }
                }
            }
            View::Tasks => {
                let Task { path, name, .. } = self.tasks[i].clone();
                match k {
                    0 => Some(Act::EnableTask(path, true)),
                    1 => sure("confirm-disable", &name).then_some(Act::EnableTask(path, false)),
                    2 => Some(Act::RunTask(path)),
                    _ => None,
                }
            }
            View::Events => None,
        }
    }

    fn action(&mut self, w: Win, k: usize) {
        if self.selected().is_none() {
            return self.status(&tr("nothing-selected"), TextColor::Bad);
        }
        let Some(a) = self.act(w, k) else { return };
        self.status(&tr("working"), TextColor::Muted);
        let (h, perform) = (w.handle(), self.perform);
        std::thread::spawn(move || {
            h.post(MSG_DONE, perform(&a));
        });
    }

    fn set_live(&mut self, w: Win, on: bool) {
        self.live = on;
        let ui = self.ui();
        ui.live.set_font_kind(w.dpi(), if on { lbf_ui::font::FontKind::Bold } else { lbf_ui::font::FontKind::Normal });
        ui.live.set_text(&tr(if on { "live-on" } else { "live" }));
        if on {
            w.set_timer(TIMER_LIVE, 3000);
        } else {
            w.kill_timer(TIMER_LIVE);
            self.live_gen.fetch_add(1, Ordering::Relaxed);
        }
        let r = w.client_rect();
        self.layout(w, r);
    }

    /// A new list of services or tasks: `Ok(true)` if it is there and was put in place by `put`.
    fn listed<T>(&mut self, w: Win, g: u64, r: Result<T, String>, put: impl FnOnce(&mut App, T)) {
        if g != self.generation.load(Ordering::Relaxed) {
            return;
        }
        let quiet = !self.loading;
        (self.loading, self.pending) = (false, false);
        match r {
            Ok(list) => {
                let keep = self.selected_key();
                put(self, list);
                self.fill_keep(keep);
            }
            // The old list stays; a message every three seconds would be too much.
            Err(e) => {
                self.show_count();
                self.status(&lines_ltr(e.trim()), TextColor::Bad);
                if !quiet {
                    dialogs::message(Some(w.hwnd), &error_text(&e), &tr("app-title"), Icon::Warning);
                }
            }
        }
    }
}

impl Handler for App {
    fn on_create(&mut self, w: Win) {
        let search = Ctl::edit(w, ID_SEARCH, "", EditOpts::default());
        search.set_cue(&tr("search-cue"));
        let detail = Ctl::edit(w, ID_DETAIL, "", EditOpts { multiline: true, readonly: true, mono: false });
        let status = Ctl::label(w, ID_STATUS, "");
        let list = ListView::create_virtual(w, ID_LIST);
        // One row at a time: the buttons act on one item, and that has to be the one that is marked.
        const LVS_SINGLESEL: i32 = 0x4;
        // SAFETY: style change on our own control.
        unsafe { SetWindowLongW(list.0, GWL_STYLE, GetWindowLongW(list.0, GWL_STYLE) | LVS_SINGLESEL) };
        self.ui = Some(Ui {
            views: ["view-events", "view-services", "view-tasks"].iter().enumerate().map(|(i, k)| Ctl::button(w, ID_VIEW_BASE + i as u16, &tr(k))).collect(),
            search,
            log: Ctl::button(w, ID_LOG, &format!("{} ▾", LOGS[0])),
            level: Ctl::button(w, ID_LEVEL, &format!("{} ▾", tr("level-all"))),
            refresh: Ctl::button(w, ID_REFRESH, &tr("refresh")),
            live: Ctl::button(w, ID_LIVE, &tr("live")),
            export: Ctl::button(w, ID_EXPORT, &tr("export")),
            admin: (!lbf_win::process::is_elevated()).then(|| Ctl::button(w, ID_ADMIN, &tr("run-as-admin"))),
            list,
            detail,
            actions: [Ctl::button(w, ID_A1, ""), Ctl::button(w, ID_A2, ""), Ctl::button(w, ID_A3, ""), Ctl::button(w, ID_A4, "")],
            status,
        });
        let v = match self.initial.as_str() {
            "services" => View::Services,
            "tasks" => View::Tasks,
            _ => View::Events,
        };
        self.set_view(w, v);
    }

    fn layout(&mut self, w: Win, client: Rect) {
        let Some(ui) = &self.ui else { return };
        let mut f = Flow::new(client, w.dpi(), 12, 8);
        let lh = f.line_h();
        for b in &ui.views {
            f.place_auto(b);
        }
        f.x += f.s(8);
        if self.view == View::Events {
            f.place_auto(&ui.log);
            f.place_auto(&ui.level);
        }
        let right: Vec<&Ctl> = [&ui.live, &ui.refresh, &ui.export].into_iter().chain(ui.admin.iter()).collect();
        let rw: i32 = right.iter().map(|c| c.preferred_width() + f.s(24) + f.gap).sum();
        let sw = (f.remaining() - rw).max(f.s(140));
        f.place_edit(&ui.search, sw);
        for c in right {
            f.place_auto(c);
        }
        f.newline();
        let actions_h = if self.view == View::Events { 0 } else { lh + f.gap };
        let detail_h = match self.view {
            View::Events => f.s(170),
            View::Services => f.s(60),
            View::Tasks => 0,
        };
        let list_h = client.h - f.y - detail_h - actions_h - lh - f.gap * 2 - f.s(12);
        f.place_fill(&ui.list.ctl(), list_h.max(f.s(80)));
        f.newline();
        if actions_h > 0 {
            for b in ui.actions.iter().filter(|b| !b.text().is_empty()) {
                if self.view == View::Tasks && b.0 == ui.actions[3].0 {
                    continue;
                }
                f.place_auto(b);
            }
            f.newline();
        }
        if detail_h > 0 {
            f.place_fill(&ui.detail, detail_h);
            f.newline();
        }
        f.place_fill(&ui.status, lh);
    }

    fn on_command(&mut self, w: Win, id: u16, code: u16) {
        match id {
            id if (ID_VIEW_BASE..ID_VIEW_BASE + 3).contains(&id) => self.set_view(w, [View::Events, View::Services, View::Tasks][(id - ID_VIEW_BASE) as usize]),
            ID_SEARCH if code == EN_CHANGE as u16 => self.fill(),
            ID_REFRESH => self.load(w),
            ID_LIVE => {
                self.set_live(w, !self.live);
                if self.live && self.view == View::Events {
                    self.load(w);
                }
            }
            ID_EXPORT => self.export(w),
            ID_LOG => {
                let items: Vec<Option<(u16, String)>> = LOGS.iter().enumerate().map(|(i, l)| Some((900 + i as u16, (*l).to_string()))).collect();
                let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
                if let Some(c) = tray::popup_menu(w.hwnd, &refs) {
                    self.log = (c - 900) as usize;
                    self.ui().log.set_text(&format!("{} ▾", LOGS[self.log]));
                    self.load(w);
                }
            }
            ID_LEVEL => {
                let opts = ["level-all", "level-errors", "level-warnings"];
                let items: Vec<Option<(u16, String)>> = opts.iter().enumerate().map(|(i, l)| Some((900 + i as u16, tr(l)))).collect();
                let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
                if let Some(c) = tray::popup_menu(w.hwnd, &refs) {
                    self.level = (c - 900) as u8;
                    self.ui().level.set_text(&format!("{} ▾", tr(opts[self.level as usize])));
                    self.fill();
                    let r = w.client_rect();
                    self.layout(w, r);
                }
            }
            ID_ADMIN => {
                let exe = lbf_win::process::current_exe().display().to_string();
                let arg = match self.view {
                    View::Services => "--services",
                    View::Tasks => "--tasks",
                    View::Events => "--events",
                };
                if lbf_win::process::shell_execute(Some(w.hwnd), "runas", &exe, &[arg.to_string()]).is_ok() {
                    w.close();
                }
            }
            ID_A1 | ID_A2 | ID_A3 | ID_A4 => self.action(w, (id - ID_A1) as usize),
            _ => {}
        }
    }

    fn on_notify(&mut self, _w: Win, nm: &NMHDR, lparam: LPARAM) -> Option<LRESULT> {
        if nm.idFrom != ID_LIST as usize {
            return None;
        }
        match nm.code {
            LVN_GETDISPINFOW => {
                ListView::fill_dispinfo(lparam, |r, c| self.cell(r, c));
                Some(LRESULT(0))
            }
            LVN_ITEMCHANGED => {
                if self.wanted.is_some() && self.selected().is_some() {
                    self.wanted = None;
                }
                self.show_detail();
                None
            }
            _ => None,
        }
    }

    fn on_timer(&mut self, w: Win, _id: usize) {
        // Services and tasks have no change feed: refresh quietly while Live is on (events use a subscription).
        if self.live && self.view != View::Events && !self.loading && !self.pending {
            self.load_with(w, true);
        }
    }

    fn on_close(&mut self, w: Win) -> bool {
        if self.exporting.is_none() {
            return true;
        }
        if !(self.ask)(w, &tr("confirm-close")) {
            return false;
        }
        // Wait until the unfinished file is gone (one message at most).
        if let Some(e) = self.exporting.take() {
            e.cancel.store(true, Ordering::Relaxed);
            let _ = e.worker.join();
        }
        true
    }

    fn on_app(&mut self, w: Win, msg: u32, _wparam: WPARAM, lparam: LPARAM) {
        let g = self.generation.load(Ordering::Relaxed);
        match msg {
            MSG_EVENTS => {
                // SAFETY: posted with (u64, Vec<Ev>, Option<Result<(), String>>).
                let (pg, batch, end) = unsafe { lbf_ui::post::take::<(u64, Vec<Ev>, Option<Result<(), String>>)>(lparam) };
                if pg != g || self.view != View::Events {
                    return;
                }
                if end.is_some() {
                    self.loading = false;
                    self.wanted = None;
                    self.early.clear();
                }
                self.append(batch);
                if let Some(Err(e)) = end {
                    self.status(&lines_ltr(e.trim()), TextColor::Bad);
                    dialogs::message(Some(w.hwnd), &error_text(&e), &tr("app-title"), Icon::Warning);
                }
            }
            MSG_SERVICES => {
                // SAFETY: posted with (u64, Result<Vec<Svc>, String>).
                let (pg, r) = unsafe { lbf_ui::post::take::<(u64, Result<Vec<Svc>, String>)>(lparam) };
                self.listed(w, pg, r, |a, l| a.services = l);
            }
            MSG_TASKS => {
                // SAFETY: posted with (u64, Result<Vec<Task>, String>).
                let (pg, r) = unsafe { lbf_ui::post::take::<(u64, Result<Vec<Task>, String>)>(lparam) };
                self.listed(w, pg, r, |a, l| a.tasks = l);
            }
            MSG_LIVE => {
                // SAFETY: posted with (u64, Vec<Ev>).
                let (lg, batch) = unsafe { lbf_ui::post::take::<(u64, Vec<Ev>)>(lparam) };
                if lg == self.live_gen.load(Ordering::Relaxed) && self.view == View::Events {
                    self.prepend(batch);
                }
            }
            MSG_LIVE_FAILED => {
                // SAFETY: posted with (u64, String).
                let (lg, e) = unsafe { lbf_ui::post::take::<(u64, String)>(lparam) };
                if lg == self.live_gen.load(Ordering::Relaxed) && self.view == View::Events {
                    // "Live" must not stay lit when nothing comes any more.
                    self.set_live(w, false);
                    self.status(&lines_ltr(e.trim()), TextColor::Bad);
                }
            }
            MSG_PROGRESS => {
                // SAFETY: posted with (usize, usize).
                let (done, total) = unsafe { lbf_ui::post::take::<(usize, usize)>(lparam) };
                let n = |n: usize| Arg::Str(lbf_i18n::count(n as u64));
                self.status(&tr_args("export-progress", &[("done", n(done)), ("total", n(total))]), TextColor::Muted);
            }
            MSG_EXPORTED => {
                // SAFETY: posted with Result<(PathBuf, usize), String>.
                let r = unsafe { lbf_ui::post::take::<Result<(std::path::PathBuf, usize), String>>(lparam) };
                self.exporting = None;
                self.ui().export.enable(true);
                match r {
                    Ok((p, n)) => {
                        let name = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
                        self.status(&tr_args("exported", &[("count", Arg::from(n)), ("name", Arg::from(lbf_i18n::ltr(&name)))]), TextColor::Ok);
                    }
                    Err(e) => {
                        self.show_count();
                        dialogs::message(Some(w.hwnd), &tr_args("export-failed", &[("msg", Arg::from(lines_ltr(e.trim())))]), &tr("app-title"), Icon::Warning);
                    }
                }
            }
            MSG_DONE => {
                // SAFETY: posted with Result<(), String>.
                let r = unsafe { lbf_ui::post::take::<Result<(), String>>(lparam) };
                if let Err(e) = &r {
                    self.show_count();
                    dialogs::message(Some(w.hwnd), &error_text(e), &tr("app-title"), Icon::Warning);
                }
                // After an error too: a restart may have stopped the service and not started it.
                if self.view != View::Events {
                    self.load(w);
                }
            }
            _ => {}
        }
    }
}

/// No test here changes a service or a task: `perform` is replaced by one that only remembers what it was asked.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct Parent;
    impl Handler for Parent {}

    /// An app with its controls in a window that is never shown, without anything loaded.
    fn app(view: &str) -> (App, Win) {
        let class = format!("LBF.Admin.Test.{:?}", std::thread::current().id());
        let w = window::create(WindowSpec { class, main: false, ..Default::default() }, Box::new(Parent)).unwrap();
        let mut a = new_app(view.into());
        a.on_create(w);
        // What the threads started by that find comes too late.
        a.generation.fetch_add(1, Ordering::Relaxed);
        (a.loading, a.pending) = (false, false);
        a.perform = |_| Ok(());
        a.ask = |_, _| true;
        (a, w)
    }

    fn svc(name: &str) -> Svc {
        Svc { name: name.into(), display: format!("The {name}"), state: 4, pid: 1, start: 2, binary: "x.exe".into() }
    }
    fn svcs(names: &[&str]) -> Result<Vec<Svc>, String> {
        Ok(names.iter().map(|n| svc(n)).collect())
    }
    fn ev(record: u64, time: u64, provider: &str) -> Ev {
        Ev { record, time, level: 4, provider: provider.into(), id: record as u16 }
    }
    fn new_list(a: &mut App, w: Win, l: Result<Vec<Svc>, String>) {
        let g = a.generation.load(Ordering::Relaxed);
        a.listed(w, g, l, |a, l| a.services = l);
    }
    fn name(a: &App) -> Option<String> {
        a.selected().map(|i| a.services[i].name.clone())
    }

    #[test]
    fn buttons_act_on_the_item_that_was_selected() {
        let (mut a, w) = app("services");
        new_list(&mut a, w, svcs(&["a", "b", "c", "d"]));
        a.ui().list.select_only(2);
        a.show_detail();
        // Services come and go: it is still the same one.
        new_list(&mut a, w, svcs(&["0", "a", "aa", "b", "c", "d"]));
        assert_eq!(name(&a).as_deref(), Some("c"));
        // It moves up and down with a filter.
        a.ui().search.set_text("the c");
        a.fill();
        assert_eq!((a.rows.len(), name(&a).as_deref()), (1, Some("c")));
        a.ui().search.set_text("");
        a.fill();
        assert_eq!(name(&a).as_deref(), Some("c"));
        // Filtered out or gone: nothing is selected, not its neighbour, and nothing happens.
        a.ui().search.set_text("the d");
        a.fill();
        assert_eq!((a.rows.len(), name(&a)), (1, None));
        assert_eq!(a.ui().detail.text(), "");
        assert_eq!(a.act(w, 1), None);
        a.ui().search.set_text("");
        a.fill();
        a.ui().list.select_only(1);
        new_list(&mut a, w, svcs(&["0", "b", "c"]));
        assert_eq!((name(&a), a.act(w, 0)), (None, None));
        // Only one row at a time can be selected.
        a.ui().list.select_all();
        assert!(a.ui().list.selected().len() <= 1);
        // A list that cannot be read is no empty one.
        a.ui().list.select_only(2);
        (a.loading, a.pending) = (false, true);
        new_list(&mut a, w, Err("no".into()));
        assert_eq!((a.services.len(), name(&a).as_deref(), a.pending), (3, Some("c"), false));
        // An answer to an older question is not used.
        let old = a.generation.load(Ordering::Relaxed) - 1;
        a.listed(w, old, svcs(&["x"]), |a, l| a.services = l);
        assert_eq!(a.services.len(), 3);
    }

    #[test]
    fn asks_before_it_stops_something() {
        static ASKED: Mutex<Vec<String>> = Mutex::new(vec![]);
        let (mut a, w) = app("services");
        new_list(&mut a, w, svcs(&["a", "b"]));
        a.ui().list.select_only(1);
        a.ask = |_, t| {
            ASKED.lock().unwrap().push(t.to_string());
            false
        };
        assert_eq!(a.act(w, 0), Some(Act::Start("b".into())));
        assert_eq!((a.act(w, 1), a.act(w, 2)), (None, None));
        assert_eq!(ASKED.lock().unwrap().len(), 2);
        a.ask = |_, _| true;
        assert_eq!((a.act(w, 1), a.act(w, 2)), (Some(Act::Stop("b".into())), Some(Act::Restart("b".into()))));

        let task = |n: &str| Task { name: n.into(), path: format!(r"\X\{n}"), folder: r"\X".into(), state: 3, last_run: 0.0, next_run: 0.0, last_result: 0 };
        let (mut a, w) = app("tasks");
        a.tasks = vec![task("a"), task("b")];
        a.fill();
        a.ui().list.select_only(1);
        assert_eq!(a.act(w, 0), Some(Act::EnableTask(r"\X\b".into(), true)));
        assert_eq!(a.act(w, 1), Some(Act::EnableTask(r"\X\b".into(), false)));
        assert_eq!(a.act(w, 2), Some(Act::RunTask(r"\X\b".into())));
        a.ask = |_, _| false;
        assert_eq!(a.act(w, 1), None);
    }

    #[test]
    fn live_events_are_neither_lost_nor_doubled() {
        let (mut a, _w) = app("events");
        let records = |a: &App| a.events.iter().map(|e| e.record).collect::<Vec<_>>();
        a.events.clear();
        a.loading = true;
        // Written while the log is read: Live brings it first, then it is in the log too.
        a.prepend(vec![ev(10, 100, "p"), ev(11, 101, "p")]);
        a.append(vec![ev(11, 101, "p"), ev(10, 100, "p"), ev(9, 99, "p")]);
        assert_eq!(records(&a), [11, 10, 9]);
        a.prepend(vec![ev(11, 101, "p"), ev(12, 102, "p")]);
        assert_eq!(records(&a), [12, 11, 10, 9]);
        a.append(vec![ev(8, 98, "p")]);
        a.early.clear();
        a.loading = false;
        // The selection stays on its event.
        a.ui().list.select_only(1);
        a.prepend(vec![ev(13, 103, "p"), ev(14, 104, "q")]);
        assert_eq!(a.selected_key(), Some(Key::Event(11, 101)));
        // The log was cleared and counts from 1 again.
        a.prepend(vec![ev(1, 200, "p")]);
        assert_eq!(records(&a), [1, 14, 13, 12, 11, 10, 9, 8]);
        // Read again: the event is selected again as soon as it comes.
        a.wanted = a.selected_key();
        a.events.clear();
        a.rows.clear();
        a.fill();
        a.append((12..20).rev().map(|i| ev(i, i + 90, "p")).collect());
        assert_eq!(a.selected_key(), None);
        a.append((5..12).rev().map(|i| ev(i, i + 90, "p")).collect());
        assert_eq!(a.selected_key(), Some(Key::Event(11, 101)));
    }

    #[test]
    fn a_very_long_log() {
        let (mut a, _w) = app("events");
        a.ui().search.set_text("source 7");
        let sources: Vec<Arc<str>> = (0..50).map(|i| format!("Some-Source {i}").into()).collect();
        let t = Instant::now();
        for part in 0..800u64 {
            let batch = (0..256).map(|i| {
                let n = 1_000_000 - part * 256 - i;
                Ev { record: n, time: n, level: (n % 6) as u8, provider: Arc::clone(&sources[n as usize % 50]), id: (n % 1000) as u16 }
            });
            a.append(batch.collect());
        }
        let loaded = t.elapsed();
        assert_eq!((a.events.len(), a.rows.len()), (MAX_EVENTS, MAX_EVENTS / 50));
        let t = Instant::now();
        a.ui().search.set_text("500");
        a.fill();
        assert_eq!(a.rows.len(), MAX_EVENTS / 1000);
        println!("{MAX_EVENTS} events in {loaded:?}, filtered again in {:?}", t.elapsed());
        assert!(loaded < Duration::from_secs(20) && t.elapsed() < Duration::from_secs(2));
        // One more at the top, one less at the end.
        a.prepend(vec![ev(2_000_000, 2_000_000, "p")]);
        assert_eq!((a.events.len(), a.events[0].record), (MAX_EVENTS, 2_000_000));
        // Whoever reads further down keeps the same rows in front of them; at the top the new ones appear.
        a.ui().search.set_text("");
        a.fill();
        let list = a.ui().list;
        list.ctl().set_rect(Rect::new(0, 0, 400, 300));
        let top = |a: &App| a.events[a.rows[list_message(list, LVM_GETTOPINDEX, 0, 0) as usize]].record;
        list.select_only(500);
        let before = top(&a);
        a.prepend((1..=3).map(|i| ev(2_000_000 + i, 2_000_000 + i, "p")).collect());
        assert_eq!(top(&a), before);
        list.select_only(0);
        a.prepend(vec![ev(3_000_000, 3_000_000, "p")]);
        assert_eq!(top(&a), 3_000_000);
    }

    /// Reads the log of this PC; writes to the folder for temporary files.
    #[test]
    fn export_and_close() {
        let (mut a, w) = app("events");
        let dir = std::env::temp_dir().join(format!("lbf-admin-{}-close", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut v = vec![];
        events::load("System", 200, &|| true, &mut |b| v.extend(b)).unwrap();
        let text = Messages::open("System").unwrap().get(&v[0]).unwrap();
        a.start_export(w, Data::Events("System".into(), v.clone()), dir.join("a.csv"));
        assert!(!a.ui().export.is_enabled(), "not twice at the same time");
        a.exporting.take().unwrap().worker.join().unwrap();
        let csv = std::fs::read_to_string(dir.join("a.csv")).unwrap();
        assert!(csv.contains(&text.replace('"', "\"\"")) && csv.contains(&event_cell(&v[199], 0)));
        // The window is closed in the middle: only if that is wanted, and without a half file.
        let many: Vec<Ev> = (0..500).flat_map(|_| v.clone()).collect();
        a.start_export(w, Data::Events("System".into(), many), dir.join("b.csv"));
        a.ask = |_, _| false;
        assert!(!a.on_close(w));
        a.ask = |_, _| true;
        let t = Instant::now();
        assert!(a.on_close(w) && t.elapsed() < Duration::from_secs(2));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dates() {
        assert_eq!(ole_date(0.0), "");
        assert_eq!(ole_date(46388.0), "2027-01-01 00:00");
        // 23:59:45 belongs to the day that ends, not to "24:00"; 12:00:59 is not 12:01.
        assert_eq!(ole_date(46387.0 + 86385.0 / 86400.0), "2026-12-31 23:59");
        assert_eq!(ole_date(46387.0 + 43259.0 / 86400.0), "2026-12-31 12:00");
        // Hours are exact although their fractions are not.
        for h in 0..24 {
            assert_eq!(ole_date(46387.0 + h as f64 / 24.0), format!("2026-12-31 {h:02}:00"));
        }
        assert_eq!(filetime(0), "");
        assert_eq!(filetime(u64::MAX), "", "damaged");
        assert_eq!(filetime(1).len(), 19);
    }

    #[test]
    fn unknown_is_not_taken_for_something_else() {
        assert_eq!((task_state(0), task_state(3)), ("unknown".to_string(), "task-ready".to_string()));
        assert_eq!(service_cell(&Svc { binary: String::new(), start: 3, ..svc("a") }, 3), "unknown");
        assert_eq!(service_cell(&svc("a"), 3), "start-auto");
    }

    #[test]
    fn administrator_rights_are_only_mentioned_when_they_help() {
        let e = events::load("Security", 1, &|| true, &mut |_| {});
        if !lbf_win::process::is_elevated() {
            assert!(is_denied(&e.unwrap_err()));
        }
        let gone = services::control("lbf no such service", Action::Start).unwrap_err();
        assert!(!is_denied(&gone) && !error_text(&gone).contains("needs-admin"));
    }
}
