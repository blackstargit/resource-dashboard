//! Native anti-cheat-safe Windows FPS collector using ETW (Event Tracing for Windows).
//!
//! Subscribes to kernel/user Present events (`Microsoft-Windows-DXGI`, `Microsoft-Windows-D3D9`,
//! and `Microsoft-Windows-DxgKrnl` Present keyword) — the same zero-injection mechanism used by
//! PresentMon and Xbox Game Bar. Runs strictly while an FPS widget is visible and stops cleanly
//! (0% overhead) when hidden.

use crate::protocol::FpsTelemetry;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use windows::core::{GUID, PWSTR};
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW,
    CONTROLTRACE_HANDLE, EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD,
    EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME,
    PROCESSTRACE_HANDLE, WNODE_FLAG_TRACED_GUID,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const SESSION_NAME: &str = "ResourceDashboardFpsTrace";
const TRACE_LEVEL_INFORMATION: u8 = 4;

// Microsoft-Windows-DXGI {CA11C036-0102-4A2D-A6AD-F03CFED5D3C9}
const GUID_DXGI: GUID = GUID::from_u128(0xCA11C036_0102_4A2D_A6AD_F03CFED5D3C9);
// Microsoft-Windows-D3D9 {783ACA0A-790E-4D7F-8451-AA850511C6B9}
const GUID_D3D9: GUID = GUID::from_u128(0x783ACA0A_790E_4D7F_8451_AA850511C6B9);
// Microsoft-Windows-DxgKrnl {802EC45A-1E99-4B83-9920-87C98277BA9D}
const GUID_DXGKRNL: GUID = GUID::from_u128(0x802EC45A_1E99_4B83_9920_87C98277BA9D);
const DXGKRNL_KEYWORD_PRESENT: u64 = 0x40;

const DXGI_PRESENT_START: u16 = 42;
const DXGI_PRESENT_MPO_START: u16 = 55;
const D3D9_PRESENT_START: u16 = 1;
const DXGKRNL_PRESENT_EVENT: u16 = 184;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresentSource {
    Dxgi,
    D3d9,
    DxgKrnl,
}

impl PresentSource {
    fn priority(self) -> u8 {
        match self {
            PresentSource::Dxgi => 3,
            PresentSource::D3d9 => 2,
            PresentSource::DxgKrnl => 1,
        }
    }
}

/// Pure sliding-window FPS, frametime (ms), and 1% Low calculator for one PID.
#[derive(Debug, Default)]
pub struct FpsCalculator {
    pid: u32,
    preferred_source: Option<PresentSource>,
    /// Recent frame timestamps in seconds (last 3.5 s for 1% Low stability).
    stamps: VecDeque<f64>,
    /// Recent frame deltas in milliseconds (last 3.5 s).
    deltas_ms: VecDeque<(f64, f64)>,
}

impl FpsCalculator {
    pub fn reset_for_pid(&mut self, pid: u32) {
        if self.pid != pid {
            self.pid = pid;
            self.preferred_source = None;
            self.stamps.clear();
            self.deltas_ms.clear();
        }
    }

    pub fn record_present(&mut self, pid: u32, source: PresentSource, ts_sec: f64) {
        if pid == 0 || !ts_sec.is_finite() {
            return;
        }
        if self.pid != pid {
            self.reset_for_pid(pid);
        }

        // Deduplicate: once a higher-priority source (e.g. DXGI) is seen for this PID,
        // ignore lower-priority DxgKrnl events so DX11/DX12 apps never report 2x FPS.
        match self.preferred_source {
            None => self.preferred_source = Some(source),
            Some(cur) if source.priority() > cur.priority() => {
                self.preferred_source = Some(source);
                self.stamps.clear();
                self.deltas_ms.clear();
            }
            Some(cur) if source != cur => return,
            _ => {}
        }

        if let Some(&last) = self.stamps.back() {
            let dt_ms = (ts_sec - last) * 1000.0;
            // Ignore sub-0.2ms duplicate present artifacts (>5000 FPS) or out-of-order ticks.
            if dt_ms < 0.2 {
                return;
            }
            if dt_ms <= 2000.0 {
                self.deltas_ms.push_back((ts_sec, dt_ms));
            }
        }
        self.stamps.push_back(ts_sec);
        self.prune(ts_sec);
    }

    fn last_timestamp(&self) -> Option<f64> {
        self.stamps.back().copied()
    }

