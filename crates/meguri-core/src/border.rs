use crate::{
    animation::Animation,
    geometry::{Rect, Size},
};
use std::time::{Duration, Instant};

/// An sRGB colour with alpha, each component in 0..=1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    pub const TRANSPARENT: Color = Color::argb(0);

    pub const fn argb(hex: u32) -> Self {
        const fn channel(hex: u32, shift: u32) -> f64 {
            ((hex >> shift) & 0xff) as f64 / 255.0
        }
        Self {
            r: channel(hex, 16),
            g: channel(hex, 8),
            b: channel(hex, 0),
            a: channel(hex, 24),
        }
    }

    pub fn components(self) -> [f64; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// Lightness and hue in OkLab, alpha linearly, as Hyprland mixes border colours.
    /// The ends are exact.
    pub fn mix(self, to: Color, k: f64) -> Color {
        if k <= 0.0 {
            return self;
        }
        if k >= 1.0 {
            return to;
        }
        let (from_lab, to_lab) = (self.oklab(), to.oklab());
        let lerp = |a: f64, b: f64| a + (b - a) * k;
        Color::from_oklab(
            [
                lerp(from_lab[0], to_lab[0]),
                lerp(from_lab[1], to_lab[1]),
                lerp(from_lab[2], to_lab[2]),
            ],
            lerp(self.a, to.a),
        )
    }

    /// The colour in 8 bits per component: two colours that agree here look alike.
    pub fn quantized(self) -> [u8; 4] {
        self.components()
            .map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    /// Björn Ottosson's OkLab, from linear sRGB.
    fn oklab(self) -> [f64; 3] {
        let [r, g, b] = [self.r, self.g, self.b].map(to_linear);
        let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
        let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
        let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;
        let [l, m, s] = [l, m, s].map(f64::cbrt);
        [
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        ]
    }

    fn from_oklab([lab_l, lab_a, lab_b]: [f64; 3], alpha: f64) -> Color {
        let l = lab_l + 0.3963377774 * lab_a + 0.2158037573 * lab_b;
        let m = lab_l - 0.1055613458 * lab_a - 0.0638541728 * lab_b;
        let s = lab_l - 0.0894841775 * lab_a - 1.2914855480 * lab_b;
        let [l, m, s] = [l, m, s].map(|v| v * v * v);
        let [r, g, b] = [
            4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
            -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
            -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        ]
        .map(|c| from_linear(c).clamp(0.0, 1.0));
        Color { r, g, b, a: alpha }
    }
}

fn to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(c: f64) -> f64 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// Hyprland's `CGradientValueData` holds at most 10 colours.
pub const MAX_STOPS: usize = 10;

/// A border's colours, evenly spaced along `angle` (degrees; 0 runs left to right and
/// 90 top to bottom, as Hyprland's shader reads its texture coordinates). One colour
/// is a solid border. Fixed in size so that styles and the painter's ops stay `Copy`.
#[derive(Clone, Copy, Debug)]
pub struct Gradient {
    stops: [Color; MAX_STOPS],
    len: u8,
    pub angle: f64,
}

/// The colours used and the angle; the stops past them do not count.
impl PartialEq for Gradient {
    fn eq(&self, other: &Self) -> bool {
        self.colors() == other.colors() && self.angle == other.angle
    }
}

impl Gradient {
    pub const fn solid(color: Color) -> Self {
        Self {
            stops: [color; MAX_STOPS],
            len: 1,
            angle: 0.0,
        }
    }

    /// The first [`MAX_STOPS`] of `colors`; none is transparent.
    pub fn new(colors: &[Color], angle: f64) -> Self {
        let Some(&first) = colors.first() else {
            return Self::solid(Color::TRANSPARENT);
        };
        let mut g = Self::solid(first);
        let n = colors.len().min(MAX_STOPS);
        g.stops[..n].copy_from_slice(&colors[..n]);
        g.len = n as u8;
        g.angle = angle;
        g
    }

    pub fn colors(&self) -> &[Color] {
        &self.stops[..self.len as usize]
    }

    pub fn first(&self) -> Color {
        self.stops[0]
    }

    pub fn is_solid(&self) -> bool {
        self.len == 1
    }

    /// The colour `t` (0..=1) along it, mixed as [`Color::mix`] between its stops.
    pub fn at(&self, t: f64) -> Color {
        let n = self.len as usize;
        if n == 1 {
            return self.stops[0];
        }
        let x = t.clamp(0.0, 1.0) * (n - 1) as f64;
        let i = (x.floor() as usize).min(n - 2);
        self.stops[i].mix(self.stops[i + 1], x - i as f64)
    }

    /// Stop by stop, the one with fewer stops sampled at the other's: one
    /// `CAGradientLayer` shows it, where Hyprland's shader mixes the two gradients per
    /// pixel. A solid end takes the other's angle, which is then not turned; two
    /// angles mix the short way round (10° to 350° through 0°). The ends are exact.
    pub fn mix(&self, to: &Gradient, k: f64) -> Gradient {
        if k <= 0.0 {
            return *self;
        }
        if k >= 1.0 {
            return *to;
        }
        let n = self.len.max(to.len) as usize;
        let mut g = Self::solid(Color::TRANSPARENT);
        g.len = n as u8;
        for i in 0..n {
            let t = if n > 1 {
                i as f64 / (n - 1) as f64
            } else {
                0.0
            };
            g.stops[i] = self.at(t).mix(to.at(t), k);
        }
        g.angle = match (self.is_solid(), to.is_solid()) {
            (true, _) => to.angle,
            (false, true) => self.angle,
            (false, false) => self.angle + shortest_turn(self.angle, to.angle) * k,
        };
        g
    }

    /// Alike when they look alike: 8 bits per component, angles to a hundredth of a
    /// degree.
    pub fn quantized(&self) -> QuantizedGradient {
        let mut stops = [[0; 4]; MAX_STOPS];
        for (q, c) in stops.iter_mut().zip(self.colors()) {
            *q = c.quantized();
        }
        QuantizedGradient {
            stops,
            len: self.len,
            angle: if self.is_solid() {
                0
            } else {
                (self.angle * 100.0).round() as i64
            },
        }
    }
}

/// The turn from `from` to `to` (degrees), the short way: within -180..180.
fn shortest_turn(from: f64, to: f64) -> f64 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuantizedGradient {
    stops: [[u8; 4]; MAX_STOPS],
    len: u8,
    angle: i64,
}

/// What a border shows at a time: its colours and its glow's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub border: Gradient,
    pub glow: Color,
}

