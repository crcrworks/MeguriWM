//! Render tests that need no window: CoreText, bitmaps, the icon worker, and
//! the pure style math. AppKit views are not created here (test threads are
//! not the main thread).

use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use objc2::AllocAnyThread;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider,
    CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::NSDictionary;

use super::lru::Lru;
use super::*;
use crate::layout::{LayoutContent, LayoutNode, Measurer};
use crate::model::{
    Backdrop, Color, Edges, FontSpec, FontWeight, GlassStyle, IconSource, InteractiveFlags, Rect,
    VisualStyle,
};

fn font(size: f32) -> FontSpec {
    FontSpec {
        size,
        ..FontSpec::default()
    }
}

fn close(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

fn alpha_bytes(image: &CGImage) -> Vec<u8> {
    let provider = CGImage::data_provider(Some(image)).expect("data provider");
    CGDataProvider::data(Some(&provider))
        .expect("image data")
        .to_vec()
}

// ---------------------------------------------------------------------------
// LRU
// ---------------------------------------------------------------------------

#[test]
fn lru_evicts_least_recently_used() {
    let mut lru = Lru::new(2);
    lru.insert("a", 1);
    lru.insert("b", 2);
    assert_eq!(lru.get(&"a"), Some(&1));
    lru.insert("c", 3);
    assert_eq!(lru.len(), 2);
    assert!(lru.contains(&"a"));
    assert!(!lru.contains(&"b"), "b was the least recently used");
    assert!(lru.contains(&"c"));
    lru.insert("a", 10);
    assert_eq!(lru.get(&"a"), Some(&10));
    assert_eq!(lru.len(), 2);
    assert_eq!(lru.remove(&"c"), Some(3));
    assert_eq!(lru.len(), 1);
}

// ---------------------------------------------------------------------------
// CoreTextMeasurer
// ---------------------------------------------------------------------------

#[test]
fn measures_ascii_cjk_and_emoji_with_one_line_box() {
    let mut m = CoreTextMeasurer::new();
    let f = font(13.0);
    let ascii = m.measure_text("Hello", &f, 2.0);
    let cjk = m.measure_text("漢字かな", &f, 2.0);
    let emoji = m.measure_text("🎉🚀", &f, 2.0);
    for t in [ascii, cjk, emoji] {
        assert!(t.width > 0.0, "{t:?}");
        assert!(t.line_height > 0.0);
        assert!(t.baseline > 0.0 && t.baseline < t.line_height);
    }
    // The line box comes from the base font only, never from fallbacks.
    assert_eq!(ascii.line_height, cjk.line_height);
    assert_eq!(ascii.line_height, emoji.line_height);
    assert_eq!(ascii.baseline, cjk.baseline);
    assert_eq!(ascii.baseline, emoji.baseline);
    let fm = m.font_metrics(&f);
    assert!(close(ascii.line_height, fm.line_height(), 1e-9));
    assert!(close(ascii.baseline, fm.ascent, 1e-9));

    let empty = m.measure_text("", &f, 2.0);
    assert_eq!(empty.width, 0.0);
    assert_eq!(empty.line_height, ascii.line_height);
}

#[test]
fn ellipsis_width_is_one_glyph() {
    let mut m = CoreTextMeasurer::new();
    let f = font(13.0);
    let e = m.measure_ellipsis(&f, 1.0);
    let long = m.measure_text("A long window title", &f, 1.0);
    assert!(
        e > 0.0 && e < long.width / 4.0,
        "ellipsis {e}, text {}",
        long.width
    );
    assert_eq!(m.measure_ellipsis(&f, 1.0), e);
}

#[test]
fn measurement_cache_hits_on_same_typography() {
    let mut m = CoreTextMeasurer::new();
    let f = font(12.0);
    let a = m.measure_text("cache me", &f, 2.0);
    assert_eq!(m.cache_misses(), 1);
    let b = m.measure_text("cache me", &f, 2.0);
    assert_eq!(a, b);
    assert_eq!(m.cache_hits(), 1);
    assert_eq!(m.cache_len(), 1);
    // Any typography change is a different key.
    let bold = FontSpec {
        weight: FontWeight::Bold,
        ..f.clone()
    };
    m.measure_text("cache me", &bold, 2.0);
    m.measure_text("cache me", &f, 1.0);
    assert_eq!(m.cache_len(), 3);
}

#[test]
fn measurement_cache_is_bounded() {
    let mut m = CoreTextMeasurer::new();
    let f = font(12.0);
    for i in 0..(text::TEXT_CACHE_CAPACITY + 40) {
        m.measure_text(&i.to_string(), &f, 1.0);
    }
    assert_eq!(m.cache_len(), text::TEXT_CACHE_CAPACITY);
}

#[test]
fn tabular_figures_have_equal_advances() {
    let mut m = CoreTextMeasurer::new();
    let tab = FontSpec {
        tabular: true,
        ..font(14.0)
    };
    let ones = m.measure_text("111111", &tab, 1.0).width;
    let zeros = m.measure_text("000000", &tab, 1.0).width;
    let eights = m.measure_text("888888", &tab, 1.0).width;
    assert!(close(ones, zeros, 0.01), "1s {ones} vs 0s {zeros}");
    assert!(close(ones, eights, 0.01), "1s {ones} vs 8s {eights}");
}

#[test]
fn weight_italic_and_letter_spacing_change_metrics() {
    let mut m = CoreTextMeasurer::new();
    let regular = FontSpec {
        weight: FontWeight::Regular,
        ..font(14.0)
    };
    let heavy = FontSpec {
        weight: FontWeight::Heavy,
        ..regular.clone()
    };
    let text = "Workspace";
    let r = m.measure_text(text, &regular, 1.0).width;
    let h = m.measure_text(text, &heavy, 1.0).width;
    assert!(h > r, "heavy {h} should be wider than regular {r}");

    let spaced = FontSpec {
        letter_spacing: 2.0,
        ..regular.clone()
    };
    let s = m.measure_text(text, &spaced, 1.0).width;
    let n = text.chars().count() as f64;
    assert!(
        close(s - r, 2.0 * n, 0.5),
        "kern adds 2pt per glyph: {r} -> {s}"
    );

    let italic = FontSpec {
        italic: true,
        ..regular.clone()
    };
    let font = create_font(&italic);
    // SAFETY: a valid font.
    let traits = unsafe { font.symbolic_traits() };
    assert!(traits.contains(objc2_core_text::CTFontSymbolicTraits::ItalicTrait));
}

#[test]
fn named_family_and_system_family() {
    assert!(is_system_family("SF Pro Text"));
    assert!(is_system_family("system"));
    assert!(!is_system_family("Menlo"));
    let mut m = CoreTextMeasurer::new();
    let menlo = FontSpec {
        family: "Menlo".into(),
        ..font(12.0)
    };
    // Menlo is monospaced: every glyph has the same advance.
    let a = m.measure_text("iiii", &menlo, 1.0).width;
    let b = m.measure_text("WWWW", &menlo, 1.0).width;
    assert!(close(a, b, 0.01), "{a} vs {b}");
}

// ---------------------------------------------------------------------------
// TextBitmapCache
// ---------------------------------------------------------------------------

#[test]
fn a8_mask_has_ink() {
    let mut cache = TextBitmapCache::new();
    let f = font(13.0);
    let r = cache
        .render("Hello 漢字", &f, None, 2.0, Color::WHITE)
        .expect("rendered");
    assert!(r.is_mask());
    let img = r.image();
    // An alpha-only context yields an 8-bit image mask with no color space
    // (as in the probe, bar-appkit-probe.md §4).
    assert!(CGImage::is_mask(Some(img)));
    assert!(CGImage::color_space(Some(img)).is_none());
    assert_eq!(CGImage::bits_per_component(Some(img)), 8);
    assert_eq!(CGImage::bits_per_pixel(Some(img)), 8);
    let (pw, ph) = r.pixel_size();
    let (lw, lh) = r.logical_size();
    assert_eq!(pw, (lw * 2.0).ceil() as usize);
    assert_eq!(ph, (lh * 2.0).ceil() as usize);
    assert_eq!(
        (CGImage::width(Some(img)), CGImage::height(Some(img))),
        (pw, ph)
    );
    let bytes = alpha_bytes(img);
    let inked = bytes.iter().filter(|&&a| a > 0).count();
    assert!(inked > 50, "only {inked} inked pixels");
    assert!(bytes.contains(&255), "glyph cores are fully opaque");

    // Same request: cached, same image; another color: still the same mask.
    let again = cache
        .render("Hello 漢字", &f, None, 2.0, Color::BLACK)
        .unwrap();
    assert!(ptr::eq(again.image(), r.image()));
    assert_eq!(cache.len(), 1);
}

#[test]
fn color_emoji_switches_to_rgba() {
    let mut cache = TextBitmapCache::new();
    let f = font(13.0);
    let line = make_line("ok 🎉", &create_font(&f), 0.0);
    assert!(line_has_color_glyphs(&line));
    assert!(!line_has_color_glyphs(&make_line(
        "plain",
        &create_font(&f),
        0.0
    )));

    let red = Color::rgba(1.0, 0.0, 0.0, 1.0);
    let r = cache.render("ok 🎉", &f, None, 2.0, red).expect("rendered");
    assert!(!r.is_mask());
    let img = r.image();
    assert_eq!(CGImage::bits_per_pixel(Some(img)), 32);
    let bytes = alpha_bytes(img);
    // BGRA little-endian premultiplied: some pixel has color.
    let colored = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| p[3] > 0 && (p[0] != p[1] || p[1] != p[2]))
        .count();
    assert!(colored > 10, "{colored} colored pixels");

    let again = cache.render("ok 🎉", &f, None, 2.0, red).unwrap();
    assert!(ptr::eq(again.image(), r.image()));
    let blue = cache
        .render("ok 🎉", &f, None, 2.0, Color::rgba(0.0, 0.0, 1.0, 1.0))
        .unwrap();
    assert!(!ptr::eq(blue.image(), r.image()), "RGBA bakes the color in");
}

