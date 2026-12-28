// SPDX-License-Identifier: MIT
//! Admin window: Events / Services / Tasks views over virtual lists.

use crate::events::{self, Ev};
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
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Controls::{LVN_GETDISPINFOW, LVN_ITEMCHANGED};
use windows::Win32::UI::WindowsAndMessaging::EN_CHANGE;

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
    initial: String,
    /// Follow new events / refresh services and tasks every few seconds.
    live: bool,
    live_gen: Arc<AtomicU64>,
}

pub fn run(view: String) {
    let app = App {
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
        initial: view,
        live: false,
        live_gen: Arc::new(AtomicU64::new(0)),
    };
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
    let jdn = 2_415_019 + days;
    let mins = ((d - d.floor()) * 1440.0).round() as i64;
    let (h, m) = (mins / 60, mins % 60);
    if lbf_i18n::lang() == "fa" {
        let j = lbf_calendar::jdn_to_jalali(jdn);
        num(format!("{}/{:02}/{:02} {h:02}:{m:02}", j.year, j.month, j.day))
    } else {
        let g = lbf_calendar::jdn_to_gregorian(jdn);
        format!("{}-{:02}-{:02} {h:02}:{m:02}", g.year, g.month, g.day)
    }
}

fn filetime(ft: u64) -> String {
    if ft == 0 {
        return String::new();
    }
    // UTC FILETIME → local time via the system.
    let mut local = windows::Win32::Foundation::SYSTEMTIME::default();
    let f = windows::Win32::Foundation::FILETIME { dwLowDateTime: ft as u32, dwHighDateTime: (ft >> 32) as u32 };
    let mut st = windows::Win32::Foundation::SYSTEMTIME::default();
    // SAFETY: plain conversions.
    unsafe {
        let _ = windows::Win32::System::Time::FileTimeToSystemTime(&f, &mut st);
        let _ = windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime(None, &st, &mut local);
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
        4 => "task-running",
        _ => "task-ready",
    })
}

