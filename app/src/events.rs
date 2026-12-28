// SPDX-License-Identifier: MIT
//! Windows event logs through the modern EvtQuery API, newest first.

use windows::Win32::System::EventLog::*;
use windows::core::PCWSTR;

#[derive(Debug, Clone)]
pub struct Ev {
    pub record: u64,
    /// FILETIME ticks (UTC).
    pub time: u64,
    /// 1 critical, 2 error, 3 warning, 4/0 information, 5 verbose.
    pub level: u8,
    pub provider: String,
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

fn render_system(ctx: EVT_HANDLE, ev: EVT_HANDLE, buf: &mut Vec<u8>) -> Option<Ev> {
    let (mut used, mut count) = (0u32, 0u32);
    // SAFETY: two-call rendering into our buffer; values point into the buffer.
    unsafe {
        if EvtRender(Some(ctx), ev, EvtRenderEventValues.0, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut count).is_err() {
            buf.resize(used as usize + 64, 0);
            EvtRender(Some(ctx), ev, EvtRenderEventValues.0, buf.len() as u32, Some(buf.as_mut_ptr() as *mut _), &mut used, &mut count).ok()?;
        }
        let v = std::slice::from_raw_parts(buf.as_ptr() as *const EVT_VARIANT, count as usize);
        let get = |i: usize| v.get(i).filter(|x| x.Type != 0);
        let provider = get(0).map(|x| x.Anonymous.StringVal.to_string().unwrap_or_default()).unwrap_or_default();
        Some(Ev {
            provider,
            id: get(2).map(|x| x.Anonymous.UInt16Val).unwrap_or(0),
            level: get(4).map(|x| x.Anonymous.ByteVal).unwrap_or(0),
            time: get(8).map(|x| x.Anonymous.FileTimeVal).unwrap_or(0),
            record: get(9).map(|x| x.Anonymous.UInt64Val).unwrap_or(0),
        })
    }
}

/// Reads up to `max` events, newest first, calling `chunk` with batches as they arrive.
pub fn load(log: &str, max: usize, chunk: &mut dyn FnMut(Vec<Ev>) -> bool) -> Result<usize, String> {
    let wlog = lbf_win::wide(log);
    // SAFETY: Evt handles are wrapped and closed; buffers are local.
    unsafe {
        let q = H(EvtQuery(None, PCWSTR(wlog.as_ptr()), windows::core::w!("*"), EvtQueryChannelPath.0 | EvtQueryReverseDirection.0).map_err(|e| e.message())?);
        let ctx = H(EvtCreateRenderContext(None, EvtRenderContextSystem.0).map_err(|e| e.message())?);
        let mut total = 0;
        let mut buf = vec![0u8; 4096];
        let mut handles = [0isize; 256];
        loop {
            let mut got = 0u32;
            if EvtNext(q.0, &mut handles, 1000, 0, &mut got).is_err() || got == 0 {
                break;
            }
            let mut batch = Vec::with_capacity(got as usize);
            for h in &handles[..got as usize] {
                let ev = H(EVT_HANDLE(*h));
                if let Some(e) = render_system(ctx.0, ev.0, &mut buf) {
                    batch.push(e);
                }
            }
            total += batch.len();
            if !chunk(batch) || total >= max {
                break;
            }
        }
        Ok(total)
    }
}

/// The formatted message of one event (falls back to its XML).
pub fn message(log: &str, record: u64, provider: &str) -> String {
    let wlog = lbf_win::wide(log);
    let query = lbf_win::wide(&format!("*[System[EventRecordID={record}]]"));
    // SAFETY: Evt handles are wrapped and closed; buffers sized from the API.
    unsafe {
        let Ok(q) = EvtQuery(None, PCWSTR(wlog.as_ptr()), PCWSTR(query.as_ptr()), EvtQueryChannelPath.0) else { return String::new() };
        let q = H(q);
        let mut h = [0isize; 1];
        let mut got = 0u32;
        if EvtNext(q.0, &mut h, 1000, 0, &mut got).is_err() || got == 0 {
            return String::new();
        }
        let ev = H(EVT_HANDLE(h[0]));
        let wp = lbf_win::wide(provider);
        if let Ok(pm) = EvtOpenPublisherMetadata(None, PCWSTR(wp.as_ptr()), PCWSTR::null(), 0, 0) {
            let pm = H(pm);
            let mut used = 0u32;
            let _ = EvtFormatMessage(Some(pm.0), Some(ev.0), 0, None, EvtFormatMessageEvent.0, None, &mut used);
            if used > 0 {
                let mut b = vec![0u16; used as usize];
                if EvtFormatMessage(Some(pm.0), Some(ev.0), 0, None, EvtFormatMessageEvent.0, Some(&mut b), &mut used).is_ok() {
                    return String::from_utf16_lossy(&b).trim_end_matches('\0').trim().to_string();
                }
            }
        }
        let (mut used, mut count) = (0u32, 0u32);
        let _ = EvtRender(None, ev.0, EvtRenderEventXml.0, 0, None, &mut used, &mut count);
        let mut b = vec![0u16; used as usize / 2 + 1];
        if EvtRender(None, ev.0, EvtRenderEventXml.0, (b.len() * 2) as u32, Some(b.as_mut_ptr() as *mut _), &mut used, &mut count).is_ok() {
            return String::from_utf16_lossy(&b).trim_end_matches('\0').replace("><", ">\r\n<");
        }
        String::new()
    }
}

/// Follows `log` for new events until `keep_going` returns false, handing each batch (oldest first) to `on_batch`.
pub fn follow(log: &str, keep_going: &dyn Fn() -> bool, on_batch: &mut dyn FnMut(Vec<Ev>)) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let wlog = lbf_win::wide(log);
    // SAFETY: the signal event and Evt handles are closed on every path; buffers are local.
    unsafe {
        let signal = CreateEventW(None, false, false, PCWSTR::null()).map_err(|e| e.message())?;
        let r = (|| -> Result<(), String> {
            let sub = H(EvtSubscribe(None, Some(signal), PCWSTR(wlog.as_ptr()), windows::core::w!("*"), None, None, None, EvtSubscribeToFutureEvents.0)
                .map_err(|e| e.message())?);
            let ctx = H(EvtCreateRenderContext(None, EvtRenderContextSystem.0).map_err(|e| e.message())?);
            let mut buf = vec![0u8; 4096];
            let mut handles = [0isize; 64];
            while keep_going() {
                if WaitForSingleObject(signal, 500) != WAIT_OBJECT_0 {
                    continue;
                }
                loop {
                    let mut got = 0u32;
                    if EvtNext(sub.0, &mut handles, 0, 0, &mut got).is_err() || got == 0 {
                        break;
                    }
                    let batch: Vec<Ev> = handles[..got as usize].iter().filter_map(|h| render_system(ctx.0, H(EVT_HANDLE(*h)).0, &mut buf)).collect();
                    if !batch.is_empty() {
                        on_batch(batch);
                    }
                }
            }
            Ok(())
        })();
        let _ = CloseHandle(signal);
        r
    }
}