#[test]
fn truncated_line_fits_max_width() {
    let mut cache = TextBitmapCache::new();
    let mut m = CoreTextMeasurer::new();
    let f = font(13.0);
    let text = "A very long window title that will not fit in the slot";
    let full = m.measure_text(text, &f, 2.0).width;
    let max_w = 80.0;
    assert!(full > max_w);
    let r = cache
        .render(text, &f, Some(max_w), 2.0, Color::WHITE)
        .unwrap();
    let (lw, _) = r.logical_size();
    assert!(
        lw <= max_w.ceil() + 2.0 * TEXT_BITMAP_INSET,
        "bitmap {lw}pt for max {max_w}"
    );
    let untruncated = cache.render(text, &f, None, 2.0, Color::WHITE).unwrap();
    assert!(untruncated.logical_size().0 > lw);
    // Ink stays inside the max width (the right inset margin is blank).
    let bytes = alpha_bytes(r.image());
    let (pw, ph) = r.pixel_size();
    let row_bytes = CGImage::bytes_per_row(Some(r.image()));
    let limit = ((TEXT_BITMAP_INSET + max_w + 1.0) * 2.0).ceil() as usize;
    for y in 0..ph {
        for x in limit.min(pw)..pw {
            assert_eq!(bytes[y * row_bytes + x], 0, "ink past max width at {x},{y}");
        }
    }
    assert!(cache.render("", &f, None, 2.0, Color::WHITE).is_none());
}

