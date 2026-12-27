//! Monitor enumeration (physical pixels, Per-Monitor-V2 aware) and pure layout
//! helpers for fullscreen / selected-monitor overlays, the floating panel and
//! the toolbar. Layout functions are tested with synthetic monitor setups.

use crate::config::settings::MonitorSelection;
use crate::drawing::geometry::{Point, Rect};
use tracing::warn;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, ENUM_CURRENT_SETTINGS,
    HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, MONITORINFOF_PRIMARY, SM_CXSCREEN, SM_CYSCREEN,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MonitorInfo {
    /// Stable index in the monitor list.
    pub id: usize,
    pub device: String,
    /// Full monitor bounds in physical virtual-screen pixels (may be negative).
    pub rect: Rect,
    /// Work area (excludes the taskbar).
    pub work: Rect,
    pub is_primary: bool,
    pub dpi: u32,
    pub scale: f32,
}

impl MonitorInfo {
    pub fn label(&self) -> String {
        let primary = if self.is_primary { " (Primary)" } else { "" };
        format!(
            "Display {} · {}×{} · {}%{}",
            self.id + 1,
            self.rect.w.round() as i32,
            self.rect.h.round() as i32,
            (self.scale * 100.0).round() as i32,
            primary
        )
    }
}

struct EnumState {
    monitors: Vec<MonitorInfo>,
}

unsafe extern "system" fn monitor_enum_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // A panic must never unwind through this `extern "system"` callback (it
    // would abort the process); skip the monitor and keep enumerating.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let state = unsafe { &mut *(data.0 as *mut EnumState) };
        unsafe {
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _).as_bool() {
                let r = info.monitorInfo.rcMonitor;
                let w = info.monitorInfo.rcWork;
                let mut dx = 96u32;
                let mut dy = 96u32;
                let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok()
                    && dx >= 72
                {
                    dx
                } else {
                    96
                };
                let len = info
                    .szDevice
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(info.szDevice.len());
                let device = String::from_utf16_lossy(&info.szDevice[..len]);
                state.monitors.push(MonitorInfo {
                    id: 0,
                    device,
                    rect: Rect::from_xywh(
                        r.left as f32,
                        r.top as f32,
                        (r.right - r.left) as f32,
                        (r.bottom - r.top) as f32,
                    ),
                    work: Rect::from_xywh(
                        w.left as f32,
                        w.top as f32,
                        (w.right - w.left) as f32,
                        (w.bottom - w.top) as f32,
                    ),
                    is_primary: (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0,
                    dpi,
                    scale: dpi as f32 / 96.0,
                });
            }
        }
    }));
    if result.is_err() {
        warn!("Monitor enumeration callback panicked; skipping this monitor");
    }
    BOOL(1)
}

/// Current refresh rate of the primary display in Hz. Used by the maximum
/// performance profile to pace animation at the display cadence (capped at
/// 300 fps). Falls back to 60 Hz when Windows reports an invalid value.
pub fn primary_refresh_hz() -> u32 {
    unsafe {
        let mut mode = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() {
            let hz = mode.dmDisplayFrequency;
            if (24..=1000).contains(&hz) {
                return hz;
            }
        }
    }
    60
}

/// Enumerate active monitors in physical pixels. Falls back to a single
/// primary monitor if enumeration fails for any reason.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut state = EnumState {
        monitors: Vec::new(),
    };
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(monitor_enum_proc),
            LPARAM(&mut state as *mut EnumState as isize),
        );
    }
    if state.monitors.is_empty() {
        warn!("Monitor enumeration returned nothing; using a safe default");
        let (w, h) = unsafe {
            (
                GetSystemMetrics(SM_CXSCREEN).max(640) as f32,
                GetSystemMetrics(SM_CYSCREEN).max(480) as f32,
            )
        };
        state.monitors.push(MonitorInfo {
            id: 0,
            device: String::from("\\\\.\\DISPLAY1"),
            rect: Rect::from_xywh(0.0, 0.0, w, h),
            work: Rect::from_xywh(0.0, 0.0, w, h),
            is_primary: true,
            dpi: 96,
            scale: 1.0,
        });
    }
    // Deterministic order: primary first, then left-to-right, top-to-bottom.
    state.monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then(
                a.rect
                    .x
                    .partial_cmp(&b.rect.x)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
            .then(
                a.rect
                    .y
                    .partial_cmp(&b.rect.y)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    for (i, m) in state.monitors.iter_mut().enumerate() {
        m.id = i;
    }
    state.monitors
}

/// Union of all monitors in physical pixels (the virtual desktop).
pub fn virtual_screen(monitors: &[MonitorInfo]) -> Rect {
    let Some(first) = monitors.first() else {
        return Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0);
    };
    let mut union = first.rect;
    for m in monitors.iter().skip(1) {
        union = union.union(&m.rect);
    }
    union
}

pub fn primary_monitor(monitors: &[MonitorInfo]) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
}

