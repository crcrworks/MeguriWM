//! CoreText measurement and text rasterization (`docs/design/bar.md` §4.2,
//! §5.2).
//!
//! [`CoreTextMeasurer`] and [`TextBitmapCache`] build the same `CTLine` for
//! the same typography, so what layout measured is what gets drawn. Text is
//! drawn into an A8 alpha mask that a solid-color layer shows through, so a
//! color change (hover, transition) never re-rasterizes. Only a line with a
//! color-glyph run (emoji) is drawn in RGBA, with its color baked in.

use std::ptr;

use objc2_core_foundation::{
    CFAttributedString, CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGFloat,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontSymbolicTraits, CTFontUIFontType, CTLine, CTLineTruncationType,
    CTRun, kCTFontAttributeName, kCTFontFamilyNameAttribute, kCTFontFeatureSelectorIdentifierKey,
    kCTFontFeatureSettingsAttribute, kCTFontFeatureTypeIdentifierKey, kCTFontSymbolicTrait,
    kCTFontTraitsAttribute, kCTFontWeightTrait, kCTForegroundColorFromContextAttributeName,
    kCTKernAttributeName,
};

use super::icons::symbol_size;
use super::lru::Lru;
use crate::layout::{Measurer, TextMetrics};
use crate::model::{Color, FontSpec, FontWeight, IconSource};

pub const TEXT_CACHE_CAPACITY: usize = 512;
const FONT_CACHE_CAPACITY: usize = 64;
const SYMBOL_CACHE_CAPACITY: usize = 128;
/// `kNumberSpacingType` / `kMonospacedNumbersSelector` (SFNTLayoutTypes.h).
const NUMBER_SPACING_TYPE: i32 = 6;
const MONOSPACED_NUMBERS_SELECTOR: i32 = 0;
/// Bitmap margin around the line box in points, so glyphs that overhang the
/// advance (italics, emoji, fallback fonts with deeper descenders) are not
/// cut at the bitmap edge.
pub const TEXT_BITMAP_INSET: f64 = 2.0;
pub const ELLIPSIS: &str = "\u{2026}";

// ---------------------------------------------------------------------------
// Keys & fonts
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FontKey {
    pub family: String,
    pub size_bits: u32,
    pub weight: FontWeight,
    pub italic: bool,
    pub tabular: bool,
}

impl FontKey {
    pub fn new(font: &FontSpec) -> Self {
        Self {
            family: font.family.clone(),
            size_bits: font.size.to_bits(),
            weight: font.weight,
            italic: font.italic,
            tabular: font.tabular,
        }
    }
}

/// The full typography tuple of a measurement (§4.2).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextKey {
    pub text: String,
    pub font: FontKey,
    pub letter_spacing_bits: u32,
    pub scale_bits: u64,
}

impl TextKey {
    pub fn new(text: &str, font: &FontSpec, scale: f64) -> Self {
        Self {
            text: text.to_owned(),
            font: FontKey::new(font),
            letter_spacing_bits: font.letter_spacing.to_bits(),
            scale_bits: scale.to_bits(),
        }
    }
}

/// Families that mean "the system UI font" (San Francisco). The SF families
/// are not addressable by name through CoreText on macOS 26.
pub fn is_system_family(family: &str) -> bool {
    matches!(
        family.trim().to_ascii_lowercase().as_str(),
        "" | "system"
            | "system-ui"
            | "-apple-system"
            | "sf pro"
            | "sf pro text"
            | "sf pro display"
            | "sf pro rounded"
            | ".applesystemuifont"
    )
}

fn cf_dict(keys: &[&CFString], values: &[&CFType]) -> CFRetained<CFDictionary<CFString, CFType>> {
    CFDictionary::from_slices(keys, values)
}