    fn recent_frame_count(&self, now_sec: f64) -> usize {
        let cutoff = now_sec - 1.0;
        self.deltas_ms.iter().filter(|(ts, _)| *ts >= cutoff).count()
    }

    fn prune(&mut self, now_sec: f64) {
        let cutoff = now_sec - 3.5;
        while let Some(&front) = self.stamps.front() {
            if front < cutoff {
                self.stamps.pop_front();
            } else {
                break;
            }
        }
        while let Some(&(ts, _)) = self.deltas_ms.front() {
            if ts < cutoff {
                self.deltas_ms.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn snapshot(&mut self, now_sec: f64, active: bool, needs_admin: bool) -> FpsTelemetry {
        self.prune(now_sec);

        if needs_admin || !active {
            return FpsTelemetry {
                fps: None,
                frametime_ms: None,
                low_1pct: None,
                pid: self.pid,
                needs_admin,
                active,
            };
        }

        // If no frames presented in the last 1.8 s, report idle (`None`) instead of stale FPS.
        let Some(&last_ts) = self.stamps.back() else {
            return FpsTelemetry {
                pid: self.pid,
                active,
                ..Default::default()
            };
        };
        if (now_sec - last_ts) > 1.8 {
            return FpsTelemetry {
                pid: self.pid,
                active,
                ..Default::default()
            };
        }

        // Live FPS & average frametime over the last 1.0 s window.
        let win_cutoff = now_sec - 1.0;
        let recent_deltas: Vec<f64> = self
            .deltas_ms
            .iter()
            .filter(|(ts, _)| *ts >= win_cutoff)
            .map(|(_, dt)| *dt)
            .collect();

        if recent_deltas.is_empty() {
            return FpsTelemetry {
                pid: self.pid,
                active,
                ..Default::default()
            };
        }

        let avg_ms = recent_deltas.iter().sum::<f64>() / (recent_deltas.len() as f64);
        let fps = if avg_ms > 0.0 { 1000.0 / avg_ms } else { 0.0 };

        // 1% Low FPS: 99th-percentile frametime over the last 3.5 s window.
        let mut all_deltas: Vec<f64> = self.deltas_ms.iter().map(|(_, dt)| *dt).collect();
        let low_1pct = if all_deltas.len() >= 10 {
            all_deltas.sort_by(|a, b| a.total_cmp(b));
            let idx = ((all_deltas.len() as f64) * 0.99).ceil() as usize;
            let p99_ms = all_deltas[idx.saturating_sub(1).min(all_deltas.len() - 1)];
            if p99_ms > 0.0 {
                Some((1000.0 / p99_ms).min(fps))
            } else {
                None
            }
        } else {
            None
        };

        FpsTelemetry {
            fps: Some((fps * 10.0).round() / 10.0),
            frametime_ms: Some((avg_ms * 10.0).round() / 10.0),
            low_1pct: low_1pct.map(|v| (v * 10.0).round() / 10.0),
            pid: self.pid,
            needs_admin: false,
            active: true,
        }
    }
}

/// Multi-PID tracker that prefers the foreground window's PID, and cleanly falls
/// back to the most active DXGI/D3D9 GPU-process presenter when the foreground
/// window delegates rendering to a child process (Chromium, Electron, UWP).
#[derive(Debug, Default)]
pub struct MultiPidFpsTracker {
    by_pid: HashMap<u32, FpsCalculator>,
}

impl MultiPidFpsTracker {
    pub fn record_present(&mut self, pid: u32, source: PresentSource, ts_sec: f64) {
        if pid == 0 || !ts_sec.is_finite() {
            return;
        }
        // Keep map bounded if many short-lived processes emit presents.
        if self.by_pid.len() > 48 && !self.by_pid.contains_key(&pid) {
            self.prune_stale(ts_sec);
        }
        self.by_pid
            .entry(pid)
            .or_default()
            .record_present(pid, source, ts_sec);
    }

    fn prune_stale(&mut self, now_sec: f64) {
        self.by_pid
            .retain(|_, calc| calc.last_timestamp().map(|t| (now_sec - t) <= 4.0).unwrap_or(false));
    }

    pub fn snapshot_for_foreground(
        &mut self,
        fg_pid: u32,
        now_sec: f64,
        active: bool,
        needs_admin: bool,
    ) -> FpsTelemetry {
        self.prune_stale(now_sec);

        if needs_admin || !active {
            return FpsTelemetry {
                fps: None,
                frametime_ms: None,
                low_1pct: None,
                pid: fg_pid,
                needs_admin,
                active,
            };
        }

        // 1. Primary: foreground window's own PID (direct DX11/DX12/Vulkan/D3D9 games & apps).
        if fg_pid != 0 {
            if let Some(calc) = self.by_pid.get_mut(&fg_pid) {
                let snap = calc.snapshot(now_sec, active, needs_admin);
                if snap.fps.is_some() {
                    return snap;
                }
            }
        }

        // 2. Fallback: active user-mode DXGI/D3D9 presenter (e.g. Chrome/Electron GPU process or UWP).
        let mut best_pid: Option<u32> = None;
        let mut best_score: (u8, usize) = (0, 0);
        for (&pid, calc) in &self.by_pid {
            let Some(last) = calc.last_timestamp() else {
                continue;
            };
            if (now_sec - last) > 1.5 {
                continue;
            }
            let prio = calc.preferred_source.map(|s| s.priority()).unwrap_or(0);
            // Only fall back to explicit DXGI/D3D9 user-mode presenters so desktop DWM noise is ignored.
            if prio < PresentSource::D3d9.priority() {
                continue;
            }
            let frames = calc.recent_frame_count(now_sec);
            if frames > 0 && (prio, frames) > best_score {
                best_score = (prio, frames);
                best_pid = Some(pid);
            }
        }

        if let Some(pid) = best_pid {
            if let Some(calc) = self.by_pid.get_mut(&pid) {
                return calc.snapshot(now_sec, active, needs_admin);
            }
        }

        FpsTelemetry {
            pid: fg_pid,
            active,
            needs_admin: false,
            ..Default::default()
        }
    }
}

struct SharedEtw {
    tracker: Mutex<MultiPidFpsTracker>,
    target_pid: AtomicU32,
    stop_requested: AtomicBool,
    self_pid: u32,
    qpc_freq: f64,
}

static SHARED_ETW: OnceLock<Arc<SharedEtw>> = OnceLock::new();

fn qpc_now_sec(freq: f64) -> f64 {
    let mut counter: i64 = 0;
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
    }
    (counter as f64) / freq
}

fn qpc_frequency() -> f64 {
    let mut freq: i64 = 1;
    unsafe {
        let _ = QueryPerformanceFrequency(&mut freq);
    }
    (freq.max(1)) as f64
}

fn get_shared() -> Arc<SharedEtw> {
    Arc::clone(SHARED_ETW.get_or_init(|| {
        Arc::new(SharedEtw {
            tracker: Mutex::new(MultiPidFpsTracker::default()),
            target_pid: AtomicU32::new(0),
            stop_requested: AtomicBool::new(false),
            self_pid: std::process::id(),
            qpc_freq: qpc_frequency(),
        })
    }))
}

unsafe extern "system" fn etw_buffer_callback(_logfile: *mut EVENT_TRACE_LOGFILEW) -> u32 {
    let Some(shared) = SHARED_ETW.get() else {
        return 0;
    };
    if shared.stop_requested.load(Ordering::Relaxed) {
        0
    } else {
        1
    }
}

unsafe extern "system" fn etw_event_callback(record: *mut EVENT_RECORD) {
    if record.is_null() {
        return;
    }
    let rec = &*record;
    let provider = rec.EventHeader.ProviderId;
    let event_id = rec.EventHeader.EventDescriptor.Id;

    let source = if provider == GUID_DXGI
        && (event_id == DXGI_PRESENT_START || event_id == DXGI_PRESENT_MPO_START)
    {
        PresentSource::Dxgi
    } else if provider == GUID_D3D9 && event_id == D3D9_PRESENT_START {
        PresentSource::D3d9
    } else if provider == GUID_DXGKRNL && event_id == DXGKRNL_PRESENT_EVENT {
        PresentSource::DxgKrnl
    } else {
        return;
    };

    let pid = rec.EventHeader.ProcessId;
    let Some(shared) = SHARED_ETW.get() else {
        return;
    };
    if pid == 0 || pid == shared.self_pid {
        return;
    }

    let ts_sec = (rec.EventHeader.TimeStamp as f64) / shared.qpc_freq;
    if let Ok(mut tracker) = shared.tracker.lock() {
        tracker.record_present(pid, source, ts_sec);
    }
}

/// Allocates a properly sized `EVENT_TRACE_PROPERTIES` buffer with trailing session name space.
struct TracePropsBuf {
    buf: Vec<u8>,
}

impl TracePropsBuf {
    fn new() -> Self {
        let name_bytes = (SESSION_NAME.len() + 1) * 2;
        let total = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + name_bytes + 64;
        let mut buf = vec![0u8; total];
        let props = unsafe { &mut *(buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES) };
        props.Wnode.BufferSize = total as u32;
        props.Wnode.Flags = WNODE_FLAG_TRACED_GUID;
        props.Wnode.ClientContext = 1; // QPC timestamp resolution
        props.LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
        props.LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        Self { buf }
    }

    fn as_mut_ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES
    }
}

pub struct FpsMonitor {
    running: Arc<AtomicBool>,
    needs_admin: bool,
    trace_handle: Option<PROCESSTRACE_HANDLE>,
    thread: Option<JoinHandle<()>>,
}

impl FpsMonitor {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            needs_admin: false,
            trace_handle: None,
            thread: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    pub fn needs_admin(&self) -> bool {
        self.needs_admin
    }