/// UTF-8 CSV with a BOM (so Excel reads Persian text correctly) and CRLF line ends.
pub fn csv(header: &[String], rows: &[Vec<String>]) -> String {
    let q = |s: &String| if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.clone() };
    let mut out = String::from("\u{feff}");
    for r in std::iter::once(header).chain(rows.iter().map(|r| r.as_slice())) {
        out += &r.iter().map(q).collect::<Vec<_>>().join(",");
        out += "\r\n";
    }
    out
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
        if !quiet {
            self.ui().status.set_text(&tr("loading"));
        }
        match self.view {
            View::Events => {
                self.events.clear();
                self.fill();
                let log = LOGS[self.log].to_string();
                let gen_ = Arc::clone(&self.generation);
                std::thread::spawn(move || {
                    let r = events::load(&log, MAX_EVENTS, &mut |batch| {
                        if gen_.load(Ordering::Relaxed) != g {
                            return false;
                        }
                        h.post(MSG_EVENTS, (g, batch, false));
                        true
                    });
                    match r {
                        Ok(_) => h.post(MSG_EVENTS, (g, Vec::<Ev>::new(), true)),
                        Err(e) => h.post(MSG_DONE, Err::<String, String>(e)),
                    };
                });
                if self.live {
                    let lg = self.live_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    let (live_gen, gen_, log) = (Arc::clone(&self.live_gen), Arc::clone(&self.generation), LOGS[self.log].to_string());
                    std::thread::spawn(move || {
                        let keep = || live_gen.load(Ordering::Relaxed) == lg && gen_.load(Ordering::Relaxed) == g;
                        let _ = events::follow(&log, &keep, &mut |batch| {
                            h.post(MSG_LIVE, (lg, batch));
                        });
                    });
                }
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

    /// Identity of the selected row that survives reloads and new rows.
    fn selected_key(&self) -> Option<String> {
        let i = self.selected()?;
        Some(match self.view {
            View::Events => self.events.get(i)?.record.to_string(),
            View::Services => self.services.get(i)?.name.clone(),
            View::Tasks => self.tasks.get(i)?.path.clone(),
        })
    }

    fn key_of(&self, i: usize) -> String {
        match self.view {
            View::Events => self.events[i].record.to_string(),
            View::Services => self.services[i].name.clone(),
            View::Tasks => self.tasks[i].path.clone(),
        }
    }

    fn fill(&mut self) {
        self.fill_keep(None);
    }

    /// Recomputes the visible rows; `key`/`old_row` re-select the previously selected item if it moved.
    fn fill_keep(&mut self, keep: Option<(String, i32)>) {
        let Some(ui) = &self.ui else { return };
        let q = lbf_text::fold(&ui.search.text());
        self.rows = match self.view {
            View::Events => self
                .events
                .iter()
                .enumerate()
                .filter(|(_, e)| match self.level {
                    1 => matches!(e.level, 1 | 2),
                    2 => matches!(e.level, 1..=3),
                    _ => true,
                })
                .filter(|(_, e)| q.is_empty() || lbf_text::fold(&e.provider).contains(&q) || e.id.to_string() == q)
                .map(|(i, _)| i)
                .collect(),
            View::Services => self
                .services
                .iter()
                .enumerate()
                .filter(|(_, s)| q.is_empty() || lbf_text::fold(&format!("{} {}", s.name, s.display)).contains(&q))
                .map(|(i, _)| i)
                .collect(),
            View::Tasks => self.tasks.iter().enumerate().filter(|(_, t)| q.is_empty() || lbf_text::fold(&t.path).contains(&q)).map(|(i, _)| i).collect(),
        };
        ui.list.set_item_count(self.rows.len());
        if let Some((key, old)) = keep
            && let Some(r) = self.rows.iter().position(|&i| self.key_of(i) == key)
            && r as i32 != old
        {
            ui.list.select_only(r as i32);
        }
        let total = match self.view {
            View::Events => self.events.len(),
            View::Services => self.services.len(),
            View::Tasks => self.tasks.len(),
        };
        let mut s = tr_args("shown", &[("shown", Arg::Str(num(self.rows.len()))), ("total", Arg::Str(num(total)))]);
        if self.loading {
            s = format!("{s} · {}", tr("loading"));
        }
        ui.status.set_text(&s);
        ui.status.set_color(Some(TextColor::Muted));
    }

    fn cell(&self, row: usize, col: i32) -> String {
        let Some(&i) = self.rows.get(row) else { return String::new() };
        match self.view {
            View::Events => {
                let e = &self.events[i];
                match col {
                    0 => filetime(e.time),
                    1 => level_text(e.level),
                    2 => e.provider.clone(),
                    3 => num(e.id),
                    _ => String::new(),
                }
            }
            View::Services => {
                let s = &self.services[i];
                match col {
                    0 => s.display.clone(),
                    1 => s.name.clone(),
                    2 => state_text(s.state),
                    3 => start_text(s.start),
                    4 => {
                        if s.pid > 0 {
                            num(s.pid)
                        } else {
                            String::new()
                        }
                    }
                    _ => String::new(),
                }
            }
            View::Tasks => {
                let t = &self.tasks[i];
                match col {
                    0 => t.name.clone(),
                    1 => t.folder.clone(),
                    2 => task_state(t.state),
                    3 => ole_date(t.last_run),
                    4 => ole_date(t.next_run),
                    5 => {
                        if t.last_run > 1.0 {
                            format!("0x{:X}", t.last_result)
                        } else {
                            String::new()
                        }
                    }
                    _ => String::new(),
                }
            }
        }
    }

    fn set_view(&mut self, w: Win, v: View) {
        self.view = v;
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
        let (name, cols) = match self.view {
            View::Events => (format!("{}.csv", LOGS[self.log]), vec!["col-time", "col-level", "col-source", "col-id", "col-message"]),
            View::Services => ("services.csv".to_string(), vec!["col-display", "col-name", "col-status", "col-startup", "col-pid", "col-binary"]),
            View::Tasks => ("tasks.csv".to_string(), vec!["col-task", "col-folder", "col-status", "col-last", "col-next", "col-result"]),
        };
        let fname = tr("csv-files");
        let filter: [dialogs::Filter; 1] = [(fname.as_str(), "*.csv")];
        let Some(dst) = dialogs::save_file(Some(w.hwnd), &tr("export"), &name, &filter, "csv") else { return };
        let header: Vec<String> = cols.iter().map(|c| tr(c)).collect();
        let shown = cols.len() as i32 - if self.view == View::Tasks { 0 } else { 1 };
        let rows: Vec<Vec<String>> = (0..self.rows.len()).map(|r| (0..shown).map(|c| self.cell(r, c)).collect()).collect();
        // Messages are looked up on the worker thread (they are the slow part).
        let extra: Vec<Option<(u64, String)>> = self
            .rows
            .iter()
            .map(|&i| match self.view {
                View::Events => Some((self.events[i].record, self.events[i].provider.clone())),
                _ => None,
            })
            .collect();
        let binaries: Vec<String> =
            self.rows.iter().map(|&i| if self.view == View::Services { self.services[i].binary.clone() } else { String::new() }).collect();
        let (view, log, h) = (self.view, LOGS[self.log].to_string(), w.handle());
        self.ui().status.set_text(&tr("exporting"));
        std::thread::spawn(move || {
            let mut full = Vec::with_capacity(rows.len());
            for (i, mut row) in rows.into_iter().enumerate() {
                match view {
                    View::Events => {
                        if let Some(Some((rec, prov))) = extra.get(i) {
                            row.push(events::message(&log, *rec, prov));
                        }
                    }
                    View::Services => row.push(binaries[i].clone()),
                    View::Tasks => {}
                }
                full.push(row);
            }
            let n = full.len();
            let out = csv(&header, &full);
            let tmp = dst.with_extension("csv.lbfpart");
            let r = std::fs::write(&tmp, out).and_then(|_| std::fs::rename(&tmp, &dst)).map(|_| (dst, n)).map_err(|e| e.to_string());
            h.post(MSG_EXPORTED, r);
        });
    }

    fn selected(&self) -> Option<usize> {
        self.ui.as_ref()?.list.selected().first().and_then(|r| self.rows.get(*r as usize).copied())
    }

    fn show_detail(&self) {
        let Some(i) = self.selected() else { return };
        let ui = self.ui();
        match self.view {
            View::Events => {
                let e = &self.events[i];
                let msg = events::message(LOGS[self.log], e.record, &e.provider);
                ui.detail.set_text(&format!(
                    "{}  ·  {}  ·  {} {}\r\n\r\n{}",
                    filetime(e.time),
                    level_text(e.level),
                    e.provider,
                    e.id,
                    msg.replace('\n', "\r\n")
                ));
            }
            View::Services => {
                let s = &self.services[i];
                ui.detail.set_text(&format!("{}\r\n{}", s.display, s.binary));
            }
            View::Tasks => {}
        }
    }

    fn action(&mut self, w: Win, k: usize) {
        let Some(i) = self.selected() else { return };
        let h = w.handle();
        match self.view {
            View::Services => {
                let name = self.services[i].name.clone();
                if k == 3 {
                    let opts = [(2u32, "start-auto"), (3, "start-manual"), (4, "start-disabled")];
                    let items: Vec<Option<(u16, String)>> = opts.iter().map(|(v, l)| Some((900 + *v as u16, tr(l)))).collect();
                    let refs: Vec<tray::MenuItem> = items.iter().map(|i| i.as_ref().map(|(id, s)| (*id, s.as_str()))).collect();
                    if let Some(c) = tray::popup_menu(w.hwnd, &refs) {
                        let r = services::set_start(&name, (c - 900) as u32);
                        h.post(MSG_DONE, r.map(|_| tr("changed")));
                    }
                    return;
                }
                let a = [Action::Start, Action::Stop, Action::Restart][k];
                self.ui().status.set_text(&tr("working"));
                std::thread::spawn(move || {
                    h.post(MSG_DONE, services::control(&name, a).map(|_| tr("changed")));
                });
            }
            View::Tasks => {
                let path = self.tasks[i].path.clone();
                let r = match k {
                    0 => tasks::set_enabled(&path, true),
                    1 => tasks::set_enabled(&path, false),
                    _ => tasks::run(&path),
                };
                h.post(MSG_DONE, r.map(|_| tr("changed")));
            }
            View::Events => {}
        }
    }
}

impl Handler for App {
    fn on_create(&mut self, w: Win) {
        let search = Ctl::edit(w, ID_SEARCH, "", EditOpts::default());
        search.set_cue(&tr("search-cue"));
        let detail = Ctl::edit(w, ID_DETAIL, "", EditOpts { multiline: true, readonly: true, mono: false });
        let status = Ctl::label(w, ID_STATUS, "");
        self.ui = Some(Ui {
            views: ["view-events", "view-services", "view-tasks"].iter().enumerate().map(|(i, k)| Ctl::button(w, ID_VIEW_BASE + i as u16, &tr(k))).collect(),
            search,
            log: Ctl::button(w, ID_LOG, &format!("{} ▾", LOGS[0])),
            level: Ctl::button(w, ID_LEVEL, &format!("{} ▾", tr("level-all"))),
            refresh: Ctl::button(w, ID_REFRESH, &tr("refresh")),
            live: Ctl::button(w, ID_LIVE, &tr("live")),
            export: Ctl::button(w, ID_EXPORT, &tr("export")),
            admin: (!lbf_win::process::is_elevated()).then(|| Ctl::button(w, ID_ADMIN, &tr("run-as-admin"))),
            list: ListView::create_virtual(w, ID_LIST),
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
                self.live = !self.live;
                self.ui().live.set_font_kind(w.dpi(), if self.live { lbf_ui::font::FontKind::Bold } else { lbf_ui::font::FontKind::Normal });
                self.ui().live.set_text(&tr(if self.live { "live-on" } else { "live" }));
                if self.live {
                    w.set_timer(TIMER_LIVE, 3000);
                    if self.view == View::Events {
                        self.load(w);
                    }
                } else {
                    w.kill_timer(TIMER_LIVE);
                    self.live_gen.fetch_add(1, Ordering::Relaxed);
                }
                let r = w.client_rect();
                self.layout(w, r);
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
                self.show_detail();
                None
            }
            _ => None,
        }
    }

    fn on_timer(&mut self, w: Win, _id: usize) {
        // Services and tasks have no change feed: refresh quietly while Live is on (events use a subscription).
        if self.live && self.view != View::Events && !self.loading {
            self.load_with(w, true);
        }
    }

    fn on_app(&mut self, w: Win, msg: u32, _wparam: WPARAM, lparam: LPARAM) {
        let g = self.generation.load(Ordering::Relaxed);
        match msg {
            MSG_EVENTS => {
                // SAFETY: posted with (u64, Vec<Ev>, bool).
                let (pg, batch, done) = unsafe { lbf_ui::post::take::<(u64, Vec<Ev>, bool)>(lparam) };
                if pg == g && self.view == View::Events {
                    self.events.extend(batch);
                    if done {
                        self.loading = false;
                    }
                    self.fill();
                }
            }
            MSG_SERVICES => {
                // SAFETY: posted with (u64, Result<Vec<Svc>, String>).
                let (pg, r) = unsafe { lbf_ui::post::take::<(u64, Result<Vec<Svc>, String>)>(lparam) };
                if pg == g {
                    let keep = self.selected_key().zip(self.ui().list.selected().first().copied());
                    self.loading = false;
                    self.services = r.unwrap_or_default();
                    self.fill_keep(keep);
                }
            }
            MSG_TASKS => {
                // SAFETY: posted with (u64, Result<Vec<Task>, String>).
                let (pg, r) = unsafe { lbf_ui::post::take::<(u64, Result<Vec<Task>, String>)>(lparam) };
                if pg == g {
                    let keep = self.selected_key().zip(self.ui().list.selected().first().copied());
                    self.loading = false;
                    self.tasks = r.unwrap_or_default();
                    self.fill_keep(keep);
                }
            }
            MSG_LIVE => {
                // SAFETY: posted with (u64, Vec<Ev>).
                let (lg, batch) = unsafe { lbf_ui::post::take::<(u64, Vec<Ev>)>(lparam) };
                if lg == self.live_gen.load(Ordering::Relaxed) && self.view == View::Events {
                    let newest = self.events.first().map(|e| e.record).unwrap_or(0);
                    let mut new: Vec<Ev> = batch.into_iter().filter(|e| e.record > newest).rev().collect();
                    if !new.is_empty() {
                        let keep = self.selected_key().zip(self.ui().list.selected().first().copied());
                        new.extend(std::mem::take(&mut self.events));
                        new.truncate(MAX_EVENTS);
                        self.events = new;
                        self.fill_keep(keep);
                    }
                }
            }
            MSG_EXPORTED => {
                // SAFETY: posted with Result<(PathBuf, usize), String>.
                let r = unsafe { lbf_ui::post::take::<Result<(std::path::PathBuf, usize), String>>(lparam) };
                let ui = self.ui();
                match r {
                    Ok((p, n)) => {
                        ui.status.set_text(&tr_args(
                            "exported",
                            &[("count", Arg::Str(num(n))), ("name", Arg::from(p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()))],
                        ));
                        ui.status.set_color(Some(TextColor::Ok));
                    }
                    Err(e) => dialogs::message(Some(w.hwnd), &e, &tr("app-title"), Icon::Warning),
                }
            }
            MSG_DONE => {
                // SAFETY: posted with Result<String, String>.
                let r = unsafe { lbf_ui::post::take::<Result<String, String>>(lparam) };
                match r {
                    Ok(_) => {
                        if self.view != View::Events {
                            self.load(w);
                        }
                    }
                    Err(e) => {
                        self.loading = false;
                        let hint = if lbf_win::process::is_elevated() { String::new() } else { format!("\n\n{}", tr("needs-admin")) };
                        dialogs::message(Some(w.hwnd), &format!("{e}{hint}"), &tr("app-title"), Icon::Warning);
                        self.fill();
                    }
                }
            }
            _ => {}
        }
    }
}