impl Look {
    pub const TRANSPARENT: Look = Look {
        border: Gradient::solid(Color::TRANSPARENT),
        glow: Color::TRANSPARENT,
    };

    pub fn mix(&self, to: &Look, k: f64) -> Look {
        Look {
            border: self.border.mix(&to.border, k),
            glow: self.glow.mix(to.glow, k),
        }
    }

    pub fn quantized(&self) -> QuantizedLook {
        QuantizedLook(self.border.quantized(), self.glow.quantized())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuantizedLook(QuantizedGradient, [u8; 4]);

/// `decoration.glow`: Hyprland 0.57's inner glow (`CHyprInnerGlowDecoration`), a soft
/// light `range` points in from the window's edge, falling off as `(1 - d / range)^
/// render_power` (1 to 4). It stays within the window, so it takes no room of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glow {
    pub enabled: bool,
    pub range: f64,
    pub render_power: u8,
    pub active: Color,
    pub inactive: Color,
}

impl Default for Glow {
    fn default() -> Self {
        Self {
            enabled: false,
            range: 10.0,
            render_power: 3,
            active: Color::argb(0xee33ccff),
            inactive: Color::argb(0xee33ccff),
        }
    }
}

impl Glow {
    /// Whether it shows at all.
    pub fn shows(&self) -> bool {
        self.enabled && self.range > 0.0
    }
}

/// The `borderangle` animation: a gradient turns a full turn in `duration`, once as
/// its window is focused, or over and over with the `loop` style.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderAngle {
    pub duration: Duration,
    pub looping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub width: f64,
    pub active: Gradient,
    pub inactive: Gradient,
    pub fade: Animation,
    /// `None` when `borderangle` is off.
    pub angle: Option<BorderAngle>,
    pub glow: Glow,
    /// `group.col.border_active` and the rest: of the members of a group.
    pub group_active: Gradient,
    pub group_inactive: Gradient,
    pub group_locked_active: Gradient,
    pub group_locked_inactive: Gradient,
    /// `general.col.nogroup_border_active` and `nogroup_border`: of a window denied
    /// from groups.
    pub nogroup_active: Gradient,
    pub nogroup_inactive: Gradient,
}