// ---------------------------------------------------------------------------
// IconCache
// ---------------------------------------------------------------------------

fn write_png(path: &std::path::Path, px: usize) {
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).unwrap();
    // SAFETY: CG allocates; premultiplied BGRA.
    let ctx = unsafe {
        CGBitmapContextCreate(
            ptr::null_mut(),
            px,
            px,
            8,
            px * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
        )
    }
    .unwrap();
    CGContext::set_rgb_fill_color(Some(&ctx), 0.9, 0.2, 0.1, 1.0);
    CGContext::fill_rect(
        Some(&ctx),
        objc2_core_foundation::CGRect::new(
            objc2_core_foundation::CGPoint::ZERO,
            objc2_core_foundation::CGSize::new(px as f64, px as f64),
        ),
    );
    let image = CGBitmapContextCreateImage(Some(&ctx)).unwrap();
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    // SAFETY: an empty properties dictionary.
    let data = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .expect("png data");
    std::fs::write(path, data.to_vec()).unwrap();
}

fn ready_signal() -> (
    Arc<dyn Fn() + Send + Sync>,
    std::sync::mpsc::Receiver<()>,
    Arc<AtomicUsize>,
) {
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let count = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&count);
    let cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        c.fetch_add(1, Ordering::SeqCst);
        let _ = tx.lock().unwrap().send(());
    });
    (cb, rx, count)
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("meguribar-render-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn file_icon_loads_off_thread() {
    let dir = temp_dir("png");
    let path = dir.join("icon.png");
    write_png(&path, 64);
    let (cb, rx, count) = ready_signal();
    let icons = IconCache::new(cb);
    let src = IconSource::File(path.to_string_lossy().into_owned());

    let first = icons.lookup(&src, 16.0, FontWeight::Regular, 2.0);
    assert!(first.is_pending(), "{first:?}");
    // Asking again while loading does not enqueue a second load.
    assert!(
        icons
            .lookup(&src, 16.0, FontWeight::Regular, 2.0)
            .is_pending()
    );
    rx.recv_timeout(Duration::from_secs(10)).expect("on_ready");
    assert_eq!(count.load(Ordering::SeqCst), 1);

    let IconState::Ready(img) = icons.lookup(&src, 16.0, FontWeight::Regular, 2.0) else {
        panic!("not ready after on_ready");
    };
    assert!(!img.is_mask());
    assert_eq!(img.pixel_size(), (32, 32));
    let bytes = alpha_bytes(img.image());
    assert!(
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] == 255 && p[2] > 200),
        "red pixels"
    );
    assert_eq!(icons.disk_loads(), 1);
    assert_eq!(icons.pending_len(), 0);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn missing_file_is_negatively_cached() {
    let (cb, rx, count) = ready_signal();
    let icons = IconCache::new(cb);
    let src = IconSource::File("/nonexistent/meguribar/definitely-missing.png".into());
    assert!(
        icons
            .lookup(&src, 16.0, FontWeight::Regular, 1.0)
            .is_pending()
    );
    rx.recv_timeout(Duration::from_secs(10)).expect("on_ready");
    for _ in 0..100 {
        assert!(
            icons
                .lookup(&src, 16.0, FontWeight::Regular, 1.0)
                .is_failed()
        );
    }
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(icons.disk_loads(), 1, "no retry per frame");
    assert_eq!(count.load(Ordering::SeqCst), 1);
    icons.forget_failures();
    assert!(
        icons
            .lookup(&src, 16.0, FontWeight::Regular, 1.0)
            .is_pending()
    );
    rx.recv_timeout(Duration::from_secs(10)).expect("on_ready");
    assert_eq!(icons.disk_loads(), 2);
}