/// Creates the CTFont for `spec`: family (or the system font), weight,
/// italic, and tabular figures.
pub fn create_font(spec: &FontSpec) -> CFRetained<CTFont> {
    let size = CGFloat::from(spec.size.max(1.0));
    let base_desc: CFRetained<CTFontDescriptor> = if is_system_family(&spec.family) {
        // SAFETY: plain CoreText constructor; `None` language means the user's.
        let base =
            unsafe { CTFont::new_ui_font_for_language(CTFontUIFontType::System, size, None) };
        match base {
            // SAFETY: a valid font.
            Some(font) => unsafe { font.font_descriptor() },
            None => named_descriptor("Helvetica"),
        }
    } else {
        named_descriptor(spec.family.trim())
    };

    let weight = CFNumber::new_f64(spec.weight.as_apple_weight());
    let italic_bits = if spec.italic {
        CTFontSymbolicTraits::ItalicTrait.0 as i32
    } else {
        0
    };
    let symbolic = CFNumber::new_i32(italic_bits);
    // SAFETY: CoreText's documented attribute keys.
    let traits = unsafe {
        if spec.italic {
            cf_dict(
                &[kCTFontWeightTrait, kCTFontSymbolicTrait],
                &[&weight, &symbolic],
            )
        } else {
            cf_dict(&[kCTFontWeightTrait], &[&weight])
        }
    };
    let feature_array;
    let attrs = if spec.tabular {
        let ty = CFNumber::new_i32(NUMBER_SPACING_TYPE);
        let sel = CFNumber::new_i32(MONOSPACED_NUMBERS_SELECTOR);
        // SAFETY: CoreText's documented feature keys.
        let feature = unsafe {
            cf_dict(
                &[
                    kCTFontFeatureTypeIdentifierKey,
                    kCTFontFeatureSelectorIdentifierKey,
                ],
                &[&ty, &sel],
            )
        };
        feature_array = objc2_core_foundation::CFArray::<CFType>::from_objects(&[&feature]);
        // SAFETY: CoreText's documented attribute keys.
        unsafe {
            cf_dict(
                &[kCTFontTraitsAttribute, kCTFontFeatureSettingsAttribute],
                &[&traits, &feature_array],
            )
        }
    } else {
        // SAFETY: CoreText's documented attribute key.
        unsafe { cf_dict(&[kCTFontTraitsAttribute], &[&traits]) }
    };
    // SAFETY: a valid descriptor and an attribute dictionary of CF types.
    let desc = unsafe { base_desc.copy_with_attributes(attrs.as_ref()) };
    // SAFETY: a valid descriptor; null matrix means identity.
    let font = unsafe { CTFont::with_font_descriptor(&desc, size, ptr::null()) };
    if spec.italic {
        // SAFETY: a valid font.
        let has_italic =
            unsafe { font.symbolic_traits() }.contains(CTFontSymbolicTraits::ItalicTrait);
        if !has_italic {
            let italic = CTFontSymbolicTraits::ItalicTrait;
            // SAFETY: a valid font; null matrix means identity.
            if let Some(f) =
                unsafe { font.copy_with_symbolic_traits(size, ptr::null(), italic, italic) }
            {
                return f;
            }
        }
    }
    font
}

fn named_descriptor(family: &str) -> CFRetained<CTFontDescriptor> {
    let name = CFString::from_str(family);
    // SAFETY: CoreText's documented attribute key with a CFString value.
    let attrs = unsafe { cf_dict(&[kCTFontFamilyNameAttribute], &[&name]) };
    // SAFETY: an attribute dictionary of CF types.
    unsafe { CTFontDescriptor::with_attributes(attrs.as_ref()) }
}

/// Base metrics of a font: the fixed line box (§4.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontMetrics {
    pub ascent: f64,
    pub descent: f64,
    pub leading: f64,
}

impl FontMetrics {
    pub fn of(font: &CTFont) -> Self {
        // SAFETY: a valid font.
        unsafe {
            Self {
                ascent: font.ascent(),
                descent: font.descent(),
                leading: font.leading(),
            }
        }
    }

    pub fn line_height(self) -> f64 {
        self.ascent + self.descent + self.leading
    }
}

/// Fonts by typography, shared by measurement and drawing.
pub struct FontCache {
    fonts: Lru<FontKey, (CFRetained<CTFont>, FontMetrics)>,
}

impl Default for FontCache {
    fn default() -> Self {
        Self {
            fonts: Lru::new(FONT_CACHE_CAPACITY),
        }
    }
}

impl FontCache {
    pub fn get(&mut self, spec: &FontSpec) -> (CFRetained<CTFont>, FontMetrics) {
        let key = FontKey::new(spec);
        if let Some(hit) = self.fonts.get(&key) {
            return hit.clone();
        }
        let font = create_font(spec);
        let metrics = FontMetrics::of(&font);
        self.fonts.insert(key, (font.clone(), metrics));
        (font, metrics)
    }
}

