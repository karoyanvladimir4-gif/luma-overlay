//! Native Win32 GUI for the three setup programs: a borderless, DPI-aware
//! window rendered with tiny-skia and fontdue (no WebView/HTML runtime).
//! The same background operation code runs in a worker thread; the GUI only
//! receives progress/log events and completion results.

#![cfg(windows)]
#![allow(clippy::too_many_arguments)]

use crate::logger::{local_timestamp, OpError, OpEvent};
use fontdue::{Font, FontSettings};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap,
    Point, SpreadMode, Stroke, Transform,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, InvalidateRect, SetStretchBltMode, StretchDIBits, UpdateWindow,
    BITMAPINFO, BITMAPINFOHEADER, COLORONCOLOR, DIB_RGB_COLORS, PAINTSTRUCT, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetWindowsDirectoryW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetSystemMetrics, KillTimer, LoadCursorW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TranslateMessage,
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, HTCAPTION, HTCLIENT, IDC_ARROW, MB_ICONERROR, MB_OK,
    MSG, SM_CXSCREEN, SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOZORDER, SW_MINIMIZE, SW_SHOW, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MOUSEMOVE,
    WM_NCHITTEST, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_POPUP,
};

// ---------------------------------------------------------------------------
// Public configuration types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RowTone {
    Neutral,
    Good,
    Bad,
    Warn,
}

#[derive(Clone, Debug)]
pub struct InfoRow {
    pub label: String,
    pub value: String,
    pub tone: RowTone,
}

impl InfoRow {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: RowTone::Neutral,
        }
    }
    pub fn good(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: RowTone::Good,
        }
    }
    pub fn bad(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: RowTone::Bad,
        }
    }
    pub fn warn(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            tone: RowTone::Warn,
        }
    }
}

pub struct FlowSuccess {
    pub headline: String,
    pub detail: String,
    pub summary_title: String,
    pub rows: Vec<InfoRow>,
    pub lines: Vec<String>,
}

impl FlowSuccess {
    pub fn new(headline: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            headline: headline.into(),
            detail: detail.into(),
            summary_title: "Результат".into(),
            rows: Vec::new(),
            lines: Vec::new(),
        }
    }
    pub fn rows(mut self, rows: Vec<InfoRow>) -> Self {
        self.rows = rows;
        self
    }
    pub fn summary_title(mut self, title: impl Into<String>) -> Self {
        self.summary_title = title.into();
        self
    }
    pub fn lines(mut self, lines: Vec<String>) -> Self {
        self.lines = lines;
        self
    }
}

/// Reusable background action: can be started again (e.g. "Повторить
/// проверку" after an error) and receives a shared cancel flag that the UI
/// sets when the user presses "Отменить", Esc or closes the window.
pub type FlowAction = Arc<
    dyn Fn(&[bool], &AtomicBool, &mut dyn FnMut(OpEvent)) -> Result<FlowSuccess, OpError>
        + Send
        + Sync,
>;

pub struct GuiConfig {
    pub window_title: String,
    pub subtitle: String,
    pub badge: String,
    pub info_title: String,
    pub rows: Vec<InfoRow>,
    pub options: Vec<(String, bool)>,
    pub primary_label: String,
    pub working_label: String,
    pub hint: String,
    pub initial_title: String,
    pub initial_detail: String,
    pub logical_width: f32,
    pub logical_height: f32,
    pub action: Option<FlowAction>,
    /// Start the action automatically as soon as the window appears.
    pub initial_autostart: bool,
    /// On the error screen the primary button re-runs the action instead of
    /// closing the window ("Повторить проверку").
    pub retry_on_error: bool,
}

// ---------------------------------------------------------------------------
// Palette & helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

const fn rgb(hex: u32) -> Rgba {
    Rgba(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
        255,
    )
}
const fn rgba(hex: u32, a: u8) -> Rgba {
    Rgba(
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
        a,
    )
}

const BG: Rgba = rgb(0x0B1220);
const BG_TOP: Rgba = rgb(0x0E1729);
const CARD: Rgba = rgb(0x111A2B);
const CARD_BORDER: Rgba = rgb(0x1F2D45);
const LOG_BG: Rgba = rgb(0x0C1424);
const TRACK: Rgba = rgb(0x1A2740);
const TEXT: Rgba = rgb(0xEAF0FA);
const TEXT_SOFT: Rgba = rgb(0xC9D8F0);
const MUTED: Rgba = rgb(0x91A3C0);
const FAINT: Rgba = rgb(0x657896);
const ACCENT: Rgba = rgb(0x4F8BFF);
const ACCENT_HOVER: Rgba = rgb(0x6A9DFF);
const ACCENT_TEXT: Rgba = rgb(0xFFFFFF);
const CYAN: Rgba = rgb(0x22D3EE);
const GOOD: Rgba = rgb(0x34D399);
const GOOD_BG: Rgba = rgb(0x12382F);
const GOOD_TEXT: Rgba = rgb(0x7FF0C4);
const BAD: Rgba = rgb(0xF87171);
const BAD_BG: Rgba = rgb(0x3C1B23);
const BAD_TEXT: Rgba = rgb(0xFFB4B4);
const WARN: Rgba = rgb(0xFBBF24);
const WARN_TEXT: Rgba = rgb(0xFDE3A2);

fn sk(c: Rgba) -> Color {
    Color::from_rgba8(c.0, c.1, c.2, c.3)
}

fn rrect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.max(0.0).min(w / 2.0).min(h / 2.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

// ---------------------------------------------------------------------------
// Text engine (fontdue + tiny-skia pixmap blending)
// ---------------------------------------------------------------------------

const WEIGHT_REGULAR: u8 = 0;
const WEIGHT_SEMIBOLD: u8 = 1;
const WEIGHT_BOLD: u8 = 2;

struct TextEngine {
    regular: Font,
    semibold: Font,
    bold: Font,
    cache: HashMap<(u8, char, u32), (fontdue::Metrics, Vec<u8>)>,
}

/// System fonts directory from `GetWindowsDirectoryW` (works when Windows is
/// installed on a drive other than `C:`).
fn windows_fonts_dir() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n > buf.len() {
        return None;
    }
    let len = buf[..n.min(buf.len())]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(n.min(buf.len()));
    if len == 0 {
        return None;
    }
    let dir = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    Some(dir.join("Fonts"))
}

fn load_font(names: &[&str]) -> Option<Font> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = windows_fonts_dir() {
        dirs.push(d);
    }
    dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
    for dir in &dirs {
        for name in names {
            if let Ok(bytes) = std::fs::read(dir.join(name)) {
                if let Ok(f) = Font::from_bytes(bytes, FontSettings::default()) {
                    return Some(f);
                }
            }
        }
    }
    None
}

