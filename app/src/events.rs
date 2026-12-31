// SPDX-License-Identifier: MIT
//! Windows event logs through the modern EvtQuery API, newest first.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use windows::Win32::Foundation::{
    ERROR_EVT_MAX_INSERTS_REACHED, ERROR_EVT_UNRESOLVED_PARAMETER_INSERT, ERROR_EVT_UNRESOLVED_VALUE_INSERT, ERROR_INVALID_OPERATION, ERROR_NO_MORE_ITEMS,
    ERROR_TIMEOUT, WIN32_ERROR,
};
use windows::Win32::System::EventLog::*;
use windows::core::PCWSTR;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ev {
    pub record: u64,
    /// FILETIME ticks (UTC).
    pub time: u64,
    /// 1 critical, 2 error, 3 warning, 4/0 information, 5 verbose.
    pub level: u8,
    /// Shared between the events: a log has few sources and many events.
    pub provider: Arc<str>,
    pub id: u16,
}

struct H(EVT_HANDLE);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: our handle.
            unsafe {
                let _ = EvtClose(self.0);
            }
        }
    }
}

fn is(e: &windows::core::Error, code: WIN32_ERROR) -> bool {
    e.code() == code.to_hresult()
}

/// Reads the fixed fields of events.
struct Renderer {
    ctx: H,
    buf: Vec<u8>,
    providers: HashSet<Arc<str>>,
}

impl Renderer {
    fn new() -> Result<Renderer, String> {
        // SAFETY: plain creation; the handle is closed by H.
        let ctx = H(unsafe { EvtCreateRenderContext(None, EvtRenderContextSystem.0) }.map_err(|e| e.message())?);
        Ok(Renderer { ctx, buf: vec![0u8; 4096], providers: HashSet::new() })
    }

    fn event(&mut self, ev: &H) -> Option<Ev> {
        let (mut used, mut count) = (0u32, 0u32);
        let buf = &mut self.buf;
        // SAFETY: two-call rendering into our buffer; values point into the buffer.
        unsafe {
            if EvtRender(Some(self.ctx.0), ev.0, EvtRenderEventValues.0, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut count).is_err() {
                buf.resize(used as usize + 64, 0);
                EvtRender(Some(self.ctx.0), ev.0, EvtRenderEventValues.0, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut count).ok()?;
            }
            let v = std::slice::from_raw_parts(buf.as_ptr() as *const EVT_VARIANT, count as usize);
            let get = |i: usize| v.get(i).filter(|x| x.Type != 0);
            let name = get(0).map(|x| x.Anonymous.StringVal.to_string().unwrap_or_default()).unwrap_or_default();
            let provider = match self.providers.get(name.as_str()) {
                Some(p) => Arc::clone(p),
                None => {
                    let p: Arc<str> = name.into();
                    self.providers.insert(Arc::clone(&p));
                    p
                }
            };
            Some(Ev {
                provider,
                id: get(2).map(|x| x.Anonymous.UInt16Val).unwrap_or(0),
                level: get(4).map(|x| x.Anonymous.ByteVal).unwrap_or(0),
                time: get(8).map(|x| x.Anonymous.FileTimeVal).unwrap_or(0),
                record: get(9).map(|x| x.Anonymous.UInt64Val).unwrap_or(0),
            })
        }
    }
}

/// All events of `log`, newest first.
fn query(log: &str) -> Result<H, String> {
    let wlog = lbf_win::wide(log);
    // Tests read saved logs.
    let kind = if cfg!(test) && log.ends_with(".evtx") { EvtQueryFilePath.0 } else { EvtQueryChannelPath.0 };
    // SAFETY: valid strings; the handle is closed by H.
    unsafe { EvtQuery(None, PCWSTR(wlog.as_ptr()), windows::core::w!("*"), kind | EvtQueryReverseDirection.0) }.map(H).map_err(|e| e.message())
}