    pub fn ensure_running(&mut self) {
        if self.is_running() || self.needs_admin {
            return;
        }
        // Clean up stale handle/thread if ProcessTrace exited unexpectedly.
        if self.trace_handle.is_some() || self.thread.is_some() {
            self.stop();
        }
        let shared = get_shared();
        shared.stop_requested.store(false, Ordering::Relaxed);
        let mut name_w: Vec<u16> = SESSION_NAME.encode_utf16().chain(Some(0)).collect();

        unsafe {
            // Stop any stale session from a previous crash.
            let mut stop_buf = TracePropsBuf::new();
            let _ = ControlTraceW(
                CONTROLTRACE_HANDLE::default(),
                PWSTR(name_w.as_mut_ptr()),
                stop_buf.as_mut_ptr(),
                EVENT_TRACE_CONTROL_STOP,
            );

            let mut start_buf = TracePropsBuf::new();
            let mut session_handle = CONTROLTRACE_HANDLE::default();
            let err = StartTraceW(
                &mut session_handle,
                PWSTR(name_w.as_mut_ptr()),
                start_buf.as_mut_ptr(),
            );
            if err == ERROR_ACCESS_DENIED {
                self.needs_admin = true;
                return;
            }
            if err != ERROR_SUCCESS {
                eprintln!("ETW StartTraceW failed: {:?}", err);
                return;
            }

            let dxgi_err = EnableTraceEx2(
                session_handle,
                &GUID_DXGI,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION,
                u64::MAX,
                0,
                0,
                None,
            );
            if dxgi_err != ERROR_SUCCESS {
                eprintln!("ETW EnableTraceEx2(DXGI) returned: {:?}", dxgi_err);
            }
            let _ = EnableTraceEx2(
                session_handle,
                &GUID_D3D9,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION,
                u64::MAX,
                0,
                0,
                None,
            );
            // DxgKrnl requires elevation; Performance Log Users still receive DXGI + D3D9 cleanly.
            let _ = EnableTraceEx2(
                session_handle,
                &GUID_DXGKRNL,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION,
                DXGKRNL_KEYWORD_PRESENT,
                0,
                0,
                None,
            );

            let mut logfile = EVENT_TRACE_LOGFILEW::default();
            logfile.LoggerName = PWSTR(name_w.as_mut_ptr());
            logfile.Anonymous1.ProcessTraceMode =
                PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
            logfile.BufferCallback = Some(etw_buffer_callback);
            logfile.Anonymous2.EventRecordCallback = Some(etw_event_callback);

            let trace_handle = OpenTraceW(&mut logfile);
            if trace_handle.Value == u64::MAX {
                let mut cleanup = TracePropsBuf::new();
                let _ = ControlTraceW(
                    session_handle,
                    PWSTR::null(),
                    cleanup.as_mut_ptr(),
                    EVENT_TRACE_CONTROL_STOP,
                );
                return;
            }

            self.trace_handle = Some(trace_handle);
            self.running.store(true, Ordering::Relaxed);

            let running_flag = Arc::clone(&self.running);
            let raw_val = trace_handle.Value;
            self.thread = Some(thread::spawn(move || {
                let handles = [PROCESSTRACE_HANDLE { Value: raw_val }];
                let _ = ProcessTrace(&handles, None, None);
                running_flag.store(false, Ordering::Relaxed);
            }));
        }
    }