impl TextEngine {
    fn load() -> Result<Self, String> {
        let regular = load_font(&["segoeui.ttf", "arial.ttf"])
            .ok_or_else(|| "Не удалось загрузить системный шрифт Segoe UI".to_string())?;
        let semibold = load_font(&["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"])
            .or_else(|| load_font(&["segoeui.ttf"]))
            .ok_or_else(|| "Не удалось загрузить полужирный системный шрифт".to_string())?;
        let bold = load_font(&["segoeuib.ttf", "seguisb.ttf", "arialbd.ttf"])
            .or_else(|| load_font(&["segoeui.ttf"]))
            .ok_or_else(|| "Не удалось загрузить жирный системный шрифт".to_string())?;
        Ok(Self {
            regular,
            semibold,
            bold,
            cache: HashMap::new(),
        })
    }

    fn font(&self, weight: u8) -> &Font {
        match weight {
            WEIGHT_BOLD => &self.bold,
            WEIGHT_SEMIBOLD => &self.semibold,
            _ => &self.regular,
        }
    }

    fn measure(&self, weight: u8, px: f32, text: &str) -> f32 {
        let font = self.font(weight);
        let mut w = 0.0f32;
        for ch in text.chars() {
            w += font.metrics(ch, px).advance_width;
        }
        w
    }
}

fn blend_glyph(
    data: &mut [u8],
    width: usize,
    height: usize,
    gx: i32,
    gy: i32,
    m: &fontdue::Metrics,
    bitmap: &[u8],
    color: Rgba,
) {
    let gw = m.width as i32;
    let gh = m.height as i32;
    if gw <= 0 || gh <= 0 {
        return;
    }
    let ca = color.3 as f32 / 255.0;
    for row in 0..gh {
        let py = gy + row;
        if py < 0 || py >= height as i32 {
            continue;
        }
        for col in 0..gw {
            let px = gx + col;
            if px < 0 || px >= width as i32 {
                continue;
            }
            let cov = bitmap[(row * gw + col) as usize];
            if cov == 0 {
                continue;
            }
            let a = (cov as f32 / 255.0) * ca;
            let idx = (py as usize * width + px as usize) * 4;
            let inv = 1.0 - a;
            data[idx] = (data[idx] as f32 * inv + color.0 as f32 * a + 0.5) as u8;
            data[idx + 1] = (data[idx + 1] as f32 * inv + color.1 as f32 * a + 0.5) as u8;
            data[idx + 2] = (data[idx + 2] as f32 * inv + color.2 as f32 * a + 0.5) as u8;
            data[idx + 3] = 255;
        }
    }
}

// ---------------------------------------------------------------------------
// Canvas wrapper: logical coordinates scaled by DPI
// ---------------------------------------------------------------------------

struct Canvas<'a> {
    pix: &'a mut Pixmap,
    eng: &'a mut TextEngine,
    s: f32,
}

impl<'a> Canvas<'a> {
    fn w(&self) -> usize {
        self.pix.width() as usize
    }
    fn h(&self) -> usize {
        self.pix.height() as usize
    }

    fn fill(&mut self, c: Rgba) {
        self.pix.fill(sk(c));
    }

