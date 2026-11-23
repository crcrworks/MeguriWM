//! Shared data contracts across `meguribar` subsystems (`docs/design/bar.md`).
//!
//! Everything here is pure Rust and `Send` so snapshots, geometry, input
//! events, and provider updates cross thread boundaries cleanly without
//! holding Lua functions or AppKit objects.

use std::collections::BTreeMap;

use meguri_ipc::{MAX_LINGER_MS, ReserveEntryDto, StateDto};
use serde_json::Value;

// ---------------------------------------------------------------------------
// Geometry & Color
// ---------------------------------------------------------------------------

/// Axis-aligned rectangle in points with a top-left origin.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn contains(self, x: f64, y: f64) -> bool {
        !self.is_empty() && x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        if x1 <= x0 || y1 <= y0 {
            Self::ZERO
        } else {
            Self::new(x0, y0, x1 - x0, y1 - y0)
        }
    }
}

/// Four-sided spacing in points.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Edges {
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl Edges {
    pub const ZERO: Self = Self {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    };

    pub const fn uniform(v: f64) -> Self {
        Self {
            top: v,
            right: v,
            bottom: v,
            left: v,
        }
    }

    pub const fn xy(x: f64, y: f64) -> Self {
        Self {
            top: y,
            right: x,
            bottom: y,
            left: x,
        }
    }
}