/// Which of the colours of a [`Style`] a window's border takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderKind {
    #[default]
    Normal,
    /// In a group.
    Group,
    /// In a group that takes no windows in (locked, or every group locked).
    GroupLocked,
    /// Denied from groups.
    NoGroup,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            width: 1.0,
            active: Gradient::solid(Color::argb(0xffffffff)),
            inactive: Gradient::solid(Color::argb(0xff444444)),
            fade: Animation::default(),
            angle: None,
            glow: Glow::default(),
            group_active: Gradient::solid(Color::argb(0x66ffff00)),
            group_inactive: Gradient::solid(Color::argb(0x66777700)),
            group_locked_active: Gradient::solid(Color::argb(0x66775500)),
            group_locked_inactive: Gradient::solid(Color::argb(0x66ff5500)),
            nogroup_active: Gradient::solid(Color::argb(0xffff00ff)),
            nogroup_inactive: Gradient::solid(Color::argb(0xffffaaff)),
        }
    }
}

impl Style {
    pub fn look(&self, active: bool) -> Look {
        self.look_for(BorderKind::Normal, active)
    }

    /// The glow is the same whatever the kind.
    pub fn look_for(&self, kind: BorderKind, active: bool) -> Look {
        let border = match (kind, active) {
            (BorderKind::Normal, true) => self.active,
            (BorderKind::Normal, false) => self.inactive,
            (BorderKind::Group, true) => self.group_active,
            (BorderKind::Group, false) => self.group_inactive,
            (BorderKind::GroupLocked, true) => self.group_locked_active,
            (BorderKind::GroupLocked, false) => self.group_locked_inactive,
            (BorderKind::NoGroup, true) => self.nogroup_active,
            (BorderKind::NoGroup, false) => self.nogroup_inactive,
        };
        let glow = if active {
            self.glow.active
        } else {
            self.glow.inactive
        };
        Look { border, glow }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    from: Look,
    to: Look,
    start: Instant,
}

impl Fade {
    pub fn new(from: Look, to: Look, now: Instant) -> Self {
        Self {
            from,
            to,
            start: now,
        }
    }

    pub fn goal(&self) -> Look {
        self.to
    }

    pub fn at(&self, animation: &Animation, now: Instant) -> Look {
        self.from.mix(&self.to, animation.progress(self.start, now))
    }

    /// Unlike Hyprland, restarts from the colour shown rather than the cut fade's goal,
    /// which would jump.
    pub fn set(&mut self, animation: &Animation, to: Look, now: Instant) -> bool {
        if to == self.to {
            return false;
        }
        *self = Fade::new(self.at(animation, now), to, now);
        true
    }

