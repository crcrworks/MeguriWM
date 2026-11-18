//! Window rules, as Hyprland's `hl.window_rule`: a [`Match`] picks the windows a
//! rule applies to, and the rules that match a window as MeguriWM first manages it
//! give it its static effects ([`statics`]): whether it floats, its workspace,
//! whether it is pinned, and where a floating one goes.
//!
//! The properties are Hyprland's, read as macOS has them: `class` is the bundle id
//! of the window's app (its name when it has none), which never changes, so it is
//! `initial_class` too. What MeguriWM lacks still parses and matches as Hyprland's
//! would with none of it: there are no groups, no tags, no X11 clients, and a
//! window in native full screen is not managed, so `fullscreen` is never true.

use crate::geometry::{Point, Rect, Size};
use crate::rule::{Facts, Filter};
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

    /// Whether the expression compiled.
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

/// One property of a [`Match`], with what it must be.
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
            Self::Fullscreen(b) | Self::Group(b) | Self::Modal(b) | Self::Xwayland(b) => !*b,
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

/// What a rule's windows must be: all of its properties hold. One without any
/// never matches, as in Hyprland.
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

/// What a window is matched against.
#[derive(Clone, Debug, Default)]
pub struct Subject<'a> {
    pub class: &'a str,
    pub title: &'a str,
    pub initial_title: &'a str,
    pub floating: bool,
    pub pinned: bool,
    pub focused: bool,
    /// The workspace it is in, or would join without a `workspace` effect.
    pub workspace: Option<Facts<'a>>,
}

/// A static effect of a rule, as written.
#[derive(Clone, Debug, PartialEq)]
pub enum Static {
    /// `float` (`tile` is its opposite).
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
}

/// A dynamic effect of a rule, as written: one matched again whenever what its
/// window is matched against changes, as Hyprland's are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dynamic {
    /// `no_shadow`.
    NoShadow(bool),
}

/// A window rule: what it matches and its static and dynamic effects, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowRule {
    pub matcher: Match,
    pub statics: Vec<Static>,
    pub dynamics: Vec<Dynamic>,
}

impl WindowRule {
    /// Whether it has an effect MeguriWM acts on.
    pub fn acts(&self) -> bool {
        !self.statics.is_empty() || !self.dynamics.is_empty()
    }
}

/// Whether the rules matching `w` now take its shadow away (`no_shadow`), the later
/// ones winning; `None` when none says.
pub fn no_shadow(rules: &[WindowRule], w: &Subject) -> Option<bool> {
    let mut out = None;
    for rule in rules {
        let said = rule.dynamics.iter().rev().map(|d| match d {
            Dynamic::NoShadow(b) => *b,
        });
        // Matched only for a rule that says: matching is the cost.
        if let Some(b) = said.into_iter().next()
            && rule.matcher.matches(w)
        {
            out = Some(b);
        }
    }
    out
}

/// Where a floating window goes, from `move` and `center`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Position {
    #[default]
    Kept,
    Move(Vec2),
    Center,
}

/// The static effects of the rules matching a window, the later ones winning.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Statics {
    pub float: Option<bool>,
    pub workspace: Option<(WorkspaceRef, bool)>,
    pub pin: Option<bool>,
    pub size: Option<Vec2>,
    pub position: Position,
}

impl Statics {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The static effects of `rules` (enabled ones, in the order they were made) for
/// the window `w`.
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
            }
        }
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

/// The frame static effects give a floating window now at `scene.window`, if they
/// move or resize it: `size` first (the window keeps its top-left corner: on macOS
/// every window has a position), then `move` (with the new size) or `center`, as
/// Hyprland's floating algorithm takes them. A size not above 0 is dropped, and so
/// is an expression that does not evaluate. Whole points.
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

/// Two expressions, as Hyprland's `CExpressionVec2`.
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

/// The variables Hyprland gives the expressions.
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
            // An exponent: 1e3, 2.5E-2.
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
    use crate::tiling::Workspace as WorkspaceId;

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
            workspace: Some(Facts {
                id: WorkspaceId::Number(1),
                tiled: 0,
                floating: 0,
                pinned: 0,
                monitor: None,
                screens: crate::rule::Screens::default(),
            }),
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

    fn rule(class: &str, statics: Vec<Static>) -> WindowRule {
        let mut matcher = Match::default();
        matcher.set(Prop::Class(Pattern::new(class)));
        WindowRule {
            matcher,
            statics,
            dynamics: Vec::new(),
        }
    }

    /// `no_shadow` of the rules matching a window now, the later ones winning; none
    /// when no rule matching it says.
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