/// The next events of a query; an empty list at the end.
fn next(q: &H, handles: &mut [isize], keep_going: &dyn Fn() -> bool) -> Result<Vec<H>, String> {
    loop {
        let mut got = 0u32;
        // SAFETY: the buffer takes as many handles as it is long; every one is closed by H.
        match unsafe { EvtNext(q.0, handles, 1000, 0, &mut got) } {
            Ok(()) => return Ok(handles[..got as usize].iter().map(|h| H(EVT_HANDLE(*h))).collect()),
            Err(e) if is(&e, ERROR_NO_MORE_ITEMS) => return Ok(vec![]),
            // A subscription says this when it has nothing new.
            Err(e) if is(&e, ERROR_INVALID_OPERATION) => return Ok(vec![]),
            // A busy PC: that is not the end of the log.
            Err(e) if is(&e, ERROR_TIMEOUT) && keep_going() => {}
            Err(e) if is(&e, ERROR_TIMEOUT) => return Ok(vec![]),
            Err(e) => return Err(e.message()),
        }
    }
}

/// Reads up to `max` events, newest first, calling `chunk` with batches as they arrive, until it returns false.
pub fn load(log: &str, max: usize, keep_going: &dyn Fn() -> bool, chunk: &mut dyn FnMut(Vec<Ev>)) -> Result<usize, String> {
    let q = query(log)?;
    let mut r = Renderer::new()?;
    let mut total = 0;
    let mut handles = [0isize; 256];
    while total < max && keep_going() {
        let events = next(&q, &mut handles, keep_going)?;
        if events.is_empty() {
            break;
        }
        let mut batch: Vec<Ev> = events.iter().filter_map(|h| r.event(h)).collect();
        batch.truncate(max - total);
        total += batch.len();
        chunk(batch);
    }
    Ok(total)
}

/// Finds the messages of events in one log. Keeps what is slow to open, so that many can be read in a row.
pub struct Messages {
    log: String,
    q: H,
    r: Renderer,
    providers: HashMap<Arc<str>, Option<H>>,
}

impl Messages {
    pub fn open(log: &str) -> Result<Messages, String> {
        Ok(Messages { log: log.to_string(), q: query(log)?, r: Renderer::new()?, providers: HashMap::new() })
    }

    /// The formatted message of an event, or its XML if its source has no text for it. `None`: it is not in the log any more.
    pub fn get(&mut self, e: &Ev) -> Option<String> {
        let ev = self.find(e)?;
        let pm = self.providers.entry(Arc::clone(&e.provider)).or_insert_with(|| {
            let name = lbf_win::wide(&e.provider);
            // SAFETY: valid string; the handle is closed by H.
            unsafe { EvtOpenPublisherMetadata(None, PCWSTR(name.as_ptr()), PCWSTR::null(), 0, 0) }.ok().map(H)
        });
        pm.as_ref().and_then(|pm| format_message(pm, &ev)).or_else(|| xml(&ev))
    }

    /// Goes straight to the record: a search through a long log takes too long for every single event.
    fn find(&mut self, e: &Ev) -> Option<H> {
        let mark = lbf_win::wide(&format!("<BookmarkList><Bookmark Channel='{}' RecordId='{}' IsCurrent='true'/></BookmarkList>", self.log, e.record));
        // SAFETY: valid strings and handles; the bookmark is closed by H.
        unsafe {
            let mark = H(EvtCreateBookmark(PCWSTR(mark.as_ptr())).ok()?);
            EvtSeek(self.q.0, 0, Some(mark.0), None, (EvtSeekRelativeToBookmark.0 | EvtSeekStrict.0) as _).ok()?;
        }
        let ev = next(&self.q, &mut [0isize; 1], &|| true).ok()?.pop()?;
        // After a log was cleared the numbers can start again: the same number is then another event.
        let found = self.r.event(&ev)?;
        (found.record == e.record && found.time == e.time).then_some(ev)
    }
}

fn format_message(pm: &H, ev: &H) -> Option<String> {
    // A message with a parameter that cannot be filled in is still a message.
    let usable = |e: &windows::core::Error| {
        [ERROR_EVT_UNRESOLVED_VALUE_INSERT, ERROR_EVT_UNRESOLVED_PARAMETER_INSERT, ERROR_EVT_MAX_INSERTS_REACHED].iter().any(|c| is(e, *c))
    };
    let mut used = 0u32;
    // SAFETY: the buffer has the size the first call asked for.
    unsafe {
        let _ = EvtFormatMessage(Some(pm.0), Some(ev.0), 0, None, EvtFormatMessageEvent.0, None, &mut used);
        if used == 0 {
            return None;
        }
        let mut b = vec![0u16; used as usize];
        let r = EvtFormatMessage(Some(pm.0), Some(ev.0), 0, None, EvtFormatMessageEvent.0, Some(&mut b), &mut used);
        let s = lbf_win::from_wide(&b).trim().to_string();
        (r.is_ok() || r.is_err_and(|e| usable(&e))).then_some(s).filter(|s| !s.is_empty())
    }
}