/// Builds the `CTLine` for `text` in `font`, with `letter_spacing` as kern
/// and the foreground color taken from the drawing context.
pub fn make_line(text: &str, font: &CTFont, letter_spacing: f32) -> CFRetained<CTLine> {
    let string = CFString::from_str(text);
    let kern = CFNumber::new_f64(f64::from(letter_spacing));
    let from_context = CFBoolean::new(true);
    let font_ty: &CFType = font;
    // SAFETY: CoreText's documented string attribute keys and value types.
    let attrs = unsafe {
        if letter_spacing != 0.0 {
            cf_dict(
                &[
                    kCTFontAttributeName,
                    kCTForegroundColorFromContextAttributeName,
                    kCTKernAttributeName,
                ],
                &[font_ty, from_context, &kern],
            )
        } else {
            cf_dict(
                &[
                    kCTFontAttributeName,
                    kCTForegroundColorFromContextAttributeName,
                ],
                &[font_ty, from_context],
            )
        }
    };
    // SAFETY: valid string and attribute dictionary.
    let attributed = unsafe { CFAttributedString::new(None, Some(&string), Some(attrs.as_ref())) }
        .expect("CFAttributedStringCreate");
    // SAFETY: a valid attributed string.
    unsafe { CTLine::with_attributed_string(&attributed) }
}

/// Typographic advance width of a line.
pub fn line_width(line: &CTLine) -> f64 {
    // SAFETY: a valid line; null out-pointers are allowed.
    unsafe { line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) }
}

/// Whether any glyph run of `line` uses a color-glyph font (emoji).
pub fn line_has_color_glyphs(line: &CTLine) -> bool {
    // SAFETY: `CTLineGetGlyphRuns` returns an array of CTRun.
    let runs: CFRetained<objc2_core_foundation::CFArray<CTRun>> =
        unsafe { CFRetained::cast_unchecked(line.glyph_runs()) };
    runs.iter().any(|run| {
        // SAFETY: a valid run; its attributes are a CFString-keyed dictionary.
        let attrs: CFRetained<CFDictionary<CFString, CFType>> =
            unsafe { CFRetained::cast_unchecked(run.attributes()) };
        // SAFETY: CoreText's documented key.
        let Some(value) = attrs.get(unsafe { kCTFontAttributeName }) else {
            return false;
        };
        value.downcast_ref::<CTFont>().is_some_and(|font| {
            // SAFETY: a valid font.
            unsafe { font.symbolic_traits() }.contains(CTFontSymbolicTraits::ColorGlyphsTrait)
        })
    })
}

// ---------------------------------------------------------------------------
// Measurement
// ---------------------------------------------------------------------------

/// `Measurer` backed by CoreText, with an LRU of 512 measurements keyed by the
/// full typography tuple.
pub struct CoreTextMeasurer {
    fonts: FontCache,
    cache: Lru<TextKey, TextMetrics>,
    ellipsis: Lru<(FontKey, u32, u64), f64>,
    /// `(symbol, size bits, weight)` → layout box of an `sf:` icon.
    symbols: Lru<(String, u64, FontWeight), (f64, f64)>,
}

impl Default for CoreTextMeasurer {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreTextMeasurer {
    pub fn new() -> Self {
        Self {
            fonts: FontCache::default(),
            cache: Lru::new(TEXT_CACHE_CAPACITY),
            ellipsis: Lru::new(FONT_CACHE_CAPACITY),
            symbols: Lru::new(SYMBOL_CACHE_CAPACITY),
        }
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub fn cache_hits(&self) -> u64 {
        self.cache.hits()
    }

    pub fn cache_misses(&self) -> u64 {
        self.cache.misses()
    }

    /// Line-box metrics of `font`, independent of any text.
    pub fn font_metrics(&mut self, font: &FontSpec) -> FontMetrics {
        self.fonts.get(font).1
    }
}

impl Measurer for CoreTextMeasurer {
    fn measure_text(&mut self, text: &str, font: &FontSpec, scale: f64) -> TextMetrics {
        let key = TextKey::new(text, font, scale);
        if let Some(m) = self.cache.get(&key) {
            return *m;
        }
        let (ct_font, fm) = self.fonts.get(font);
        let width = if text.is_empty() {
            0.0
        } else {
            line_width(&make_line(text, &ct_font, font.letter_spacing))
        };
        let m = TextMetrics {
            width,
            line_height: fm.line_height(),
            baseline: fm.ascent,
        };
        self.cache.insert(key, m);
        m
    }