    fn fill_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgba) {
        let s = self.s;
        if let Some(path) = rrect_path(x * s, y * s, w * s, h * s, r * s) {
            let paint = Paint {
                anti_alias: true,
                shader: tiny_skia::Shader::SolidColor(sk(c)),
                ..Default::default()
            };
            self.pix.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn fill_rrect_gradient(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c1: Rgba, c2: Rgba) {
        let s = self.s;
        if let Some(path) = rrect_path(x * s, y * s, w * s, h * s, r * s) {
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(x * s, y * s),
                Point::from_xy((x + w) * s, (y + h) * s),
                vec![
                    GradientStop::new(0.0, sk(c1)),
                    GradientStop::new(1.0, sk(c2)),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint {
                    anti_alias: true,
                    shader,
                    ..Default::default()
                };
                self.pix.fill_path(
                    &path,
                    &paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            } else {
                self.fill_rrect(x, y, w, h, r, c1);
            }
        }
    }

    fn stroke_rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, lw: f32, c: Rgba) {
        let s = self.s;
        if let Some(path) = rrect_path(x * s, y * s, w * s, h * s, r * s) {
            let paint = Paint {
                anti_alias: true,
                shader: tiny_skia::Shader::SolidColor(sk(c)),
                ..Default::default()
            };
            let stroke = Stroke {
                width: lw * s,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.pix
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgba) {
        let s = self.s;
        let mut pb = PathBuilder::new();
        pb.push_circle(cx * s, cy * s, r * s);
        if let Some(path) = pb.finish() {
            let paint = Paint {
                anti_alias: true,
                shader: tiny_skia::Shader::SolidColor(sk(c)),
                ..Default::default()
            };
            self.pix.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn polyline(&mut self, pts: &[(f32, f32)], lw: f32, c: Rgba) {
        if pts.len() < 2 {
            return;
        }
        let s = self.s;
        let mut pb = PathBuilder::new();
        pb.move_to(pts[0].0 * s, pts[0].1 * s);
        for &(x, y) in &pts[1..] {
            pb.line_to(x * s, y * s);
        }
        if let Some(path) = pb.finish() {
            let paint = Paint {
                anti_alias: true,
                shader: tiny_skia::Shader::SolidColor(sk(c)),
                ..Default::default()
            };
            let stroke = Stroke {
                width: lw * s,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            };
            self.pix
                .stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }

    fn text_width(&self, size: f32, weight: u8, text: &str) -> f32 {
        self.eng.measure(weight, size * self.s, text) / self.s
    }

    fn fit_text(&mut self, size: f32, weight: u8, text: &str, max_w: f32) -> String {
        if max_w <= 0.0 {
            return String::new();
        }
        if self.text_width(size, weight, text) <= max_w {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let candidate: String = chars[..mid].iter().collect::<String>() + "…";
            if self.text_width(size, weight, &candidate) <= max_w {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut out: String = chars[..lo].iter().collect();
        out.push('…');
        out
    }

    /// Draw text with baseline at logical `baseline`; returns logical width.
    fn text(
        &mut self,
        x: f32,
        baseline: f32,
        size: f32,
        weight: u8,
        color: Rgba,
        text: &str,
    ) -> f32 {
        let s = self.s;
        let px = size * s;
        let pen_start = x * s;
        let mut pen_x = pen_start;
        let baseline_px = baseline * s;
        let width = self.w();
        let height = self.h();
        let TextEngine {
            regular,
            semibold,
            bold,
            cache,
        } = &mut *self.eng;
        let font: &Font = match weight {
            WEIGHT_BOLD => bold,
            WEIGHT_SEMIBOLD => semibold,
            _ => regular,
        };
        let size_key = (px * 4.0).round().max(1.0) as u32;
        for ch in text.chars() {
            let key = (weight, ch, size_key);
            let (m, bitmap) = cache.entry(key).or_insert_with(|| font.rasterize(ch, px));
            let advance = m.advance_width;
            if ch != ' ' && !bitmap.is_empty() {
                let top = baseline_px - (m.ymin + m.height as i32) as f32;
                let gx = (pen_x + m.xmin as f32).round() as i32;
                let gy = top.round() as i32;
                blend_glyph(self.pix.data_mut(), width, height, gx, gy, m, bitmap, color);
            }
            pen_x += advance;
        }
        (pen_x - pen_start) / s
    }

    fn text_fit(
        &mut self,
        x: f32,
        baseline: f32,
        size: f32,
        weight: u8,
        color: Rgba,
        text: &str,
        max_w: f32,
    ) -> f32 {
        let fitted = self.fit_text(size, weight, text, max_w);
        self.text(x, baseline, size, weight, color, &fitted)
    }

    fn text_right(
        &mut self,
        right: f32,
        baseline: f32,
        size: f32,
        weight: u8,
        color: Rgba,
        text: &str,
    ) -> f32 {
        let w = self.text_width(size, weight, text);
        self.text(right - w, baseline, size, weight, color, text);
        w
    }

    fn text_center(
        &mut self,
        cx: f32,
        baseline: f32,
        size: f32,
        weight: u8,
        color: Rgba,
        text: &str,
    ) -> f32 {
        let w = self.text_width(size, weight, text);
        self.text(cx - w / 2.0, baseline, size, weight, color, text);
        w
    }
}

// ---------------------------------------------------------------------------
// Layout, state and messages
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Idle,
    Running,
    Success,
    Error,
}

#[derive(Clone, Debug, Default)]
struct Hover {
    primary: bool,
    close: bool,
    min: bool,
    checkbox: Option<usize>,
}

struct Layout {
    w: f32,
    h: f32,
    titlebar_h: f32,
    close_btn: (f32, f32, f32, f32),
    min_btn: (f32, f32, f32, f32),
    info: (f32, f32, f32, f32),
    main: (f32, f32, f32, f32),
    log: (f32, f32, f32, f32),
    primary: (f32, f32, f32, f32),
    checkboxes: Vec<(f32, f32, f32, f32)>,
}

fn hit(r: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= r.0 && x <= r.0 + r.2 && y >= r.1 && y <= r.1 + r.3
}

fn status_pill_for(phase: Phase) -> (&'static str, Rgba, Rgba) {
    match phase {
        Phase::Idle => ("Ожидание", rgb(0x1A2740), rgb(0xA3B5D2)),
        Phase::Running => ("Выполняется", rgb(0x17325A), rgb(0x93C0FF)),
        Phase::Success => ("Успешно", GOOD_BG, GOOD_TEXT),
        Phase::Error => ("Ошибка", BAD_BG, BAD_TEXT),
    }
}

fn compute_layout(cfg: &GuiConfig) -> Layout {
    let w = cfg.logical_width;
    let h = cfg.logical_height;
    let m = 28.0f32;
    let rows = cfg.rows.len().max(1) as f32;
    let info_y = 96.0f32;
    let info_h = 44.0 + rows * 23.0 + 12.0;
    let main_y = info_y + info_h + 14.0;
    let main_h = if cfg.options.is_empty() { 148.0 } else { 172.0 };
    let log_y = main_y + main_h + 14.0;
    let log_h = (h - log_y - 86.0).max(84.0);
    let mut checkboxes = Vec::new();
    if !cfg.options.is_empty() {
        let n = cfg.options.len() as f32;
        let item_w = (w - 2.0 * m - 22.0) / n;
        for i in 0..cfg.options.len() {
            checkboxes.push((
                m + 24.0 + i as f32 * item_w,
                main_y + 121.0,
                item_w - 12.0,
                30.0,
            ));
        }
    }
    Layout {
        w,
        h,
        titlebar_h: 84.0,
        close_btn: (w - 46.0, 26.0, 32.0, 32.0),
        min_btn: (w - 86.0, 26.0, 32.0, 32.0),
        info: (m, info_y, w - 2.0 * m, info_h),
        main: (m, main_y, w - 2.0 * m, main_h),
        log: (m, log_y, w - 2.0 * m, log_h),
        primary: (w - m - 200.0, h - 62.0, 200.0, 44.0),
        checkboxes,
    }
}

enum UiMsg {
    Event(OpEvent),
    Done(Result<FlowSuccess, OpError>),
}

struct AppState {
    cfg: GuiConfig,
    action: Option<FlowAction>,
    hwnd: HWND,
    scale: f32,
    width: i32,
    height: i32,
    phase: Phase,
    checkbox_states: Vec<bool>,
    hover: Hover,
    percent: f32,
    step_title: String,
    step_detail: String,
    log_lines: VecDeque<String>,
    rx: Option<Receiver<UiMsg>>,
    rows: Vec<InfoRow>,
    info_title: String,
    text: TextEngine,
    frame_buf: Vec<u32>,
    success: Option<FlowSuccess>,
    error: Option<OpError>,
    /// Shared with the worker thread while an action is running.
    cancel: Option<Arc<AtomicBool>>,
}

const TIMER_ID: usize = 1;
// Deferred window actions posted to ourselves so `DestroyWindow`/`ShowWindow`
// never run while the thread-local state is mutably borrowed (their messages
// re-enter the window procedure synchronously).
const WM_APP_CLOSE: u32 = WM_APP + 1;
const WM_APP_MINIMIZE: u32 = WM_APP + 2;

thread_local! {
    static STATE: std::cell::RefCell<Option<Box<AppState>>> = const { std::cell::RefCell::new(None) };
}

impl AppState {
    fn layout(&self) -> Layout {
        compute_layout(&self.cfg)
    }

    fn push_log(&mut self, raw: &str) {
        let mut line = raw.replace(['\r', '\n'], " ");
        if line.starts_with('[') {
            if let Some(pos) = line.find("] ") {
                if pos <= 24 {
                    let time = line[1..pos]
                        .split_whitespace()
                        .last()
                        .unwrap_or("")
                        .to_string();
                    if !time.is_empty() && time.contains(':') {
                        line = format!("{time}  {}", &line[pos + 2..]);
                    } else {
                        line = line[pos + 2..].to_string();
                    }
                }
            }
        }
        // Truncate on a UTF-8 character boundary (never by raw byte index).
        if line.chars().count() > 800 {
            line = crate::common::truncate_chars(&line, 800);
        }
        self.log_lines.push_back(line);
        while self.log_lines.len() > 600 {
            self.log_lines.pop_front();
        }
    }

    fn push_summary_line(&mut self, text: &str) {
        let ts = local_timestamp();
        let time = ts.split_whitespace().last().unwrap_or("");
        let mut s = text.replace(['\r', '\n'], " ");
        if s.chars().count() > 800 {
            s = crate::common::truncate_chars(&s, 800);
        }
        self.log_lines.push_back(format!("{time}  {s}"));
        while self.log_lines.len() > 600 {
            self.log_lines.pop_front();
        }
    }

    fn start_action(&mut self) {
        if self.phase != Phase::Idle {
            return;
        }
        let Some(action) = self.action.clone() else {
            return;
        };
        let states = self.checkbox_states.clone();
        self.phase = Phase::Running;
        self.percent = 0.0;
        self.step_title = "Подготовка…".into();
        self.step_detail = "Пожалуйста, не закрывайте окно до завершения операции".into();
        self.hover = Hover::default();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let (tx, rx): (Sender<UiMsg>, Receiver<UiMsg>) = std::sync::mpsc::channel();
        self.rx = Some(rx);
        let tx_thread = tx.clone();
        let spawn = std::thread::Builder::new()
            .name("luma-setup-worker".into())
            .spawn(move || {
                let mut sink = |ev: OpEvent| {
                    let _ = tx_thread.send(UiMsg::Event(ev));
                };
                let result = action(&states, cancel.as_ref(), &mut sink);
                let _ = tx_thread.send(UiMsg::Done(result));
            });
        if let Err(e) = spawn {
            self.phase = Phase::Error;
            self.error =
                Some(OpError::new("Не удалось запустить фоновую операцию").detail(e.to_string()));
            self.rx = None;
            self.cancel = None;
            self.push_summary_line(&format!("Ошибка запуска потока: {e}"));
        }
        self.invalidate();
    }

    /// Ask the running worker to stop. The window stays open until the worker
    /// returns (it rolls back any partial changes and reports cancellation).
    fn request_cancel(&mut self) {
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::Relaxed);
            self.step_title = "Отмена…".into();
            self.step_detail = "Операция останавливается, изменения отменяются".into();
            self.push_log("Запрошена отмена операции");
            self.invalidate();
        }
    }

    fn poll_worker(&mut self) -> bool {
        let mut changed = false;
        let Some(rx) = self.rx.take() else {
            return false;
        };
        loop {
            match rx.try_recv() {
                Ok(UiMsg::Event(ev)) => {
                    changed = true;
                    match ev {
                        OpEvent::Progress {
                            percent,
                            title,
                            detail,
                        } => {
                            self.percent = percent.clamp(0.0, 100.0);
                            self.step_title = title;
                            self.step_detail = detail;
                        }
                        OpEvent::Log(line) => self.push_log(&line),
                    }
                }
                Ok(UiMsg::Done(result)) => {
                    changed = true;
                    self.cancel = None;
                    match result {
                        Ok(success) => {
                            self.phase = Phase::Success;
                            self.percent = 100.0;
                            self.step_title = success.headline.clone();
                            self.step_detail = success.detail.clone();
                            if !success.rows.is_empty() {
                                self.rows = success.rows.clone();
                                self.info_title = success.summary_title.clone();
                            }
                            for l in &success.lines {
                                self.push_summary_line(l);
                            }
                            self.push_summary_line(&format!("Готово: {}", success.headline));
                            self.success = Some(success);
                        }
                        Err(err) => {
                            self.phase = Phase::Error;
                            self.percent = 0.0;
                            self.push_summary_line(&format!("Ошибка: {}", err.message));
                            if !err.detail.is_empty() {
                                self.push_summary_line(&err.detail);
                            }
                            if err.rolled_back {
                                self.push_summary_line(
                                    "Изменения отменены; предыдущее состояние восстановлено.",
                                );
                            }
                            if let Some(log) = &err.log_file {
                                self.push_summary_line(&format!("Журнал: {}", log.display()));
                            }
                            self.error = Some(err);
                        }
                    }
                    // Channel finished; `self.rx` stays None.
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.rx = Some(rx);
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.cancel = None;
                    if self.phase == Phase::Running {
                        self.phase = Phase::Error;
                        self.error = Some(OpError::new("Фоновая операция неожиданно завершилась"));
                        self.push_summary_line("Ошибка: фоновая операция неожиданно завершилась");
                    }
                    changed = true;
                    break;
                }
            }
        }
        if changed {
            self.invalidate();
        }
        changed
    }

    fn invalidate(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            }
        }
    }

    fn tick(&mut self) {
        // Progress bar is updated by events; also handle worker polling.
        self.poll_worker();
    }

    fn try_close(&mut self) {
        if self.phase == Phase::Running {
            // Closing the window requests cancellation; the window closes once
            // the worker has stopped and rolled back.
            self.request_cancel();
            return;
        }
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_APP_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn primary_click(&mut self) {
        match self.phase {
            Phase::Idle => self.start_action(),
            Phase::Running => self.request_cancel(),
            Phase::Success => self.try_close(),
            Phase::Error => {
                if self.cfg.retry_on_error && self.action.is_some() {
                    self.phase = Phase::Idle;
                    self.error = None;
                    self.percent = 0.0;
                    self.hover = Hover::default();
                    self.push_summary_line("Повторная попытка…");
                    self.start_action();
                } else {
                    self.try_close();
                }
            }
        }
    }

    /// Enter key: starts the action in Idle, closes/retries on result screens,
    /// and is deliberately ignored while an operation is running (Enter must
    /// never accidentally cancel a running install/update).
    fn enter_key(&mut self) {
        if self.phase == Phase::Running {
            return;
        }
        self.primary_click();
    }

    fn on_mouse_move(&mut self, lx: f32, ly: f32) {
        let lay = self.layout();
        let mut h = Hover {
            primary: hit(lay.primary, lx, ly),
            close: hit(lay.close_btn, lx, ly),
            min: hit(lay.min_btn, lx, ly),
            checkbox: None,
        };
        if self.phase == Phase::Idle {
            for (i, cb) in lay.checkboxes.iter().enumerate() {
                if hit(*cb, lx, ly) {
                    h.checkbox = Some(i);
                }
            }
        }
        if !(h.primary == self.hover.primary
            && h.close == self.hover.close
            && h.min == self.hover.min
            && h.checkbox == self.hover.checkbox)
        {
            self.hover = h;
            self.invalidate();
        }
    }

    fn on_click(&mut self, lx: f32, ly: f32) {
        let lay = self.layout();
        if hit(lay.close_btn, lx, ly) {
            self.try_close();
            return;
        }
        if hit(lay.min_btn, lx, ly) {
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = PostMessageW(Some(self.hwnd), WM_APP_MINIMIZE, WPARAM(0), LPARAM(0));
                }
            }
            return;
        }
        if self.phase == Phase::Idle {
            for (i, cb) in lay.checkboxes.iter().enumerate() {
                if hit(*cb, lx, ly) {
                    if let Some(v) = self.checkbox_states.get_mut(i) {
                        *v = !*v;
                    }
                    self.invalidate();
                    return;
                }
            }
        }
        if hit(lay.primary, lx, ly) {
            self.primary_click();
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            let handled = STATE.with(|cell| {
                let b = cell.borrow();
                let st = b.as_ref()?;
                let lx = pt.x as f32 / st.scale;
                let ly = pt.y as f32 / st.scale;
                let lay = st.layout();
                if ly >= 6.0
                    && ly <= lay.titlebar_h
                    && !hit(lay.close_btn, lx, ly)
                    && !hit(lay.min_btn, lx, ly)
                {
                    Some(HTCAPTION as isize)
                } else {
                    Some(HTCLIENT as isize)
                }
            });
            LRESULT(handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam).0))
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.0.is_null() {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.hwnd = hwnd;
                        render_and_blit(st, hdc);
                    }
                });
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.tick();
                    }
                });
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let px = (lparam.0 & 0xFFFF) as i16 as i32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let s = st.scale;
                    st.on_mouse_move(px as f32 / s, py as f32 / s);
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let px = (lparam.0 & 0xFFFF) as i16 as i32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let s = st.scale;
                    st.on_click(px as f32 / s, py as f32 / s);
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_RETURN.0 {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.enter_key();
                    }
                });
                return LRESULT(0);
            }
            if vk == VK_ESCAPE.0 {
                STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.try_close();
                    }
                });
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.try_close();
                }
            });
            LRESULT(0)
        }
        m if m == WM_APP_CLOSE => {
            // No state borrow is held here; WM_DESTROY below can safely take it.
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        m if m == WM_APP_MINIMIZE => {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TIMER_ID);
            STATE.with(|cell| {
                cell.borrow_mut().take();
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let rect = *(lparam.0 as *const RECT);
            let new_w = (rect.right - rect.left).max(200);
            let new_h = (rect.bottom - rect.top).max(200);
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if new_dpi >= 72 {
                        st.scale = new_dpi as f32 / 96.0;
                    }
                    st.width = new_w;
                    st.height = new_h;
                }
            });
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                new_w,
                new_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn render_frame(st: &mut AppState) -> (i32, i32) {
    let scale = st.scale;
    let width = st.width.max(100);
    let height = st.height.max(100);
    let mut pix = match Pixmap::new(width as u32, height as u32) {
        Some(p) => p,
        None => return (width, height),
    };
    let fw = width as f32 / scale;
    let fh = height as f32 / scale;
    let mut cfg_layout = compute_layout(&st.cfg);
    cfg_layout.w = fw;
    cfg_layout.h = fh;
    let lay = cfg_layout;
    // Recompute horizontal/footer positions for actual client size.
    let m = 28.0f32;
    let info_rect = (m, lay.info.1, (fw - 2.0 * m).max(50.0), lay.info.3);
    let main_rect = (m, lay.main.1, (fw - 2.0 * m).max(50.0), lay.main.3);
    let log_rect = (
        m,
        lay.log.1,
        (fw - 2.0 * m).max(50.0),
        (fh - lay.log.1 - 86.0).max(60.0),
    );
    let primary_rect = (fw - m - 200.0, fh - 62.0, 200.0, 44.0);
    let close_btn = (fw - 46.0, 26.0, 32.0, 32.0);
    let min_btn = (fw - 86.0, 26.0, 32.0, 32.0);
    let checkbox_rects: Vec<(f32, f32, f32, f32)> = if st.cfg.options.is_empty() {
        Vec::new()
    } else {
        let n = st.cfg.options.len() as f32;
        let item_w = (fw - 2.0 * m - 22.0) / n;
        (0..st.cfg.options.len())
            .map(|i| {
                (
                    m + 24.0 + i as f32 * item_w,
                    lay.main.1 + 121.0,
                    item_w - 12.0,
                    30.0,
                )
            })
            .collect()
    };
    let visible_lines = (((log_rect.3 - 48.0 - 10.0) / 19.5).floor() as usize).max(2);
    let (pill_label, pill_bg, pill_fg) = status_pill_for(st.phase);
    {
        let mut cv = Canvas {
            pix: &mut pix,
            eng: &mut st.text,
            s: scale,
        };

        // Background + subtle top-to-bottom tint (no visible banding: the
        // gradient fades smoothly into the base color across the window).
        cv.fill(BG);
        cv.fill_rrect_gradient(-40.0, -140.0, fw + 80.0, fh + 280.0, 0.0, BG_TOP, BG);

        // ---- Header ----
        cv.fill_rrect_gradient(28.0, 24.0, 46.0, 46.0, 14.0, ACCENT, CYAN);
        // Stylised brush/spark mark inside the tile.
        cv.polyline(
            &[(40.0, 58.0), (47.5, 44.0), (54.0, 37.0), (61.0, 35.0)],
            4.2,
            Rgba(255, 255, 255, 255),
        );
        cv.circle(62.0, 35.0, 3.2, Rgba(255, 255, 255, 255));
        cv.polyline(&[(39.0, 62.0), (52.0, 62.0)], 2.2, Rgba(255, 255, 255, 150));

        cv.text(88.0, 45.0, 21.0, WEIGHT_SEMIBOLD, TEXT, "Luma Overlay");
        cv.text_fit(
            88.0,
            65.0,
            12.5,
            WEIGHT_REGULAR,
            MUTED,
            &st.cfg.subtitle,
            fw - 88.0 - 170.0,
        );

        // Version badge (bounded: server-supplied strings are never rendered
        // unbounded, so a huge version cannot stall every paint).
        let badge = crate::common::truncate_chars(&st.cfg.badge.replace(['\r', '\n'], " "), 40);
        let btext_w = cv.text_width(12.0, WEIGHT_SEMIBOLD, &badge);
        let pill_w = btext_w + 22.0;
        let pill_h = 24.0;
        let pill_x = fw - 104.0 - pill_w;
        let pill_y = 37.0;
        cv.fill_rrect(pill_x, pill_y, pill_w, pill_h, 12.0, rgb(0x16284A));
        cv.stroke_rrect(pill_x, pill_y, pill_w, pill_h, 12.0, 1.0, rgb(0x2A467B));
        cv.text(
            pill_x + 11.0,
            pill_y + 16.3,
            12.0,
            WEIGHT_SEMIBOLD,
            rgb(0xA9C6FF),
            &badge,
        );

        // Window buttons.
        if st.hover.close {
            cv.fill_rrect(
                close_btn.0,
                close_btn.1,
                close_btn.2,
                close_btn.3,
                9.0,
                rgb(0xE5484D),
            );
        }
        let ccx = close_btn.0 + close_btn.2 / 2.0;
        let ccy = close_btn.1 + close_btn.3 / 2.0;
        let xcol = if st.hover.close {
            Rgba(255, 255, 255, 255)
        } else {
            MUTED
        };
        cv.polyline(&[(ccx - 4.5, ccy - 4.5), (ccx + 4.5, ccy + 4.5)], 1.7, xcol);
        cv.polyline(&[(ccx + 4.5, ccy - 4.5), (ccx - 4.5, ccy + 4.5)], 1.7, xcol);
        if st.hover.min {
            cv.fill_rrect(
                min_btn.0,
                min_btn.1,
                min_btn.2,
                min_btn.3,
                9.0,
                rgb(0x1B2942),
            );
        }
        let mcx = min_btn.0 + min_btn.2 / 2.0;
        let mcy = min_btn.1 + min_btn.3 / 2.0;
        let mcol = if st.hover.min {
            Rgba(255, 255, 255, 255)
        } else {
            MUTED
        };
        cv.polyline(&[(mcx - 5.0, mcy + 0.5), (mcx + 5.0, mcy + 0.5)], 1.7, mcol);

        // ---- Info card ----
        let (ix, iy, iw, ih) = info_rect;
        cv.fill_rrect(ix, iy, iw, ih, 16.0, CARD);
        cv.stroke_rrect(ix, iy, iw, ih, 16.0, 1.0, CARD_BORDER);
        cv.text_fit(
            ix + 22.0,
            iy + 27.0,
            12.5,
            WEIGHT_SEMIBOLD,
            rgb(0x9FB2D2),
            &st.info_title,
            iw - 44.0,
        );
        let label_x = ix + 40.0;
        let value_x = ix + 216.0;
        let value_w = (iw - (value_x - ix) - 22.0).max(60.0);
        let rows_snapshot = st.rows.clone();
        for (i, row) in rows_snapshot.iter().enumerate() {
            let ry = iy + 43.0 + i as f32 * 23.0;
            if ry + 12.0 > iy + ih {
                break;
            }
            let (dot, value_col) = match row.tone {
                RowTone::Good => (GOOD, rgb(0xE2EBFB)),
                RowTone::Bad => (BAD, rgb(0xFFC0C0)),
                RowTone::Warn => (WARN, WARN_TEXT),
                RowTone::Neutral => (ACCENT, rgb(0xDCE6F7)),
            };
            cv.circle(ix + 27.0, ry + 3.0, 3.5, dot);
            cv.text_fit(
                label_x,
                ry + 7.5,
                12.5,
                WEIGHT_REGULAR,
                MUTED,
                &row.label,
                value_x - label_x - 16.0,
            );
            cv.text_fit(
                value_x,
                ry + 7.5,
                12.5,
                WEIGHT_REGULAR,
                value_col,
                &row.value,
                value_w,
            );
        }

        // ---- Main progress card ----
        let (mx, my, mw, mh) = main_rect;
        let main_border = match st.phase {
            Phase::Success => rgb(0x1E5A4A),
            Phase::Error => rgb(0x6B2530),
            _ => CARD_BORDER,
        };
        cv.fill_rrect(mx, my, mw, mh, 16.0, CARD);
        cv.stroke_rrect(mx, my, mw, mh, 16.0, 1.0, main_border);

        let pl_w = cv.text_width(11.5, WEIGHT_SEMIBOLD, pill_label) + 30.0;
        let pl_x = mx + mw - 22.0 - pl_w;
        let pl_y = my + 18.0;
        cv.fill_rrect(pl_x, pl_y, pl_w, 24.0, 12.0, pill_bg);
        cv.circle(pl_x + 12.0, pl_y + 12.0, 3.0, pill_fg);
        cv.text(
            pl_x + 20.0,
            pl_y + 16.0,
            11.5,
            WEIGHT_SEMIBOLD,
            pill_fg,
            pill_label,
        );

        let (headline, detail) = match st.phase {
            Phase::Idle => (st.cfg.initial_title.clone(), st.cfg.initial_detail.clone()),
            Phase::Running => (st.step_title.clone(), st.step_detail.clone()),
            Phase::Success => st
                .success
                .as_ref()
                .map(|s| (s.headline.clone(), s.detail.clone()))
                .unwrap_or_else(|| (st.step_title.clone(), st.step_detail.clone())),
            Phase::Error => {
                let msg = st
                    .error
                    .as_ref()
                    .map(|e| e.message.clone())
                    .unwrap_or_else(|| "Не удалось выполнить операцию".into());
                ("Не удалось выполнить операцию".to_string(), msg)
            }
        };
        let title_color = match st.phase {
            Phase::Error => rgb(0xFFD0D0),
            _ => TEXT,
        };
        cv.text_fit(
            mx + 22.0,
            my + 36.0,
            16.0,
            WEIGHT_SEMIBOLD,
            title_color,
            &headline,
            (pl_x - 14.0) - (mx + 22.0),
        );
        cv.text_fit(
            mx + 22.0,
            my + 59.0,
            12.5,
            WEIGHT_REGULAR,
            MUTED,
            &detail,
            mw - 44.0,
        );

        // Progress bar.
        let bar_x = mx + 22.0;
        let bar_y = my + 76.0;
        let bar_w = mw - 44.0 - 52.0;
        let bar_h = 10.0;
        cv.fill_rrect(bar_x, bar_y, bar_w, bar_h, bar_h / 2.0, TRACK);
        let pct = st.percent.clamp(0.0, 100.0);
        if pct > 0.5 {
            let fill_w = (bar_w * pct / 100.0).max(bar_h);
            let fill_color = match st.phase {
                Phase::Success => GOOD,
                Phase::Error => BAD,
                _ => ACCENT,
            };
            if matches!(st.phase, Phase::Running | Phase::Idle) {
                cv.fill_rrect_gradient(bar_x, bar_y, fill_w, bar_h, bar_h / 2.0, ACCENT, CYAN);
            } else {
                cv.fill_rrect(bar_x, bar_y, fill_w, bar_h, bar_h / 2.0, fill_color);
            }
        }
        let pct_text = format!("{}%", pct.round() as i32);
        let pct_col = match st.phase {
            Phase::Success => GOOD_TEXT,
            Phase::Error => BAD_TEXT,
            _ => rgb(0xC7D5EC),
        };
        cv.text_right(
            mx + mw - 22.0,
            bar_y + bar_h / 2.0 + 4.5,
            12.5,
            WEIGHT_SEMIBOLD,
            pct_col,
            &pct_text,
        );

        // Options (checkboxes).
        let opts: Vec<(String, bool)> = st
            .cfg
            .options
            .iter()
            .enumerate()
            .map(|(i, (label, _))| (label.clone(), *st.checkbox_states.get(i).unwrap_or(&false)))
            .collect();
        for (i, (label, checked)) in opts.iter().enumerate() {
            let Some(rect) = checkbox_rects.get(i) else {
                continue;
            };
            let interactive = st.phase == Phase::Idle;
            let hovered = st.hover.checkbox == Some(i) && interactive;
            let row_y = rect.1 + 4.0;
            if hovered {
                cv.fill_rrect(
                    rect.0 - 8.0,
                    rect.1 - 2.0,
                    rect.2 + 12.0,
                    26.0,
                    9.0,
                    rgb(0x162238),
                );
            }
            let (box_fill, box_stroke) = if *checked {
                if interactive {
                    (ACCENT, ACCENT)
                } else {
                    (rgb(0x2A4A85), rgb(0x2A4A85))
                }
            } else {
                (
                    rgb(0x16233A),
                    if hovered {
                        rgb(0x4B6A9A)
                    } else {
                        rgb(0x334A6E)
                    },
                )
            };
            cv.fill_rrect(rect.0, row_y, 18.0, 18.0, 5.0, box_fill);
            if !*checked {
                cv.stroke_rrect(rect.0, row_y, 18.0, 18.0, 5.0, 1.3, box_stroke);
            }
            if *checked {
                let chk = if interactive {
                    Rgba(255, 255, 255, 255)
                } else {
                    Rgba(0x9D, 0xB6, 0xE8, 255)
                };
                cv.polyline(
                    &[
                        (rect.0 + 4.3, row_y + 9.3),
                        (rect.0 + 7.8, row_y + 12.7),
                        (rect.0 + 13.8, row_y + 5.6),
                    ],
                    2.0,
                    chk,
                );
            }
            let label_col = if interactive { TEXT } else { MUTED };
            cv.text_fit(
                rect.0 + 27.0,
                row_y + 13.5,
                13.0,
                WEIGHT_REGULAR,
                label_col,
                label,
                rect.2 - 34.0,
            );
        }

        // ---- Log card ----
        let (lx, ly, lw, lh) = log_rect;
        cv.fill_rrect(lx, ly, lw, lh, 16.0, LOG_BG);
        cv.stroke_rrect(lx, ly, lw, lh, 16.0, 1.0, rgb(0x1B2942));
        cv.text(
            lx + 22.0,
            ly + 27.0,
            12.5,
            WEIGHT_SEMIBOLD,
            rgb(0x93A7C8),
            "Журнал выполнения",
        );
        cv.text_right(
            lx + lw - 22.0,
            ly + 27.0,
            11.5,
            WEIGHT_REGULAR,
            FAINT,
            "подробности сохраняются в .log",
        );
        let lines: Vec<String> = st
            .log_lines
            .iter()
            .rev()
            .take(visible_lines)
            .cloned()
            .collect();
        let line_h = 19.5f32;
        let bottom_baseline = ly + lh - 14.0;
        let start_baseline = bottom_baseline - (lines.len().saturating_sub(1)) as f32 * line_h;
        let max_text_w = lw - 44.0;
        for (idx, line) in lines.iter().enumerate().rev() {
            // idx == lines.len()-1 is the oldest visible line (top).
            let age = lines.len() - 1 - idx; // 0 = newest
            let col = if age == 0 {
                if line.contains("Ошибка") || line.contains("ОШИБКА") || line.contains("ошибк")
                {
                    BAD_TEXT
                } else if line.contains("Готово")
                    || line.contains("завершен")
                    || line.contains("подтвержд")
                {
                    GOOD_TEXT
                } else {
                    TEXT_SOFT
                }
            } else if line.contains("Ошибка") || line.contains("ОШИБКА") {
                rgb(0xC98585)
            } else if age <= 2 {
                rgb(0x9DB0CF)
            } else {
                rgb(0x7589A8)
            };
            let y = start_baseline + idx as f32 * line_h;
            if !line.is_empty() {
                cv.text_fit(lx + 22.0, y, 12.0, WEIGHT_REGULAR, col, line, max_text_w);
            }
        }
        if lines.is_empty() {
            cv.text(
                lx + 22.0,
                start_baseline,
                12.0,
                WEIGHT_REGULAR,
                FAINT,
                "События появятся здесь после запуска операции.",
            );
        }

        // ---- Footer ----
        let (bx, by, bw, bh) = primary_rect;
        // While an operation is running the primary button acts as "Отменить".
        let btn_fill = match st.phase {
            Phase::Idle => {
                if st.hover.primary {
                    ACCENT_HOVER
                } else {
                    ACCENT
                }
            }
            Phase::Running => {
                if st.hover.primary {
                    rgb(0x5A2630)
                } else {
                    rgb(0x3A1F28)
                }
            }
            Phase::Success => {
                if st.hover.primary {
                    rgb(0x27B585)
                } else {
                    rgb(0x1FA37A)
                }
            }
            Phase::Error => {
                if st.hover.primary {
                    rgb(0x2C3E61)
                } else {
                    rgb(0x243452)
                }
            }
        };
        // Soft accent shadow under active primary button.
        if matches!(st.phase, Phase::Idle | Phase::Success) {
            cv.fill_rrect(bx + 4.0, by + 5.0, bw - 8.0, bh, 12.0, rgba(0x3B6FE0, 46));
        }
        cv.fill_rrect(bx, by, bw, bh, 12.0, btn_fill);
        let btn_label = match st.phase {
            Phase::Idle => st.cfg.primary_label.clone(),
            Phase::Running => "Отменить".to_string(),
            Phase::Success => "Готово".to_string(),
            Phase::Error => {
                if st.cfg.retry_on_error && st.action.is_some() {
                    "Повторить проверку".to_string()
                } else {
                    "Закрыть".to_string()
                }
            }
        };
        let btn_text_col = match st.phase {
            Phase::Running => rgb(0xFFD6D6),
            Phase::Idle | Phase::Success => ACCENT_TEXT,
            Phase::Error => rgb(0xD6E1F5),
        };
        cv.text_center(
            bx + bw / 2.0,
            by + bh / 2.0 + 5.2,
            14.5,
            WEIGHT_SEMIBOLD,
            btn_text_col,
            &btn_label,
        );

        let hint = match st.phase {
            Phase::Idle => st.cfg.hint.clone(),
            Phase::Running => {
                "Идёт операция — «Отменить», Esc или закрытие окна остановит её".to_string()
            }
            Phase::Success => "Enter — закрыть окно".to_string(),
            Phase::Error => {
                if st.cfg.retry_on_error && st.action.is_some() {
                    "Enter — повторить проверку • Esc — закрыть окно".to_string()
                } else {
                    "Enter — закрыть окно".to_string()
                }
            }
        };
        let hint_w = (bx - m - 18.0).max(60.0);
        cv.text_fit(
            m,
            by + bh / 2.0 + 4.5,
            12.5,
            WEIGHT_REGULAR,
            FAINT,
            &hint,
            hint_w,
        );
    }

    // Convert RGBA pixmap data to BGRA u32 for GDI.
    let data = pix.data();
    st.frame_buf.clear();
    st.frame_buf.reserve((width * height) as usize);
    for px in data.chunks_exact(4) {
        let v = (px[2] as u32)
            | ((px[1] as u32) << 8)
            | ((px[0] as u32) << 16)
            | ((px[3] as u32) << 24);
        st.frame_buf.push(v);
    }
    (width, height)
}