fn xml(ev: &H) -> Option<String> {
    let (mut used, mut count) = (0u32, 0u32);
    // SAFETY: the buffer has the size (in bytes) the first call asked for.
    unsafe {
        let _ = EvtRender(None, ev.0, EvtRenderEventXml.0, 0, None, &mut used, &mut count);
        let mut b = vec![0u16; used as usize / 2 + 1];
        EvtRender(None, ev.0, EvtRenderEventXml.0, (b.len() * 2) as u32, Some(b.as_mut_ptr() as *mut _), &mut used, &mut count).ok()?;
        Some(lbf_win::from_wide(&b).replace("><", ">\r\n<"))
    }
}

/// Follows `log` for new events until `keep_going` returns false, handing each batch (oldest first) to `on_batch`.
/// `ready` is called as soon as no new event can be missed any more.
pub fn follow(log: &str, ready: impl FnOnce(), keep_going: &dyn Fn() -> bool, on_batch: &mut dyn FnMut(Vec<Ev>)) -> Result<(), String> {
    follow_from(EvtSubscribeToFutureEvents, log, ready, keep_going, on_batch)
}

fn follow_from(
    start: EVT_SUBSCRIBE_FLAGS,
    log: &str,
    ready: impl FnOnce(),
    keep_going: &dyn Fn() -> bool,
    on_batch: &mut dyn FnMut(Vec<Ev>),
) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let wlog = lbf_win::wide(log);
    // SAFETY: the signal event and Evt handles are closed on every path; buffers are local.
    unsafe {
        let signal = CreateEventW(None, false, false, PCWSTR::null()).map_err(|e| e.message())?;
        let r = (|| -> Result<(), String> {
            let sub = H(EvtSubscribe(None, Some(signal), PCWSTR(wlog.as_ptr()), windows::core::w!("*"), None, None, None, start.0).map_err(|e| e.message())?);
            let mut r = Renderer::new()?;
            ready();
            let mut handles = [0isize; 64];
            while keep_going() {
                loop {
                    let events = next(&sub, &mut handles, keep_going)?;
                    if events.is_empty() {
                        break;
                    }
                    let batch: Vec<Ev> = events.iter().filter_map(|h| r.event(h)).collect();
                    if !batch.is_empty() {
                        on_batch(batch);
                    }
                }
                // The signal comes only after everything was fetched, so fetch first. Looking twice a second without it
                // costs next to nothing, and is how this notices that it should stop.
                WaitForSingleObject(signal, 500);
            }
            Ok(())
        })();
        let _ = CloseHandle(signal);
        r
    }
}