#[test]
fn sf_symbol_is_a_mask_at_once() {
    let (cb, _rx, count) = ready_signal();
    let icons = IconCache::new(cb);
    let src = IconSource::SfSymbol("star.fill".into());
    let IconState::Ready(img) = icons.lookup(&src, 14.0, FontWeight::Semibold, 2.0) else {
        panic!("sf symbol not ready synchronously");
    };
    assert!(img.is_mask());
    let (w, h) = symbol_size("star.fill", 14.0, FontWeight::Semibold).unwrap();
    assert_eq!(
        img.pixel_size(),
        ((w * 2.0).ceil() as usize, (h * 2.0).ceil() as usize)
    );
    assert!(alpha_bytes(img.image()).iter().any(|&a| a > 128));
    let bogus = IconSource::SfSymbol("no.such.symbol.meguribar".into());
    assert!(
        icons
            .lookup(&bogus, 14.0, FontWeight::Regular, 2.0)
            .is_failed()
    );
    assert_eq!(count.load(Ordering::SeqCst), 0, "no worker for symbols");
    assert_eq!(icons.disk_loads(), 0);
}

#[test]
fn fit_rect_keeps_aspect() {
    let r = fit_rect(20.0, 10.0, 32.0);
    assert!(close(r.size.width, 32.0, 1e-9));
    assert!(close(r.size.height, 16.0, 1e-9));
    assert!(close(r.origin.y, 8.0, 1e-9));
}