    fn measure_ellipsis(&mut self, font: &FontSpec, scale: f64) -> f64 {
        let key = (
            FontKey::new(font),
            font.letter_spacing.to_bits(),
            scale.to_bits(),
        );
        if let Some(w) = self.ellipsis.get(&key) {
            return *w;
        }
        let (ct_font, _) = self.fonts.get(font);
        let w = line_width(&make_line(ELLIPSIS, &ct_font, font.letter_spacing));
        self.ellipsis.insert(key, w);
        w
    }

    /// `sf:` symbols take their configured image size, rounded up to whole
    /// points; a missing symbol and every other source stay `size` square.
    fn measure_icon(
        &mut self,
        source: &IconSource,
        size: f64,
        weight: FontWeight,
        _scale: f64,
    ) -> (f64, f64) {
        let IconSource::SfSymbol(name) = source else {
            return (size, size);
        };
        let key = (name.clone(), size.to_bits(), weight);
        if let Some(m) = self.symbols.get(&key) {
            return *m;
        }
        let m = symbol_size(name, size, weight).map_or((size, size), |(w, h)| (w.ceil(), h.ceil()));
        self.symbols.insert(key, m);
        m
    }
}

// ---------------------------------------------------------------------------
// Rasterization
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum RenderedText {
    /// 8-bit alpha-only bitmap: show it as the `mask` of a solid layer.
    AlphaMask {
        image: CFRetained<CGImage>,
        pixel_size: (usize, usize),
        logical_size: (f64, f64),
    },
    /// Premultiplied BGRA (sRGB) with the text color baked in, for lines with
    /// color glyphs.
    Rgba {
        image: CFRetained<CGImage>,
        pixel_size: (usize, usize),
        logical_size: (f64, f64),
    },
}

impl RenderedText {
    pub fn image(&self) -> &CGImage {
        match self {
            Self::AlphaMask { image, .. } | Self::Rgba { image, .. } => image,
        }
    }

    pub fn pixel_size(&self) -> (usize, usize) {
        match self {
            Self::AlphaMask { pixel_size, .. } | Self::Rgba { pixel_size, .. } => *pixel_size,
        }
    }

    /// Size of the bitmap in points, [`TEXT_BITMAP_INSET`] margin included on
    /// every side: the bitmap's top-left sits at `(-inset, -inset)` from the
    /// line box.
    pub fn logical_size(&self) -> (f64, f64) {
        match self {
            Self::AlphaMask { logical_size, .. } | Self::Rgba { logical_size, .. } => *logical_size,
        }
    }