/// These tests only read the logs of this PC; what they save goes to the folder for temporary files.
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn all(log: &str) -> Vec<Ev> {
        let mut v = vec![];
        load(log, 200_000, &|| true, &mut |b| v.extend(b)).unwrap();
        v
    }

    /// A copy of (a part of) a log in a file.
    fn saved(name: &str, query: &str) -> std::path::PathBuf {
        let f = std::env::temp_dir().join(format!("lbf-admin-{}-{name}.evtx", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let (q, t) = (lbf_win::wide(query), lbf_win::wide::wide_path(&f));
        // SAFETY: valid strings.
        unsafe { EvtExportLog(None, windows::core::w!("System"), PCWSTR(q.as_ptr()), PCWSTR(t.as_ptr()), EvtExportLogChannelPath.0) }.unwrap();
        f
    }

    #[test]
    fn every_event_has_its_own_message() {
        let v = all("System");
        assert!(v.windows(2).all(|w| w[0].record > w[1].record), "newest first");
        let mut m = Messages::open("System").unwrap();
        // Up and down the log, not in its order.
        for e in v.iter().step_by((v.len() / 40).max(1)).chain(v.iter().rev().step_by((v.len() / 40).max(1))) {
            let ev = m.find(e).expect("found");
            assert_eq!(m.r.event(&ev).unwrap(), *e);
            assert!(!m.get(e).unwrap().is_empty());
        }
        // The same number, but another event: the log was cleared meanwhile.
        assert_eq!(m.get(&Ev { time: v[0].time + 1, ..v[0].clone() }), None);
        assert_eq!(m.get(&Ev { record: v[0].record + 1_000_000, ..v[0].clone() }), None);
    }

    #[test]
    fn a_source_without_texts_shows_the_event_itself() {
        let v = all("System");
        let e = Ev { provider: "LBF no such source".into(), ..v[0].clone() };
        let text = Messages::open("System").unwrap().get(&e).unwrap();
        assert!(text.starts_with("<Event") && text.contains("<EventRecordID>"));
    }

    #[test]
    fn loading_stops_when_asked_and_at_the_limit() {
        let n = std::cell::Cell::new(0);
        assert_eq!(load("System", 300, &|| true, &mut |b| n.set(n.get() + b.len())).unwrap(), 300);
        assert_eq!(n.replace(0), 300);
        load("System", 200_000, &|| n.get() == 0, &mut |b| n.set(n.get() + b.len())).unwrap();
        assert!(n.get() <= 256, "one batch at most");
        assert!(load("No such log", 10, &|| true, &mut |_| {}).is_err());
    }

    #[test]
    fn follow_attaches_and_stops() {
        let start = Instant::now();
        let mut ready = false;
        follow("System", || ready = true, &|| start.elapsed() < Duration::from_millis(700), &mut |_| {}).unwrap();
        assert!(ready && start.elapsed() < Duration::from_secs(3));
        assert!(follow("No such log", || panic!("never ready"), &|| true, &mut |_| {}).is_err());
    }

    /// The same way as for new events, but with those that are there already: all of them come, oldest first.
    #[test]
    fn follow_delivers_everything() {
        let there = all("System");
        let (start, n) = (Instant::now(), std::cell::Cell::new(0));
        let mut got: Vec<Ev> = vec![];
        let keep = || n.get() < there.len() && start.elapsed() < Duration::from_secs(20);
        follow_from(EvtSubscribeStartAtOldestRecord, "System", || (), &keep, &mut |b| {
            got.extend(b);
            n.set(got.len());
        })
        .unwrap();
        got.reverse();
        assert!(got.ends_with(&there), "{} of {}", got.len(), there.len());
    }

    /// Every start of PowerShell writes a few events to its own log.
    #[test]
    #[ignore = "starts PowerShell"]
    fn follow_sees_new_events() {
        let start = Instant::now();
        let n = std::cell::Cell::new(0);
        let ready = || {
            for _ in 0..2 {
                std::process::Command::new("powershell").args(["-NoProfile", "-Command", "1"]).status().unwrap();
            }
        };
        follow("Windows PowerShell", ready, &|| start.elapsed() < Duration::from_secs(12), &mut |b| {
            println!("{:?}: {} events", start.elapsed(), b.len());
            n.set(n.get() + b.len());
        })
        .unwrap();
        assert!(n.get() > 0);
    }

    #[test]
    fn a_damaged_log() {
        let f = saved("damaged", "*");
        let good = all(f.to_str().unwrap());
        if good.is_empty() {
            return; // a brand-new Windows
        }
        let mut bytes = std::fs::read(&f).unwrap();
        // Overwrite the second half of the blocks (64 KB each, behind a header of 4 KB) that hold events; a log is often larger
        // than what is in it.
        let used = bytes[0x1000..].chunks(0x10000).filter(|c| c.starts_with(b"ElfChnk")).count();
        for chunk in bytes[0x1000..].chunks_mut(0x10000).take(used).skip(used / 2) {
            chunk.fill(0xAB);
        }
        std::fs::write(&f, &bytes).unwrap();
        let mut n = 0;
        let r = load(f.to_str().unwrap(), 200_000, &|| true, &mut |b| n += b.len());
        println!("whole: {}, damaged: {n}, {r:?}", good.len());
        assert!(n < good.len());
        std::fs::remove_file(f).unwrap();
    }

    #[test]
    #[ignore = "measures"]
    fn speed() {
        for log in ["System", "Application"] {
            let v = all(log);
            let mut m = Messages::open(log).unwrap();
            let t = Instant::now();
            let texts: Vec<_> = v.iter().map(|e| m.get(e).unwrap()).collect();
            println!("{log}: {} messages in {:?}, {} as XML", texts.len(), t.elapsed(), texts.iter().filter(|t| t.starts_with("<Event")).count());
        }
    }
}