/// sRGB color with straight alpha in `[0.0, 1.0]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Default for Color {
    fn default() -> Self {
        Self::TRANSPARENT
    }
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
    pub const WHITE: Self = Self {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    pub const BLACK: Self = Self {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    };

    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    /// Parses `#RGB`, `#RGBA`, `#RRGGBB`, or `#RRGGBBAA` (case-insensitive).
    pub fn parse_hex(input: &str) -> Option<Self> {
        let hex = input.trim().strip_prefix('#')?;
        let byte = |s: &str| u8::from_str_radix(s, 16).ok();
        let nibble = |s: &str| u8::from_str_radix(s, 16).ok().map(|v| v * 17);
        let (r, g, b, a) = match hex.len() {
            3 => (
                nibble(&hex[0..1])?,
                nibble(&hex[1..2])?,
                nibble(&hex[2..3])?,
                255,
            ),
            4 => (
                nibble(&hex[0..1])?,
                nibble(&hex[1..2])?,
                nibble(&hex[2..3])?,
                nibble(&hex[3..4])?,
            ),
            6 => (byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?, 255),
            8 => (
                byte(&hex[0..2])?,
                byte(&hex[2..4])?,
                byte(&hex[4..6])?,
                byte(&hex[6..8])?,
            ),
            _ => return None,
        };
        Some(Self {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    /// CSS-like angle in degrees: 0 = bottom-to-top, 90 = left-to-right, 180 = top-to-bottom.
    pub angle_deg: f32,
    pub stops: Vec<(f32, Color)>,
}

// ---------------------------------------------------------------------------
// Typography & Backdrop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FontWeight {
    UltraLight,
    Thin,
    Light,
    Regular,
    #[default]
    Medium,
    Semibold,
    Bold,
    Heavy,
    Black,
}

impl FontWeight {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ultralight" | "ultra_light" | "100" => Some(Self::UltraLight),
            "thin" | "200" => Some(Self::Thin),
            "light" | "300" => Some(Self::Light),
            "regular" | "normal" | "400" => Some(Self::Regular),
            "medium" | "500" => Some(Self::Medium),
            "semibold" | "semi_bold" | "600" => Some(Self::Semibold),
            "bold" | "700" => Some(Self::Bold),
            "heavy" | "800" => Some(Self::Heavy),
            "black" | "900" => Some(Self::Black),
            _ => None,
        }
    }

    /// Approximate AppKit / CoreText normalized weight (`NSFontWeight*` range `[-0.8, 0.62]`).
    pub fn as_apple_weight(self) -> f64 {
        match self {
            Self::UltraLight => -0.8,
            Self::Thin => -0.6,
            Self::Light => -0.4,
            Self::Regular => 0.0,
            Self::Medium => 0.23,
            Self::Semibold => 0.3,
            Self::Bold => 0.4,
            Self::Heavy => 0.56,
            Self::Black => 0.62,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub size: f32,
    pub weight: FontWeight,
    pub italic: bool,
    pub tabular: bool,
    pub letter_spacing: f32,
}

impl Default for FontSpec {
    fn default() -> Self {
        Self {
            family: "SF Pro Text".to_owned(),
            size: 12.0,
            weight: FontWeight::Medium,
            italic: false,
            tabular: false,
            letter_spacing: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GlassStyle {
    #[default]
    Regular,
    Clear,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BlurMaterial {
    #[default]
    HudWindow,
    Menu,
    Popover,
    Sidebar,
    HeaderView,
    UnderWindowBackground,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Backdrop {
    #[default]
    None,
    Glass {
        style: GlassStyle,
        tint: Option<Color>,
    },
    Blur {
        material: BlurMaterial,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionSpec {
    pub duration_s: f64,
}

// ---------------------------------------------------------------------------
// Bar configuration (`bar.config`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BarPosition {
    #[default]
    Top,
    Bottom,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BarAnchor {
    #[default]
    Visible,
    Screen,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum BarLevel {
    /// `kCGMainMenuWindowLevel - 1` (23).
    #[default]
    BelowMenubar,
    /// `NSStatusWindowLevel` (25).
    Status,
}

impl BarLevel {
    pub const fn window_level(self) -> isize {
        match self {
            Self::BelowMenubar => 23,
            Self::Status => 25,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum NotchMode {
    #[default]
    Split,
    Below,
    Ignore,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum NotchCenter {
    #[default]
    Hide,
    Left,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BarConfig {
    pub position: BarPosition,
    pub anchor: BarAnchor,
    pub height: f64,
    pub margin: Edges,
    pub level: BarLevel,
    pub notch_mode: NotchMode,
    pub notch_center: NotchCenter,
    pub hide_in_fullscreen: bool,
    pub fade_on_menubar_hover: bool,
    pub reserve: bool,
    pub linger_ms: u32,
    pub glass_spacing: f64,
    pub font: FontSpec,
    pub env: BTreeMap<String, String>,
    pub scroll_threshold: f64,
    pub scroll_momentum: bool,
    pub intervals: StatsIntervals,
}

/// Sampling periods of the polled `sys.*` providers, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsIntervals {
    pub cpu_ms: u32,
    pub memory_ms: u32,
    pub gpu_ms: u32,
    pub disk_ms: u32,
    pub network_ms: u32,
}

impl StatsIntervals {
    /// `host_statistics` gives a process only a few new readings a second.
    pub const MIN_MS: u32 = 250;
    pub const MAX_MS: u32 = 3_600_000;
}

impl Default for StatsIntervals {
    fn default() -> Self {
        Self {
            cpu_ms: 2000,
            memory_ms: 2000,
            gpu_ms: 2000,
            disk_ms: 10_000,
            network_ms: 2000,
        }
    }
}

impl Default for BarConfig {
    fn default() -> Self {
        Self {
            position: BarPosition::Top,
            anchor: BarAnchor::Visible,
            height: 32.0,
            margin: Edges {
                top: 4.0,
                left: 8.0,
                right: 8.0,
                bottom: 0.0,
            },
            level: BarLevel::BelowMenubar,
            notch_mode: NotchMode::Split,
            notch_center: NotchCenter::Hide,
            hide_in_fullscreen: true,
            fade_on_menubar_hover: false,
            reserve: true,
            linger_ms: 500.min(MAX_LINGER_MS),
            glass_spacing: 8.0,
            font: FontSpec::default(),
            env: BTreeMap::new(),
            scroll_threshold: 20.0,
            scroll_momentum: false,
            intervals: StatsIntervals::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Monitor & Notch Geometry (NSScreen-derived)
// ---------------------------------------------------------------------------

/// Physical notch region in display-local top-left coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NotchGeometry {
    pub x: f64,
    pub width: f64,
    pub height: f64,
}

/// Display geometry collected from `NSScreen` (works even without MeguriWM).
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub uuid: String,
    pub display_id: u32,
    pub name: String,
    /// Full display bounds in global top-left points.
    pub bounds: Rect,
    /// OS visible frame (menu bar & Dock removed) in global top-left points.
    pub visible: Rect,
    pub scale: f64,
    pub primary: bool,
    /// `NSScreen.safeAreaInsets.top` in points (0 when no notch).
    pub safe_top: f64,
    /// `NSScreen.auxiliaryTopLeftArea.width` in points (0 when no notch).
    pub aux_top_left_width: f64,
    /// `NSScreen.auxiliaryTopRightArea.width` in points (0 when no notch).
    pub aux_top_right_width: f64,
    pub notch: Option<NotchGeometry>,
}

impl MonitorInfo {
    /// Computes the display-local notch geometry from `bounds` and AppKit safe/aux areas.
    pub fn compute_notch(
        bounds_width: f64,
        safe_top: f64,
        aux_left_w: f64,
        aux_right_w: f64,
    ) -> Option<NotchGeometry> {
        if safe_top <= 0.0 || (aux_left_w <= 0.0 && aux_right_w <= 0.0) {
            return None;
        }
        let x0 = aux_left_w.clamp(0.0, bounds_width);
        let x1 = (bounds_width - aux_right_w).clamp(x0, bounds_width);
        let width = x1 - x0;
        if width <= 0.0 {
            return None;
        }
        Some(NotchGeometry {
            x: x0,
            width,
            height: safe_top,
        })
    }
}

// ---------------------------------------------------------------------------
// UI Tree (immutable snapshot Lua -> Main; zero closures)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct InteractiveFlags {
    pub click: bool,
    pub right_click: bool,
    pub middle_click: bool,
    pub hover: bool,
    pub scroll: bool,
    pub scroll_momentum: bool,
}

impl InteractiveFlags {
    pub fn any(self) -> bool {
        self.click || self.right_click || self.middle_click || self.hover || self.scroll
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum FlexDirection {
    #[default]
    Row,
    Column,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlignItems {
    Start,
    Center,
    End,
    Stretch,
    Baseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JustifyContent {
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// Visual properties that support `base_style ⊕ hover_style` merging.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VisualStyle {
    pub bg: Option<Color>,
    pub gradient: Option<Gradient>,
    pub border_color: Option<Color>,
    pub border_width: Option<f64>,
    pub radius: Option<f64>,
    pub opacity: Option<f32>,
    pub text_color: Option<Color>,
    pub icon_color: Option<Color>,
}

impl VisualStyle {
    /// Returns `self ⊕ overlay`: every `Some` field in `overlay` replaces `self`.
    pub fn merged(&self, overlay: &Self) -> Self {
        Self {
            bg: overlay.bg.or(self.bg),
            gradient: overlay.gradient.clone().or_else(|| self.gradient.clone()),
            border_color: overlay.border_color.or(self.border_color),
            border_width: overlay.border_width.or(self.border_width),
            radius: overlay.radius.or(self.radius),
            opacity: overlay.opacity.or(self.opacity),
            text_color: overlay.text_color.or(self.text_color),
            icon_color: overlay.icon_color.or(self.icon_color),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LayoutProps {
    pub direction: FlexDirection,
    pub gap: f64,
    pub padding: Edges,
    pub margin: Edges,
    pub width: Option<f64>,
    pub height: Option<f64>,
    pub min_width: Option<f64>,
    pub max_width: Option<f64>,
    pub min_height: Option<f64>,
    pub max_height: Option<f64>,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub align_items: Option<AlignItems>,
    pub justify_content: Option<JustifyContent>,
    pub overflow_hidden: bool,
    pub priority: i32,
}

impl Default for LayoutProps {
    fn default() -> Self {
        Self {
            direction: FlexDirection::Row,
            gap: 0.0,
            padding: Edges::ZERO,
            margin: Edges::ZERO,
            width: None,
            height: None,
            min_width: None,
            max_width: None,
            min_height: None,
            max_height: None,
            flex_grow: 0.0,
            flex_shrink: 0.0,
            align_items: None,
            justify_content: None,
            overflow_hidden: false,
            priority: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconSource {
    SfSymbol(String),
    AppBundle(String),
    AppPid(i32),
    File(String),
}

impl IconSource {
    pub fn parse(raw: &str) -> Option<Self> {
        if let Some(name) = raw.strip_prefix("sf:") {
            return (!name.is_empty()).then(|| Self::SfSymbol(name.to_owned()));
        }
        if let Some(rest) = raw.strip_prefix("app:") {
            if rest.is_empty() {
                return None;
            }
            if let Ok(pid) = rest.parse::<i32>()
                && pid > 0
            {
                return Some(Self::AppPid(pid));
            }
            return Some(Self::AppBundle(rest.to_owned()));
        }
        if let Some(path) = raw.strip_prefix("file:") {
            return (!path.is_empty()).then(|| Self::File(path.to_owned()));
        }
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Container {
        children: Vec<UiNode>,
    },
    Text {
        content: String,
        font: FontSpec,
        ellipsis: bool,
    },
    Icon {
        source: IconSource,
        size: f64,
        weight: FontWeight,
    },
    Spacer,
    /// Explicit notch placeholder returned by `bar.notch()` in custom single-row layouts.
    Notch,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiNode {
    pub widget_id: u64,
    pub generation: u64,
    pub key: String,
    pub layout: LayoutProps,
    pub style: VisualStyle,
    pub hover_style: Option<VisualStyle>,
    pub backdrop: Backdrop,
    pub transition: Option<TransitionSpec>,
    pub interactive: InteractiveFlags,
    pub kind: NodeKind,
}

impl UiNode {
    pub fn container(
        widget_id: u64,
        generation: u64,
        key: impl Into<String>,
        children: Vec<UiNode>,
    ) -> Self {
        Self {
            widget_id,
            generation,
            key: key.into(),
            layout: LayoutProps::default(),
            style: VisualStyle::default(),
            hover_style: None,
            backdrop: Backdrop::None,
            transition: None,
            interactive: InteractiveFlags::default(),
            kind: NodeKind::Container { children },
        }
    }

    pub fn text(
        widget_id: u64,
        generation: u64,
        key: impl Into<String>,
        content: impl Into<String>,
        font: FontSpec,
        ellipsis: bool,
    ) -> Self {
        Self {
            widget_id,
            generation,
            key: key.into(),
            layout: LayoutProps::default(),
            style: VisualStyle::default(),
            hover_style: None,
            backdrop: Backdrop::None,
            transition: None,
            interactive: InteractiveFlags::default(),
            kind: NodeKind::Text {
                content: content.into(),
                font,
                ellipsis,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum MonitorRoot {
    Slots {
        left: Option<Box<UiNode>>,
        center: Option<Box<UiNode>>,
        right: Option<Box<UiNode>>,
    },
    Custom(Box<UiNode>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorTree {
    pub monitor_uuid: String,
    pub root: MonitorRoot,
}

/// Complete bar state snapshot shipped from `meguribar-lua` to the AppKit main thread.
#[derive(Debug, Clone, PartialEq)]
pub struct BarSnapshot {
    pub config: BarConfig,
    pub monitors: Vec<MonitorTree>,
    pub error_banner: Option<String>,
}

// ---------------------------------------------------------------------------
// Input Events (Main -> Lua)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub option: bool,
    pub command: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClickButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    Click {
        monitor_uuid: String,
        widget_id: u64,
        generation: u64,
        node_key: String,
        button: ClickButton,
        modifiers: Modifiers,
    },
    Hover {
        monitor_uuid: String,
        widget_id: u64,
        generation: u64,
        node_key: String,
        entered: bool,
    },
    Scroll {
        monitor_uuid: String,
        widget_id: u64,
        generation: u64,
        node_key: String,
        steps: i32,
        inverted: bool,
        modifiers: Modifiers,
    },
}

// ---------------------------------------------------------------------------
// Native Providers & Async Exec
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderKind {
    ClockSecond,
    ClockMinute,
    Battery,
    Audio,
    FrontmostApp,
    Cpu,
    Memory,
    Disk,
    Gpu,
    Network,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClockData {
    pub unix: i64,
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// 0 = Sunday .. 6 = Saturday.
    pub weekday: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatteryData {
    pub percent: f64,
    pub charging: bool,
    pub plugged_in: bool,
    pub time_remaining_min: Option<u32>,
    pub low_power_mode: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioData {
    pub percent: Option<u32>,
    pub muted: bool,
    pub settable: bool,
    pub device_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostAppData {
    pub pid: i32,
    pub bundle_id: Option<String>,
    pub name: String,
}

/// Shares of all CPU time since the previous sample, in percent.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CpuData {
    /// `user + system`.
    pub percent: f64,
    /// Includes `nice`.
    pub user: f64,
    pub system: f64,
    pub idle: f64,
    pub cores: u32,
}

/// Bytes, counted the way Activity Monitor does.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MemoryData {
    pub total: u64,
    /// `app + wired + compressed`.
    pub used: u64,
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    /// File-backed and purgeable pages the system can drop at will.
    pub cached: u64,
    /// `total - used`, so it counts `cached` as available.
    pub free: u64,
    pub percent: f64,
    pub swap_total: u64,
    pub swap_used: u64,
    pub pressure: MemoryPressure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MemoryPressure {
    #[default]
    Normal,
    Warn,
    Critical,
}

impl MemoryPressure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Warn => "warn",
            Self::Critical => "critical",
        }
    }
}

/// The volume holding `/`, in bytes. On APFS `total` and `free` are the
/// container's, so `used` counts every volume in it (as Finder does).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiskData {
    pub total: u64,
    pub used: u64,
    pub free: u64,
    pub percent: f64,
}

/// Driver-reported statistics of the first GPU that has them; fields the
/// driver lacks are `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuData {
    pub percent: f64,
    pub renderer: Option<f64>,
    pub tiler: Option<f64>,
    /// Bytes of system memory the GPU has in use.
    pub memory_used: Option<u64>,
    /// Bytes of system memory the GPU driver has allocated.
    pub memory_allocated: Option<u64>,
}

/// Traffic of the interface the default route uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetworkData {
    /// BSD name, such as `en0`.
    pub interface: String,
    /// Bytes per second sent since the previous reading.
    pub up: f64,
    /// Bytes per second received since the previous reading.
    pub down: f64,
    /// Bytes sent since the interface's counters started (boot, for built-in ones).
    pub sent: u64,
    /// Bytes received since the interface's counters started.
    pub received: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SysState {
    pub clock: ClockData,
    pub battery: Option<BatteryData>,
    pub low_power_mode: bool,
    pub audio: AudioData,
    pub frontmost_app: Option<FrontmostAppData>,
    pub cpu: Option<CpuData>,
    pub memory: Option<MemoryData>,
    pub disk: Option<DiskData>,
    pub gpu: Option<GpuData>,
    pub network: Option<NetworkData>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProviderEvent {
    ClockSecond(ClockData),
    ClockMinute(ClockData),
    Battery {
        battery: Option<BatteryData>,
        low_power_mode: bool,
    },
    Audio(AudioData),
    FrontmostApp(Option<FrontmostAppData>),
    Cpu(CpuData),
    Memory(MemoryData),
    Disk(Option<DiskData>),
    /// `None` when no GPU reports statistics.
    Gpu(Option<GpuData>),
    /// `None` while there is no default route.
    Network(Option<NetworkData>),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ExecDedupe {
    Drop,
    Restart,
    #[default]
    Coalesce,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecRequest {
    pub id: u64,
    pub cmd: String,
    pub key: Option<String>,
    pub timeout_ms: u64,
    pub dedupe: ExecDedupe,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecResult {
    pub id: u64,
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// True when the request was dropped/superseded/cancelled without running
    /// its Lua callback, so the Lua runtime can still reclaim its callback slot.
    pub dropped: bool,
}

impl ExecResult {
    pub fn dropped(id: u64) -> Self {
        Self {
            id,
            ok: false,
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            dropped: true,
        }
    }
}

// ---------------------------------------------------------------------------
// MeguriWM IPC Bridge Messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum WmUpdate {
    Connected {
        instance: String,
        pid: i32,
    },
    Disconnected,
    StateReset {
        seq: u64,
        state: Box<StateDto>,
    },
    Events {
        seq_to: u64,
        state: Box<StateDto>,
        /// Wire event names (without `"wm."` prefix), e.g. `"workspace.active"`.
        event_names: Vec<String>,
    },
    ConfigReloaded {
        ok: bool,
        errors: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum WmCommand {
    Dispatch {
        name: String,
        args: Value,
    },
    Notify {
        title: String,
        body: String,
    },
    SetReserves {
        key: String,
        linger_ms: u32,
        entries: Vec<ReserveEntryDto>,
    },
    ClearReserves {
        key: Option<String>,
    },
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_hex_parsing() {
        let c = Color::parse_hex("#ff8000").unwrap();
        assert!((c.r - 1.0).abs() < 1e-6);
        assert!((c.g - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(c.b, 0.0);
        assert_eq!(c.a, 1.0);

        let c8 = Color::parse_hex("#ffffff28").unwrap();
        assert!((c8.a - 0x28 as f32 / 255.0).abs() < 1e-6);

        let c3 = Color::parse_hex("#f0a").unwrap();
        assert_eq!(c3, Color::parse_hex("#ff00aa").unwrap());

        assert!(Color::parse_hex("ffffff").is_none());
        assert!(Color::parse_hex("#12345").is_none());
    }

    #[test]
    fn visual_style_merge() {
        let base = VisualStyle {
            bg: Some(Color::BLACK),
            radius: Some(8.0),
            text_color: Some(Color::WHITE),
            ..Default::default()
        };
        let hover = VisualStyle {
            bg: Some(Color::WHITE),
            border_width: Some(1.0),
            ..Default::default()
        };
        let merged = base.merged(&hover);
        assert_eq!(merged.bg, Some(Color::WHITE));
        assert_eq!(merged.radius, Some(8.0));
        assert_eq!(merged.text_color, Some(Color::WHITE));
        assert_eq!(merged.border_width, Some(1.0));
    }

    #[test]
    fn icon_source_parsing() {
        assert_eq!(
            IconSource::parse("sf:speaker.wave.2.fill"),
            Some(IconSource::SfSymbol("speaker.wave.2.fill".into()))
        );
        assert_eq!(
            IconSource::parse("app:1234"),
            Some(IconSource::AppPid(1234))
        );
        assert_eq!(
            IconSource::parse("app:com.apple.Finder"),
            Some(IconSource::AppBundle("com.apple.Finder".into()))
        );
        assert_eq!(
            IconSource::parse("file:/tmp/a.png"),
            Some(IconSource::File("/tmp/a.png".into()))
        );
        assert_eq!(IconSource::parse("unknown:foo"), None);
    }

    #[test]
    fn notch_geometry_calculation() {
        let notch = MonitorInfo::compute_notch(1512.0, 38.0, 660.0, 660.0).unwrap();
        assert_eq!(notch.x, 660.0);
        assert_eq!(notch.width, 192.0);
        assert_eq!(notch.height, 38.0);
        assert!(MonitorInfo::compute_notch(1920.0, 0.0, 0.0, 0.0).is_none());
    }
}