    pub fn is_mask(&self) -> bool {
        matches!(self, Self::AlphaMask { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BitmapKey {
    text: TextKey,
    /// Truncation width bits, only when the line is truncated.
    max_width_bits: Option<u64>,
}

fn color_bits(c: Color) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

/// Rasterized lines, LRU of 512 per kind.
pub struct TextBitmapCache {
    fonts: FontCache,
    masks: Lru<BitmapKey, RenderedText>,
    /// Lines found to contain color glyphs (so a lookup skips the mask path).
    color_lines: Lru<BitmapKey, ()>,
    rgba: Lru<(BitmapKey, [u32; 4]), RenderedText>,
}

impl Default for TextBitmapCache {
    fn default() -> Self {
        Self::new()
    }
}

impl TextBitmapCache {
    pub fn new() -> Self {
        Self {
            fonts: FontCache::default(),
            masks: Lru::new(TEXT_CACHE_CAPACITY),
            color_lines: Lru::new(TEXT_CACHE_CAPACITY),
            rgba: Lru::new(TEXT_CACHE_CAPACITY),
        }
    }

    pub fn len(&self) -> usize {
        self.masks.len() + self.rgba.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Line-box metrics of `font` (the same fonts the bitmaps use).
    pub fn font_metrics(&mut self, font: &FontSpec) -> FontMetrics {
        self.fonts.get(font).1
    }

    pub fn clear(&mut self) {
        self.masks.clear();
        self.color_lines.clear();
        self.rgba.clear();
    }

    /// Rasterizes `text` at `scale`. `max_width` truncates with `"…"` when
    /// the line is wider. `color` is used only for color-glyph lines (the mask
    /// path takes its color from the layer). `None` for empty text.
    pub fn render(
        &mut self,
        text: &str,
        font: &FontSpec,
        max_width: Option<f64>,
        scale: f64,
        color: Color,
    ) -> Option<RenderedText> {
        if text.is_empty() {
            return None;
        }
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let key = BitmapKey {
            text: TextKey::new(text, font, scale),
            max_width_bits: max_width.map(f64::to_bits),
        };
        if let Some(hit) = self.masks.get(&key) {
            return Some(hit.clone());
        }
        let rgba_key = (key.clone(), color_bits(color));
        if self.color_lines.contains(&key)
            && let Some(hit) = self.rgba.get(&rgba_key)
        {
            return Some(hit.clone());
        }

        let (ct_font, fm) = self.fonts.get(font);
        let mut line = make_line(text, &ct_font, font.letter_spacing);
        let mut width = line_width(&line);
        if let Some(max_w) = max_width
            && width > max_w + 0.01
        {
            let token = make_line(ELLIPSIS, &ct_font, font.letter_spacing);
            // SAFETY: valid lines.
            if let Some(t) = unsafe {
                line.truncated_line(max_w.max(0.0), CTLineTruncationType::End, Some(&token))
            } {
                line = t;
                width = line_width(&line).min(max_w.max(0.0));
            } else {
                width = max_w.max(0.0);
            }
        }
        let color_line = line_has_color_glyphs(&line);
        let rendered = rasterize(&line, width, fm, scale, color_line.then_some(color))?;
        if color_line {
            self.color_lines.insert(key, ());
            self.rgba.insert(rgba_key, rendered.clone());
        } else {
            self.masks.insert(key, rendered.clone());
        }
        Some(rendered)
    }
}

/// Draws `line` into a bitmap of `ceil(w * scale) x ceil(h * scale)` pixels
/// (inset margin included). `rgba = Some(color)` draws premultiplied BGRA in
/// sRGB; `None` draws an A8 alpha mask.
fn rasterize(
    line: &CTLine,
    width: f64,
    fm: FontMetrics,
    scale: f64,
    rgba: Option<Color>,
) -> Option<RenderedText> {
    let inset = TEXT_BITMAP_INSET;
    let logical = (
        width.max(0.0).ceil() + 2.0 * inset,
        fm.line_height().ceil() + 2.0 * inset,
    );
    let pw = (logical.0 * scale).ceil() as usize;
    let ph = (logical.1 * scale).ceil() as usize;
    if pw == 0 || ph == 0 {
        return None;
    }
    let ctx = match rgba {
        None => {
            // SAFETY: NULL data lets CG allocate; 8 bpc alpha-only, 1 byte per
            // pixel, no color space.
            unsafe {
                CGBitmapContextCreate(
                    ptr::null_mut(),
                    pw,
                    ph,
                    8,
                    pw,
                    None,
                    CGImageAlphaInfo::Only.0,
                )
            }
        }
        Some(_) => {
            // SAFETY: CG's documented color space name.
            let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
            // SAFETY: NULL data lets CG allocate; 8 bpc premultiplied BGRA.
            unsafe {
                CGBitmapContextCreate(
                    ptr::null_mut(),
                    pw,
                    ph,
                    8,
                    pw * 4,
                    Some(&space),
                    CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0,
                )
            }
        }
    }?;
    let c = Some(&*ctx);
    CGContext::scale_ctm(c, scale, scale);
    match rgba {
        None => CGContext::set_gray_fill_color(c, 1.0, 1.0),
        Some(col) => CGContext::set_rgb_fill_color(
            c,
            f64::from(col.r),
            f64::from(col.g),
            f64::from(col.b),
            f64::from(col.a),
        ),
    }
    // CG is bottom-left: the baseline sits `inset + ascent` below the top.
    CGContext::set_text_position(c, inset, logical.1 - inset - fm.ascent);
    // SAFETY: a valid line and context.
    unsafe { line.draw(&ctx) };
    let image = CGBitmapContextCreateImage(c)?;
    let pixel_size = (pw, ph);
    Some(match rgba {
        None => RenderedText::AlphaMask {
            image,
            pixel_size,
            logical_size: logical,
        },
        Some(_) => RenderedText::Rgba {
            image,
            pixel_size,
            logical_size: logical,
        },
    })
}
