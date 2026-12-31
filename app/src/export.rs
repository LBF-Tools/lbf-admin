// SPDX-License-Identifier: MIT
//! Rows as a CSV file: UTF-8 with a BOM (so that Excel reads Persian correctly), CRLF line ends. The file gets its name
//! only when it is complete.

use crate::events::{Ev, Messages};
use crate::gui::{event_cell, service_cell, task_cell};
use crate::tasks::Task;
use lbf_i18n::tr;
use lbf_win::services::Svc;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub enum Data {
    /// Name of the log and the events.
    Events(String, Vec<Ev>),
    Services(Vec<Svc>),
    Tasks(Vec<Task>),
}

/// One line. Texts in events come from anybody: one that a spreadsheet would take for a formula gets an apostrophe.
fn line(cells: impl Iterator<Item = String>) -> String {
    let cell = |s: String| {
        let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s };
        if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
    };
    let mut l = cells.map(cell).collect::<Vec<_>>().join(",");
    l += "\r\n";
    l
}

fn message_of(e: std::io::Error) -> String {
    match e.raw_os_error() {
        Some(c) => windows::core::Error::from(windows::Win32::Foundation::WIN32_ERROR(c as u32).to_hresult()).message(),
        None => e.to_string(),
    }
}

/// Writes `data` to `dst` and returns the number of rows. Until then `dst` stays as it was; after an error or `cancel`
/// nothing is left behind.
pub fn write(dst: &Path, data: &Data, cancel: &AtomicBool, progress: &mut dyn FnMut(usize, usize)) -> Result<usize, String> {
    let mut part = dst.as_os_str().to_os_string();
    part.push(".lbfpart");
    let part = Path::new(&part);
    let r = fill(part, data, cancel, progress).and_then(|n| std::fs::rename(part, dst).map(|_| n).map_err(message_of));
    if r.is_err() {
        let _ = std::fs::remove_file(part);
    }
    r
}

fn fill(part: &Path, data: &Data, cancel: &AtomicBool, progress: &mut dyn FnMut(usize, usize)) -> Result<usize, String> {
    let mut messages = match data {
        Data::Events(log, _) => Some(Messages::open(log)?),
        _ => None,
    };
    let (cols, total): (&[&str], usize) = match data {
        Data::Events(_, v) => (&["col-time", "col-level", "col-source", "col-id", "col-message"], v.len()),
        Data::Services(v) => (&["col-display", "col-name", "col-status", "col-startup", "col-pid", "col-binary"], v.len()),
        Data::Tasks(v) => (&["col-task", "col-folder", "col-status", "col-last", "col-next", "col-result"], v.len()),
    };
    let mut f = std::io::BufWriter::new(std::fs::File::create(part).map_err(message_of)?);
    let mut put = |s: &str| f.write_all(s.as_bytes()).map_err(message_of);
    put("\u{feff}")?;
    put(&line(cols.iter().map(|c| tr(c))))?;
    let mut last = Instant::now();
    for i in 0..total {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr("cancelled"));
        }
        if last.elapsed() > Duration::from_millis(500) {
            progress(i, total);
            last = Instant::now();
        }
        put(&match data {
            Data::Events(_, v) => {
                let text = messages.as_mut().and_then(|m| m.get(&v[i])).unwrap_or_else(|| tr("event-gone"));
                line((0..4).map(|c| event_cell(&v[i], c)).chain([text]))
            }
            Data::Services(v) => line((0..6).map(|c| service_cell(&v[i], c))),
            Data::Tasks(v) => line((0..6).map(|c| task_cell(&v[i], c))),
        })?;
    }
    let f = f.into_inner().map_err(|e| message_of(e.into_error()))?;
    f.sync_all().map_err(message_of)?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("lbf-admin-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn svc(name: &str) -> Svc {
        Svc { name: name.into(), display: name.into(), state: 1, pid: 0, start: 3, binary: "x.exe".into() }
    }

    fn cells(v: &[&str]) -> String {
        line(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn quotes_and_formulas() {
        assert_eq!(cells(&["x, y", "say \"hi\"\nnow", ""]), "\"x, y\",\"say \"\"hi\"\"\nnow\",\r\n");
        assert_eq!(cells(&["سلام", "a;b"]), "سلام,a;b\r\n");
        assert_eq!(cells(&["=1+1", "@x", "-2", "+3", "\tq", "a=b"]), "'=1+1,'@x,'-2,'+3,'\tq,a=b\r\n");
        assert_eq!(cells(&["=HYPERLINK(\"http://x\",\"y\")"]), "\"'=HYPERLINK(\"\"http://x\"\",\"\"y\"\")\"\r\n");
    }

    #[test]
    fn a_file_is_complete_or_not_there() {
        let d = dir("export");
        let dst = d.join("list.csv");
        let data = Data::Services(vec![svc("a"), svc("b")]);
        let go = AtomicBool::new(false);
        std::fs::write(&dst, "old").unwrap();
        // Cancelled: the old file stays, and nothing else.
        assert!(write(&dst, &data, &AtomicBool::new(true), &mut |_, _| {}).is_err());
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "old");
        // Open in another program that does not share it.
        use std::os::windows::fs::OpenOptionsExt;
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&dst).unwrap();
        let e = write(&dst, &data, &go, &mut |_, _| {}).unwrap_err();
        assert!(!e.contains("os error"), "{e}");
        drop(held);
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "old");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1, "no half file");
        assert_eq!(write(&dst, &data, &go, &mut |_, _| {}).unwrap(), 2);
        let text = std::fs::read_to_string(&dst).unwrap();
        assert!(text.starts_with('\u{feff}') && text.lines().count() == 3 && text.ends_with("x.exe\r\n"));
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(d).unwrap();
    }
}