/// Monitors covered by a fullscreen overlay for the given selection.
pub fn select_monitors(monitors: &[MonitorInfo], selection: MonitorSelection) -> Vec<MonitorInfo> {
    match selection {
        MonitorSelection::All => monitors.to_vec(),
        MonitorSelection::Primary => primary_monitor(monitors).cloned().into_iter().collect(),
        MonitorSelection::Index(i) => monitors
            .iter()
            .find(|m| m.id == i as usize)
            .or_else(|| primary_monitor(monitors))
            .cloned()
            .into_iter()
            .collect(),
    }
}

/// Monitor containing a point (falling back to the primary monitor).
pub fn monitor_at(monitors: &[MonitorInfo], point: Point) -> Option<&MonitorInfo> {
    monitors
        .iter()
        .find(|m| m.rect.contains(point))
        .or_else(|| primary_monitor(monitors))
}

/// Keep a rectangle fully inside `bounds` when it fits; otherwise align its
/// top-left corner to the bounds origin.
pub fn clamp_rect_into(rect: Rect, bounds: Rect) -> Rect {
    let w = rect.w.min(bounds.w).max(1.0);
    let h = rect.h.min(bounds.h).max(1.0);
    let mut x = rect.x;
    let mut y = rect.y;
    if x + w > bounds.right() {
        x = bounds.right() - w;
    }
    if y + h > bounds.bottom() {
        y = bounds.bottom() - h;
    }
    if x < bounds.x {
        x = bounds.x;
    }
    if y < bounds.y {
        y = bounds.y;
    }
    Rect { x, y, w, h }
}

/// Default floating panel rectangle: saved position (clamped to the virtual
/// desktop) or centred on the primary monitor's work area.
pub fn panel_rect_from_settings(
    monitors: &[MonitorInfo],
    saved_pos: Option<[f32; 2]>,
    width: f32,
    height: f32,
) -> Rect {
    let vs = virtual_screen(monitors);
    let primary = primary_monitor(monitors);
    let work = primary.map(|m| m.work).unwrap_or(vs);
    let w = width.clamp(240.0, vs.w.max(240.0));
    let h = height.clamp(160.0, vs.h.max(160.0));
    if let Some([x, y]) = saved_pos {
        if x.is_finite() && y.is_finite() {
            // Require at least a 120×48 px grab area to remain on a real monitor;
            // otherwise recentre so a disconnected display can't hide the panel.
            let candidate = Rect::from_xywh(x, y, w, h);
            let any_visible = monitors.iter().any(|m| {
                let ix = candidate.right().min(m.rect.right()) - candidate.x.max(m.rect.x);
                let iy = candidate.bottom().min(m.rect.bottom()) - candidate.y.max(m.rect.y);
                ix >= 120.0 && iy >= 48.0
            });
            if any_visible {
                return clamp_rect_into(candidate, vs);
            }
        }
    }
    Rect::from_xywh(
        work.x + (work.w - w) / 2.0,
        work.y + (work.h - h) / 2.0,
        w,
        h,
    )
}

/// Clamp a window origin inside `bounds` when its `footprint` fits; otherwise
/// align the origin to the bounds origin.
pub fn clamp_point_in_bounds(p: Point, footprint: (f32, f32), bounds: Rect) -> Point {
    let (w, h) = footprint;
    let x = if w >= bounds.w {
        bounds.x
    } else {
        p.x.clamp(bounds.x, bounds.right() - w)
    };
    let y = if h >= bounds.h {
        bounds.y
    } else {
        p.y.clamp(bounds.y, bounds.bottom() - h)
    };
    Point::new(x, y)
}

