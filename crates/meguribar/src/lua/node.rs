//! Lua node descriptors (`bar.row`, `bar.text`, ...) to [`UiNode`] trees.
//!
//! A constructor returns a plain table `{ __kind = "row", __opts = opts }` (and
//! `__content` / `__source` for text and icons). Conversion walks it once per
//! render: closures go into a fresh handler table, the tree that comes out holds
//! none.

use std::collections::HashSet;

use mlua::{Lua, Table, Value};

use super::api::WidgetHandle;
use crate::model::{
    AlignItems, Backdrop, BlurMaterial, Color, Edges, FlexDirection, FontSpec, FontWeight,
    GlassStyle, Gradient, IconSource, InteractiveFlags, JustifyContent, LayoutProps, NodeKind,
    TransitionSpec, UiNode, VisualStyle,
};

pub(super) const KIND: &str = "__kind";
pub(super) const OPTS: &str = "__opts";
pub(super) const CONTENT: &str = "__content";
pub(super) const SOURCE: &str = "__source";

/// Interaction kinds as keyed in `handlers[instance][node_key][kind]`.
pub(super) const HANDLER_KINDS: [(&str, &str); 5] = [
    ("on_click", "click"),
    ("on_right_click", "right_click"),
    ("on_middle_click", "middle_click"),
    ("on_hover", "hover"),
    ("on_scroll", "scroll"),
];

/// A converted node whose children may still be widget placeholders (in
/// `bar.layout` results only).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TNode {
    /// For a container, `kind` holds no children: they are in `children`.
    pub node: UiNode,
    pub children: Vec<TChild>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum TChild {
    Node(Box<TNode>),
    /// A widget definition referenced from the layout.
    Widget(u32),
}

impl TNode {
    /// Builds the final tree, asking `widget` for each placeholder's subtree.
    pub fn expand(&self, widget: &mut dyn FnMut(u32) -> Option<UiNode>) -> UiNode {
        let mut node = self.node.clone();
        if let NodeKind::Container { children } = &mut node.kind {
            children.clear();
            for c in &self.children {
                match c {
                    TChild::Node(t) => children.push(t.expand(widget)),
                    TChild::Widget(def) => {
                        if let Some(n) = widget(*def) {
                            children.push(n);
                        }
                    }
                }
            }
        }
        node
    }

    /// Widget definitions referenced anywhere below.
    pub fn widgets(&self, out: &mut Vec<u32>) {
        for c in &self.children {
            match c {
                TChild::Node(t) => t.widgets(out),
                TChild::Widget(d) => out.push(*d),
            }
        }
    }
}

pub(super) struct Conv<'a> {
    pub lua: &'a Lua,
    pub widget_id: u64,
    pub generation: u64,
    /// The fresh `handlers[widget_id]` table.
    pub handlers: Table,
    pub font: &'a FontSpec,
    /// Widget handles are placeholders here (layouts) or rejected (renders).
    pub allow_widgets: bool,
    pub ids: HashSet<String>,
    pub warnings: Vec<String>,
}

fn err(msg: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(msg.into())
}

pub(super) fn is_node(t: &Table) -> bool {
    matches!(t.raw_get::<Value>(KIND), Ok(Value::String(_)))
}