    pub fn stop(&mut self) {
        if !self.is_running() && self.trace_handle.is_none() && self.thread.is_none() {
            return;
        }
        let shared = get_shared();
        shared.stop_requested.store(true, Ordering::Relaxed);
        self.running.store(false, Ordering::Relaxed);

        let handle = self.trace_handle.take();
        let join_handle = self.thread.take();

        // Stop the ETW session and join ProcessTrace on a detached helper thread so
        // the Win32 overlay UI thread NEVER freezes waiting for kernel buffer flush.
        let _ = thread::Builder::new()
            .name("rd-etw-stop".to_string())
            .spawn(move || {
                let mut name_w: Vec<u16> = SESSION_NAME.encode_utf16().chain(Some(0)).collect();
                unsafe {
                    let mut stop_buf = TracePropsBuf::new();
                    let _ = ControlTraceW(
                        CONTROLTRACE_HANDLE::default(),
                        PWSTR(name_w.as_mut_ptr()),
                        stop_buf.as_mut_ptr(),
                        EVENT_TRACE_CONTROL_STOP,
                    );
                    if let Some(h) = handle {
                        let _ = CloseTrace(h);
                    }
                }
                if let Some(t) = join_handle {
                    let _ = t.join();
                }
            });
    }

    /// Update the active foreground window PID and return the latest FPS snapshot.
    pub fn sample(&self) -> FpsTelemetry {
        let shared = get_shared();
        unsafe {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(fg, Some(&mut pid));
                if pid != 0 && pid != shared.self_pid {
                    shared.target_pid.store(pid, Ordering::Relaxed);
                }
            }
        }