// ---------------------------------------------------------------------------
// Pure style math
// ---------------------------------------------------------------------------

fn pt_close(a: (f64, f64), b: (f64, f64)) -> bool {
    close(a.0, b.0, 1e-9) && close(a.1, b.1, 1e-9)
}

#[test]
fn gradient_angle_to_points() {
    let cases = [
        (0.0, (0.5, 1.0), (0.5, 0.0)),
        (90.0, (0.0, 0.5), (1.0, 0.5)),
        (180.0, (0.5, 0.0), (0.5, 1.0)),
        (270.0, (1.0, 0.5), (0.0, 0.5)),
        (45.0, (0.0, 1.0), (1.0, 0.0)),
        (135.0, (0.0, 0.0), (1.0, 1.0)),
    ];
    for (angle, start, end) in cases {
        let (s, e) = gradient_points(angle);
        assert!(
            pt_close(s, start) && pt_close(e, end),
            "{angle}°: {s:?} → {e:?}"
        );
    }
}

#[test]
fn color_math() {
    let half_white = Color::rgba(1.0, 1.0, 1.0, 0.5);
    let c = composite_over(half_white, Color::BLACK);
    assert!((c.a - 1.0).abs() < 1e-6);
    assert!((c.r - 0.5).abs() < 1e-6);
    assert_eq!(
        composite_over(Color::TRANSPARENT, Color::TRANSPARENT),
        Color::TRANSPARENT
    );
    assert_eq!(composite_over(Color::WHITE, Color::BLACK), Color::WHITE);

    let glass = Backdrop::Glass {
        style: GlassStyle::Regular,
        tint: Some(Color::rgba(0.2, 0.3, 0.9, 0.35)),
    };
    let fb = backdrop_fallback(&glass).unwrap();
    assert!((fb.a - 1.0).abs() < 1e-6, "fallback is opaque");
    assert!(fb.b > fb.r, "tint shows through");
    assert!(backdrop_fallback(&Backdrop::None).is_none());

    let cg = layers::cg_color(Color::rgba(0.25, 0.5, 0.75, 1.0));
    let n = objc2_core_graphics::CGColor::number_of_components(Some(&cg));
    assert_eq!(n, 4);
    // SAFETY: four components, checked above.
    let comps = unsafe {
        std::slice::from_raw_parts(objc2_core_graphics::CGColor::components(Some(&cg)), n)
    };
    assert!(close(comps[1], 0.5, 1e-6));
}