impl Conv<'_> {
    /// `Ok(None)` for `nil` / `false` (skipped).
    pub fn child(&mut self, v: &Value, parent: &str, index: usize) -> mlua::Result<Option<TChild>> {
        match v {
            Value::Nil | Value::Boolean(false) => Ok(None),
            Value::Table(t) if is_node(t) => {
                Ok(Some(TChild::Node(Box::new(self.node(t, parent, index)?))))
            }
            Value::UserData(ud) => {
                let Ok(h) = ud.borrow::<WidgetHandle>() else {
                    return Err(err("a node's child is a userdata that is not a widget"));
                };
                if self.allow_widgets {
                    Ok(Some(TChild::Widget(h.def)))
                } else {
                    self.warnings
                        .push("a widget handle inside a widget's render is ignored".into());
                    Ok(None)
                }
            }
            Value::String(s) => {
                // A bare string child is shorthand for `bar.text(s)`.
                let key = auto_key(parent, index);
                let mut node = UiNode::text(
                    self.widget_id,
                    self.generation,
                    key,
                    s.to_str()?.to_owned(),
                    self.font.clone(),
                    false,
                );
                node.layout.flex_shrink = 0.0;
                Ok(Some(TChild::Node(Box::new(TNode {
                    node,
                    children: Vec::new(),
                }))))
            }
            other => Err(err(format!(
                "a node's child must be a node, got {}",
                other.type_name()
            ))),
        }
    }

    pub fn root(&mut self, v: &Value) -> mlua::Result<Option<TChild>> {
        self.child(v, "", 0)
    }

    fn node(&mut self, t: &Table, parent: &str, index: usize) -> mlua::Result<TNode> {
        let kind: String = t.raw_get(KIND)?;
        let opts: Option<Table> = t.raw_get(OPTS)?;
        let id = match &opts {
            Some(o) => opt_string(o, "id")?,
            None => None,
        };
        let key = match &id {
            Some(id) => {
                if !self.ids.insert(id.clone()) {
                    self.warnings
                        .push(format!("duplicate id \"{id}\" in one render"));
                }
                id.clone()
            }
            None => auto_key(parent, index),
        };
        let mut layout = LayoutProps::default();
        let mut style = VisualStyle::default();
        let node_kind = match kind.as_str() {
            "row" | "box" => NodeKind::Container {
                children: Vec::new(),
            },
            "col" => {
                layout.direction = FlexDirection::Column;
                NodeKind::Container {
                    children: Vec::new(),
                }
            }
            "spacer" => {
                layout.flex_grow = 1.0;
                NodeKind::Spacer
            }
            "notch" => NodeKind::Notch,
            "text" => {
                let content: String = t.raw_get(CONTENT)?;
                let mut font = self.font.clone();
                let mut ellipsis = false;
                if let Some(o) = &opts {
                    font_opts(o, &mut font)?;
                    ellipsis = opt_bool(o, "ellipsis")?.unwrap_or(false);
                }
                if ellipsis {
                    layout.flex_shrink = 1.0;
                }
                NodeKind::Text {
                    content,
                    font,
                    ellipsis,
                }
            }
            "icon" => {
                let raw: String = t.raw_get(SOURCE)?;
                let source =
                    IconSource::parse(&raw).unwrap_or_else(|| IconSource::SfSymbol(raw.clone()));
                let mut size = f64::from(self.font.size) + 2.0;
                let mut weight = self.font.weight;
                if let Some(o) = &opts {
                    if let Some(s) = opt_num(o, "size")? {
                        size = s;
                    }
                    if let Some(w) = opt_string(o, "weight")? {
                        weight = parse_weight(&w)?;
                    }
                }
                NodeKind::Icon {
                    source,
                    size,
                    weight,
                }
            }
            other => return Err(err(format!("unknown node kind \"{other}\""))),
        };
        let mut interactive = InteractiveFlags::default();
        let mut hover_style = None;
        let mut backdrop = Backdrop::None;
        let mut transition = None;
        let mut children = Vec::new();
        if let Some(o) = &opts {
            layout_opts(o, &mut layout)?;
            visual_opts(o, &mut style, &node_kind)?;
            if let Some(h) = opt_table(o, "hover_style")? {
                let mut hs = VisualStyle::default();
                visual_opts(&h, &mut hs, &node_kind)?;
                hover_style = Some(hs);
            }
            backdrop = parse_backdrop(&o.raw_get::<Value>("backdrop")?)?;
            transition = parse_transition(&o.raw_get::<Value>("transition")?)?;
            interactive.scroll_momentum = opt_bool(o, "scroll_momentum")?.unwrap_or(false);
            let mut table: Option<Table> = None;
            for (field, k) in HANDLER_KINDS {
                match o.raw_get::<Value>(field)? {
                    Value::Nil => {}
                    Value::Function(f) => {
                        let tbl = match &table {
                            Some(t) => t.clone(),
                            None => {
                                let t = self.lua.create_table()?;
                                table = Some(t.clone());
                                t
                            }
                        };
                        tbl.raw_set(k, f)?;
                        match k {
                            "click" => interactive.click = true,
                            "right_click" => interactive.right_click = true,
                            "middle_click" => interactive.middle_click = true,
                            "hover" => interactive.hover = true,
                            _ => interactive.scroll = true,
                        }
                    }
                    other => {
                        return Err(err(format!(
                            "{field} must be a function, got {}",
                            other.type_name()
                        )));
                    }
                }
            }
            if let Some(tbl) = table {
                if self.handlers.raw_get::<Value>(key.as_str())? != Value::Nil {
                    self.warnings
                        .push(format!("two interactive nodes share the key \"{key}\""));
                }
                self.handlers.raw_set(key.as_str(), tbl)?;
            }
            if matches!(node_kind, NodeKind::Container { .. }) {
                let mut idx = 0usize;
                let mut anonymous_interactive = 0usize;
                let mut push = |conv: &mut Self, v: Value| -> mlua::Result<()> {
                    if let Some(c) = conv.child(&v, &key, idx)? {
                        if let TChild::Node(n) = &c
                            && n.node.interactive.any()
                            && !explicit_id(&v)
                        {
                            anonymous_interactive += 1;
                        }
                        children.push(c);
                    }
                    idx += 1;
                    Ok(())
                };
                let len = o.raw_len();
                for i in 1..=len {
                    push(self, o.raw_get(i)?)?;
                }
                match o.raw_get::<Value>("children")? {
                    Value::Nil => {}
                    Value::Table(list) if !is_node(&list) => {
                        for i in 1..=list.raw_len() {
                            push(self, list.raw_get(i)?)?;
                        }
                    }
                    single => push(self, single)?,
                }
                if anonymous_interactive >= 2 {
                    self.warnings.push(format!(
                        "interactive siblings under \"{key}\" have no id; give list items an id"
                    ));
                }
            }
        }
        if let NodeKind::Text { font, .. } = &node_kind
            && font.size <= 0.0
        {
            return Err(err("text size must be positive"));
        }
        Ok(TNode {
            node: UiNode {
                widget_id: self.widget_id,
                generation: self.generation,
                key,
                layout,
                style,
                hover_style,
                backdrop,
                transition,
                interactive,
                kind: node_kind,
            },
            children,
        })
    }
}