/// Clamp a proposed toolbar origin against the work area of the monitor under
/// the toolbar's proposed centre. This lets a drag/wheel gesture cross monitor
/// boundaries: the bounds follow the monitor the toolbar is moving onto.
pub fn clamp_toolbar_origin(
    monitors: &[MonitorInfo],
    proposed: Point,
    footprint: (f32, f32),
) -> Point {
    let center = Point::new(
        proposed.x + footprint.0 * 0.5,
        proposed.y + footprint.1 * 0.5,
    );
    let work = monitor_at(monitors, center)
        .map(|m| m.work)
        .unwrap_or_else(|| virtual_screen(monitors));
    clamp_point_in_bounds(proposed, footprint, work)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_monitors() -> Vec<MonitorInfo> {
        vec![
            MonitorInfo {
                id: 0,
                device: "\\\\.\\DISPLAY1".into(),
                rect: Rect::from_xywh(0.0, 0.0, 1920.0, 1080.0),
                work: Rect::from_xywh(0.0, 0.0, 1920.0, 1032.0),
                is_primary: true,
                dpi: 120,
                scale: 1.25,
            },
            MonitorInfo {
                id: 1,
                device: "\\\\.\\DISPLAY2".into(),
                rect: Rect::from_xywh(-1280.0, 200.0, 1280.0, 720.0),
                work: Rect::from_xywh(-1280.0, 200.0, 1280.0, 720.0),
                is_primary: false,
                dpi: 96,
                scale: 1.0,
            },
        ]
    }

    #[test]
    fn virtual_screen_includes_negative_origin_monitors() {
        let vs = virtual_screen(&fake_monitors());
        assert_eq!(vs, Rect::from_xywh(-1280.0, 0.0, 3200.0, 1080.0));
    }

    #[test]
    fn monitor_selection_handles_all_primary_and_index() {
        let mons = fake_monitors();
        assert_eq!(select_monitors(&mons, MonitorSelection::All).len(), 2);
        let primary = select_monitors(&mons, MonitorSelection::Primary);
        assert_eq!(primary.len(), 1);
        assert!(primary[0].is_primary);
        let second = select_monitors(&mons, MonitorSelection::Index(1));
        assert_eq!(second[0].rect.x, -1280.0);
        // Missing index falls back to primary instead of producing an empty overlay set.
        let missing = select_monitors(&mons, MonitorSelection::Index(9));
        assert_eq!(missing.len(), 1);
        assert!(missing[0].is_primary);
    }

    #[test]
    fn panel_auto_position_is_centred_on_primary_work_area() {
        let r = panel_rect_from_settings(&fake_monitors(), None, 960.0, 600.0);
        assert_eq!(r.x, (1920.0 - 960.0) / 2.0);
        assert_eq!(r.y, (1032.0 - 600.0) / 2.0);
        assert_eq!((r.w, r.h), (960.0, 600.0));
    }

    #[test]
    fn panel_saved_position_on_secondary_monitor_is_preserved() {
        let r = panel_rect_from_settings(&fake_monitors(), Some([-1200.0, 250.0]), 600.0, 400.0);
        assert_eq!((r.x, r.y), (-1200.0, 250.0));
    }

    #[test]
    fn panel_off_all_monitors_is_recentred() {
        // Saved on a monitor that no longer exists.
        let r = panel_rect_from_settings(&fake_monitors(), Some([6000.0, 4000.0]), 600.0, 400.0);
        assert!(r.x >= 0.0 && r.x <= 1920.0, "recentred: {r:?}");
        assert!((r.x - 660.0).abs() < 0.01);
    }

    #[test]
    fn panel_is_clamped_and_resized_into_virtual_screen() {
        let r = panel_rect_from_settings(&fake_monitors(), Some([1800.0, 900.0]), 960.0, 600.0);
        assert!(r.right() <= 1920.0 && r.bottom() <= 1080.0, "{r:?}");
        let huge = panel_rect_from_settings(&fake_monitors(), None, 99999.0, 99999.0);
        assert!(huge.w <= 3200.0 && huge.h <= 1080.0);
    }

    #[test]
    fn clamp_rect_into_keeps_size_when_possible() {
        let bounds = Rect::from_xywh(0.0, 0.0, 1000.0, 800.0);
        let r = clamp_rect_into(Rect::from_xywh(950.0, -20.0, 200.0, 100.0), bounds);
        assert_eq!((r.x, r.y, r.w, r.h), (800.0, 0.0, 200.0, 100.0));
    }

    #[test]
    fn monitor_lookup_by_point() {
        let mons = fake_monitors();
        assert_eq!(monitor_at(&mons, Point::new(-50.0, 300.0)).unwrap().id, 1);
        assert_eq!(monitor_at(&mons, Point::new(500.0, 500.0)).unwrap().id, 0);
        assert_eq!(
            monitor_at(&mons, Point::new(99999.0, 99999.0)).unwrap().id,
            0
        );
    }

    #[test]
    fn toolbar_clamp_follows_proposed_center_across_monitors() {
        let mons = fake_monitors();
        let fp = (600.0, 120.0);
        // Proposed origin on the left edge of the primary monitor: clamped.
        let p = clamp_toolbar_origin(&mons, Point::new(-100.0, 300.0), fp);
        assert_eq!((p.x, p.y), (0.0, 300.0));
        // Dragged far left: centre lands on the secondary monitor whose work
        // area is x=-1280..0, y=200..920, so the toolbar can actually cross.
        let p = clamp_toolbar_origin(&mons, Point::new(-1000.0, 400.0), fp);
        assert_eq!((p.x, p.y), (-1000.0, 400.0));
        // Past the secondary's left edge (centre still on that monitor):
        // clamped to the secondary, not the primary.
        let p = clamp_toolbar_origin(&mons, Point::new(-1500.0, 400.0), fp);
        assert_eq!((p.x, p.y), (-1280.0, 400.0));
        // Footprint larger than the target work area aligns to its origin.
        let p = clamp_toolbar_origin(&mons, Point::new(-5000.0, -500.0), (2000.0, 2000.0));
        assert_eq!((p.x, p.y), (0.0, 0.0));
    }
}