#[test]
fn border_width_snaps_to_one_pixel() {
    assert_eq!(border_width_points(0.5, 1.0), 1.0);
    assert_eq!(border_width_points(0.5, 2.0), 0.5);
    assert_eq!(border_width_points(0.25, 2.0), 0.5);
    assert_eq!(border_width_points(2.0, 2.0), 2.0);
    assert_eq!(border_width_points(0.0, 2.0), 0.0);
    assert_eq!(border_width_points(f64::NAN, 2.0), 0.0);
}

fn node(widget_id: u64, key: &str, frame: Rect, backdrop: Backdrop) -> LayoutNode {
    LayoutNode {
        parent: None,
        widget_id,
        generation: 1,
        key: key.into(),
        frame,
        content_rect: frame,
        clip_rect: Rect::new(0.0, 0.0, 1000.0, 40.0),
        baseline: None,
        truncated: false,
        style: VisualStyle::default(),
        hover_style: None,
        backdrop,
        transition: None,
        interactive: InteractiveFlags::default(),
        content: LayoutContent::Container,
    }
}

fn glass() -> Backdrop {
    Backdrop::Glass {
        style: GlassStyle::Regular,
        tint: None,
    }
}

fn child_of(mut n: LayoutNode, parent: usize) -> LayoutNode {
    n.parent = Some(parent);
    n
}

#[test]
fn layout_parents_drive_glass_nesting_and_opacity() {
    let nodes = vec![
        node(1, "outer", Rect::new(0.0, 0.0, 200.0, 32.0), glass()),
        child_of(
            node(1, "inner", Rect::new(10.0, 4.0, 50.0, 24.0), glass()),
            0,
        ),
        child_of(
            node(1, "leaf", Rect::new(12.0, 6.0, 20.0, 20.0), Backdrop::None),
            1,
        ),
        child_of(
            node(1, "deep", Rect::new(14.0, 8.0, 10.0, 10.0), glass()),
            2,
        ),
        node(2, "sibling", Rect::new(210.0, 0.0, 100.0, 32.0), glass()),
        // Overflows its parent: still its child (containment would lose it).
        child_of(
            node(
                2,
                "child",
                Rect::new(290.0, 4.0, 60.0, 24.0),
                Backdrop::None,
            ),
            4,
        ),
    ];
    let parents = node_parents(&nodes);
    assert_eq!(
        parents,
        vec![None, Some(0), Some(1), Some(2), None, Some(4)]
    );
    let nested = nested_glass(&nodes, &parents);
    assert_eq!(nested, vec![false, true, false, true, false, false]);

    let opacity = inherited_opacity(&[0.5, 1.0, 0.5, 1.0, 1.0, 0.2], &parents);
    assert_eq!(opacity, vec![0.5, 0.5, 0.25, 0.25, 1.0, 0.2]);
}

#[test]
fn hover_style_merges_only_for_the_hovered_node() {
    let mut n = node(7, "ws.1", Rect::new(0.0, 0.0, 20.0, 20.0), Backdrop::None);
    n.style.bg = Some(Color::BLACK);
    n.style.radius = Some(4.0);
    n.hover_style = Some(VisualStyle {
        bg: Some(Color::WHITE),
        ..VisualStyle::default()
    });
    assert_eq!(effective_style(&n, None).bg, Some(Color::BLACK));
    assert_eq!(
        effective_style(&n, Some((7, "ws.2"))).bg,
        Some(Color::BLACK)
    );
    assert_eq!(
        effective_style(&n, Some((8, "ws.1"))).bg,
        Some(Color::BLACK)
    );
    let hovered = effective_style(&n, Some((7, "ws.1")));
    assert_eq!(hovered.bg, Some(Color::WHITE));
    assert_eq!(hovered.radius, Some(4.0));
}

