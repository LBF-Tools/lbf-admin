// SPDX-License-Identifier: MIT
//! The Task Scheduler tree: list, enable/disable, run now.

use windows::Win32::Foundation::VARIANT_BOOL;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::BSTR;

#[derive(Debug, Clone)]
pub struct Task {
    pub name: String,
    pub path: String,
    pub folder: String,
    /// TASK_STATE: 1 disabled, 2 queued, 3 ready, 4 running, 0 unknown.
    pub state: i32,
    /// OLE automation dates in local time (0 = never).
    pub last_run: f64,
    pub next_run: f64,
    pub last_result: i32,
}

fn service() -> Result<ITaskService, String> {
    // SAFETY: COM activation on an initialized thread.
    unsafe {
        let s: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER).map_err(|e| e.message())?;
        let v = VARIANT::default();
        s.Connect(&v, &v, &v, &v).map_err(|e| e.message())?;
        Ok(s)
    }
}

pub fn list() -> Result<Vec<Task>, String> {
    let svc = service()?;
    let mut out = Vec::new();
    // SAFETY: COM calls on valid interfaces.
    unsafe {
        let root = svc.GetFolder(&BSTR::from("\\")).map_err(|e| e.message())?;
        let mut folders = vec![root];
        while let Some(f) = folders.pop() {
            let fpath = f.Path().map(|p| p.display().to_string()).unwrap_or_default();
            if let Ok(subs) = f.GetFolders(0) {
                for i in 1..=subs.Count().unwrap_or(0) {
                    if let Ok(s) = subs.get_Item(&VARIANT::from(i)) {
                        folders.push(s);
                    }
                }
            }
            let Ok(tasks) = f.GetTasks(TASK_ENUM_HIDDEN.0) else { continue };
            for i in 1..=tasks.Count().unwrap_or(0) {
                let Ok(t) = tasks.get_Item(&VARIANT::from(i)) else { continue };
                let last_result = t.LastTaskResult().unwrap_or(0);
                out.push(Task {
                    name: t.Name().map(|n| n.display().to_string()).unwrap_or_default(),
                    path: t.Path().map(|n| n.display().to_string()).unwrap_or_default(),
                    folder: fpath.clone(),
                    state: t.State().map(|s| s.0).unwrap_or(0),
                    last_run: last_run(t.LastRunTime().unwrap_or(0.0), last_result),
                    next_run: t.NextRunTime().unwrap_or(0.0),
                    last_result,
                });
            }
        }
    }
    out.sort_by_key(|a| a.path.to_lowercase());
    Ok(out)
}

/// Windows gives tasks that never ran a date in 1999.
fn last_run(date: f64, result: i32) -> f64 {
    const HAS_NOT_RUN: i32 = 0x41303;
    const YEAR_2000: f64 = 36526.0;
    if result == HAS_NOT_RUN && date < YEAR_2000 { 0.0 } else { date }
}

fn task(path: &str) -> Result<IRegisteredTask, String> {
    let svc = service()?;
    let (folder, name) = path.rsplit_once('\\').unwrap_or(("", path));
    // SAFETY: COM calls on valid interfaces.
    unsafe {
        let f = svc.GetFolder(&BSTR::from(if folder.is_empty() { "\\" } else { folder })).map_err(|e| e.message())?;
        f.GetTask(&BSTR::from(name)).map_err(|e| e.message())
    }
}

pub fn set_enabled(path: &str, on: bool) -> Result<(), String> {
    // SAFETY: COM call on a valid interface.
    unsafe { task(path)?.SetEnabled(VARIANT_BOOL::from(on)).map_err(|e| e.message()) }
}

pub fn run(path: &str) -> Result<(), String> {
    // SAFETY: COM call on a valid interface.
    unsafe { task(path)?.Run(&VARIANT::default()).map(|_| ()).map_err(|e| e.message()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_run_is_no_date() {
        assert_eq!(last_run(36494.0, 0x41303), 0.0);
        assert_eq!(last_run(46387.5, 0x41303), 46387.5);
        assert_eq!(last_run(46387.5, 0), 46387.5);
        // Only reads the tasks of this PC.
        let _com = lbf_win::com::ComGuard::sta();
        assert!(list().unwrap().iter().all(|t| t.last_run == 0.0 || t.last_run > 36526.0));
    }
}
