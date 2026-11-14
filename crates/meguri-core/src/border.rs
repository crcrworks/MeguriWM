//! Borders around windows, as Hyprland draws them by default: a ring of
//! `general:border_size` (1) just outside the window, `col.active_border`
//! (0xffffffff) around the focused window and `col.inactive_border` (0xff444444)
//! around the others (`ConfigValues.cpp`). macOS rounds windows itself, so the ring
//! follows the window's own corner radius where Hyprland uses `decoration:rounding`;
//! its outer radius is that radius plus the width, as in Hyprland.
//!
//! A change of colour fades along the `border` animation, which inherits `global`:
//! 800 ms along `default` (`AnimationTree.cpp`). Hyprland mixes the two colours in
//! OkLab and their alphas linearly (`gradient.glsl`), and a new border fades in
//! from transparent (its gradient starts as 0x00000000). One difference: a fade
//! that changes course here starts from the colour shown, where Hyprland starts
//! from the colour the cut fade was heading for, which jumps.
//!
//! Tiled windows keep their border inside their share of the layout: their frame
//! is the layout's rectangle less the width on every side, so neighbours' borders
//! never overlap and the gaps stay as set (Hyprland `WindowTarget.cpp`). Floating
//! windows keep their frame, and the border lies around it.
//!
//! Nothing here draws: the platform layer does.

use crate::{
    animation::Animation,
    geometry::{Rect, Size},
};
use std::time::Instant;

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

    /// From `0xAARRGGBB`, as Hyprland writes colours.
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

    /// `[r, g, b, a]`.
    pub fn components(self) -> [f64; 4] {
        [self.r, self.g, self.b, self.a]
    }

    /// The colour `k` of the way to `to`: lightness and hue in OkLab, alpha
    /// linearly, as Hyprland mixes border colours.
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

/// How borders look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// Points on every side of the window.
    pub width: f64,
    pub active: Color,
    pub inactive: Color,
    pub fade: Animation,
}

impl Default for Style {
    /// Hyprland's defaults.
    fn default() -> Self {
        Self {
            width: 1.0,
            active: Color::argb(0xffffffff),
            inactive: Color::argb(0xff444444),
            fade: Animation::default(),
        }
    }
}

/// A border's colour on its way from one colour to another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fade {
    from: Color,
    to: Color,
    start: Instant,
}

impl Fade {
    pub fn new(from: Color, to: Color, now: Instant) -> Self {
        Self {
            from,
            to,
            start: now,
        }
    }

    /// Where it is going.
    pub fn goal(&self) -> Color {
        self.to
    }

    pub fn at(&self, animation: &Animation, now: Instant) -> Color {
        self.from.mix(self.to, animation.progress(self.start, now))
    }

    /// Heads for `to` from the colour shown at `now`, over the full duration; the
    /// same goal again changes nothing. Returns whether the goal changed.
    pub fn set(&mut self, animation: &Animation, to: Color, now: Instant) -> bool {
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

/// `r` grown by `by` on every side (shrunk for a negative `by`).
pub fn outset(r: Rect, by: f64) -> Rect {
    Rect::new(
        r.origin.x - by,
        r.origin.y - by,
        r.size.width + 2.0 * by,
        r.size.height + 2.0 * by,
    )
}

/// The ring of a border drawn around a window frame of size `drawn`, in the border's
/// own points (the border is that frame grown by `width`): the rectangle the stroke
/// is centred on, and the horizontal and vertical radii of its corners, for a window
/// whose corners have `radius` and whose buffer is `window`. The stroke covers
/// exactly the `width` around the frame.
///
/// While the placer shows the window elsewhere, WindowServer scales the window from
/// its buffer and the border from `drawn` onto the same place ([`around`]). Once the
/// app resizes its window on the way, the two scales differ, and so would their
/// corners: the ring's are drawn `drawn / window` as wide and tall, which meets the
/// window's on screen, elliptical where the window is scaled unevenly.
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

/// Where to show a border drawn around a window of size `drawn` (reaching `by` out
/// on every side) while the window is shown at `shown`. WindowServer scales the
/// border as it scales the window, so the ring keeps to the window's edge and
/// reaches `by · shown / drawn` out.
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
        assert_eq!(s.active.quantized(), [255, 255, 255, 255]);
        assert_eq!(s.inactive.quantized(), [0x44, 0x44, 0x44, 255]);
        assert_eq!(s.fade, Animation::default());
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
        // Alpha mixes linearly: a new border fades in from transparent.
        assert!((Color::TRANSPARENT.mix(white, 0.25).a - 0.25).abs() < 1e-12);
    }

    #[test]
    fn a_fade_eases_to_its_goal_and_changes_course_from_the_colour_shown() {
        let a = Animation::default();
        let t0 = Instant::now();
        let (white, grey) = (Color::argb(0xffffffff), Color::argb(0xff444444));
        let mut f = Fade::new(white, grey, t0);
        assert_eq!(f.at(&a, t0), white);
        assert!(close(f.at(&a, t0 + Duration::from_millis(800)), grey));
        assert!(f.done(&a, t0 + Duration::from_millis(800)));
        assert!(!f.done(&a, t0 + Duration::from_millis(799)));
        assert!(!f.set(&a, grey, t0 + Duration::from_millis(100)));
        let at = t0 + Duration::from_millis(200);
        let shown = f.at(&a, at);
        assert!(f.set(&a, white, at));
        assert_eq!(f.at(&a, at), shown);
        assert_eq!(f.goal(), white);
        assert!(!f.done(&a, t0 + Duration::from_millis(800)));
        assert!(close(f.at(&a, at + Duration::from_millis(800)), white));
    }

    #[test]
    fn the_ring_covers_the_width_around_the_window() {
        let window = Size {
            width: 300.0,
            height: 200.0,
        };
        let (rect, radius) = ring(window, 2.0, 16.0, window);
        // Centred one point out: the stroke spans the border's 0..2 and 302..304.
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
        // At the size it was drawn for, it is the window's frame grown by the width.
        let at = Rect::new(10.0, 20.0, 400.0, 300.0);
        assert_eq!(around(at, drawn, 1.0), outset(at, 1.0));
        // Shown at half the width, the border is scaled as the window: the ring
        // reaches half as far out horizontally.
        let half = Rect::new(10.0, 20.0, 200.0, 300.0);
        assert_eq!(around(half, drawn, 1.0), Rect::new(9.5, 19.0, 201.0, 302.0));
        // The border's own frame maps onto it with the window's scale.
        let b = around(half, drawn, 1.0);
        assert!((b.size.width / (drawn.width + 2.0) - half.size.width / drawn.width).abs() < 1e-12);
    }

    #[test]
    fn a_border_keeps_its_corners_on_the_window_resized_on_its_way() {
        // Drawn around 400 x 300; the app resized its window to 200 x 300 and the
        // placer shows both at 300 x 150.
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
        // The window's corners on screen: its radius scaled from its buffer.
        let window_x = radius * shown.width / window.width;
        let window_y = radius * shown.height / window.height;
        // The ring's inner edge, half the width in from the line it is centred on,
        // scaled from the size it was drawn for.
        let ring_x = (corner.width - width / 2.0) * shown.width / drawn.width;
        let ring_y = (corner.height - width / 2.0) * shown.height / drawn.height;
        assert!((ring_x - window_x).abs() < 1e-12 && (ring_y - window_y).abs() < 1e-12);
        assert_eq!((window_x, window_y), (15.0, 5.0));
    }
}