fn render_and_blit(st: &mut AppState, hdc: windows::Win32::Graphics::Gdi::HDC) {
    let (w, h) = render_frame(st);
    if w <= 0 || h <= 0 || st.frame_buf.len() < (w * h) as usize {
        return;
    }
    unsafe {
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let _ = SetStretchBltMode(hdc, COLORONCOLOR);
        let _ = StretchDIBits(
            hdc,
            0,
            0,
            w,
            h,
            0,
            0,
            w,
            h,
            Some(st.frame_buf.as_ptr() as *const c_void),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn enable_dpi_awareness() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Fatal GUI startup errors with `windows_subsystem = "windows"` would be
/// invisible (stderr is not attached), so surface them in a message box.
fn show_fatal_error(message: &str) {
    let text = wide(&format!(
        "Не удалось запустить графический интерфейс Luma Overlay:\n{message}"
    ));
    let caption = wide("Luma Overlay");
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

/// Show the GUI and run the configured action when the user presses the
/// primary button (or Enter). Blocks until the window is closed.
pub fn run_gui(config: GuiConfig) -> Result<(), String> {
    let result = run_gui_inner(config);
    if let Err(e) = &result {
        show_fatal_error(e);
    }
    result
}

fn run_gui_inner(config: GuiConfig) -> Result<(), String> {
    enable_dpi_awareness();
    let text = TextEngine::load()?;
    let lay = compute_layout(&config);
    let dpi = unsafe {
        let d = GetDpiForSystem();
        if d == 0 {
            96
        } else {
            d
        }
    };
    let scale = dpi as f32 / 96.0;
    let width = (lay.w * scale).round() as i32;
    let height = (lay.h * scale).round() as i32;
    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    let x = ((screen_w - width) / 2).max(0);
    let y = ((screen_h - height) / 2 - 12).max(0);

    let checkbox_states: Vec<bool> = config.options.iter().map(|(_, v)| *v).collect();
    let rows = config.rows.clone();
    let info_title = config.info_title.clone();
    let action = config.action.clone();
    let autostart = config.initial_autostart;
    let title = config.window_title.clone();
    let state = AppState {
        cfg: config,
        action,
        hwnd: HWND::default(),
        scale,
        width,
        height,
        phase: Phase::Idle,
        checkbox_states,
        hover: Hover::default(),
        percent: 0.0,
        step_title: String::new(),
        step_detail: String::new(),
        log_lines: VecDeque::new(),
        rx: None,
        rows,
        info_title,
        text,
        frame_buf: Vec::new(),
        success: None,
        error: None,
        cancel: None,
    };
    STATE.with(|cell| {
        *cell.borrow_mut() = Some(Box::new(state));
    });

    unsafe {
        let hinstance = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
        let cursor = LoadCursorW(None, IDC_ARROW).map_err(|e| format!("LoadCursorW: {e}"))?;
        let class_name = w!("LumaOverlaySetupWindow");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance.into(),
            hIcon: Default::default(),
            hCursor: cursor,
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: class_name,
            hIconSm: Default::default(),
        };
        if RegisterClassExW(&wc) == 0 {
            let err = windows::core::Error::from_thread();
            // ERROR_CLASS_ALREADY_EXISTS (1410) is harmless in the same process.
            if err.code().0 != 0x8007_0582u32 as i32 {
                STATE.with(|cell| {
                    cell.borrow_mut().take();
                });
                return Err(format!("RegisterClassExW: {err}"));
            }
        }
        let title_w = wide(&title);
        let hwnd = match CreateWindowExW(
            WS_EX_APPWINDOW,
            class_name,
            PCWSTR(title_w.as_ptr()),
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            Some(hinstance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                STATE.with(|cell| {
                    cell.borrow_mut().take();
                });
                return Err(format!("CreateWindowExW: {e}"));
            }
        };
        // DWM rounded corners + subtle border (Windows 11; ignored on older systems).
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let border_color: u32 = 0x0045_2D1F; // COLORREF 0x00BBGGRR (#1F2D45)
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const _ as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
        STATE.with(|cell| {
            if let Some(st) = cell.borrow_mut().as_mut() {
                st.hwnd = hwnd;
            }
        });
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetTimer(Some(hwnd), TIMER_ID, 40, None);

        // Start the background operation (e.g. update check) immediately so
        // the window appears at once and the network never blocks startup.
        if autostart {
            STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    st.start_action();
                }
            });
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    STATE.with(|cell| {
        cell.borrow_mut().take();
    });
    Ok(())
}