#[test]
fn radius_defaults_and_clamps() {
    let frame = Rect::new(0.0, 0.0, 100.0, 24.0);
    let none = VisualStyle::default();
    assert_eq!(node_radius(&none, &Backdrop::None, frame), 0.0);
    assert_eq!(node_radius(&none, &glass(), frame), 12.0);
    let big = VisualStyle {
        radius: Some(40.0),
        ..VisualStyle::default()
    };
    assert_eq!(node_radius(&big, &Backdrop::None, frame), 12.0);
}

#[test]
fn measurer_drives_layout() {
    // The CoreText measurer plugs into the layout engine as-is.
    let mut m = CoreTextMeasurer::new();
    let dyn_m: &mut dyn Measurer = &mut m;
    let t = dyn_m.measure_text("12:34", &font(12.0), 2.0);
    assert!(t.width > 10.0);
}

fn padded_text(frame: Rect, pad: Edges, truncated: bool) -> LayoutNode {
    let mut n = node(1, "t", frame, Backdrop::None);
    n.content_rect = crate::layout::content_rect(frame, pad);
    n.truncated = truncated;
    n
}

#[test]
fn text_starts_at_the_content_box_with_asymmetric_padding() {
    let pad = Edges {
        top: 2.0,
        right: 3.0,
        bottom: 2.0,
        left: 12.0,
    };
    // Border box = 12 + 40 + 3: the line fits the content box exactly.
    let n = padded_text(Rect::new(100.0, 4.0, 55.0, 20.0), pad, false);
    assert_eq!(text_placement(&n, 40.0), (12.0, None));
    // A truncated line keeps the left padding and gets the content width.
    let n = padded_text(Rect::new(100.0, 4.0, 30.0, 20.0), pad, true);
    assert_eq!(text_placement(&n, 40.0), (12.0, Some(15.0)));
}

#[test]
fn text_narrower_than_a_fixed_width_is_centered_in_the_content_box() {
    let pad = Edges {
        left: 10.0,
        ..Edges::ZERO
    };
    let n = padded_text(Rect::new(0.0, 0.0, 70.0, 20.0), pad, false);
    assert_eq!(text_placement(&n, 40.0), (10.0 + 10.0, None));
}

#[test]
fn icons_center_in_the_content_box() {
    let pad = Edges {
        top: 0.0,
        right: 2.0,
        bottom: 4.0,
        left: 8.0,
    };
    let n = padded_text(Rect::new(50.0, 0.0, 26.0, 20.0), pad, false);
    assert_eq!(icon_frame(&n, 16.0, 16.0), Rect::new(8.0, 0.0, 16.0, 16.0));
    // A wide symbol keeps its aspect, centered both ways.
    assert_eq!(icon_frame(&n, 24.0, 12.0), Rect::new(4.0, 2.0, 24.0, 12.0));
}

#[test]
fn sf_symbols_measure_at_their_natural_size() {
    let mut m = CoreTextMeasurer::new();
    let battery = IconSource::SfSymbol("battery.100".into());
    let (w, h) = m.measure_icon(&battery, 14.0, FontWeight::Regular, 2.0);
    let (nw, nh) = symbol_size("battery.100", 14.0, FontWeight::Regular).unwrap();
    assert_eq!((w, h), (nw.ceil(), nh.ceil()));
    assert!(w > h * 1.5, "battery.100 is wide: {w}x{h}");
    // Cached: same answer again.
    assert_eq!(
        m.measure_icon(&battery, 14.0, FontWeight::Regular, 2.0),
        (w, h)
    );
    let app = IconSource::AppBundle("com.apple.finder".into());
    assert_eq!(
        m.measure_icon(&app, 14.0, FontWeight::Regular, 2.0),
        (14.0, 14.0)
    );
    let bogus = IconSource::SfSymbol("no.such.symbol.meguribar".into());
    assert_eq!(
        m.measure_icon(&bogus, 14.0, FontWeight::Regular, 2.0),
        (14.0, 14.0)
    );

    // The bitmap follows the same aspect instead of a squished square.
    let icons = IconCache::new(Arc::new(|| {}));
    let IconState::Ready(img) = icons.lookup(&battery, 14.0, FontWeight::Regular, 2.0) else {
        panic!("sf symbol not ready synchronously");
    };
    let (pw, ph) = img.pixel_size();
    assert_eq!(
        (pw, ph),
        ((nw * 2.0).ceil() as usize, (nh * 2.0).ceil() as usize)
    );
    assert!(pw > ph);
}