    pub fn done(&self, animation: &Animation, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= animation.duration
    }
}

/// Tiled frames are the layout's box outset by `-width`, so neighbours' borders never
/// overlap and the gaps stay as set.
pub fn outset(r: Rect, by: f64) -> Rect {
    Rect::new(
        r.origin.x - by,
        r.origin.y - by,
        r.size.width + 2.0 * by,
        r.size.height + 2.0 * by,
    )
}

/// The stroke's centre line and corner radii. `radius` is the window's own: macOS rounds
/// windows itself. Once the app resizes during a motion, WindowServer scales the window and
/// the border ([`around`]) differently, so the corners are drawn `drawn / window` as large.
pub fn ring(drawn: Size, width: f64, radius: f64, window: Size) -> (Rect, Size) {
    let k = |drawn: f64, window: f64| if window > 0.0 { drawn / window } else { 1.0 };
    (
        Rect::new(
            width / 2.0,
            width / 2.0,
            drawn.width + width,
            drawn.height + width,
        ),
        Size {
            width: radius * k(drawn.width, window.width) + width / 2.0,
            height: radius * k(drawn.height, window.height) + width / 2.0,
        },
    )
}

/// WindowServer scales the border as it scales the window, so the ring keeps to the
/// window's edge and reaches `by · shown / drawn` out.
pub fn around(shown: Rect, drawn: Size, by: f64) -> Rect {
    let x = by * shown.size.width / drawn.width;
    let y = by * shown.size.height / drawn.height;
    Rect::new(
        shown.origin.x - x,
        shown.origin.y - y,
        shown.size.width + 2.0 * x,
        shown.size.height + 2.0 * y,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn close(a: Color, b: Color) -> bool {
        a.components()
            .iter()
            .zip(b.components())
            .all(|(x, y)| (x - y).abs() < 1e-6)
    }

    #[test]
    fn the_defaults_are_hyprlands() {
        let s = Style::default();
        assert_eq!(s.width, 1.0);
        assert_eq!(s.active.colors(), [Color::argb(0xffffffff)]);
        assert_eq!(s.inactive.first().quantized(), [0x44, 0x44, 0x44, 255]);
        assert_eq!(s.fade, Animation::default());
        assert_eq!(s.angle, None);
        assert!(!s.glow.enabled && !s.glow.shows());
        assert_eq!(
            s.glow.active, s.glow.inactive,
            "color_inactive = -1 takes color"
        );
        assert_eq!(Color::argb(0x80ff0000).quantized(), [255, 0, 0, 128]);
    }

    #[test]
    fn oklab_round_trips_and_mixes_between_the_ends() {
        for hex in [0xffffffff, 0xff444444, 0xff33ccff, 0xff00ff99, 0x00000000] {
            let c = Color::argb(hex);
            assert!(close(c.mix(c, 0.5), c), "{hex:#x}");
            assert!(close(c.mix(Color::argb(0xffff0000), 0.0), c), "{hex:#x}");
        }
        let (white, grey) = (Color::argb(0xffffffff), Color::argb(0xff444444));
        assert!(close(white.mix(grey, 1.0), grey));
        // Greys mix by OkLab lightness, the cube root of linear light: the middle
        // is darker than the sRGB average (0.633).
        let lightness = (1.0 + to_linear(grey.r).cbrt()) / 2.0;
        let mid = white.mix(grey, 0.5);
        assert!((mid.r - from_linear(lightness.powi(3))).abs() < 1e-6);
        assert!((mid.r - 0.6125).abs() < 1e-3 && (mid.r - mid.b).abs() < 1e-6);
        assert!((Color::TRANSPARENT.mix(white, 0.25).a - 0.25).abs() < 1e-12);
    }

    fn solid(hex: u32) -> Look {
        Look {
            border: Gradient::solid(Color::argb(hex)),
            glow: Color::argb(hex),
        }
    }

    #[test]
    fn a_fade_eases_to_its_goal_and_changes_course_from_the_colour_shown() {
        let a = Animation::default();
        let t0 = Instant::now();
        let (white, grey) = (solid(0xffffffff), solid(0xff444444));
        let mut f = Fade::new(white, grey, t0);
        assert_eq!(f.at(&a, t0), white);
        let end = f.at(&a, t0 + Duration::from_millis(800));
        assert!(close(end.border.first(), grey.border.first()) && close(end.glow, grey.glow));
        assert!(f.done(&a, t0 + Duration::from_millis(800)));
        assert!(!f.done(&a, t0 + Duration::from_millis(799)));
        assert!(!f.set(&a, grey, t0 + Duration::from_millis(100)));
        let at = t0 + Duration::from_millis(200);
        let shown = f.at(&a, at);
        assert!(f.set(&a, white, at));
        assert_eq!(f.at(&a, at), shown);
        assert_eq!(f.goal(), white);
        assert!(!f.done(&a, t0 + Duration::from_millis(800)));
        let back = f.at(&a, at + Duration::from_millis(800));
        assert!(close(back.border.first(), white.border.first()));
    }

    #[test]
    fn gradients_keep_ten_stops_and_sample_between_them() {
        let colors: Vec<Color> = (0..12).map(|i| Color::argb(0xff000000 | i)).collect();
        let g = Gradient::new(&colors, 45.0);
        assert_eq!(g.colors(), &colors[..MAX_STOPS]);
        assert_eq!(
            Gradient::new(&[], 10.0),
            Gradient::solid(Color::TRANSPARENT)
        );
        let (red, blue) = (Color::argb(0xffff0000), Color::argb(0xff0000ff));
        let two = Gradient::new(&[red, blue], 90.0);
        assert_eq!(two.at(0.0), red);
        assert_eq!(two.at(1.0), blue);
        assert!(close(two.at(0.5), red.mix(blue, 0.5)));
        assert!(Gradient::solid(red).is_solid() && !two.is_solid());
        assert_eq!(
            Gradient::solid(red).quantized(),
            Gradient {
                angle: 30.0,
                ..Gradient::solid(red)
            }
            .quantized(),
            "a solid border has no angle"
        );
        assert_ne!(two.quantized(), Gradient { angle: 91.0, ..two }.quantized());
    }

    #[test]
    fn gradients_fade_stop_by_stop_in_oklab() {
        let (red, green, blue) = (
            Color::argb(0xffff0000),
            Color::argb(0xff00ff00),
            Color::argb(0xff0000ff),
        );
        let from = Gradient::new(&[red, green], 0.0);
        let to = Gradient::new(&[blue, red, green], 90.0);
        assert_eq!(from.mix(&to, 0.0), from);
        assert_eq!(from.mix(&to, 1.0), to);
        let mid = from.mix(&to, 0.5);
        assert_eq!(mid.colors().len(), 3);
        assert!(close(mid.colors()[0], red.mix(blue, 0.5)));
        assert!(close(mid.colors()[1], red.mix(green, 0.5).mix(red, 0.5)));
        assert!(close(mid.colors()[2], green));
        assert!((mid.angle - 45.0).abs() < 1e-12);
        // Angles mix the short way round.
        let near = Gradient::new(&[red, green], 10.0);
        let far = Gradient::new(&[red, green], 350.0);
        let through_zero = near.mix(&far, 0.5).angle.rem_euclid(360.0);
        assert!(through_zero.abs() < 1e-9, "{through_zero}");
        assert!((near.mix(&far, 0.25).angle - 5.0).abs() < 1e-9);
        assert!((far.mix(&near, 0.25).angle - 355.0).abs() < 1e-9);
        assert_eq!(near.mix(&far, 1.0).angle, 350.0, "the ends are exact");
        assert!((shortest_turn(0.0, 180.0).abs() - 180.0).abs() < 1e-12);
        assert!((shortest_turn(-90.0, 720.0 + 90.0).abs() - 180.0).abs() < 1e-9);
        assert!((shortest_turn(350.0, 10.0) - 20.0).abs() < 1e-9);
        // From a solid colour (a new border fading in), the gradient keeps its angle.
        let fading_in = Gradient::solid(Color::TRANSPARENT).mix(&to, 0.25);
        assert_eq!((fading_in.colors().len(), fading_in.angle), (3, 90.0));
        assert!((fading_in.colors()[0].a - 0.25).abs() < 1e-12);
        assert_eq!(
            Look::TRANSPARENT
                .mix(
                    &Look {
                        border: to,
                        glow: red
                    },
                    0.25
                )
                .glow
                .a,
            0.25
        );
    }

    #[test]
    fn a_glow_shows_only_when_on_with_a_range() {
        let on = Glow {
            enabled: true,
            range: 9.5,
            ..Glow::default()
        };
        assert!(on.shows());
        assert!(!Glow { range: 0.0, ..on }.shows());
        assert!(
            !Glow {
                enabled: false,
                ..on
            }
            .shows()
        );
        let s = Style {
            glow: on,
            ..Style::default()
        };
        assert_eq!(s.look(true).border, s.active);
        assert_eq!(s.look(false).glow, s.glow.inactive);
    }

    #[test]
    fn each_kind_of_border_takes_its_own_colours() {
        let s = Style::default();
        assert_eq!(s.look_for(BorderKind::Normal, true), s.look(true));
        assert_eq!(s.look_for(BorderKind::Group, true).border, s.group_active);
        assert_eq!(
            s.look_for(BorderKind::Group, false).border,
            s.group_inactive
        );
        assert_eq!(
            s.look_for(BorderKind::GroupLocked, true).border,
            s.group_locked_active
        );
        assert_eq!(
            s.look_for(BorderKind::GroupLocked, false).border,
            s.group_locked_inactive
        );
        assert_eq!(
            s.look_for(BorderKind::NoGroup, true).border,
            s.nogroup_active
        );
        assert_eq!(s.look_for(BorderKind::NoGroup, false).glow, s.glow.inactive);
        assert_eq!(s.nogroup_inactive.first(), Color::argb(0xffffaaff));
    }

    #[test]
    fn the_ring_covers_the_width_around_the_window() {
        let window = Size {
            width: 300.0,
            height: 200.0,
        };
        let (rect, radius) = ring(window, 2.0, 16.0, window);
        assert_eq!(rect, Rect::new(1.0, 1.0, 302.0, 202.0));
        assert_eq!(
            radius,
            Size {
                width: 17.0,
                height: 17.0
            }
        );
        let frame = Rect::new(10.0, 20.0, 300.0, 200.0);
        assert_eq!(outset(frame, 2.0), Rect::new(8.0, 18.0, 304.0, 204.0));
        assert_eq!(outset(outset(frame, 2.0), -2.0), frame);
    }

    #[test]
    fn a_border_shown_with_its_window_keeps_to_the_window_edge() {
        let drawn = Size {
            width: 400.0,
            height: 300.0,
        };
        let at = Rect::new(10.0, 20.0, 400.0, 300.0);
        assert_eq!(around(at, drawn, 1.0), outset(at, 1.0));
        let half = Rect::new(10.0, 20.0, 200.0, 300.0);
        assert_eq!(around(half, drawn, 1.0), Rect::new(9.5, 19.0, 201.0, 302.0));
        let b = around(half, drawn, 1.0);
        assert!((b.size.width / (drawn.width + 2.0) - half.size.width / drawn.width).abs() < 1e-12);
    }

    #[test]
    fn a_border_keeps_its_corners_on_the_window_resized_on_its_way() {
        let drawn = Size {
            width: 400.0,
            height: 300.0,
        };
        let window = Size {
            width: 200.0,
            height: 300.0,
        };
        let shown = Size {
            width: 300.0,
            height: 150.0,
        };
        let (width, radius) = (1.0, 10.0);
        let (_, corner) = ring(drawn, width, radius, window);
        let window_x = radius * shown.width / window.width;
        let window_y = radius * shown.height / window.height;
        let ring_x = (corner.width - width / 2.0) * shown.width / drawn.width;
        let ring_y = (corner.height - width / 2.0) * shown.height / drawn.height;
        assert!((ring_x - window_x).abs() < 1e-12 && (ring_y - window_y).abs() < 1e-12);
        assert_eq!((window_x, window_y), (15.0, 5.0));
    }
}