        let fg_pid = shared.target_pid.load(Ordering::Relaxed);
        let now = qpc_now_sec(shared.qpc_freq);
        let snap = if let Ok(mut tracker) = shared.tracker.lock() {
            tracker.snapshot_for_foreground(fg_pid, now, self.is_running(), self.needs_admin)
        } else {
            FpsTelemetry {
                needs_admin: self.needs_admin,
                active: self.is_running(),
                ..Default::default()
            }
        };
        snap
    }
}

impl Drop for FpsMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_calculator_computes_fps_frametime_and_1pct_low() {
        let mut calc = FpsCalculator::default();
        // Simulate 120 frames at 100 FPS (10ms) with 2 stutter frames (25ms).
        let mut t = 10.0;
        for i in 0..120 {
            calc.record_present(4242, PresentSource::Dxgi, t);
            // Also inject a duplicate DxgKrnl event 0.5ms later: must be deduplicated!
            calc.record_present(4242, PresentSource::DxgKrnl, t + 0.0005);
            let step = if i == 50 || i == 90 { 0.025 } else { 0.010 };
            t += step;
        }
        let snap = calc.snapshot(t, true, false);
        let fps = snap.fps.expect("fps");
        let ms = snap.frametime_ms.expect("frametime");
        let low = snap.low_1pct.expect("1% low");
        assert!(fps > 90.0 && fps <= 105.0, "unexpected fps={fps}");
        assert!(ms >= 9.5 && ms <= 11.5, "unexpected ms={ms}");
        assert!(low >= 38.0 && low <= 45.0, "expected ~40 FPS 1% low, got {low}");
    }

    #[test]
    fn fps_calculator_returns_none_when_idle_or_non_admin() {
        let mut calc = FpsCalculator::default();
        calc.record_present(99, PresentSource::Dxgi, 1.0);
        calc.record_present(99, PresentSource::Dxgi, 1.016);
        let stale = calc.snapshot(5.0, true, false);
        assert!(stale.fps.is_none());

        let no_admin = calc.snapshot(1.02, false, true);
        assert!(no_admin.needs_admin);
        assert!(no_admin.fps.is_none());
    }

    #[test]
    fn multi_pid_tracker_falls_back_to_gpu_child_process() {
        let mut tracker = MultiPidFpsTracker::default();
        let mut t = 5.0;
        // Foreground window is PID 1000 (e.g. Chrome UI), GPU presenter is PID 1001.
        for _ in 0..60 {
            tracker.record_present(1001, PresentSource::Dxgi, t);
            t += 1.0 / 60.0;
        }
        let snap = tracker.snapshot_for_foreground(1000, t, true, false);
        let fps = snap.fps.expect("should fall back to active DXGI GPU presenter");
        assert!((55.0..=65.0).contains(&fps), "unexpected fps={fps}");
        assert_eq!(snap.pid, 1001);
    }
}
