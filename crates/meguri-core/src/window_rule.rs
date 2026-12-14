//! What MeguriWM lacks still parses and matches as Hyprland's would with none of it: no
//! tags or X11 clients, and a window in native full screen is not managed.

use crate::border::Gradient;
use crate::geometry::{Point, Rect, Size};
use crate::rule::{Facts, Filter};
use crate::scrolling::ColumnWidth;
use crate::tiling::WorkspaceRef;
use regex::Regex;

/// A regular expression matched against the whole of a string, as Hyprland's RE2
/// `FullMatch`; `negative:` before it turns the result over. One that does not
/// compile never matches (always, when negative), as in Hyprland.
#[derive(Clone, Debug)]
pub struct Pattern {
    text: String,
    regex: Option<Regex>,
    negative: bool,
}

impl Pattern {
    pub fn new(text: &str) -> Self {
        let (negative, body) = match text.strip_prefix("negative:") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        // Checked alone first, so that one like `a)|(b` does not compile wrapped.
        let regex = Regex::new(body)
            .ok()
            .and_then(|_| Regex::new(&format!("^(?:{body})$")).ok());
        Self {
            text: text.to_owned(),
            regex,
            negative,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.regex.is_some()
    }

    pub fn matches(&self, s: &str) -> bool {
        self.regex.as_ref().is_some_and(|r| r.is_match(s)) != self.negative
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl PartialEq for Pattern {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Prop {
    Class(Pattern),
    Title(Pattern),
    InitialClass(Pattern),
    InitialTitle(Pattern),
    Float(bool),
    Pin(bool),
    Focus(bool),
    /// A workspace filter; `Err` for one that does not parse, which never matches.
    Workspace(Result<Filter, String>),
    Fullscreen(bool),
    Group(bool),
    Modal(bool),
    Xwayland(bool),
    /// A tag, matched as Hyprland's `TagMatchEngine`: windows have none here.
    Tag(String),
    FullscreenStateInternal(i64),
    FullscreenStateClient(i64),
    Content(Pattern),
    XdgTag(Pattern),
    /// For layer rules: Hyprland lets it through for windows.
    Namespace,
}

impl Prop {
    fn holds(&self, w: &Subject) -> bool {
        match self {
            // `class` is the bundle id (else the app's name), which never changes.
            Self::Class(p) | Self::InitialClass(p) => p.matches(w.class),
            Self::Title(p) => p.matches(w.title),
            Self::InitialTitle(p) => p.matches(w.initial_title),
            Self::Float(b) => w.floating == *b,
            Self::Pin(b) => w.pinned == *b,
            Self::Focus(b) => w.focused == *b,
            Self::Workspace(f) => match (f, &w.workspace) {
                (Ok(f), Some(ws)) => f.matches(ws),
                _ => false,
            },
            Self::Group(b) => w.grouped == *b,
            Self::Fullscreen(b) | Self::Modal(b) | Self::Xwayland(b) => !*b,
            Self::Tag(t) => t.starts_with("negative"),
            Self::FullscreenStateInternal(n) | Self::FullscreenStateClient(n) => *n == 0,
            // The content type of every window is none.
            Self::Content(p) => p.matches("0") || p.matches("none"),
            // A window without an xdg tag matches not even a negative pattern.
            Self::XdgTag(_) => false,
            Self::Namespace => true,
        }
    }
}

/// One without any property never matches, as in Hyprland.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Match(Vec<Prop>);

impl Match {
    /// Adds `prop`, in place of one of the same property.
    pub fn set(&mut self, prop: Prop) {
        let same = std::mem::discriminant(&prop);
        match self
            .0
            .iter_mut()
            .find(|p| std::mem::discriminant(*p) == same)
        {
            Some(p) => *p = prop,
            None => self.0.push(prop),
        }
    }

    pub fn props(&self) -> &[Prop] {
        &self.0
    }

    pub fn matches(&self, w: &Subject) -> bool {
        !self.0.is_empty() && self.0.iter().all(|p| p.holds(w))
    }
}

#[derive(Clone, Debug, Default)]
pub struct Subject<'a> {
    pub class: &'a str,
    pub title: &'a str,
    pub initial_title: &'a str,
    pub floating: bool,
    pub pinned: bool,
    pub focused: bool,
    /// In a group.
    pub grouped: bool,
    /// The workspace it is in, or would join without a `workspace` effect.
    pub workspace: Option<Facts<'a>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Static {
    Float(bool),
    /// `workspace`: where it opens and whether it opens quietly (` silent`), or
    /// `None` for `unset`, which takes back that of rules before.
    Workspace(Option<(WorkspaceRef, bool)>),
    Pin(bool),
    /// `None` (an empty one) takes back that of rules before.
    Size(Option<Vec2>),
    /// `None` (an empty one) takes back the `move` and `center` of rules before.
    Move(Option<Vec2>),
    /// `center`: `false` takes back a `move` and centres nothing.
    Center(bool),
    /// `scrolling_width`: the width of the column it opens in on a scrolling
    /// workspace, kept within `MIN_COL_RATIO..=1` as a share; `None` takes back that
    /// of rules before.
    ScrollingWidth(Option<ColumnWidth>),
    /// `group`: how the window goes into groups as it opens, and after.
    Group(GroupRule),
}

/// Hyprland's `group` rule, its words read in any order: `set` (opens as a group of
/// its own), `new` (`set` and `barred`), `lock` (locks the group it opens in),
/// `always` after `set` or `lock` (as long as the window lives), `barred` (does not
/// join the group focused), `deny` (never joins one), `invade` (joins a locked one),
/// `override` (this rule's words replace those of rules before, and later rules
/// without it add nothing) and `unset` (takes back those of rules before). Other
/// words, the rule's own name among them, say nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GroupRule {
    pub set: bool,
    pub set_always: bool,
    pub lock: bool,
    pub lock_always: bool,
    pub barred: bool,
    pub deny: bool,
    pub invade: bool,
    pub override_rules: bool,
    pub unset: bool,
}

impl GroupRule {
    pub fn parse(text: &str) -> Self {
        let mut rule = Self::default();
        let mut last = "";
        for word in text.split_ascii_whitespace() {
            match word {
                "set" => rule.set = true,
                "new" => {
                    rule.set = true;
                    rule.barred = true;
                }
                "lock" => rule.lock = true,
                "always" if last == "set" => rule.set_always = true,
                "always" if last == "lock" => rule.lock_always = true,
                "barred" => rule.barred = true,
                "deny" => rule.deny = true,
                "invade" => rule.invade = true,
                "override" => rule.override_rules = true,
                "unset" => rule.unset = true,
                _ => {}
            }
            last = word;
        }
        rule
    }

    /// Says nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// `later`, of a rule after this one, merged in.
    fn merge(&mut self, later: &GroupRule) {
        if later.override_rules {
            *self = *later;
            return;
        }
        if self.override_rules {
            return;
        }
        if later.unset {
            *self = Self::default();
        }
        self.set |= later.set;
        self.set_always |= later.set_always;
        self.lock |= later.lock;
        self.lock_always |= later.lock_always;
        self.barred |= later.barred;
        self.deny |= later.deny;
        self.invade |= later.invade;
    }
}

/// A dynamic effect of a rule, as written: one matched again whenever what its
/// window is matched against changes, as Hyprland's are.
/// Kept `Copy`, as [`Gradient`] is, though `BorderColor` makes it large: a config has
/// few rules.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dynamic {
    NoShadow(bool),
    /// Hyprland's `dim_around`: everything behind the window is dimmed by
    /// `decoration.dim_around` while it shows.
    DimAround(bool),
    /// `border_size`: 0 or less takes the border away. The width itself stays
    /// `general.border_size`.
    BorderSize(i64),
    BorderColor(BorderColor),
}

/// The colours of `border_color` for each side it gives, over `general.col.*`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BorderColor {
    pub active: Option<Gradient>,
    pub inactive: Option<Gradient>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowRule {
    pub matcher: Match,
    pub statics: Vec<Static>,
    pub dynamics: Vec<Dynamic>,
}

impl WindowRule {
    pub fn acts(&self) -> bool {
        !self.statics.is_empty() || !self.dynamics.is_empty()
    }
}

pub fn no_shadow(rules: &[WindowRule], w: &Subject) -> Option<bool> {
    last_said(rules, w, |d| match d {
        Dynamic::NoShadow(b) => Some(*b),
        _ => None,
    })
}

pub fn dim_around(rules: &[WindowRule], w: &Subject) -> Option<bool> {
    last_said(rules, w, |d| match d {
        Dynamic::DimAround(b) => Some(*b),
        _ => None,
    })
}

/// The border of `w` as its rules have it: `None` with none, else its colours. As
/// Hyprland's `WindowRuleApplicator`: each side is that of the last rule giving it, and
/// a rule whose match has `focus` gives the side it matches even when it wrote only the
/// other.
pub fn border(rules: &[WindowRule], w: &Subject) -> Option<BorderColor> {
    let mut size = None;
    let mut color = BorderColor::default();
    for rule in rules {
        let says = rule
            .dynamics
            .iter()
            .any(|d| matches!(d, Dynamic::BorderSize(_) | Dynamic::BorderColor(_)));
        // Matched only for a rule that says: matching is the cost.
        if !says || !rule.matcher.matches(w) {
            continue;
        }
        let focus = rule.matcher.props().iter().find_map(|p| match p {
            Prop::Focus(b) => Some(*b),
            _ => None,
        });
        for d in &rule.dynamics {
            match *d {
                Dynamic::BorderSize(n) => size = Some(n),
                Dynamic::BorderColor(ref c) => {
                    let c = match focus {
                        Some(true) => BorderColor {
                            active: c.active.or(c.inactive),
                            ..*c
                        },
                        Some(false) => BorderColor {
                            inactive: c.inactive.or(c.active),
                            ..*c
                        },
                        None => *c,
                    };
                    color.active = c.active.or(color.active);
                    color.inactive = c.inactive.or(color.inactive);
                }
                _ => {}
            }
        }
    }
    size.is_none_or(|n| n > 0).then_some(color)
}

/// What the last rule matching `w` that says anything through `say` says: the last
/// of its effects that does.
fn last_said(
    rules: &[WindowRule],
    w: &Subject,
    say: impl Fn(&Dynamic) -> Option<bool>,
) -> Option<bool> {
    let mut out = None;
    for rule in rules {
        let said = rule.dynamics.iter().rev().find_map(&say);
        // Matched only for a rule that says: matching is the cost.
        if let Some(b) = said
            && rule.matcher.matches(w)
        {
            out = Some(b);
        }
    }
    out
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Position {
    #[default]
    Kept,
    Move(Vec2),
    Center,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Statics {
    pub float: Option<bool>,
    pub workspace: Option<(WorkspaceRef, bool)>,
    pub pin: Option<bool>,
    pub size: Option<Vec2>,
    pub position: Position,
    pub scrolling_width: Option<ColumnWidth>,
    /// Of every rule matching, merged in order ([`GroupRule`]); none when they say
    /// nothing.
    pub group: Option<GroupRule>,
}

impl Statics {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// `rules` are the enabled ones, in the order they were made.
pub fn statics(rules: &[WindowRule], w: &Subject) -> Statics {
    let mut out = Statics::default();
    for rule in rules.iter().filter(|r| r.matcher.matches(w)) {
        for effect in &rule.statics {
            match effect {
                Static::Float(b) => out.float = Some(*b),
                Static::Workspace(ws) => out.workspace = *ws,
                Static::Pin(b) => out.pin = Some(*b),
                Static::Size(v) => out.size = v.clone(),
                Static::Move(Some(v)) => out.position = Position::Move(v.clone()),
                Static::Move(None) => out.position = Position::Kept,
                Static::Center(true) => out.position = Position::Center,
                Static::Center(false) => out.position = Position::Kept,
                Static::ScrollingWidth(w) => out.scrolling_width = w.map(ColumnWidth::clamped),
                Static::Group(g) => out.group.get_or_insert_default().merge(g),
            }
        }
    }
    if out.group.is_some_and(|g| g.is_empty()) {
        out.group = None;
    }
    out
}

/// What the expressions of `size` and `move` know, as Hyprland's are given:
/// positions from the top-left of the area windows are laid out in on the window's
/// display (its visible frame: less the menu bar and the Dock).
#[derive(Clone, Copy, Debug)]
pub struct Scene {
    pub monitor: Rect,
    pub window: Rect,
    pub cursor: Option<Point>,
}

impl Scene {
    fn var(&self, v: Var) -> f64 {
        let m = self.monitor;
        let cursor = self.cursor.unwrap_or(m.center());
        match v {
            Var::MonitorW => m.size.width,
            Var::MonitorH => m.size.height,
            Var::WindowW => self.window.size.width,
            Var::WindowH => self.window.size.height,
            Var::WindowX => self.window.origin.x - m.origin.x,
            Var::WindowY => self.window.origin.y - m.origin.y,
            Var::CursorX => cursor.x - m.origin.x,
            Var::CursorY => cursor.y - m.origin.y,
        }
    }
}

/// The frame static effects give a floating window at `scene.window`: `size` first, keeping
/// its top-left corner (every macOS window has a position), then `move` or `center` with the
/// new size. A size not above 0 or an expression that does not evaluate is dropped.
pub fn placed(statics: &Statics, scene: Scene) -> Option<Rect> {
    let mut frame = scene.window;
    let mut changed = false;
    if let Some(size) = &statics.size
        && let Some((w, h)) = size.eval(&scene)
        && w > 0.0
        && h > 0.0
    {
        frame.size = Size {
            width: w.round(),
            height: h.round(),
        };
        changed = true;
    }
    match &statics.position {
        Position::Kept => {}
        Position::Move(at) => {
            let scene = Scene {
                window: frame,
                ..scene
            };
            if let Some((x, y)) = at.eval(&scene) {
                frame.origin = Point {
                    x: scene.monitor.origin.x + x,
                    y: scene.monitor.origin.y + y,
                };
                changed = true;
            }
        }
        Position::Center => {
            let c = scene.monitor.center();
            frame.origin = Point {
                x: c.x - frame.size.width / 2.0,
                y: c.y - frame.size.height / 2.0,
            };
            changed = true;
        }
    }
    changed.then(|| {
        Rect::new(
            frame.origin.x.round(),
            frame.origin.y.round(),
            frame.size.width,
            frame.size.height,
        )
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Vec2 {
    pub x: Expr,
    pub y: Expr,
}

impl Vec2 {
    /// Parses `"X Y"`: split at the first space after the text is trimmed, so `X`
    /// has none, as Hyprland's `parseExpressionVec2` does.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        let Some((x, y)) = text.split_once(char::is_whitespace) else {
            return Err("expression vec2 requires two expressions separated by whitespace".into());
        };
        Self::pair(x, y)
    }

    pub fn pair(x: &str, y: &str) -> Result<Self, String> {
        Ok(Self {
            x: Expr::parse(x)?,
            y: Expr::parse(y)?,
        })
    }

    fn eval(&self, scene: &Scene) -> Option<(f64, f64)> {
        let (x, y) = (self.x.eval(scene), self.y.eval(scene));
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Var {
    MonitorW,
    MonitorH,
    WindowW,
    WindowH,
    WindowX,
    WindowY,
    CursorX,
    CursorY,
}

const VARS: [(&str, Var); 8] = [
    ("monitor_w", Var::MonitorW),
    ("monitor_h", Var::MonitorH),
    ("window_w", Var::WindowW),
    ("window_h", Var::WindowH),
    ("window_x", Var::WindowX),
    ("window_y", Var::WindowY),
    ("cursor_x", Var::CursorX),
    ("cursor_y", Var::CursorY),
];

/// An expression as muParser reads it, with its default operators, functions and
/// constants (`_pi`, `_e`).
#[derive(Clone, Debug, PartialEq)]
pub struct Expr(Node);

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Num(f64),
    Var(Var),
    Neg(Box<Node>),
    Bin(Op, Box<Node>, Box<Node>),
    If(Box<Node>, Box<Node>, Box<Node>),
    Call(&'static str, Vec<Node>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

/// muParser's functions: name and how many arguments (`None`: one or more).
const FUNCTIONS: [(&str, Option<usize>); 23] = [
    ("sin", Some(1)),
    ("cos", Some(1)),
    ("tan", Some(1)),
    ("asin", Some(1)),
    ("acos", Some(1)),
    ("atan", Some(1)),
    ("sinh", Some(1)),
    ("cosh", Some(1)),
    ("tanh", Some(1)),
    ("asinh", Some(1)),
    ("acosh", Some(1)),
    ("atanh", Some(1)),
    ("log2", Some(1)),
    ("log10", Some(1)),
    ("log", Some(1)),
    ("ln", Some(1)),
    ("exp", Some(1)),
    ("sqrt", Some(1)),
    ("sign", Some(1)),
    ("rint", Some(1)),
    ("abs", Some(1)),
    ("min", None),
    ("max", None),
];
const SUMS: [&str; 2] = ["sum", "avg"];

impl Expr {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Err("empty expression".into());
        }
        let mut p = Parser {
            s: text.as_bytes(),
            at: 0,
        };
        let node = p.ternary()?;
        p.space();
        if p.at < p.s.len() {
            return Err(format!("unexpected \"{}\" in \"{text}\"", &text[p.at..]));
        }
        Ok(Self(node))
    }

    fn eval(&self, scene: &Scene) -> f64 {
        eval(&self.0, scene)
    }
}

fn truth(b: bool) -> f64 {
    if b { 1.0 } else { 0.0 }
}

fn eval(n: &Node, scene: &Scene) -> f64 {
    match n {
        Node::Num(v) => *v,
        Node::Var(v) => scene.var(*v),
        Node::Neg(a) => -eval(a, scene),
        Node::If(c, a, b) => {
            if eval(c, scene) != 0.0 {
                eval(a, scene)
            } else {
                eval(b, scene)
            }
        }
        Node::Bin(op, a, b) => {
            let (a, b) = (eval(a, scene), eval(b, scene));
            match op {
                Op::Add => a + b,
                Op::Sub => a - b,
                Op::Mul => a * b,
                Op::Div => a / b,
                Op::Pow => a.powf(b),
                Op::Lt => truth(a < b),
                Op::Le => truth(a <= b),
                Op::Gt => truth(a > b),
                Op::Ge => truth(a >= b),
                Op::Eq => truth(a == b),
                Op::Ne => truth(a != b),
                Op::And => truth(a != 0.0 && b != 0.0),
                Op::Or => truth(a != 0.0 || b != 0.0),
            }
        }
        Node::Call(name, args) => {
            let args: Vec<f64> = args.iter().map(|a| eval(a, scene)).collect();
            let x = args.first().copied().unwrap_or(f64::NAN);
            match *name {
                "sin" => x.sin(),
                "cos" => x.cos(),
                "tan" => x.tan(),
                "asin" => x.asin(),
                "acos" => x.acos(),
                "atan" => x.atan(),
                "sinh" => x.sinh(),
                "cosh" => x.cosh(),
                "tanh" => x.tanh(),
                "asinh" => x.asinh(),
                "acosh" => x.acosh(),
                "atanh" => x.atanh(),
                "log2" => x.log2(),
                "log10" => x.log10(),
                // muParser's `log` is the natural logarithm, as `ln`.
                "log" | "ln" => x.ln(),
                "exp" => x.exp(),
                "sqrt" => x.sqrt(),
                "sign" => {
                    if x == 0.0 {
                        0.0
                    } else {
                        x.signum()
                    }
                }
                // muParser's: `floor(x + 0.5)`.
                "rint" => (x + 0.5).floor(),
                "abs" => x.abs(),
                "min" => args.iter().copied().fold(f64::INFINITY, f64::min),
                "max" => args.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                "sum" => args.iter().sum(),
                "avg" => args.iter().sum::<f64>() / args.len() as f64,
                _ => f64::NAN,
            }
        }
    }
}

/// A recursive-descent parser with muParser's precedence: `?:`, `||`, `&&`,
/// comparisons, `+ -`, `* /`, unary `- +`, `^` (right-associative).
struct Parser<'a> {
    s: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while self.s.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, token: &str) -> bool {
        self.space();
        if self.s[self.at..].starts_with(token.as_bytes()) {
            self.at += token.len();
            true
        } else {
            false
        }
    }

    fn rest(&self) -> String {
        String::from_utf8_lossy(&self.s[self.at..]).into_owned()
    }

    fn ternary(&mut self) -> Result<Node, String> {
        let c = self.or()?;
        if !self.eat("?") {
            return Ok(c);
        }
        let a = self.ternary()?;
        if !self.eat(":") {
            return Err("expected \":\" in a ternary".into());
        }
        let b = self.ternary()?;
        Ok(Node::If(Box::new(c), Box::new(a), Box::new(b)))
    }

    fn binary(
        &mut self,
        ops: &[(&str, Op)],
        next: fn(&mut Self) -> Result<Node, String>,
    ) -> Result<Node, String> {
        let mut left = next(self)?;
        'more: loop {
            for &(token, op) in ops {
                if self.eat(token) {
                    let right = next(self)?;
                    left = Node::Bin(op, Box::new(left), Box::new(right));
                    continue 'more;
                }
            }
            return Ok(left);
        }
    }

    fn or(&mut self) -> Result<Node, String> {
        self.binary(&[("||", Op::Or)], Self::and)
    }

    fn and(&mut self) -> Result<Node, String> {
        self.binary(&[("&&", Op::And)], Self::compare)
    }

    fn compare(&mut self) -> Result<Node, String> {
        self.binary(
            &[
                ("<=", Op::Le),
                (">=", Op::Ge),
                ("==", Op::Eq),
                ("!=", Op::Ne),
                ("<", Op::Lt),
                (">", Op::Gt),
            ],
            Self::sum,
        )
    }

    fn sum(&mut self) -> Result<Node, String> {
        self.binary(&[("+", Op::Add), ("-", Op::Sub)], Self::product)
    }

    fn product(&mut self) -> Result<Node, String> {
        self.binary(&[("*", Op::Mul), ("/", Op::Div)], Self::unary)
    }

    fn unary(&mut self) -> Result<Node, String> {
        if self.eat("-") {
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.power()
    }

    fn power(&mut self) -> Result<Node, String> {
        let base = self.atom()?;
        if self.eat("^") {
            let exp = self.unary()?;
            return Ok(Node::Bin(Op::Pow, Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<Node, String> {
        self.space();
        let start = self.at;
        let Some(&c) = self.s.get(self.at) else {
            return Err("unexpected end of expression".into());
        };
        if c == b'(' {
            self.at += 1;
            let n = self.ternary()?;
            if !self.eat(")") {
                return Err("missing \")\"".into());
            }
            return Ok(n);
        }
        if c.is_ascii_digit() || c == b'.' {
            while self
                .s
                .get(self.at)
                .is_some_and(|c| c.is_ascii_digit() || *c == b'.')
            {
                self.at += 1;
            }
            if self
                .s
                .get(self.at)
                .is_some_and(|c| matches!(c, b'e' | b'E'))
            {
                let mark = self.at;
                self.at += 1;
                if self
                    .s
                    .get(self.at)
                    .is_some_and(|c| matches!(c, b'+' | b'-'))
                {
                    self.at += 1;
                }
                if self.s.get(self.at).is_some_and(u8::is_ascii_digit) {
                    while self.s.get(self.at).is_some_and(u8::is_ascii_digit) {
                        self.at += 1;
                    }
                } else {
                    self.at = mark;
                }
            }
            let text = std::str::from_utf8(&self.s[start..self.at]).unwrap_or_default();
            return text
                .parse()
                .map(Node::Num)
                .map_err(|_| format!("invalid number \"{text}\""));
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while self
                .s
                .get(self.at)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
            {
                self.at += 1;
            }
            let name = std::str::from_utf8(&self.s[start..self.at]).unwrap_or_default();
            if let Some(&(_, v)) = VARS.iter().find(|(n, _)| *n == name) {
                return Ok(Node::Var(v));
            }
            match name {
                "_pi" => return Ok(Node::Num(std::f64::consts::PI)),
                "_e" => return Ok(Node::Num(std::f64::consts::E)),
                _ => {}
            }
            let arity = FUNCTIONS
                .iter()
                .find(|(n, _)| *n == name)
                .map(|&(n, a)| (n, a))
                .or_else(|| SUMS.iter().find(|n| **n == name).map(|&n| (n, None)));
            let Some((name, arity)) = arity else {
                return Err(format!("unknown variable or function \"{name}\""));
            };
            if !self.eat("(") {
                return Err(format!("expected \"(\" after \"{name}\""));
            }
            let mut args = vec![self.ternary()?];
            while self.eat(",") {
                args.push(self.ternary()?);
            }
            if !self.eat(")") {
                return Err(format!("missing \")\" after the arguments of \"{name}\""));
            }
            if arity.is_some_and(|n| n != args.len()) {
                return Err(format!("wrong number of arguments to \"{name}\""));
            }
            return Ok(Node::Call(name, args));
        }
        Err(format!("unexpected \"{}\"", self.rest()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::Workspace as WorkspaceId;

    fn scene() -> Scene {
        Scene {
            monitor: Rect::new(0.0, 25.0, 1000.0, 800.0),
            window: Rect::new(100.0, 125.0, 300.0, 200.0),
            cursor: Some(Point { x: 500.0, y: 425.0 }),
        }
    }

    fn value(text: &str) -> f64 {
        Expr::parse(text).unwrap().eval(&scene())
    }

    #[test]
    fn expressions_read_as_muparser_does() {
        assert_eq!(value("monitor_w*0.4"), 400.0);
        assert_eq!(value("monitor_h - 120"), 680.0);
        assert_eq!(value("-2^2"), -4.0, "power before unary minus");
        assert_eq!(value("2^3^2"), 512.0, "right-associative");
        assert_eq!(value("(1 + 2) * 3 / 2"), 4.5);
        assert_eq!(value("min(window_w, 250, 900)"), 250.0);
        assert_eq!(value("cursor_x - window_w*0.5"), 350.0);
        assert_eq!(value("window_y"), 100.0, "from the top of the area");
        assert_eq!(value("monitor_w > 800 ? 1 : 2"), 1.0);
        assert_eq!(value("1e3 + avg(1, 3)"), 1002.0);
        assert_eq!(value("log(_e^2) + log10(100)"), 4.0, "log is ln");
        assert_eq!(value("rint(2.5) + rint(-2.5)"), 1.0, "floor(x + 0.5)");
        assert_eq!(value("1 + 2 * 3 > 6 && 1 || 0"), 1.0);
        assert_eq!(value("2^-1"), 0.5);
        assert_eq!(value("0 ? 1 : 0 ? 2 : 3"), 3.0, "nested ternaries");
        for bad in ["", "1 +", "foo", "min 2", "abs(1, 2)", "(1", "1 2", "!1"] {
            assert!(Expr::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_vec2_splits_at_the_first_space() {
        let v = Vec2::parse("  20   monitor_h - 120 ").unwrap();
        assert_eq!(v.eval(&scene()), Some((20.0, 680.0)));
        assert!(Vec2::parse("20").is_err());
        assert_eq!(
            Vec2::parse("1 + 2").unwrap().eval(&scene()),
            Some((1.0, 2.0)),
            "x has no spaces"
        );
    }

    #[test]
    fn patterns_match_the_whole_string_and_can_be_negative() {
        let p = Pattern::new(r"com\.apple\..*");
        assert!(p.matches("com.apple.finder"));
        assert!(!p.matches("xcom.apple.finder"));
        let n = Pattern::new("negative:com.apple.Safari");
        assert!(n.matches("org.mozilla.firefox") && !n.matches("com.apple.Safari"));
        assert!(!Pattern::new("a)|(b").is_valid(), "not valid alone");
        let broken = Pattern::new("(");
        assert!(!broken.is_valid() && !broken.matches("("));
        assert!(Pattern::new("negative:(").matches("x"));
        assert!(Pattern::new("(?i)finder").matches("Finder"));
    }

    fn subject<'a>(class: &'a str, title: &'a str) -> Subject<'a> {
        Subject {
            class,
            title,
            initial_title: title,
            workspace: Some(Facts::empty(WorkspaceId::Number(1))),
            ..Subject::default()
        }
    }

    #[test]
    fn matches_need_every_property_and_at_least_one() {
        let mut m = Match::default();
        assert!(
            !m.matches(&subject("a", "b")),
            "an empty match never matches"
        );
        m.set(Prop::Class(Pattern::new("a")));
        m.set(Prop::Float(false));
        assert!(m.matches(&subject("a", "b")));
        m.set(Prop::Class(Pattern::new("x")));
        assert_eq!(m.props().len(), 2, "the same property is replaced");
        assert!(!m.matches(&subject("a", "b")));
        let mut ws = Match::default();
        ws.set(Prop::Workspace(Filter::parse("w[t0]")));
        assert!(ws.matches(&subject("a", "b")));
        ws.set(Prop::Workspace(Err("bad".into())));
        assert!(!ws.matches(&subject("a", "b")));
        let mut linux = Match::default();
        linux.set(Prop::Xwayland(false));
        linux.set(Prop::Fullscreen(false));
        linux.set(Prop::Tag("negative:x".into()));
        linux.set(Prop::Content(Pattern::new("none")));
        linux.set(Prop::Namespace);
        assert!(linux.matches(&subject("a", "b")));
        linux.set(Prop::XdgTag(Pattern::new("negative:x")));
        assert!(!linux.matches(&subject("a", "b")));
    }

    #[test]
    fn a_group_match_follows_whether_the_window_is_in_a_group() {
        let mut m = Match::default();
        m.set(Prop::Group(true));
        assert!(!m.matches(&subject("a", "")));
        let grouped = Subject {
            grouped: true,
            ..subject("a", "")
        };
        assert!(m.matches(&grouped));
        m.set(Prop::Group(false));
        assert!(m.matches(&subject("a", "")) && !m.matches(&grouped));
    }

    #[test]
    fn a_group_rule_reads_its_words_in_any_order() {
        assert!(GroupRule::parse("").is_empty());
        assert!(
            GroupRule::parse("group").is_empty(),
            "the bare name says nothing"
        );
        let r = GroupRule::parse("set always lock barred");
        assert!(r.set && r.set_always && r.lock && !r.lock_always && r.barred);
        let r = GroupRule::parse("lock always invade deny");
        assert!(r.lock && r.lock_always && r.invade && r.deny && !r.set);
        let r = GroupRule::parse("new");
        assert!(r.set && r.barred);
        assert!(!GroupRule::parse("always set").set_always, "always follows");
        assert!(GroupRule::parse("override barred").override_rules);
        assert!(GroupRule::parse("unset").unset);
    }

    #[test]
    fn group_rules_merge_unless_one_overrides_or_unsets() {
        let g = |text: &str| Static::Group(GroupRule::parse(text));
        let merged = |rules: &[WindowRule]| statics(rules, &subject("a", "")).group;
        let r = merged(&[rule("a", vec![g("set")]), rule("a", vec![g("lock")])]).unwrap();
        assert!(r.set && r.lock);
        let r = merged(&[
            rule("a", vec![g("set lock")]),
            rule("a", vec![g("unset deny")]),
        ]);
        assert_eq!(
            r,
            Some(GroupRule {
                deny: true,
                ..GroupRule::default()
            })
        );
        let r = merged(&[
            rule("a", vec![g("set")]),
            rule("a", vec![g("override barred")]),
            rule("a", vec![g("lock")]),
        ])
        .unwrap();
        assert!(r.barred && !r.set && !r.lock);
        assert_eq!(
            merged(&[rule("a", vec![g("set")]), rule("a", vec![g("unset")])]),
            None
        );
        assert_eq!(merged(&[rule("b", vec![g("set")])]), None);
    }

    fn rule(class: &str, statics: Vec<Static>) -> WindowRule {
        let mut matcher = Match::default();
        matcher.set(Prop::Class(Pattern::new(class)));
        WindowRule {
            matcher,
            statics,
            dynamics: Vec::new(),
        }
    }

    #[test]
    fn the_last_rule_matching_a_window_says_whether_it_has_a_shadow() {
        let shadow = |class: &str, b| WindowRule {
            dynamics: vec![Dynamic::NoShadow(b)],
            ..rule(class, Vec::new())
        };
        let rules = [
            shadow(".*", true),
            rule("a", vec![Static::Float(true)]),
            shadow("b", false),
        ];
        assert_eq!(no_shadow(&rules, &subject("a", "")), Some(true));
        assert_eq!(no_shadow(&rules, &subject("b", "")), Some(false));
        assert_eq!(no_shadow(&rules[1..], &subject("a", "")), None);
        let mut focused = Match::default();
        focused.set(Prop::Focus(true));
        let rules = [WindowRule {
            matcher: focused,
            statics: Vec::new(),
            dynamics: vec![Dynamic::NoShadow(true)],
        }];
        assert_eq!(no_shadow(&rules, &subject("a", "")), None);
        let w = Subject {
            focused: true,
            ..subject("a", "")
        };
        assert_eq!(no_shadow(&rules, &w), Some(true));
        assert!(rules[0].acts());
        assert!(!WindowRule::default().acts());
    }

    #[test]
    fn dim_around_and_no_shadow_are_said_apart() {
        let says = |class: &str, dynamics| WindowRule {
            dynamics,
            ..rule(class, Vec::new())
        };
        let rules = [
            says(".*", vec![Dynamic::DimAround(true)]),
            says("a", vec![Dynamic::NoShadow(true)]),
            says(
                "b",
                vec![Dynamic::DimAround(true), Dynamic::DimAround(false)],
            ),
        ];
        assert_eq!(dim_around(&rules, &subject("a", "")), Some(true));
        assert_eq!(no_shadow(&rules, &subject("a", "")), Some(true));
        assert_eq!(
            dim_around(&rules, &subject("b", "")),
            Some(false),
            "the last effect"
        );
        assert_eq!(no_shadow(&rules, &subject("b", "")), None);
        assert_eq!(dim_around(&rules[1..], &subject("c", "")), None);
    }

    #[test]
    fn each_side_of_a_border_is_that_of_the_last_rule_giving_it() {
        let red = Gradient::solid(crate::Color::argb(0xffff0000));
        let blue = Gradient::solid(crate::Color::argb(0xff0000ff));
        let says = |class: &str, dynamics| WindowRule {
            dynamics,
            ..rule(class, Vec::new())
        };
        let color = |active, inactive| Dynamic::BorderColor(BorderColor { active, inactive });
        let rules = [
            says(".*", vec![color(Some(red), Some(red))]),
            says("a", vec![color(Some(blue), None)]),
            says("b", vec![Dynamic::BorderSize(0)]),
            says("c", vec![Dynamic::BorderSize(0), Dynamic::BorderSize(2)]),
            rule("d", vec![Static::Float(true)]),
        ];
        let both = |active, inactive| Some(BorderColor { active, inactive });
        assert_eq!(
            border(&rules, &subject("a", "")),
            both(Some(blue), Some(red))
        );
        assert_eq!(border(&rules, &subject("b", "")), None);
        assert_eq!(
            border(&rules, &subject("c", "")),
            both(Some(red), Some(red)),
            "the last effect"
        );
        assert_eq!(border(&rules[1..], &subject("d", "")), both(None, None));
    }

    #[test]
    fn a_border_colour_goes_to_the_side_its_focus_matches() {
        let red = Gradient::solid(crate::Color::argb(0xffff0000));
        let rule = |focus: bool, active, inactive| {
            let mut matcher = Match::default();
            matcher.set(Prop::Class(Pattern::new("a")));
            matcher.set(Prop::Focus(focus));
            WindowRule {
                matcher,
                statics: Vec::new(),
                dynamics: vec![Dynamic::BorderColor(BorderColor { active, inactive })],
            }
        };
        let focused = Subject {
            focused: true,
            ..subject("a", "")
        };
        let side = |rules: &[WindowRule], w: &Subject| border(rules, w).unwrap();
        let s = side(&[rule(true, None, Some(red))], &focused);
        assert_eq!((s.active, s.inactive), (Some(red), Some(red)));
        let s = side(&[rule(false, Some(red), None)], &subject("a", ""));
        assert_eq!((s.active, s.inactive), (Some(red), Some(red)));
    }

    #[test]
    fn a_scrolling_width_is_kept_within_a_share_of_the_screen() {
        let rules = [
            rule(
                ".*",
                vec![Static::ScrollingWidth(Some(ColumnWidth::Proportion(3.0)))],
            ),
            rule(
                "b",
                vec![Static::ScrollingWidth(Some(ColumnWidth::Proportion(-1.0)))],
            ),
            rule("c", vec![Static::ScrollingWidth(None)]),
        ];
        assert_eq!(
            statics(&rules, &subject("a", "")).scrolling_width,
            Some(ColumnWidth::Proportion(1.0))
        );
        assert_eq!(
            statics(&rules, &subject("b", "")).scrolling_width,
            Some(ColumnWidth::Proportion(crate::scrolling::MIN_COL_RATIO))
        );
        assert_eq!(statics(&rules, &subject("c", "")).scrolling_width, None);
        assert!(!statics(&rules, &subject("a", "")).is_empty());
    }

    #[test]
    fn later_rules_win_and_center_takes_back_move() {
        let rules = [
            rule(
                ".*",
                vec![
                    Static::Float(true),
                    Static::Workspace(Some((WorkspaceRef::Number(3), true))),
                    Static::Move(Some(Vec2::parse("0 0").unwrap())),
                    Static::Size(Some(Vec2::parse("1 1").unwrap())),
                ],
            ),
            rule("a", vec![Static::Float(false), Static::Center(true)]),
            rule("b", vec![Static::Workspace(None), Static::Center(false)]),
            rule("c", vec![Static::Size(None), Static::Move(None)]),
        ];
        let a = statics(&rules, &subject("a", ""));
        assert_eq!(a.float, Some(false));
        assert_eq!(a.workspace, Some((WorkspaceRef::Number(3), true)));
        assert_eq!(a.position, Position::Center);
        let b = statics(&rules, &subject("b", ""));
        assert_eq!(b.workspace, None, "unset");
        assert_eq!(b.position, Position::Kept, "center = false takes back move");
        let c = statics(&rules, &subject("c", ""));
        assert_eq!(
            (c.size, c.position),
            (None, Position::Kept),
            "empty ones take back"
        );
        assert!(statics(&rules[1..2], &subject("d", "")).is_empty());
    }

    #[test]
    fn size_then_move_or_center_place_a_floating_window() {
        let s = |size: Option<&str>, position| Statics {
            size: size.map(|t| Vec2::parse(t).unwrap()),
            position,
            ..Statics::default()
        };
        assert_eq!(placed(&s(None, Position::Kept), scene()), None);
        assert_eq!(
            placed(&s(Some("500 400"), Position::Kept), scene()),
            Some(Rect::new(100.0, 125.0, 500.0, 400.0)),
            "resized from its top-left corner"
        );
        assert_eq!(
            placed(
                &s(
                    Some("500 400"),
                    Position::Move(Vec2::parse("monitor_w-window_w 0").unwrap()),
                ),
                scene()
            ),
            Some(Rect::new(500.0, 25.0, 500.0, 400.0)),
            "moved with its new size, from the top-left of the area"
        );
        assert_eq!(
            placed(&s(None, Position::Center), scene()),
            Some(Rect::new(350.0, 325.0, 300.0, 200.0))
        );
        assert_eq!(placed(&s(Some("0 400"), Position::Kept), scene()), None);
    }
}