#[test]
fn content_origins_snap_to_device_pixels() {
    assert_eq!(snap_to_pixel(10.3, 1.0), 10.0);
    assert_eq!(snap_to_pixel(10.3, 2.0), 10.5);
    assert_eq!(snap_to_pixel(10.2, 2.0), 10.0);
    assert_eq!(snap_to_pixel(10.3, 0.0), 10.0);
    // Body at x = 100.25: the content's panel-local origin lands on whole
    // pixels at 1x, size untouched.
    let body = Rect::new(100.25, 4.5, 50.0, 20.0);
    let snapped = snap_content_frame(body, Rect::new(3.0, 2.25, 40.0, 16.0), 1.0);
    assert_eq!(body.x + snapped.x, 103.0);
    assert_eq!(body.y + snapped.y, 7.0);
    assert_eq!((snapped.w, snapped.h), (40.0, 16.0));
    let snapped = snap_content_frame(body, Rect::new(3.0, 2.25, 40.0, 16.0), 2.0);
    assert_eq!(body.x + snapped.x, 103.5);
    assert_eq!(body.y + snapped.y, 7.0);
}

#[test]
fn layers_over_any_backdrop_never_animate_geometry() {
    let blur = Backdrop::Blur {
        material: crate::model::BlurMaterial::HudWindow,
    };
    assert!(geometry_animates(&Backdrop::None, false));
    assert!(!geometry_animates(&glass(), false));
    assert!(!geometry_animates(&blur, false));
    // Backdrops off: no AppKit view to drift from.
    assert!(geometry_animates(&blur, true));
}

#[test]
fn faded_out_backdrops_are_skipped() {
    let r = Rect::new(0.0, 0.0, 10.0, 10.0);
    assert!(wants_backdrop(&glass(), false, r, 0.5));
    assert!(!wants_backdrop(&glass(), false, r, 0.0));
    assert!(!wants_backdrop(&glass(), false, r, 0.0005));
    assert!(!wants_backdrop(&glass(), true, r, 1.0));
    assert!(!wants_backdrop(&glass(), false, Rect::ZERO, 1.0));
    assert!(!wants_backdrop(&Backdrop::None, false, r, 1.0));
}

fn item(key: &str, backdrop: Backdrop) -> BackdropItem {
    BackdropItem {
        id: (1, key.into()),
        rect: Rect::new(0.0, 0.0, 10.0, 10.0),
        radius: 0.0,
        backdrop,
        opacity: 1.0,
    }
}

#[test]
fn blur_views_layer_around_the_glass_container_by_node_order() {
    let blur = || Backdrop::Blur {
        material: crate::model::BlurMaterial::HudWindow,
    };
    let b = |k: &str| BackdropLayer::Blur((1, k.into()));
    // A blur bar behind a glass pill stays behind the container.
    assert_eq!(
        backdrop_layering(&[item("bar", blur()), item("pill", glass())]),
        vec![b("bar"), BackdropLayer::Glass]
    );
    // A blur drawn after every glass goes in front.
    assert_eq!(
        backdrop_layering(&[
            item("bar", blur()),
            item("pill", glass()),
            item("pop", blur())
        ]),
        vec![b("bar"), BackdropLayer::Glass, b("pop")]
    );
    assert_eq!(
        backdrop_layering(&[item("a", blur()), item("b", blur())]),
        vec![b("a"), b("b"), BackdropLayer::Glass]
    );
    assert_eq!(backdrop_layering(&[]), vec![BackdropLayer::Glass]);
}