fn explicit_id(v: &Value) -> bool {
    let Value::Table(t) = v else { return false };
    matches!(
        t.raw_get::<Option<Table>>(OPTS),
        Ok(Some(o)) if matches!(o.raw_get::<Value>("id"), Ok(Value::String(_) | Value::Integer(_)))
    )
}

fn auto_key(parent: &str, index: usize) -> String {
    if parent.is_empty() {
        "#".to_owned()
    } else {
        format!("{parent}/{index}")
    }
}

// ---------------------------------------------------------------------------
// Option parsing
// ---------------------------------------------------------------------------

pub(super) fn opt_num(t: &Table, key: &str) -> mlua::Result<Option<f64>> {
    match t.raw_get::<Value>(key)? {
        Value::Nil => Ok(None),
        Value::Integer(i) => Ok(Some(i as f64)),
        Value::Number(n) if n.is_finite() => Ok(Some(n)),
        other => Err(err(format!(
            "{key} must be a number, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn opt_bool(t: &Table, key: &str) -> mlua::Result<Option<bool>> {
    match t.raw_get::<Value>(key)? {
        Value::Nil => Ok(None),
        Value::Boolean(b) => Ok(Some(b)),
        other => Err(err(format!(
            "{key} must be a boolean, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn opt_string(t: &Table, key: &str) -> mlua::Result<Option<String>> {
    match t.raw_get::<Value>(key)? {
        Value::Nil => Ok(None),
        Value::String(s) => Ok(Some(s.to_str()?.to_owned())),
        Value::Integer(i) => Ok(Some(i.to_string())),
        Value::Number(n) => Ok(Some(n.to_string())),
        other => Err(err(format!(
            "{key} must be a string, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn opt_table(t: &Table, key: &str) -> mlua::Result<Option<Table>> {
    match t.raw_get::<Value>(key)? {
        Value::Nil => Ok(None),
        Value::Table(t) => Ok(Some(t)),
        other => Err(err(format!(
            "{key} must be a table, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn parse_color(v: &Value, what: &str) -> mlua::Result<Option<Color>> {
    match v {
        Value::Nil => Ok(None),
        Value::String(s) => {
            let s = s.to_str()?;
            Color::parse_hex(&s)
                .map(Some)
                .ok_or_else(|| err(format!("{what}: \"{s}\" is not a #RRGGBB[AA] color")))
        }
        other => Err(err(format!(
            "{what} must be a color string, got {}",
            other.type_name()
        ))),
    }
}

fn opt_color(t: &Table, key: &str) -> mlua::Result<Option<Color>> {
    parse_color(&t.raw_get::<Value>(key)?, key)
}

/// A number, `{ x, y }` (named or positional), or `{ top, right, bottom, left }`.
pub(super) fn parse_edges(v: &Value, what: &str) -> mlua::Result<Option<Edges>> {
    let num = |v: Value, k: &str| -> mlua::Result<Option<f64>> {
        match v {
            Value::Nil => Ok(None),
            Value::Integer(i) => Ok(Some(i as f64)),
            Value::Number(n) if n.is_finite() => Ok(Some(n)),
            other => Err(err(format!(
                "{what}.{k} must be a number, got {}",
                other.type_name()
            ))),
        }
    };
    match v {
        Value::Nil => Ok(None),
        Value::Integer(i) => Ok(Some(Edges::uniform(*i as f64))),
        Value::Number(n) if n.is_finite() => Ok(Some(Edges::uniform(*n))),
        Value::Table(t) => {
            let positional: Vec<f64> = (1..=t.raw_len())
                .map(|i| num(t.raw_get(i)?, "[i]").map(Option::unwrap_or_default))
                .collect::<mlua::Result<_>>()?;
            let mut e = match positional.as_slice() {
                [] => Edges::ZERO,
                [a] => Edges::uniform(*a),
                [x, y] => Edges::xy(*x, *y),
                [t, r, b, l] => Edges {
                    top: *t,
                    right: *r,
                    bottom: *b,
                    left: *l,
                },
                _ => return Err(err(format!("{what} takes 1, 2 or 4 numbers"))),
            };
            if let Some(x) = num(t.raw_get("x")?, "x")? {
                e.left = x;
                e.right = x;
            }
            if let Some(y) = num(t.raw_get("y")?, "y")? {
                e.top = y;
                e.bottom = y;
            }
            for (k, slot) in [
                ("top", &mut e.top),
                ("right", &mut e.right),
                ("bottom", &mut e.bottom),
                ("left", &mut e.left),
            ] {
                if let Some(v) = num(t.raw_get(k)?, k)? {
                    *slot = v;
                }
            }
            Ok(Some(e))
        }
        other => Err(err(format!(
            "{what} must be a number or table, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn parse_weight(s: &str) -> mlua::Result<FontWeight> {
    FontWeight::parse(s).ok_or_else(|| err(format!("unknown font weight \"{s}\"")))
}

/// `font = { family, size, weight, italic, tabular, letter_spacing }` and the
/// same keys directly on the table.
pub(super) fn font_opts(o: &Table, font: &mut FontSpec) -> mlua::Result<()> {
    if let Some(f) = opt_table(o, "font")? {
        font_fields(&f, font)?;
    } else if let Some(family) = opt_string(o, "font")? {
        font.family = family;
    }
    font_fields(o, font)
}

pub(super) fn font_fields(f: &Table, font: &mut FontSpec) -> mlua::Result<()> {
    if let Some(family) = opt_string(f, "family")? {
        font.family = family;
    }
    if let Some(size) = opt_num(f, "size")? {
        font.size = size as f32;
    }
    if let Some(w) = opt_string(f, "weight")? {
        font.weight = parse_weight(&w)?;
    }
    if let Some(i) = opt_bool(f, "italic")? {
        font.italic = i;
    }
    if let Some(t) = opt_bool(f, "tabular")? {
        font.tabular = t;
    }
    if let Some(l) = opt_num(f, "letter_spacing")? {
        font.letter_spacing = l as f32;
    }
    Ok(())
}

fn layout_opts(o: &Table, l: &mut LayoutProps) -> mlua::Result<()> {
    if let Some(g) = opt_num(o, "gap")? {
        l.gap = g;
    }
    if let Some(p) = parse_edges(&o.raw_get::<Value>("padding")?, "padding")? {
        l.padding = p;
    }
    if let Some(m) = parse_edges(&o.raw_get::<Value>("margin")?, "margin")? {
        l.margin = m;
    }
    l.width = opt_num(o, "width")?.or(l.width);
    l.height = opt_num(o, "height")?.or(l.height);
    l.min_width = opt_num(o, "min_width")?.or(l.min_width);
    l.max_width = opt_num(o, "max_width")?.or(l.max_width);
    l.min_height = opt_num(o, "min_height")?.or(l.min_height);
    l.max_height = opt_num(o, "max_height")?.or(l.max_height);
    if let Some(g) = opt_num(o, "flex_grow")? {
        l.flex_grow = g as f32;
    }
    if let Some(s) = opt_num(o, "flex_shrink")? {
        l.flex_shrink = s as f32;
    }
    if let Some(d) = opt_string(o, "direction")? {
        l.direction = match d.as_str() {
            "row" => FlexDirection::Row,
            "col" | "column" => FlexDirection::Column,
            _ => return Err(err(format!("unknown direction \"{d}\""))),
        };
    }
    if let Some(a) = opt_string(o, "align_items")? {
        l.align_items = Some(match norm(&a).as_str() {
            "start" | "flex_start" => AlignItems::Start,
            "center" => AlignItems::Center,
            "end" | "flex_end" => AlignItems::End,
            "stretch" => AlignItems::Stretch,
            "baseline" => AlignItems::Baseline,
            _ => return Err(err(format!("unknown align_items \"{a}\""))),
        });
    }
    if let Some(j) = opt_string(o, "justify_content")? {
        l.justify_content = Some(match norm(&j).as_str() {
            "start" | "flex_start" => JustifyContent::Start,
            "center" => JustifyContent::Center,
            "end" | "flex_end" => JustifyContent::End,
            "space_between" => JustifyContent::SpaceBetween,
            "space_around" => JustifyContent::SpaceAround,
            "space_evenly" => JustifyContent::SpaceEvenly,
            _ => return Err(err(format!("unknown justify_content \"{j}\""))),
        });
    }
    if let Some(ov) = opt_string(o, "overflow")? {
        l.overflow_hidden = match ov.as_str() {
            "hidden" => true,
            "visible" => false,
            _ => return Err(err(format!("unknown overflow \"{ov}\""))),
        };
    }
    if let Some(p) = opt_num(o, "priority")? {
        l.priority = p as i32;
    }
    Ok(())
}

fn norm(s: &str) -> String {
    s.trim().to_ascii_lowercase().replace('-', "_")
}

fn visual_opts(o: &Table, s: &mut VisualStyle, kind: &NodeKind) -> mlua::Result<()> {
    s.bg = opt_color(o, "bg")?.or(opt_color(o, "background")?).or(s.bg);
    if let Some(g) = opt_table(o, "gradient")? {
        s.gradient = Some(parse_gradient(&g)?);
    }
    s.border_color = opt_color(o, "border_color")?.or(s.border_color);
    s.border_width = opt_num(o, "border_width")?.or(s.border_width);
    s.radius = opt_num(o, "radius")?.or(s.radius);
    if let Some(op) = opt_num(o, "opacity")? {
        s.opacity = Some(op.clamp(0.0, 1.0) as f32);
    }
    if let Some(c) = opt_color(o, "color")? {
        match kind {
            NodeKind::Text { .. } => s.text_color = Some(c),
            NodeKind::Icon { .. } => s.icon_color = Some(c),
            _ => {
                s.text_color = Some(c);
                s.icon_color = Some(c);
            }
        }
    }
    s.text_color = opt_color(o, "text_color")?.or(s.text_color);
    s.icon_color = opt_color(o, "icon_color")?.or(s.icon_color);
    Ok(())
}

fn parse_gradient(g: &Table) -> mlua::Result<Gradient> {
    let angle = opt_num(g, "angle")?.unwrap_or(90.0) as f32;
    let stops_t = opt_table(g, "stops")?.ok_or_else(|| err("gradient needs stops"))?;
    let mut stops = Vec::new();
    for i in 1..=stops_t.raw_len() {
        let stop: Value = stops_t.raw_get(i)?;
        let Value::Table(st) = stop else {
            return Err(err("gradient stop must be { pos, color }"));
        };
        let pos = match st.raw_get::<Value>(1)? {
            Value::Integer(i) => i as f32,
            Value::Number(n) => n as f32,
            _ => opt_num(&st, "pos")?.unwrap_or(0.0) as f32,
        };
        let color_v = match st.raw_get::<Value>(2)? {
            Value::Nil => st.raw_get::<Value>("color")?,
            v => v,
        };
        let color = parse_color(&color_v, "gradient stop")?
            .ok_or_else(|| err("gradient stop needs a color"))?;
        stops.push((pos.clamp(0.0, 1.0), color));
    }
    if stops.len() < 2 {
        return Err(err("gradient needs at least two stops"));
    }
    Ok(Gradient {
        angle_deg: angle,
        stops,
    })
}

fn parse_material(s: &str) -> mlua::Result<BlurMaterial> {
    Ok(match norm(s).as_str() {
        "hud" | "hud_window" => BlurMaterial::HudWindow,
        "menu" => BlurMaterial::Menu,
        "popover" => BlurMaterial::Popover,
        "sidebar" => BlurMaterial::Sidebar,
        "header" | "header_view" => BlurMaterial::HeaderView,
        "under_window" | "under_window_background" => BlurMaterial::UnderWindowBackground,
        _ => return Err(err(format!("unknown blur material \"{s}\""))),
    })
}

pub(super) fn parse_backdrop(v: &Value) -> mlua::Result<Backdrop> {
    match v {
        Value::Nil | Value::Boolean(false) => Ok(Backdrop::None),
        Value::String(s) => match s.to_str()?.as_ref() {
            "none" => Ok(Backdrop::None),
            "glass" => Ok(Backdrop::Glass {
                style: GlassStyle::Regular,
                tint: None,
            }),
            "blur" => Ok(Backdrop::Blur {
                material: BlurMaterial::default(),
            }),
            other => Err(err(format!("unknown backdrop \"{other}\""))),
        },
        Value::Table(t) => {
            let kind = opt_string(t, "kind")?.unwrap_or_else(|| "glass".into());
            match kind.as_str() {
                "glass" => {
                    let style = match opt_string(t, "style")?.as_deref() {
                        None | Some("regular") => GlassStyle::Regular,
                        Some("clear") => GlassStyle::Clear,
                        Some(o) => return Err(err(format!("unknown glass style \"{o}\""))),
                    };
                    Ok(Backdrop::Glass {
                        style,
                        tint: opt_color(t, "tint")?,
                    })
                }
                "blur" => Ok(Backdrop::Blur {
                    material: match opt_string(t, "material")? {
                        Some(m) => parse_material(&m)?,
                        None => BlurMaterial::default(),
                    },
                }),
                "none" => Ok(Backdrop::None),
                other => Err(err(format!("unknown backdrop kind \"{other}\""))),
            }
        }
        other => Err(err(format!(
            "backdrop must be a string or table, got {}",
            other.type_name()
        ))),
    }
}

pub(super) fn parse_transition(v: &Value) -> mlua::Result<Option<TransitionSpec>> {
    let d = match v {
        Value::Nil | Value::Boolean(false) => return Ok(None),
        Value::Integer(i) => *i as f64,
        Value::Number(n) => *n,
        Value::Table(t) => opt_num(t, "duration")?.unwrap_or(0.12),
        other => {
            return Err(err(format!(
                "transition must be a number or table, got {}",
                other.type_name()
            )));
        }
    };
    if !d.is_finite() || d < 0.0 {
        return Err(err("transition duration must be a non-negative number"));
    }
    Ok(Some(TransitionSpec { duration_s: d }))
}

/// Makes `{ __kind = kind, __opts = opts }`.
pub(super) fn descriptor(lua: &Lua, kind: &str, opts: Option<Table>) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(0, 3)?;
    t.raw_set(KIND, kind)?;
    if let Some(o) = opts {
        t.raw_set(OPTS, o)?;
    }
    Ok(t)
}
