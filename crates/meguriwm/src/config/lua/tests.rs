use super::*;
use meguri_core::{Color, Gradient, Monitor, window_rule::BorderColor};

#[derive(Default)]
struct Recorder {
    commands: RefCell<Vec<Command>>,
    submap: RefCell<String>,
    execs: RefCell<Vec<String>>,
    env: RefCell<Vec<(String, String)>>,
    rebinds: RefCell<usize>,
    reconfigures: RefCell<usize>,
    snapshot: RefCell<Option<Arc<Snapshot>>>,
    queries: RefCell<usize>,
    answer: std::cell::Cell<Duration>,
    hud: Arc<Hud>,
}

impl Host for Recorder {
    fn hud(&self) -> Arc<Hud> {
        self.hud.clone()
    }
    fn query(&self) -> Option<Arc<Snapshot>> {
        *self.queries.borrow_mut() += 1;
        std::thread::sleep(self.answer.get());
        self.snapshot.borrow().clone()
    }
    fn cursor(&self) -> Option<Point> {
        Some(Point {
            x: 1200.0,
            y: 300.0,
        })
    }
    fn hardware(&self, _: u32) -> Hardware {
        Hardware {
            refresh_rate: 120.0,
            ..Hardware::default()
        }
    }
    fn command(&self, command: Command) {
        self.commands.borrow_mut().push(command);
    }
    fn submap(&self) -> String {
        self.submap.borrow().clone()
    }
    fn set_submap(&self, name: &str) -> Result<(), String> {
        *self.submap.borrow_mut() = name.to_owned();
        Ok(())
    }
    fn exit(&self) {}
    fn reload(&self) {}
    fn exec(&self, cmd: &str) -> Result<(), String> {
        self.execs.borrow_mut().push(cmd.to_owned());
        Ok(())
    }
    fn set_env(&self, name: &str, value: &str) {
        self.env.borrow_mut().push((name.into(), value.into()));
    }
    fn rebind(&self) {
        *self.rebinds.borrow_mut() += 1;
    }
    fn reconfigure(&self) {
        *self.reconfigures.borrow_mut() += 1;
    }
}
fn load(text: &str) -> (Config, Rc<Recorder>) {
    load_in(text, None)
}

fn load_with(text: &str, state: Snapshot) -> (Config, Rc<Recorder>) {
    load_in(text, Some(state))
}

fn load_in(text: &str, state: Option<Snapshot>) -> (Config, Rc<Recorder>) {
    let host = Rc::new(Recorder::default());
    *host.snapshot.borrow_mut() = state.map(Arc::new);
    let source = Source {
        path: None,
        dir: std::env::temp_dir(),
        text: text.into(),
    };
    let config = Config::load(&source, host.clone()).unwrap();
    (config, host)
}

fn notices(config: &Config) -> Notices {
    config.notices(&super::super::settings::USED)
}

/// Each needle is in some error, and there are no others.
#[track_caller]
fn assert_errors(config: &Config, needles: &[&str]) {
    let errors = config.errors();
    for needle in needles {
        assert!(
            errors.iter().any(|e| e.contains(needle)),
            "{needle:?} in {errors:?}"
        );
    }
    assert_eq!(errors.len(), needles.len(), "{errors:?}");
}

fn actions(config: &Config) -> Vec<Action> {
    let keymap = config.keymap(1, Modifiers::OPTION);
    keymap.binds.into_iter().map(|b| b.action).collect()
}

fn command(c: Command) -> Action {
    Action::Dsp(Dsp::Command(c))
}

#[test]
fn workspace_rules_merge_by_filter_and_report_what_is_wrong() {
    let (config, host) = load(
        r#"
        local a = hl.workspace_rule({ workspace = "w[tv1]", gaps_out = 300 })
        local b = hl.workspace_rule({ workspace = "w[tv1]", gaps_in = 0, monitor = "DP-1" })
        assert(a == b and tostring(a) == "HL.WorkspaceRule(0)")
        b:set_enabled(false)
        assert(not a:is_enabled())
        -- A rule disabled takes no merge: a new one is made.
        local c = hl.workspace_rule({ workspace = "w[tv1]", enabled = false })
        assert(c ~= a and not c:is_enabled())
        assert(hl.workspace_rule("w[1]") == nil)
        assert(hl.workspace_rule({ gaps_in = 1 }) == nil)
        hl.workspace_rule({ workspace = "w[0-1]", gaps_in = 1, bogus = true, gaps_out = "5 10" })
        hl.workspace_rule({ workspace = "m[DP-1]", gaps_in = 1, layout_opts = { orientation = "top" } })
        hl.workspace_rule({ workspace = "5", animation = "slidevert", on_created_empty = "true" })
        assert(not pcall(a.set_enabled, a, "false"))
        hl.bind("SUPER + G", function() a:set_enabled(true) end)
        "#,
    );
    assert_errors(
        &config,
        &[
            "hl.workspace_rule: argument must be a table",
            "'workspace' field is required",
            "unknown field 'bogus'",
            "field 'gaps_out': expected a number",
            "invalid workspace filter 'w[0-1]': w statement range must be positive and ordered at offset 0",
        ],
    );
    config.workspace_rules(|rules| {
        assert_eq!(rules.len(), 5);
        assert_eq!(rules[0].gaps_out, Some([300; 4]));
        assert_eq!(rules[0].gaps_in, Some([0; 4]));
        assert_eq!(rules[0].monitor.as_deref(), Some("DP-1"));
        assert_eq!(rules[4].animation.as_deref(), Some("slidevert"));
        assert!(!rules[0].enabled);
    });
    let notices = notices(&config);
    assert_eq!(
        notices[NO_EFFECT].iter().collect::<Vec<_>>(),
        [
            "layout_opts of hl.workspace_rule",
            "on_created_empty of hl.workspace_rule"
        ]
    );
    assert_eq!(
        config.deprecated(),
        ["on_created_empty of hl.workspace_rule"]
    );
    assert_eq!(
        *host.reconfigures.borrow(),
        0,
        "nothing to tell while loading"
    );
    config.fire(0);
    assert_eq!(*host.reconfigures.borrow(), 1);
    config.workspace_rules(|rules| assert!(rules[0].enabled));
}

#[test]
fn window_rules_add_to_one_of_the_same_name_and_report_what_is_wrong() {
    let (config, host) = load(
        r#"
        local a = hl.window_rule({
            name = "finder",
            match = { class = [[^com\.apple\.finder$]], float = false },
            float = true,
            size = { "monitor_w*0.4", "monitor_h*0.5" },
        })
        local b = hl.window_rule({ name = "finder", match = { float = true }, center = true })
        assert(a == b and tostring(a) == "HL.WindowRule(0)" and a:is_enabled())
        b:set_enabled(false)
        assert(not a:is_enabled())
        -- Made again without `enabled`, it is enabled again, as in Hyprland.
        hl.window_rule({ name = "finder" })
        assert(a:is_enabled())
        local c = hl.window_rule({ match = { title = ".*" }, workspace = "special:term silent" })
        assert(c ~= a and tostring(c) == "HL.WindowRule(1)")
        assert(hl.window_rule("x") == nil)
        hl.window_rule({
            match = { class = "(", bogus = 1, title = {}, xwayland = false },
            move = "20", rounding = 200, opacity = 0.9, wobble = true,
        })
        hl.window_rule({ match = { class = "x" }, workspace = "name:web", tile = 1, pin = 2 })
        hl.window_rule({ match = { workspace = "w[0-1]" }, border_color = "rgb(ff0000) rgb(880808)" })
        assert(not pcall(a.set_enabled, a, "false"))
        hl.bind("SUPER + G", function() a:set_enabled(false) end)
        "#,
    );
    assert_errors(
        &config,
        &[
            "hl.window_rule: argument must be a table",
            "hl.window_rule: invalid regex for 'class': (",
            "hl.window_rule: unknown match property 'bogus'",
            "hl.window_rule: match value for 'title' must be string, bool, or number",
            "hl.window_rule: field 'move': expression vec2 requires two expressions separated by whitespace",
            "hl.window_rule: field 'rounding'",
            "hl.window_rule: unknown field 'wobble'",
            "hl.window_rule: field 'pin'",
            "hl.window_rule: invalid workspace filter 'w[0-1]'",
        ],
    );
    config.window_rules(|rules| {
        assert_eq!(rules.len(), 5);
        assert_eq!(rules[0].name, "finder");
        assert_eq!(rules[0].rule.matcher.props().len(), 2, "float replaced");
        assert!(rules[0].rule.matcher.props().contains(&Prop::Float(true)));
        // In the order of `pairs` within a table, as in Hyprland.
        let statics = &rules[0].rule.statics;
        assert_eq!(statics.len(), 3);
        assert!(statics[..2].contains(&Static::Float(true)));
        assert!(statics[..2].iter().any(|e| matches!(e, Static::Size(_))));
        assert_eq!(statics[2], Static::Center(true), "added after");
        assert_eq!(rules[3].rule.statics, [Static::Float(false)]);
    });
    let notices = notices(&config);
    let none = &notices[NO_EFFECT];
    for n in [
        "opacity of hl.window_rule",
        "the xwayland match of hl.window_rule (no window has it)",
    ] {
        assert!(none.contains(n), "{n:?} in {none:?}");
    }
    assert!(
        none.iter()
            .any(|n| n.starts_with("workspace = \"name:web\"")),
        "{none:?}"
    );
    assert_eq!(
        *host.reconfigures.borrow(),
        0,
        "nothing to tell while loading"
    );
    config.fire(0);
    assert_eq!(*host.reconfigures.borrow(), 1);
    config.window_rules(|rules| assert!(!rules[0].enabled));
}

#[test]
fn border_colors_and_sizes_of_window_rules_read_as_hyprland_s() {
    let solid = |c| Some(Gradient::solid(Color::argb(c)));
    let both = |active, inactive| Dynamic::BorderColor(BorderColor { active, inactive });
    let red_blue = Some(Gradient::new(
        &[Color::argb(0xffff0000), Color::argb(0xff0000ff)],
        45.0,
    ));
    for (effect, dynamics) in [
        (
            r#"border_color = "rgb(ff0000) rgb(880808)""#,
            vec![both(solid(0xffff0000), solid(0xff880808))],
        ),
        (
            r#"border_color = "rgb(ff0000)""#,
            vec![both(solid(0xffff0000), None)],
        ),
        (
            r#"border_color = { colors = { "rgb(ff0000)", "rgb(0000ff)" }, angle = 45 }"#,
            vec![both(red_blue, None)],
        ),
        (
            r#"border_color = "rgb(ff0000) rgb(0000ff) 45deg rgb(880808)""#,
            vec![both(red_blue, solid(0xff880808))],
        ),
        (
            r#"border_color = "rgb(ff0000) 45deg""#,
            vec![both(
                Some(Gradient::new(&[Color::argb(0xffff0000)], 45.0)),
                None,
            )],
        ),
        ("border_size = 0", vec![Dynamic::BorderSize(0)]),
        ("border_size = 3", vec![Dynamic::BorderSize(3)]),
    ] {
        let (config, _) = load(&format!(
            "hl.window_rule({{ match = {{ class = \"a\" }}, {effect} }})"
        ));
        assert_errors(&config, &[]);
        config.window_rules(|rules| assert_eq!(rules[0].rule.dynamics, dynamics, "{effect}"));
    }
    let (config, _) = load(
        r#"
        hl.window_rule({ match = { class = "a" }, border_color = "rgb(ff0000) nope" })
        hl.window_rule({ match = { class = "a" }, border_color = "xdeg" })
        hl.window_rule({ match = { class = "a" }, border_color = "rgb(ff0000) deg日x" })
        hl.window_rule({ match = { class = "a" }, border_color = true })
        hl.window_rule({ match = { class = "a" }, border_size = "x" })
        hl.window_rule({ match = { class = "a" }, border_size = 2 })
        hl.window_rule({ match = { class = "a" }, border_color = { colors = {
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11 } } })
        hl.window_rule({ match = { class = "a" },
                         border_color = { colors = { "rgb(ff0000)" }, whole_monitor = true } })
        "#,
    );
    assert_errors(
        &config,
        &[
            "hl.window_rule: field 'border_color': \"nope\" is not a colour",
            "hl.window_rule: field 'border_color': \"xdeg\" is not an angle",
            "hl.window_rule: field 'border_color': \"deg日x\" is not an angle",
            "hl.window_rule: field 'border_color'",
            "hl.window_rule: field 'border_size'",
            "hl.window_rule: field 'border_color': more than 10 colours",
        ],
    );
    assert!(
        notices(&config)[NO_EFFECT].contains("whole_monitor of border_color of hl.window_rule")
    );
    assert!(
        notices(&config)[NO_EFFECT]
            .iter()
            .any(|n| n.starts_with("the width of border_size")),
        "a width other than 0 is not used"
    );
}

#[test]
fn window_rule_effects_read_as_hyprland_s() {
    let ws = |to, silent| Static::Workspace(Some((to, silent)));
    for (effect, statics) in [
        (r#"workspace = "unset""#, vec![Static::Workspace(None)]),
        (r#"workspace = """#, vec![Static::Workspace(None)]),
        ("workspace = 3", vec![ws(WorkspaceRef::Number(3), false)]),
        (
            r#"workspace = "special silent""#,
            vec![ws(
                WorkspaceRef::Special(Special::named(Special::DEFAULT)),
                true,
            )],
        ),
        (
            r#"workspace = "special:term silent""#,
            vec![ws(WorkspaceRef::Special(Special::named("term")), true)],
        ),
        (
            r#"workspace = "-1 silent""#,
            vec![ws(WorkspaceRef::Relative(-1), true)],
        ),
        ("workspace = 11", vec![]),
        ("center = false", vec![Static::Center(false)]),
        (
            "size = { 900, 600 }",
            vec![Static::Size(Some(Vec2::pair("900", "600").unwrap()))],
        ),
        (r#"size = """#, vec![Static::Size(None)]),
        (r#"move = """#, vec![Static::Move(None)]),
        ("tile = true", vec![Static::Float(false)]),
    ] {
        let (config, _) = load(&format!(
            "hl.window_rule({{ match = {{ class = 'x' }}, {effect} }})"
        ));
        assert_errors(&config, &[]);
        config.window_rules(|rules| assert_eq!(rules[0].rule.statics, statics, "{effect}"));
    }
}

#[test]
fn dispatchers_take_hyprland_s_selectors() {
    let toggle = |name| command(Command::ToggleSpecial(Special::named(name)));
    let special = |name| WorkspaceRef::Special(Special::named(name));
    let cases = [
        ("hl.dsp.workspace.toggle_special()", toggle("special")),
        (r#"hl.dsp.workspace.toggle_special("")"#, toggle("special")),
        (
            r#"hl.dsp.workspace.toggle_special("special:foo")"#,
            toggle("special:foo"),
        ),
        ("hl.dsp.workspace.toggle_special(3)", toggle("3")),
        (
            r#"hl.dsp.focus({ workspace = "special" })"#,
            command(Command::Workspace(special("special"))),
        ),
        (
            r#"hl.dsp.focus({ workspace = " special:term " })"#,
            command(Command::Workspace(special("term"))),
        ),
        (
            r#"hl.dsp.window.move({ workspace = "special:term", follow = false })"#,
            command(Command::MoveToWorkspace {
                to: special("term"),
                follow: false,
            }),
        ),
        (
            r#"hl.dsp.focus({ monitor = "r" })"#,
            command(Command::FocusMonitor(MonitorRef::Direction(
                Direction::Right,
            ))),
        ),
        (
            "hl.dsp.focus({ monitor = 1 })",
            command(Command::FocusMonitor(MonitorRef::Index(1))),
        ),
        (
            "hl.dsp.focus({ workspace = 3, on_current_monitor = true })",
            command(Command::WorkspaceHere(WorkspaceRef::Number(3))),
        ),
        (
            r#"hl.dsp.window.move({ direction = "d" })"#,
            command(Command::Move(Direction::Down)),
        ),
        (
            r#"hl.dsp.window.move({ monitor = "+1" })"#,
            command(Command::MoveToMonitor {
                to: MonitorRef::Relative(1),
                follow: true,
            }),
        ),
        (
            r#"hl.dsp.window.move({ monitor = "desc:DELL", follow = false })"#,
            command(Command::MoveToMonitor {
                to: MonitorRef::parse("desc:DELL").unwrap(),
                follow: false,
            }),
        ),
        (
            r#"hl.dsp.workspace.move({ monitor = "l" })"#,
            command(Command::MoveWorkspace {
                workspace: None,
                to: MonitorRef::Direction(Direction::Left),
            }),
        ),
        (
            r#"hl.dsp.workspace.move({ workspace = 4, monitor = "current" })"#,
            command(Command::MoveWorkspace {
                workspace: Some(WorkspaceRef::Number(4)),
                to: MonitorRef::Current,
            }),
        ),
        (
            r#"hl.dsp.workspace.swap_monitors({ monitor1 = "current", monitor2 = "u" })"#,
            command(Command::SwapMonitors(
                MonitorRef::Current,
                MonitorRef::Direction(Direction::Up),
            )),
        ),
        (
            r#"hl.dsp.focus({ workspace = "r~3" })"#,
            command(Command::Workspace(WorkspaceRef::OnMonitorAt(3))),
        ),
        (
            r#"hl.dsp.window.move({ workspace = "r-1", follow = false })"#,
            command(Command::MoveToWorkspace {
                to: WorkspaceRef::OnMonitor(-1),
                follow: false,
            }),
        ),
        (
            r#"hl.dsp.focus({ workspace = "r+2", on_current_monitor = true })"#,
            command(Command::WorkspaceHere(WorkspaceRef::OnMonitor(2))),
        ),
        (
            "hl.dsp.window.resize({ x = 10, y = 0, relative = true })",
            command(Command::Resize { x: 10, y: 0 }),
        ),
    ];
    let text: String = cases
        .iter()
        .enumerate()
        .map(|(i, (dsp, _))| format!("hl.bind('SUPER + {}', {dsp})\n", (b'a' + i as u8) as char))
        .collect();
    let (config, _) = load(&text);
    assert_errors(&config, &[]);
    let expected: Vec<_> = cases.into_iter().map(|(_, action)| action).collect();
    assert_eq!(actions(&config), expected);
    for (dsp, error) in [
        (
            r#"hl.dsp.focus({ workspace = "special:" })"#,
            "hl.focus: Invalid workspace",
        ),
        (
            "hl.dsp.workspace.move({ workspace = 4 })",
            "hl.workspace.move: 'monitor' is required",
        ),
        (
            r#"hl.dsp.focus({ monitor = "" })"#,
            "hl.focus: invalid monitor selector",
        ),
        (
            r#"hl.dsp.focus({ direction = "top" })"#,
            "invalid direction",
        ),
    ] {
        let (config, _) = load(&format!("hl.bind('SUPER + a', {dsp})"));
        assert_errors(&config, &[error, "hl.bind: expected a dispatcher"]);
        assert!(actions(&config).is_empty());
    }
}

#[test]
fn config_takes_nested_and_dotted_keys_and_keeps_what_ran_before_an_error() {
    let (config, _) = load(
        r#"
        hl.config({ general = { gaps_in = 8, ["col.active_border"] = "rgb(ff0000)" } })
        hl.config({ ["general.border_size"] = 3, general = { nope = 1 } })
        hl.config({ general = { border_size = 99 } })
        hl.config({ decoration = { rounding = 10 } })
        assert(hl.get_config("general.gaps_in").left == 8)
        assert(hl.get_config("general:border_size") == 3)
        local v, err = hl.get_config("general.nope")
        assert(v == nil and err == "unknown config key 'general.nope'")
        hl.config(5)
        local x = nil
        x()
        hl.config({ general = { gaps_out = 1 } })
        "#,
    );
    let errors = config.errors();
    assert!(errors[0].starts_with("default config:3: "), "{errors:?}");
    assert_errors(
        &config,
        &[
            "unknown config key 'general.nope'",
            "error setting 'general.border_size'",
            "argument must be a table",
            "attempt to call a nil value",
        ],
    );
    config.with(|store, _| {
        assert_eq!(store.gap("general.gaps_in"), [8; 4]);
        assert_eq!(store.gap("general.gaps_out"), [20; 4], "after the error");
        assert_eq!(store.int("general.border_size"), 3);
        assert_eq!(store.gradient("general.col.active_border").0, [0xffff0000]);
    });
    assert_eq!(
        notices(&config)[NO_EFFECT].iter().collect::<Vec<_>>(),
        ["decoration.rounding"]
    );
}

#[test]
fn syntax_errors_load_nothing_and_the_watchdog_stops_runaways() {
    let source = Source {
        path: None,
        dir: std::env::temp_dir(),
        text: "hl.config({".into(),
    };
    assert!(Config::load(&source, Rc::new(Dry)).is_err());
    let start = Instant::now();
    let (config, _) = load("while true do end");
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_errors(&config, &["took longer than 1500 ms"]);
    assert!(config.eval("debug.sethook()").is_err());
}

#[test]
fn unsupported_dispatchers_and_options_leave_their_bindings_out() {
    let (config, _) = load(
        r#"
        local kb = hl.bind("SUPER + q", hl.dsp.window.close())
        assert(kb ~= nil and kb.display_key == "SUPER + q")
        hl.bind("SUPER + a + b", hl.dsp.focus({ direction = "l" }))
        hl.bind("SUPER + c", hl.dsp.focus({ direction = "l" }), { long_press = true })
        hl.bind("SUPER + d", hl.dsp.focus({ direction = "l" }), { transparent = true })
        hl.bind("SUPER + mouse:2", hl.dsp.window.drag())
        hl.bind("SUPER + e", hl.dsp.window.drag())
        hl.bind("SUPER + f", hl.dsp.focus({ workspace = "e+1" }))
        hl.bind("SUPER + g", hl.dsp.window.move({ workspace = 11 }))
        hl.bind("SUPER + h", hl.dsp.window.pin({ window = "class:x" }))
        hl.bind("SUPER + i", hl.dsp.focus({ workspace = "r5" }))
        hl.monitor({ output = "DP-1" }):set_enabled(false)
        assert(hl.get_active_window() == nil)
        "#,
    );
    assert_errors(&config, &[]);
    let keymap = config.keymap(1, Modifiers::OPTION);
    assert_eq!(keymap.binds.len(), 1);
    let notices = notices(&config);
    assert_eq!(notices[LEFT_OUT].len(), 7, "{notices:?}");
    assert!(
        notices[LEFT_OUT]
            .iter()
            .any(|n| n.contains("window selectors")),
        "{notices:?}"
    );
    assert!(notices[NO_EFFECT].contains("hl.monitor"), "{notices:?}");
    assert!(notices[NO_EFFECT].contains("the transparent option of hl.bind"));
}

#[test]
fn layout_messages_become_dwindle_and_scrolling_commands() {
    use meguri_core::{
        DwindleCommand as D, FiniteF64, LayoutCommand as L, ScrollMoveArg, ScrollingCommand as S,
        SplitRatioArg,
        layout::{ColResizeArg, FitMode, ScrollFocusArg},
    };
    let ratio = |v: f64, exact| {
        L::Dwindle(D::SplitRatio {
            value: SplitRatioArg::new(v).unwrap(),
            exact,
        })
    };
    let f = |v: f64| FiniteF64::new(v).unwrap();
    let cases = [
        ("togglesplit", L::Dwindle(D::ToggleSplit)),
        ("swapsplit", L::Dwindle(D::SwapSplit)),
        ("rotatesplit", L::Dwindle(D::RotateSplit(1))),
        ("rotatesplit 270", L::Dwindle(D::RotateSplit(3))),
        (
            "preselect d",
            L::Dwindle(D::Preselect(Some(Direction::Down))),
        ),
        ("preselect clear", L::Dwindle(D::Preselect(None))),
        ("splitratio +0.2", ratio(0.2, false)),
        ("splitratio 1.5 exact", ratio(1.5, true)),
        ("movetoroot", L::Dwindle(D::MoveToRoot { unstable: false })),
        (
            "movetoroot active unstable",
            L::Dwindle(D::MoveToRoot { unstable: true }),
        ),
        ("move +col", L::Scrolling(S::Move(ScrollMoveArg::NextCol))),
        (
            "move -0.5w",
            L::Scrolling(S::Move(ScrollMoveArg::DeltaRatio(f(-0.5)))),
        ),
        ("focus last", L::Scrolling(S::Focus(ScrollFocusArg::Last))),
        (
            "focus l",
            L::Scrolling(S::Focus(ScrollFocusArg::Dir(Direction::Left))),
        ),
        (
            "colresize +conf",
            L::Scrolling(S::ColResize {
                arg: ColResizeArg::NextConf,
                all: false,
            }),
        ),
        ("fit visible", L::Scrolling(S::Fit(FitMode::Visible))),
        ("center", L::Scrolling(S::Center)),
    ];
    let text: String = cases
        .iter()
        .enumerate()
        .map(|(i, (msg, _))| {
            format!(
                "hl.bind('SUPER + {}', hl.dsp.layout({msg:?}))\n",
                (b'a' + i as u8) as char
            )
        })
        .collect();
    let (config, _) = load(&text);
    assert_errors(&config, &[]);
    let expected: Vec<_> = cases
        .iter()
        .map(|&(_, cmd)| command(Command::Layout(cmd)))
        .collect();
    assert_eq!(actions(&config), expected);

    let dispatched: String = cases
        .iter()
        .map(|(msg, _)| format!("assert(hl.dispatch(hl.dsp.layout({msg:?})).ok)\n"))
        .collect();
    let (config, host) = load(&dispatched);
    assert_errors(&config, &[]);
    let expected: Vec<_> = cases.iter().map(|&(_, cmd)| Command::Layout(cmd)).collect();
    assert_eq!(*host.commands.borrow(), expected);
}

#[test]
fn layout_messages_of_other_layouts_and_window_selectors_leave_their_bindings_out() {
    let msgs = [
        "swapwithmaster",
        "mfact 0.6",
        "movetoroot class:foo",
        "movetoroot unstable",
    ];
    let mut text = String::new();
    for (i, msg) in msgs.iter().enumerate() {
        text += &format!(
            "hl.bind('SUPER + {}', hl.dsp.layout({msg:?}))\n",
            (b'a' + i as u8) as char
        );
        text += &format!(
            "do local r = hl.dispatch(hl.dsp.layout({msg:?}))\n\
             assert(r.ok == false and r.code == \"unavailable\", {msg:?}) end\n"
        );
    }
    let (config, host) = load(&text);
    assert_errors(&config, &[]);
    assert!(actions(&config).is_empty());
    assert!(host.commands.borrow().is_empty());
    let notices = notices(&config);
    assert_eq!(
        notices[LEFT_OUT],
        BTreeSet::from([
            "layout messages for layouts other than dwindle and scrolling".to_owned(),
            "window selectors in hl.dsp (only the focused window)".to_owned(),
        ]),
        "{notices:?}"
    );
}

#[test]
fn layout_message_mistakes_are_errors() {
    for (args, error) in [
        ("", "hl.layout: expected message as first argument"),
        (
            r#""togglesplit", "x""#,
            "hl.layout: expected at most 1 argument, got 2",
        ),
        (r#""nope""#, "hl.layout: Unknown layoutmsg: nope"),
        (r#""move""#, "hl.layout: move requires an arg"),
        (r#""preselect""#, "hl.layout: No direction for preselect"),
        (r#""rotatesplit abc""#, "hl.layout: Invalid angle argument"),
        (
            r#""splitratio exact 1.2""#,
            r#"hl.layout: failed to parse "exact" as a delta"#,
        ),
    ] {
        let (config, _) = load(&format!("assert(hl.dsp.layout({args}) == nil)"));
        assert_errors(&config, &[error]);
    }
}

#[test]
fn animations_take_booleans_as_hl_config_does_and_finite_springs() {
    let (config, _) = load(
        r#"
        hl.animation({ leaf = "windowsMove", enabled = 0 })
        hl.animation({ leaf = "border", enabled = 1, speed = 3, bezier = "linear" })
        hl.animation({ leaf = "fade", enabled = "yes" })
        hl.curve("bad_stiffness", { type = "spring", stiffness = 0/0, damping = 25, mass = 1 })
        hl.curve("bad_damping", { type = "spring", stiffness = 250, damping = math.huge, mass = 1 })
        hl.curve("bad_mass", { type = "spring", stiffness = 250, damping = 25, mass = math.huge })
        hl.curve("extreme", { type = "spring", stiffness = 250, damping = 1e200, mass = 1 })
        hl.animation({ leaf = "windowsIn", enabled = true, speed = 4, spring = "extreme" })
        "#,
    );
    let errors = config.errors();
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert!(errors[0].contains("requires a bool, or 0/1"), "{errors:?}");
    assert!(
        errors[1..].iter().all(|e| e.contains("must be finite")),
        "{errors:?}"
    );
    config.with(|_, anims| {
        assert!(anims.animation("windowsMove").is_none(), "disabled by 0");
        assert!(anims.animation("border").is_some(), "enabled by 1");
        let spring = anims.animation("windowsIn").unwrap().spring.unwrap();
        assert_eq!(spring.damping, 1e200);
    });
}

#[test]
fn binding_mistakes_are_errors() {
    let (config, _) = load(
        r#"
        hl.bind("SUPER + q", hl.dsp.window.close)
        hl.bind("SUPER + q", nil)
        hl.bind("SUPER + left", hl.dsp.no_op())
        hl.bind("catchall", hl.dsp.no_op())
        hl.bind("SUPER + q", hl.dsp.no_op(), { mouse = true, repeating = true })
        hl.bind("SUPER + mouse:272", hl.dsp.window.drag())
        "#,
    );
    let errors = config.errors();
    assert_eq!(errors.len(), 6, "{errors:?}");
    for (error, needle) in errors.iter().zip([
        "missing parentheses",
        "expected a dispatcher",
        "LeftArrow",
        "only allowed in submaps",
        "",
        "mouse:0 is the left button",
    ]) {
        assert!(error.contains(needle), "{needle:?} in {errors:?}");
    }
}

#[test]
fn submaps_record_their_name_and_reset() {
    let (config, _) = load(
        r#"
        hl.bind("ALT + R", hl.dsp.submap("resize"))
        hl.define_submap("resize", function()
            hl.bind("Escape", hl.dsp.submap("reset"))
            hl.bind("catchall", hl.dsp.submap("reset"))
        end)
        hl.define_submap("oneshot", "reset", function()
            hl.bind("a", hl.dsp.exec_cmd("thing.sh"))
        end)
        hl.define_submap("broken", function() error("boom") end)
        "#,
    );
    assert_errors(&config, &["error in submap \"broken\""]);
    let keymap = config.keymap(1, Modifiers::OPTION);
    let b = &keymap.binds;
    assert_eq!(
        (b[0].submap.as_str(), &b[0].action),
        ("", &Action::Dsp(Dsp::Submap("resize".into())))
    );
    assert_eq!((b[1].submap.as_str(), &b[1].reset), ("resize", &None));
    assert_eq!(b[1].action, Action::Dsp(Dsp::Submap(String::new())));
    assert_eq!(b[2].trigger, Trigger::Catchall);
    assert_eq!(
        (b[3].submap.as_str(), &b[3].reset),
        ("oneshot", &Some(String::new()))
    );
    assert_eq!(b[3].action, Action::Dsp(Dsp::Exec("thing.sh".into())));
}

#[test]
fn lua_functions_dispatch_and_rebind_at_runtime() {
    let (config, host) = load(
        r#"
        assert(_VERSION == 'Lua 5.5')
        count = 0
        local kb
        kb = hl.bind("SUPER + x", function()
            count = count + 1
            hl.dispatch(hl.dsp.focus({ workspace = "+1" }))
            local r = hl.dispatch(hl.dsp.window.close())
            assert(r.ok == false and r.code == "unavailable")
            kb:set_enabled(false)
        end)
        hl.unbind("super+Y")
        "#,
    );
    assert_errors(&config, &[]);
    let [Action::Lua(index)] = actions(&config)[..] else {
        panic!();
    };
    config.fire(index);
    assert_eq!(
        *host.commands.borrow(),
        [Command::Workspace(WorkspaceRef::Relative(1))]
    );
    assert_eq!(*host.rebinds.borrow(), 1);
    assert!(actions(&config).is_empty());
    config.eval("assert(count == 1)").unwrap();
}

#[test]
fn timers_and_events_run_their_functions() {
    let (config, host) = load(
        r#"
        ticks = 0
        hl.timer(function() ticks = ticks + 1 end, { timeout = 10, type = "repeat" })
        hl.timer(function() hl.exec_cmd("once") end, { timeout = 10, type = "oneshot" })
        hl.on("hyprland.start", function() hl.env("A", 1) end)
        local sub = hl.on("config.reloaded", function() error("never") end)
        sub:remove()
        assert(not sub:is_active())
        hl.on("window.urgent", function() end)
        assert(hl.on("nope", function() end) == nil)
        "#,
    );
    assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
    assert!(
        notices(&config)[NO_EFFECT].contains("the event window.urgent, which never fires"),
        "{:?}",
        notices(&config)
    );
    let due = config.next_timer().unwrap();
    config.run_timers(due);
    config.run_timers(due + Duration::from_millis(10));
    config.eval("assert(ticks == 2)").unwrap();
    assert_eq!(*host.execs.borrow(), ["once"]);
    config.emit("hyprland.start", ());
    config.emit("config.reloaded", ());
    assert_eq!(*host.env.borrow(), [("A".to_owned(), "1".to_owned())]);
}

#[test]
fn require_resolves_from_the_config_directory_and_protects_the_caller() {
    let dir = std::env::temp_dir().join(format!("meguriwm-require-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("parts")).unwrap();
    std::fs::write(
        dir.join("gaps.lua"),
        "hl.config({ general = { gaps_in = 3 } }) return 'gaps'",
    )
    .unwrap();
    std::fs::write(dir.join("parts/a.lua"), "return 'a'").unwrap();
    std::fs::write(dir.join("parts/b.lua"), "error('b fails')").unwrap();
    std::fs::write(dir.join("broken.lua"), "local x = ").unwrap();
    let main = dir.join("meguriwm.lua");
    let source = Source {
        path: Some(main.clone()),
        dir: dir.clone(),
        text: r#"
            assert(require("gaps") == "gaps")
            assert(require("./gaps.lua") == "gaps")
            local all = require("./parts/*")
            assert(all[1] == "a" and type(all[2]) == "table")
            local b = require("./broken")
            assert(type(b) == "table")
            assert(not pcall(require, "missing"))
        "#
        .into(),
    };
    let config = Config::load(&source, Rc::new(Dry)).unwrap();
    let errors = config.errors();
    assert_eq!(errors.len(), 2, "{errors:?}");
    let paths = config.paths();
    assert!(paths.contains(&main));
    assert!(paths.iter().any(|p| p.ends_with("gaps.lua")));
    assert!(paths.iter().any(|p| p.ends_with("broken.lua")));
    config.with(|store, _| assert_eq!(store.gap("general.gaps_in"), [3; 4]));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Window `id` of [`state`].
fn window_of(id: u32) -> WindowInfo {
    state().window(meguri_core::WindowId(id)).unwrap().clone()
}

fn state() -> Snapshot {
    use crate::query::{MonitorInfo, WindowInfo, WorkspaceInfo};
    use meguri_core::{Display, DisplayId, Monitor, Pid, Rect, Special, WindowId, Workspace};
    let a = Monitor::named("AAAA-1");
    let b = Monitor::named("BBBB-2");
    let scratch = Workspace::special(Special::named("scratch"));
    let (one, two) = (Workspace::numbered(1), Workspace::numbered(2));
    let display = |id, monitor, name: &str, x| Display {
        id: DisplayId(id),
        monitor,
        name: name.into(),
        bounds: Rect::new(x, 0.0, 1000.0, 800.0),
        visible: Rect::new(x, 25.0, 1000.0, 700.0),
        current_space: None,
        scale: 2.0,
        fullscreen_space: false,
    };
    let window = |id: u32, class: &str, title: &str, ws, monitor, floating, mapped| WindowInfo {
        id: WindowId(id),
        pid: Pid(100 + id as i32),
        class: class.into(),
        title: title.into(),
        frame: Rect::new(10.5, 20.9, 300.0, 200.0),
        workspace: Some(ws),
        monitor: Some(monitor),
        floating,
        pinned: false,
        mapped,
        offscreen: false,
        fullscreen: false,
        layout: (mapped && !floating).then(|| meguri_ipc::WindowLayoutDto {
            name: "dwindle".into(),
            column: None,
            index_in_column: None,
        }),
        group: None,
        group_denied: false,
    };
    Snapshot {
        windows: vec![
            window(1, "com.apple.Terminal", "zsh", one, a, false, true),
            window(2, "com.apple.Safari", "Apple", one, a, true, true),
            window(3, "org.mozilla.firefox", "Mozilla", two, b, false, true),
            window(4, "com.apple.Notes", "Notes", one, a, false, false),
        ],
        workspaces: vec![
            WorkspaceInfo {
                workspace: one,
                monitor: a,
                last_window: Some(WindowId(2)),
                tiled_layout: meguri_core::LayoutKind::Dwindle,
                scrolling_offset: None,
                group_count: 0,
            },
            WorkspaceInfo {
                workspace: two,
                monitor: b,
                last_window: None,
                tiled_layout: meguri_core::LayoutKind::Dwindle,
                scrolling_offset: None,
                group_count: 0,
            },
            WorkspaceInfo {
                workspace: scratch,
                monitor: a,
                last_window: None,
                tiled_layout: meguri_core::LayoutKind::Dwindle,
                scrolling_offset: None,
                group_count: 0,
            },
        ],
        monitors: vec![
            MonitorInfo {
                shown: Some(1),
                special: Some(Special::named("scratch")),
                numbers: vec![1, 3, 4],
                ..MonitorInfo::of_display(display(1, a, "Built-in", 0.0))
            },
            MonitorInfo {
                shown: Some(2),
                special: None,
                numbers: vec![2],
                ..MonitorInfo::of_display(display(2, b, "DELL U2720Q", 1000.0))
            },
        ],
        focused_window: Some(WindowId(2)),
        focused_monitor: Some(a),
        focus_order: [2, 1, 3, 4].map(WindowId).to_vec(),
        workspace_history: vec![(two, b), (one, a)],
        groups: Vec::new(),
        global_group_lock: false,
        ignore_group_lock: false,
    }
}

#[test]
fn queries_find_windows_as_hyprland_s_do() {
    let (config, _) = load_with(
        r#"
        local w = hl.get_active_window()
        assert(w.class == "com.apple.Safari" and w.title == "Apple" and w.floating)
        assert(w.active and w.mapped and w.pid == 102 and w.address == "0x2")
        assert(tostring(w) == "HL.Window(0x2)")
        assert(w.at.x == 10 and w.at.y == 20 and w.size.x == 300 and w.size.y == 200)
        assert(w.workspace.id == 1 and w.monitor.name == "Built-in")
        assert(w.layout == nil and w.focus_history_id == 0 and #w.tags == 0)
        assert(w == hl.get_window("address:0x2") and w ~= hl.get_window("pid:101"))
        assert(hl.get_window(w) == w)
        assert(hl.get_window("class:com\\.apple\\..*").title == "zsh")
        assert(hl.get_window("org") == nil)
        assert(hl.get_window("  org.mozilla.firefox ").title == "Mozilla")
        assert(hl.get_window("title:Notes") == nil)
        assert(hl.get_window("tiled").title == "zsh")
        assert(hl.get_window("floating") == w)
        assert(hl.get_window("stableid:3").title == "Mozilla")
        assert(hl.get_window(nil) == nil)
        assert(hl.get_window("pid:101").layout.name == "dwindle")
        assert(#hl.get_windows() == 3)
        assert(#hl.get_windows({ mapped = false }) == 1)
        assert(#hl.get_windows({ workspace = 1, floating = false }) == 1)
        assert(#hl.get_windows({ workspace = hl.get_workspace(2) }) == 1)
        assert(#hl.get_windows({ monitor = "DELL U2720Q" }) == 1)
        assert(#hl.get_windows({ monitor = "nope" }) == 0)
        assert(#hl.get_windows({ class = "com.apple.Safari" }) == 1)
        assert(#hl.get_windows({ class = "com.apple.*" }) == 0)
        assert(#hl.get_windows({ tag = "x" }) == 0)
        assert(hl.get_last_window().title == "zsh")
        assert(hl.get_urgent_window() == nil)
        w.class = "x"
        assert(w.class == "com.apple.Safari" and w.nope == nil)
        assert(not pcall(function() return w[{}] end))
        assert(hl.get_window() == nil)
        "#,
        state(),
    );
    let errors = config.errors();
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert!(
        errors[0].contains("attempt to modify read-only hl object"),
        "{errors:?}"
    );
    assert!(
        errors[1].contains("expected a window object or selector"),
        "{errors:?}"
    );
}

#[test]
fn queries_find_workspaces_and_displays() {
    let (config, _) = load_with(
        r#"
        local ws = hl.get_active_workspace()
        assert(ws.id == 1 and ws.name == "1" and ws.addressable_name == "1")
        assert(ws.visible and ws.active and not ws.special and ws.windows == 2)
        assert(ws.last_window.title == "Apple" and ws.tiled_layout == "dwindle")
        assert(tostring(ws) == "HL.Workspace(1:1)")
        assert(#ws:get_windows() == 3 and #ws:get_groups() == 0)
        assert(#hl.get_workspace_windows(1) == 2 and #hl.get_workspace_windows(7) == 0)
        assert(#hl.get_workspaces() == 3)
        local sp = hl.get_active_special_workspace()
        assert(sp.name == "special:scratch" and sp.special and sp.id == nil and sp.is_empty)
        assert(hl.get_workspace("special:scratch") == sp and sp ~= ws)
        assert(hl.get_workspace(5) == nil and hl.get_workspace("name:x") == nil)
        assert(hl.get_workspace("+1").id == 2)
        assert(hl.get_workspace("previous").id == 2)
        assert(hl.get_last_workspace().id == 2)
        assert(hl.get_last_workspace("current") == nil)
        assert(hl.get_last_workspace(1) == nil)
        assert(hl.get_active_workspace("r").id == 2)
        assert(hl.get_active_special_workspace(1) == nil)

        local m = hl.get_active_monitor()
        assert(m.id == 0 and m.focused and m.name == "Built-in" and m.x == 0 and m.y == 0)
        assert(m.width == 2000 and m.height == 1600 and m.scale == 2 and m.refresh_rate == 120)
        assert(m.mode.width == 1000 and m.size.width == 2000 and m.position.x == 0)
        assert(m.reserved.top == 25 and m.reserved.bottom == 75 and m.reserved.left == 0)
        assert(m.active_workspace == ws and m.active_special_workspace == sp)
        assert(ws.monitor == m and tostring(m) == "HL.Monitor(0:Built-in)")
        assert(hl.get_monitor("r").name == "DELL U2720Q")
        assert(hl.get_monitor(1) == hl.get_monitor("desc:DELL"))
        assert(hl.get_monitor("bbbb-2").id == 1 and hl.get_monitor(2) == nil)
        assert(#hl.get_monitors() == 2 and #hl.get_monitors({ all = true }) == 2)
        assert(hl.get_monitor_at(1500, 10).id == 1)
        assert(hl.get_monitor_at({ x = -50, y = 10 }).id == 0)
        assert(hl.get_monitor_at(hl.get_cursor_pos()).id == 1)
        assert(hl.get_monitor_at_cursor().id == 1)
        assert(not pcall(hl.get_monitor_at, "x"))
        assert(#hl.get_layers() == 0 and #hl.get_devices() == 0)
        assert(#hl.get_loaded_plugins() == 0)
        assert(hl.get_monitors("x") == nil)
        "#,
        state(),
    );
    assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
    let notices = notices(&config);
    assert!(notices[NO_EFFECT].contains("hl.get_layers"), "{notices:?}");
}

#[test]
fn a_call_into_lua_reads_one_state_until_a_dispatcher_runs() {
    let (config, host) = load_with(
        r#"
        function look()
            assert(hl.get_active_window().title == "Apple")
            assert(hl.get_active_monitor().id == 0)
            hl.dispatch(hl.dsp.focus({ monitor = hl.get_monitor(1) }))
            hl.dispatch(hl.dsp.focus({ workspace = hl.get_active_special_workspace() }))
            kept = hl.get_window("pid:103")
            assert(kept.title == "Mozilla")
            local n = 0
            for i = 1, 100000 do n = n + i end
        end
        hl.on("monitor.focused", function(m) focused = m end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    let before = *host.queries.borrow();
    // A binding may take 100 ms; waiting for the core does not count against it.
    host.answer.set(Duration::from_millis(60));
    config.eval("look()").unwrap();
    host.answer.set(Duration::ZERO);
    // One query before the dispatchers, one between them, one after.
    assert_eq!(*host.queries.borrow() - before, 3);
    assert_eq!(
        *host.commands.borrow(),
        [
            Command::FocusMonitor(MonitorRef::Named(meguri_core::Label::new("BBBB-2"))),
            Command::Workspace(WorkspaceRef::Special(Special::named("scratch"))),
        ]
    );
    let mut gone = state();
    gone.windows.retain(|w| w.id.0 != 3);
    gone.focused_monitor = Some(Monitor::named("BBBB-2"));
    *host.snapshot.borrow_mut() = Some(Arc::new(gone));
    config
        .eval(r#"assert(kept.title == nil and tostring(kept) == "HL.Window(expired)")"#)
        .unwrap();
    config.core_event(CoreEvent::MonitorFocused(Monitor::named("BBBB-2")));
    config
        .eval(r#"assert(focused == hl.get_active_monitor() and focused.name == "DELL U2720Q")"#)
        .unwrap();
}

#[test]
fn config_curves_and_animations_set_after_the_load_reconfigure() {
    let (config, host) = load(
        r#"
        hl.config({ input = { follow_mouse = 1 } })
        hl.curve("snap", { type = "bezier", points = { { 0, 0 }, { 1, 1 } } })
        hl.animation({ leaf = "windows", enabled = true, speed = 2, bezier = "snap" })
        "#,
    );
    assert_errors(&config, &[]);
    let reconfigures = || *host.reconfigures.borrow();
    assert_eq!(reconfigures(), 0, "nothing to tell while loading");
    config
        .eval("hl.config({ input = { follow_mouse = 1 } })")
        .unwrap();
    assert_eq!(reconfigures(), 0, "the same value changes nothing");
    config
        .eval("hl.config({ input = { follow_mouse = 0 } })")
        .unwrap();
    assert_eq!(reconfigures(), 1);
    config.eval("hl.config({ input = { bogus = 1 } })").unwrap();
    assert_eq!(reconfigures(), 1, "an error changes nothing");
    config
        .eval(r#"hl.curve("bounce", { type = "spring", stiffness = 100, damping = 10, mass = 1 })"#)
        .unwrap();
    assert_eq!(reconfigures(), 2);
    config
        .eval(r#"hl.animation({ leaf = "windows", enabled = false })"#)
        .unwrap();
    assert_eq!(reconfigures(), 3);
    config
        .eval(r#"hl.animation({ leaf = "nope", enabled = false })"#)
        .unwrap();
    assert_eq!(reconfigures(), 3, "an animation not set changes nothing");
}

#[test]
fn core_events_reach_their_subscribers_with_hyprland_arguments() {
    use meguri_core::{Special, WindowId, Workspace};
    let (config, host) = load_with(
        r#"
        log = {}
        local function title(w) return w == nil and "nil" or w.title end
        local function name(o) return o == nil and "nil" or o.name end
        hl.on("monitor.focused", function(m) log.monitor = name(m) end)
        hl.on("window.open", function(w) log.open = title(w) end)
        hl.on("window.close", function(w)
            closed = w
            log.close = { w.class, w.title, tostring(w), w.pid, w.address }
        end)
        hl.on("window.minimize", function(w, minimized) log.minimize = { title(w), minimized } end)
        hl.on("window.move_to_workspace", function(w, ws) log.moved = { title(w), name(ws) } end)
        hl.on("window.pin", function(w) log.pin = title(w) end)
        hl.on("window.active", function(w, reason) log.active = { title(w), reason } end)
        hl.on("workspace.active", function(ws) log.workspace = name(ws) end)
        hl.on("workspace.special_active", function(ws, m) log.special = { name(ws), name(m) } end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    assert!(
        notices(&config)
            .get(NO_EFFECT)
            .is_none_or(|n| !n.iter().any(|n| n.contains("event"))),
        "{:?}",
        notices(&config)
    );
    let mut gone = state().windows.remove(2);
    gone.id = WindowId(9);
    let scratch = Workspace::special(Special::named("scratch"));
    let events = [
        CoreEvent::MonitorFocused(Monitor::named("BBBB-2")),
        CoreEvent::WindowOpen(window_of(1)),
        CoreEvent::WindowClose(gone),
        CoreEvent::WindowMinimize(WindowId(4), true),
        CoreEvent::WindowMoveToWorkspace(
            WindowId(3),
            Workspace::numbered(2),
            Some(Monitor::named("BBBB-2")),
        ),
        CoreEvent::WindowPin(WindowId(2), true),
        CoreEvent::WorkspaceActive(Workspace::numbered(1), Monitor::named("AAAA-1")),
        // The IPC server's alone: no handler is called for them.
        CoreEvent::WindowTitle(WindowId(2), "Renamed".into()),
        CoreEvent::WindowFloat(WindowId(2), true),
        CoreEvent::WorkspaceChanged,
        CoreEvent::AppActive(None),
    ];
    for event in events {
        config.core_event(event);
    }
    config
        .eval(
            r#"
            assert(log.monitor == "DELL U2720Q", log.monitor)
            assert(log.open == "zsh")
            assert(log.close[1] == "org.mozilla.firefox" and log.close[2] == "Mozilla")
            assert(log.close[3] == "HL.Window(0x9)" and log.close[4] == 103)
            assert(log.close[5] == "0x9")
            assert(closed.class == nil and closed.title == nil)
            assert(tostring(closed) == "HL.Window(expired)")
            assert(log.minimize[1] == "Notes" and log.minimize[2] == true)
            assert(log.moved[1] == "Mozilla" and log.moved[2] == "2")
            assert(log.pin == "Apple")
            assert(log.workspace == "1")
            "#,
        )
        .unwrap();
    config.core_event(CoreEvent::WindowActive(Some(window_of(2)), 1));
    config
        .eval(r#"assert(log.active[1] == "Apple" and math.type(log.active[2]) == "integer" and log.active[2] == 1)"#)
        .unwrap();
    config.core_event(CoreEvent::WindowActive(None, 0));
    config
        .eval(r#"assert(log.active[1] == "nil" and log.active[2] == 0)"#)
        .unwrap();
    config.core_event(CoreEvent::WorkspaceSpecialActive(
        Some(scratch),
        Monitor::named("AAAA-1"),
    ));
    config
        .eval(&format!(
            r#"assert(log.special[1] == "{scratch}" and log.special[2] == "Built-in", log.special[1])"#
        ))
        .unwrap();
    config.core_event(CoreEvent::WorkspaceSpecialActive(
        None,
        Monitor::named("BBBB-2"),
    ));
    config
        .eval(r#"assert(log.special[1] == "nil" and log.special[2] == "DELL U2720Q")"#)
        .unwrap();
    assert!(host.commands.borrow().is_empty());
}

#[test]
fn a_window_close_subscriber_that_fails_lets_the_window_go() {
    use meguri_core::WindowId;
    let (config, _) = load_with(
        r#"
        hl.on("window.close", function(w)
            closed = w
            seen = w.title
            error("boom")
        end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    let mut gone = state().windows.remove(0);
    gone.id = WindowId(9);
    config.core_event(CoreEvent::WindowClose(gone));
    config
        .eval(r#"assert(seen == "zsh" and closed.title == nil and tostring(closed) == "HL.Window(expired)")"#)
        .unwrap();
}

#[test]
fn an_event_subscriber_reconfigures() {
    let (config, host) = load_with(
        r#"
        hl.on("window.active", function()
            hl.config({
                input = { follow_mouse = 0, float_switch_override_focus = 0 },
                misc = { mouse_move_focuses_monitor = false },
            })
        end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    assert_eq!(*host.reconfigures.borrow(), 0);
    config.core_event(CoreEvent::WindowActive(Some(window_of(1)), 0));
    assert_eq!(*host.reconfigures.borrow(), 1);
    config.core_event(CoreEvent::WindowActive(None, 0));
    assert_eq!(
        *host.reconfigures.borrow(),
        1,
        "the same values change nothing"
    );
}

#[test]
fn displays_added_and_removed_reach_their_subscribers() {
    let (config, _) = load_with(
        r#"
        hl.on("monitor.added", function(m) added = { m.name, m.id, tostring(m) } end)
        hl.on("monitor.removed", function(m)
            removed = m
            seen = { m.name, m.id, m.x, m.width, tostring(m) }
        end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    assert!(
        notices(&config)
            .get(NO_EFFECT)
            .is_none_or(|n| !n.iter().any(|n| n.contains("monitor."))),
        "{:?}",
        notices(&config)
    );
    config.core_event(CoreEvent::MonitorAdded(Monitor::named("BBBB-2")));
    config
        .eval(
            r#"
            assert(added[1] == "DELL U2720Q" and added[2] == 1, added[2])
            assert(added[3] == "HL.Monitor(1:DELL U2720Q)", added[3])
            "#,
        )
        .unwrap();
    let mut gone = state().monitors.remove(1);
    gone.display.monitor = Monitor::named("CCCC-3");
    gone.display.name = "LG UltraFine".into();
    gone.display.bounds.origin.x = 2000.0;
    config.core_event(CoreEvent::MonitorRemoved(Box::new(gone)));
    config
        .eval(
            r#"
            assert(seen[1] == "LG UltraFine" and seen[2] == -1 and seen[3] == 2000, seen[3])
            assert(math.type(seen[4]) == "integer" and seen[4] > 0)
            assert(seen[5] == "HL.Monitor(-1:LG UltraFine)", seen[5])
            assert(removed.name == nil and removed.x == nil)
            assert(tostring(removed) == "HL.Monitor(expired)")
            "#,
        )
        .unwrap();
}

#[test]
fn a_monitor_removed_subscriber_that_fails_lets_the_display_go() {
    let (config, _) = load_with(
        r#"
        hl.on("monitor.removed", function(m)
            removed = m
            seen = m.name
            error("boom")
        end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    let mut gone = state().monitors.remove(1);
    gone.display.monitor = Monitor::named("CCCC-3");
    config.core_event(CoreEvent::MonitorRemoved(Box::new(gone)));
    config
        .eval(r#"assert(seen == "DELL U2720Q" and removed.name == nil and tostring(removed) == "HL.Monitor(expired)")"#)
        .unwrap();
}

#[test]
fn a_window_close_subscriber_lists_the_windows_left() {
    use meguri_core::WindowId;
    let (config, _) = load_with(
        r#"
        hl.on("window.close", function(w)
            listed = {}
            for _, other in ipairs(hl.get_windows()) do
                listed[#listed + 1] = other.address
                assert(other ~= w)
            end
            class = w.class
        end)
        "#,
        state(),
    );
    assert_errors(&config, &[]);
    let mut gone = state().windows.remove(2);
    gone.id = WindowId(9);
    config.core_event(CoreEvent::WindowClose(gone));
    config
        .eval(
            r#"
            assert(class == "org.mozilla.firefox", class)
            assert(#listed == 3 and #listed == #hl.get_windows(), #listed)
            for _, address in ipairs(listed) do assert(address ~= "0x9") end
            "#,
        )
        .unwrap();
}

#[test]
fn notifications_take_hyprland_s_arguments() {
    let (config, host) = load(
        r#"
        n = hl.notification.create({ text = "Building", timeout = 60000, icon = "INFO" })
        first = hl.notification.create({ text = 5, duration = 1000, timeout = 2000, time = 3000 })
        colored = hl.notification.create({ text = "c", time = "4000", color = "rgba(ff000080)",
            font_size = 9.5, icon = 3 })
        bad = {
            hl.notification.create("x"),
            hl.notification.create({ text = "t" }),
            hl.notification.create({ text = "t", time = -1 }),
            hl.notification.create({ text = "t", time = 5, icon = 7 }),
            hl.notification.create({ text = "t", time = 5, icon = "nope" }),
            hl.notification.create({ text = "t", time = 5, color = "blue" }),
            hl.notification.create({ text = "t", time = 5, font_size = 0 }),
        }
        empty = hl.notification.create({ time = 5000 })
        "#,
    );
    assert_errors(
        &config,
        &[
            "argument must be a table",
            "'duration' (or 'timeout' or 'time') is required",
            "timeout must be 0 or more",
            "icon 7",
            "unknown icon \"nope\"",
            "\"blue\" is not a colour",
            "font_size must be a number above 0",
            "'text' is required",
        ],
    );
    config
        .eval(
            r#"
            assert(#bad == 0, "every bad one is nil")
            assert(n:get_text() == "Building" and n:get_icon() == 1)
            assert(n:get_color() == 0xFF80FFFF, "0 is the icon's colour")
            assert(n:get_timeout() == 60000 and n:get_font_size() == 13)
            assert(first:get_text() == "5" and first:get_timeout() == 1000, "duration first")
            assert(first:get_icon() == 6 and first:get_color() == 0xFF000000, "no icon")
            assert(colored:get_timeout() == 4000 and colored:get_font_size() == 9.5)
            assert(colored:get_color() == 0x80FF0000 and colored:get_icon() == 3)
            assert(empty:get_text() == "", "made without its text")
            local all = hl.notification.get()
            assert(#all == 4 and all[1] == n and all[4] == empty, "oldest first")
            "#,
        )
        .unwrap();
    assert_eq!(host.hud.stack().live(Instant::now()).count(), 4);
    assert!(
        !notices(&config)
            .values()
            .flatten()
            .any(|n| n.contains("notification")),
        "{:?}",
        notices(&config)
    );
}

#[test]
fn notification_handles_change_hold_and_dismiss_theirs() {
    let (config, host) = load("");
    config
        .eval(
            r#"
            local n = hl.notification.create({ text = "a", timeout = 100000 })
            n:set_text("b"); assert(n:get_text() == "b")
            n:set_text(12); assert(n:get_text() == "12")
            n:set_color(0); assert(n:get_color() == 0, "0 is transparent black here")
            n:set_color("rgb(ff0000)"); assert(n:get_color() == 0xFFFF0000)
            n:set_icon("ok"); assert(n:get_icon() == 5 and n:get_color() == 0xFFFF0000)
            n:set_font_size(20); assert(n:get_font_size() == 20)
            n:set_font_size(-1); assert(n:get_font_size() == 20)
            n:set_timeout(-1); assert(n:get_timeout() == 100000)
            n:set_timeout(50000); assert(n:get_timeout() == 50000)
            assert(n:get_elapsed() >= 0 and n:get_elapsed_since_creation() >= 0)
            assert(not n:is_paused())
            n:pause(); n:pause()
            local m = hl.notification.get()[1]
            assert(m == n and m:is_paused())
            m:resume(); assert(n:is_paused(), "only n holds it")
            n:set_paused(false); assert(not n:is_paused())
            assert(n:is_alive() and tostring(n):match("^HL%.Notification%(%d+%)$"))
            assert(not pcall(n.set_text, n, {}))
            assert(not pcall(n.set_paused, n, "yes"))
            assert(not pcall(n.set_timeout, n, "soon"))
            assert(not pcall(n.set_font_size, n, nil))
            n:dismiss()
            assert(not n:is_alive() and n:get_text() == nil and n:is_paused() == nil)
            assert(tostring(n) == "HL.Notification(expired)")
            n:set_text("c"); n:pause(); n:dismiss()
            assert(#hl.notification.get() == 0)
            local gone = hl.notification.create({ text = "x", timeout = 100000 })
            gone:dismiss()
            assert(gone == n, "any two gone are equal")
            "#,
        )
        .unwrap();
    assert_eq!(
        config.errors(),
        Vec::<String>::new(),
        "after the load, printed"
    );
    assert_eq!(host.hud.stack().live(Instant::now()).count(), 0);
}

#[test]
fn notifications_outlive_their_config_and_its_holds() {
    let (config, host) =
        load(r#"held = hl.notification.create({ text = "a", timeout = 100000 }); held:pause()"#);
    let now = Instant::now();
    let id = host.hud.stack().live(now).next().unwrap().id;
    assert_eq!(
        host.hud.stack().get(id, now).map(|n| n.paused()),
        Some(true)
    );
    drop(config);
    let now = Instant::now();
    assert_eq!(
        host.hud.stack().get(id, now).map(|n| n.paused()),
        Some(false),
        "the handle collected gives its hold back"
    );
    let source = Source {
        path: None,
        dir: std::env::temp_dir(),
        text: r#"assert(hl.notification.get()[1]:get_text() == "a")"#.into(),
    };
    let reloaded = Config::load(&source, host.clone()).unwrap();
    assert_eq!(reloaded.errors(), Vec::<String>::new(), "a reload keeps it");
}

#[test]
fn notifications_need_nothing_behind_them_to_check_a_config() {
    let source = Source {
        path: None,
        dir: std::env::temp_dir(),
        text: r#"
            local n = hl.notification.create({ text = "hi", timeout = 1000 })
            assert(n:is_alive() and #hl.notification.get() == 1)
            n:dismiss()
            "#
        .into(),
    };
    let config = Config::load(&source, Rc::new(Dry)).unwrap();
    assert_eq!(config.errors(), Vec::<String>::new());
}

#[test]
fn notifications_take_numeric_icons_and_any_timeout_however_long() {
    let (config, host) = load(
        r#"
        three = hl.notification.create({ text = "a", time = 5000, icon = "3" })
        cut = hl.notification.create({ text = "b", time = 5000, icon = 1.5 })
        huge = hl.notification.create({ text = "c", time = math.maxinteger })
        far = hl.notification.create({ text = "d", time = 1e13 })
        farther = hl.notification.create({ text = "e", time = 1e30 })
        bad = {
            hl.notification.create({ text = "t", time = 5, icon = "7" }),
            hl.notification.create({ text = "t", time = 5, icon = -1 }),
            hl.notification.create({ text = "t", time = 5, icon = "3x" }),
            hl.notification.create({ text = "t", time = 1 / 0 }),
            hl.notification.create({ text = "t", time = 0 / 0 }),
        }
        "#,
    );
    assert_errors(
        &config,
        &[
            "icon 7",
            "icon -1",
            "unknown icon \"3x\"",
            "timeout must be 0 or more, got inf",
            "timeout must be 0 or more, got NaN",
        ],
    );
    config
        .eval(
            r#"
            assert(#bad == 0, "every bad one is nil")
            assert(three:get_icon() == 3 and three:get_color() == 0xFFFF4D4D)
            assert(cut:get_icon() == 1, "cut to an integer")
            local century = 100 * 365 * 86400 * 1000
            assert(far:get_timeout() == century, "about 317 years is a century")
            assert(huge:get_timeout() == century and farther:get_timeout() == century)
            farther:set_timeout(1e300)
            assert(farther:get_timeout() == century and farther:is_alive())
            "#,
        )
        .unwrap();
    assert_eq!(host.hud.stack().live(Instant::now()).count(), 5);
    assert_eq!(
        host.hud.stack().deadline().map(|d| d > Instant::now()),
        Some(true),
        "the deadlines are an Instant away"
    );
}

#[test]
fn dim_around_is_a_dynamic_effect_of_window_rules() {
    let (config, _) = load(
        r#"
        hl.window_rule({ match = { class = "a" }, dim_around = true })
        hl.window_rule({ match = { class = "b" }, dim_around = "nope" })
        "#,
    );
    assert_errors(&config, &["field 'dim_around'"]);
    let rules = config.window_rules(|r| {
        r.iter()
            .map(|e| e.rule.dynamics.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(rules, [vec![Dynamic::DimAround(true)], vec![]]);
    assert!(
        !notices(&config)
            .values()
            .flatten()
            .any(|n| n.contains("dim_around")),
        "{:?}",
        notices(&config)
    );
}

#[test]
fn a_monitor_reserves_what_bars_reserve_too() {
    let mut state = state();
    let m = &mut state.monitors[0];
    let v = m.display.visible;
    m.effective_visible = meguri_core::Rect::new(
        v.origin.x,
        v.origin.y + 40.0,
        v.size.width,
        v.size.height - 40.0,
    );
    let (config, _) = load_with(
        r#"
        local m = hl.get_active_monitor()
        reserved = m.reserved
        "#,
        state,
    );
    assert_errors(&config, &[]);
    config
        .eval("assert(reserved.top == 65 and reserved.bottom == 75 and reserved.left == 0)")
        .unwrap();
}

/// [`state`] with workspace 1 and the special one open over it as tapes.
fn scrolling_state() -> Snapshot {
    use meguri_core::{LayoutKind, Special, Workspace};
    use meguri_ipc::{WindowLayoutColumnDto, WindowLayoutDto};
    let mut s = state();
    for ws in &mut s.workspaces {
        if ws.workspace == Workspace::numbered(1) {
            ws.tiled_layout = LayoutKind::Scrolling;
            ws.scrolling_offset = Some(100.0);
        } else if ws.workspace == Workspace::special(Special::named("scratch")) {
            ws.tiled_layout = LayoutKind::Scrolling;
            ws.scrolling_offset = Some(-50.0);
        }
    }
    let one = s
        .windows
        .iter_mut()
        .find(|w| w.id == meguri_core::WindowId(1))
        .unwrap();
    one.layout = Some(WindowLayoutDto {
        name: "scrolling".into(),
        column: Some(WindowLayoutColumnDto {
            index: 1,
            width: 0.5,
            windows: vec![3, 1],
        }),
        index_in_column: Some(1),
    });
    // A column on the special tape too.
    let mut five = s.windows[0].clone();
    five.id = meguri_core::WindowId(5);
    five.pid = meguri_core::Pid(105);
    five.workspace = Some(Workspace::special(Special::named("scratch")));
    s.windows.push(five);
    s
}

#[test]
fn the_scrolling_offset_is_that_of_the_tape_in_front_the_special_one_first() {
    let (config, host) = load_with(
        r#"
        assert(hl.get_scrolling_offset() == -50)
        assert(hl.set_scrolling_offset(-80.5) == true)
        assert(hl.set_scrolling_offset(1/0) == false)
        assert(hl.set_scrolling_offset(0/0) == false)
        assert(hl.set_scrolling_offset("12") == false)
        assert(hl.set_scrolling_offset() == false)
        "#,
        scrolling_state(),
    );
    // Only what is not finite is an error (Hyprland's `§2.8`).
    assert_errors(
        &config,
        &[
            "set_scrolling_offset: expected a finite number, got inf",
            "set_scrolling_offset: expected a finite number, got NaN",
        ],
    );
    assert_eq!(
        *host.commands.borrow(),
        [Command::SetScrollingOffset(
            meguri_core::FiniteF64::new(-80.5).unwrap()
        )]
    );
    assert!(
        !notices(&config)
            .get(NO_EFFECT)
            .is_some_and(|n| n.iter().any(|n| n.contains("scrolling_offset"))),
        "they do something now"
    );

    let mut shown = scrolling_state();
    shown.monitors[0].special = None;
    let (config, _) = load_with("assert(hl.get_scrolling_offset() == 100)", shown.clone());
    assert_errors(&config, &[]);

    // A tape with nothing on it has its camera at 0, as the layout's, which it
    // does not move.
    let mut empty = shown.clone();
    let one = meguri_core::Workspace::numbered(1);
    empty.windows.retain(|w| w.workspace != Some(one));
    for ws in &mut empty.workspaces {
        if ws.workspace == one {
            ws.scrolling_offset = Some(0.0);
        }
    }
    let (config, host) = load_with(
        r#"
        assert(hl.get_scrolling_offset() == 0)
        assert(hl.set_scrolling_offset(10) == false)
        "#,
        empty,
    );
    assert_errors(&config, &[]);
    assert!(host.commands.borrow().is_empty(), "an empty tape");

    // A workspace laid out as dwindle has no camera.
    for ws in &mut shown.workspaces {
        ws.tiled_layout = meguri_core::LayoutKind::Dwindle;
        ws.scrolling_offset = None;
    }
    for (state, what) in [(shown, "dwindle"), (state(), "dwindle")] {
        let (config, host) = load_with(
            r#"
            assert(hl.get_scrolling_offset() == nil)
            assert(hl.set_scrolling_offset(10) == false)
            "#,
            state,
        );
        assert_errors(&config, &[]);
        assert!(host.commands.borrow().is_empty(), "{what}");
    }
    let (config, _) =
        load("assert(hl.get_scrolling_offset() == nil and hl.set_scrolling_offset(1) == false)");
    assert_errors(&config, &[]);
}

#[test]
fn a_tile_of_a_tape_has_its_column_as_hyprland_reports_it() {
    let (config, _) = load_with(
        r#"
        local w = hl.get_window("pid:101")
        local l = w.layout
        assert(l.name == "scrolling" and l.index_in_column == 1)
        assert(l.column.index == 1 and l.column.width == 0.5)
        assert(#l.column.windows == 2)
        assert(l.column.windows[1].title == "Mozilla" and l.column.windows[2] == w)
        assert(hl.get_window("pid:103").layout.name == "dwindle")
        assert(hl.get_window("pid:103").layout.column == nil)
        assert(hl.get_window("pid:102").layout == nil, "floating")
        assert(hl.get_windows({ mapped = false })[1].layout == nil, "not mapped")
        assert(w.workspace.tiled_layout == "scrolling")
        assert(hl.get_workspace(2).tiled_layout == "dwindle")
        "#,
        scrolling_state(),
    );
    assert_errors(&config, &[]);
}

#[test]
fn a_workspace_rule_chooses_a_layout_by_a_static_selector_only() {
    let (config, _) = load(
        r#"
        hl.workspace_rule({ workspace = "r[1-3]", layout = "scrolling" })
        hl.workspace_rule({ workspace = "4", layout = "dwindle", gaps_in = 2 })
        hl.workspace_rule({ workspace = "w[tv1]", layout = "scrolling" })
        hl.workspace_rule({ workspace = "5", layout = "master" })
        "#,
    );
    assert_errors(&config, &["'w[tv1]' is chosen by what it holds"]);
    let layouts: Vec<_> = config.workspace_rules(|rules| {
        rules
            .iter()
            .map(|r| (r.workspace.clone(), r.layout))
            .collect()
    });
    use meguri_core::LayoutKind::{Dwindle, Scrolling};
    assert_eq!(
        layouts,
        [
            ("r[1-3]".to_owned(), Some(Scrolling)),
            ("4".to_owned(), Some(Dwindle)),
            ("w[tv1]".to_owned(), None),
            ("5".to_owned(), None),
        ]
    );
    let notices = notices(&config);
    assert!(
        notices[NO_EFFECT]
            .iter()
            .any(|n| n.starts_with("layout = \"master\"")),
        "{notices:?}"
    );
    assert!(
        !notices[NO_EFFECT]
            .iter()
            .any(|n| n == "layout of hl.workspace_rule"),
        "{notices:?}"
    );
}

#[test]
fn a_window_rule_s_scrolling_width_is_a_share_kept_within_bounds() {
    use meguri_core::scrolling::{ColumnWidth, MIN_COL_RATIO};
    let (config, _) = load(
        r#"
        hl.window_rule({ match = { class = "a" }, scrolling_width = 0.4 })
        hl.window_rule({ match = { class = "b" }, scrolling_width = 3 })
        hl.window_rule({ match = { class = "c" }, scrolling_width = -1 })
        hl.window_rule({ match = { class = "d" }, scrolling_width = "" })
        hl.window_rule({ match = { class = "e" }, scrolling_width = 0/0 })
        hl.window_rule({ match = { class = "f" }, scrolling_width = "wide" })
        "#,
    );
    assert_eq!(config.errors().len(), 2, "{:?}", config.errors());
    let widths: Vec<_> =
        config.window_rules(|rules| rules.iter().map(|r| r.rule.statics.clone()).collect());
    let w = |p| vec![Static::ScrollingWidth(Some(ColumnWidth::Proportion(p)))];
    assert_eq!(
        widths,
        [
            w(0.4),
            w(1.0),
            w(MIN_COL_RATIO),
            vec![Static::ScrollingWidth(None)],
            vec![],
            vec![],
        ]
    );
    let notices = notices(&config);
    assert!(
        !notices
            .get(NO_EFFECT)
            .is_some_and(|n| n.iter().any(|n| n.starts_with("scrolling_width"))),
        "{notices:?}"
    );
}

#[test]
fn group_dispatchers_become_group_commands() {
    use meguri_core::GroupCommand as G;
    let group = |g| command(Command::Group(g));
    let cases = [
        ("hl.dsp.group.toggle()", group(G::Toggle)),
        ("hl.dsp.group.next()", group(G::Next)),
        ("hl.dsp.group.prev({})", group(G::Prev)),
        ("hl.dsp.group.active({ index = 3 })", group(G::Active(3))),
        ("hl.dsp.group.active({ index = 0 })", group(G::Active(0))),
        (
            "hl.dsp.group.move_window()",
            group(G::MoveWindow { forward: true }),
        ),
        (
            "hl.dsp.group.move_window({ forward = false })",
            group(G::MoveWindow { forward: false }),
        ),
        (
            "hl.dsp.group.lock()",
            group(G::Lock {
                all: false,
                toggle: Toggle::Toggle,
            }),
        ),
        (
            r#"hl.dsp.group.lock({ all = true, action = "lock" })"#,
            group(G::Lock {
                all: true,
                toggle: Toggle::On,
            }),
        ),
        (
            r#"hl.dsp.group.lock({ action = "unset" })"#,
            group(G::Lock {
                all: false,
                toggle: Toggle::Off,
            }),
        ),
        (
            r#"hl.dsp.group.lock_active({ action = "on" })"#,
            group(G::Lock {
                all: false,
                toggle: Toggle::On,
            }),
        ),
        (
            "hl.dsp.window.deny_from_group()",
            group(G::DenyFromGroup(Toggle::Toggle)),
        ),
        (
            r#"hl.dsp.window.deny_from_group({ action = "set" })"#,
            group(G::DenyFromGroup(Toggle::On)),
        ),
        (
            r#"hl.dsp.window.deny_from_group({ action = "disable" })"#,
            group(G::DenyFromGroup(Toggle::Off)),
        ),
        (
            r#"hl.dsp.window.move({ direction = "l", group_aware = true })"#,
            group(G::MoveOrGroup(Direction::Left)),
        ),
        (
            r#"hl.dsp.window.move({ direction = "l", group_aware = false })"#,
            command(Command::Move(Direction::Left)),
        ),
        (
            r#"hl.dsp.window.move({ into_group = "u" })"#,
            group(G::MoveInto(Direction::Up)),
        ),
        (
            r#"hl.dsp.window.move({ into_or_create_group = "right" })"#,
            group(G::MoveIntoOrCreate(Direction::Right)),
        ),
        (
            r#"hl.dsp.window.move({ out_of_group = "d" })"#,
            group(G::MoveOut(Some(Direction::Down))),
        ),
        (
            "hl.dsp.window.move({ out_of_group = true })",
            group(G::MoveOut(None)),
        ),
        (
            r#"hl.dsp.window.move({ out_of_group = "nowhere" })"#,
            group(G::MoveOut(None)),
        ),
    ];
    let text: String = cases
        .iter()
        .enumerate()
        .map(|(i, (dsp, _))| format!("hl.bind('SUPER + {}', {dsp})\n", (b'a' + i as u8) as char))
        .collect();
    let (config, _) = load(&text);
    assert_errors(&config, &[]);
    let expected: Vec<_> = cases.into_iter().map(|(_, action)| action).collect();
    assert_eq!(actions(&config), expected);
    let seen = notices(&config);
    assert!(!seen.contains_key(NO_EFFECT), "{seen:?}");
    assert!(!seen.contains_key(LEFT_OUT), "{seen:?}");
    assert_eq!(config.deprecated(), ["hl.dsp.group.lock_active()"]);
    for (dsp, error) in [
        (
            "hl.dsp.group.active()",
            "hl.group.active: expected a table { index, window? }",
        ),
        (
            "hl.dsp.group.active({})",
            "hl.group.active: 'index' must be a number",
        ),
        (
            r#"hl.dsp.group.active({ index = "x" })"#,
            "hl.group.active: 'index' must be a number",
        ),
        (
            r#"hl.dsp.window.move({ into_group = "top" })"#,
            r#"hl.window.move: invalid into_group direction "top""#,
        ),
        (
            "hl.dsp.window.move({ into_or_create_group = true })",
            "hl.window.move: invalid into_or_create_group direction",
        ),
        (
            "hl.dsp.window.move({ out_of_group = false })",
            "hl.window.move: unrecognized arguments",
        ),
    ] {
        let (config, _) = load(&format!("hl.bind('SUPER + a', {dsp})"));
        assert_errors(&config, &[error, "hl.bind: expected a dispatcher"]);
        assert!(actions(&config).is_empty(), "{dsp}");
    }
    let (config, _) = load(
        r#"
        hl.bind("SUPER + a", hl.dsp.group.toggle({ window = "class:x" }))
        hl.bind("SUPER + b", hl.dsp.group.active({ index = 2, window = "class:x" }))
        hl.bind("SUPER + c", hl.dsp.group.lock({ window = "class:x" }))
        hl.bind("SUPER + d", hl.dsp.group.lock({ window = "class:x", all = true }))
        "#,
    );
    assert_errors(&config, &[]);
    assert_eq!(
        actions(&config),
        [command(Command::Group(G::Lock {
            all: true,
            toggle: Toggle::Toggle,
        }))]
    );
    assert_eq!(
        notices(&config)[LEFT_OUT].len(),
        1,
        "one notice for the kind"
    );
}

#[test]
fn window_rules_match_groups_and_take_the_group_effect() {
    use meguri_core::window_rule::GroupRule;
    let (config, _) = load(
        r#"
        hl.window_rule({ match = { group = true }, float = true })
        hl.window_rule({ match = { class = "a" }, group = "set always lock" })
        hl.window_rule({ match = { class = "b" }, group = "deny" })
        hl.window_rule({ match = { class = "c" }, group = true })
        "#,
    );
    assert_errors(
        &config,
        &["hl.window_rule: field 'group': expected a string"],
    );
    let notices = notices(&config);
    assert!(!notices.contains_key(NO_EFFECT), "{notices:?}");
    config.window_rules(|rules| {
        assert_eq!(rules[0].rule.matcher.props(), [Prop::Group(true)]);
        assert_eq!(
            rules[1].rule.statics,
            [Static::Group(GroupRule {
                set: true,
                set_always: true,
                lock: true,
                ..GroupRule::default()
            })]
        );
        assert_eq!(
            rules[2].rule.statics,
            [Static::Group(GroupRule {
                deny: true,
                ..GroupRule::default()
            })]
        );
        assert!(rules[3].rule.statics.is_empty());
    });
}

#[test]
fn window_rules_warn_on_lua_pattern_escapes_in_regex_matchers() {
    let (config, _) = load(
        r#"
        hl.window_rule({ match = { class = "^com%.apple%.finder$" }, float = true })
        hl.window_rule({ match = { initial_class = "negative:^com%.apple%.Notes$" }, float = true })
        hl.window_rule({ match = { title = "foo%-bar" }, float = true })
        hl.window_rule({ match = { class = [[^com\.apple\.finder$]] }, float = true })
        hl.window_rule({ match = { title = "100%$" }, float = true })
        hl.window_rule({ match = { title = "50%.*" }, float = true })
        hl.window_rule({ match = { title = "^[0-9]+%$" }, float = true })
        hl.window_rule({ match = { title = [[^\d+%.*]] }, float = true })
        hl.window_rule({ match = { title = [[^\d{1,3}%$]] }, float = true })
        hl.window_rule({ match = { title = [[100\%\.]] }, float = true })
        "#,
    );
    assert_errors(&config, &[]);
    let seen = notices(&config);
    assert_eq!(
        seen.get(LUA_PATTERN)
            .map(|s| s.iter().cloned().collect::<Vec<_>>()),
        Some(vec![
            r#"hl.window_rule class = "^com%.apple%.finder$""#.to_owned(),
            r#"hl.window_rule initial_class = "negative:^com%.apple%.Notes$""#.to_owned(),
            r#"hl.window_rule title = "foo%-bar""#.to_owned(),
        ]),
        "{seen:?}"
    );
}

fn grouped_state() -> Snapshot {
    use meguri_core::{WindowId, Workspace};
    let mut s = state();
    let gid = meguri_core::GroupId(7);
    for w in &mut s.windows {
        if matches!(w.id.0, 1 | 4) {
            w.group = Some(gid);
        }
    }
    s.workspaces[0].group_count = 1;
    s.groups = vec![crate::query::GroupInfo {
        id: gid,
        workspace: Some(Workspace::numbered(1)),
        locked: false,
        denied: false,
        current_index: 0,
        members: vec![WindowId(1), WindowId(4)],
    }];
    s
}

#[test]
fn groups_are_read_as_hl_group_and_changed_through_it() {
    use meguri_core::{GroupCommand as G, GroupId, WindowId};
    let (config, host) = load_with(
        r#"
        local ws = hl.get_active_workspace()
        assert(ws.groups == 1 and #ws:get_groups() == 1)
        assert(hl.get_workspace(2).groups == 0 and #hl.get_workspace(2):get_groups() == 0)
        local g = ws:get_groups()[1]
        local w = ws:get_windows()
        assert(w[1].address == "0x1" and w[2].address == "0x2" and w[3].address == "0x4")
        assert(w[1].group == g and w[3].group == g and w[2].group == nil)
        assert(tostring(g) == "HL.Group(0x7)")
        assert(g.size == 2 and g.current_index == 1 and not g.locked and not g.denied)
        assert(g.current == w[1] and #g.members == 2 and g.members[2] == w[3])
        assert(g.bogus == nil)
        g.size = 3
        G, W = g, w
        g:add(w[2])
        g:add(w[2], 3)
        g:add(w[1])
        g:add(w[2], 4)
        g:add(w[2], 1.5)
        g:add("0x2")
        g:remove(2)
        g:remove(w[1])
        g:remove(w[2])
        g:remove(0)
        g:remove({})
        "#,
        grouped_state(),
    );
    assert_errors(
        &config,
        &[
            "attempt to modify read-only hl object",
            "HL.Group:add: index out of range",
            "HL.Group:add: index must be an integer",
            "HL.Group:add: expected a window object",
            "HL.Group:remove: window is not a group member",
            "HL.Group:remove: index out of range",
            "HL.Group:remove: expected a window object",
        ],
    );
    let gid = GroupId(7);
    assert_eq!(
        *host.commands.borrow(),
        [
            Command::Group(G::AddToGroup {
                group: gid,
                window: WindowId(2),
                index: None,
            }),
            Command::Group(G::AddToGroup {
                group: gid,
                window: WindowId(2),
                index: Some(2),
            }),
            Command::Group(G::RemoveFromGroup {
                group: gid,
                window: WindowId(4),
            }),
            Command::Group(G::RemoveFromGroup {
                group: gid,
                window: WindowId(1),
            }),
        ]
    );
    *host.snapshot.borrow_mut() = Some(Arc::new(state()));
    host.commands.borrow_mut().clear();
    config
        .eval(
            r#"
            assert(tostring(G) == "HL.Group(expired)" and G.size == nil and G.add == nil)
            assert(W[1].group == nil and hl.get_active_workspace().groups == 0)
            "#,
        )
        .unwrap();
    assert!(host.commands.borrow().is_empty());
}

#[test]
fn a_group_denied_takes_no_window_through_hl_group() {
    let mut s = grouped_state();
    s.groups[0].denied = true;
    let (config, host) = load_with(
        r#"
        local ws = hl.get_active_workspace()
        local g = ws:get_groups()[1]
        assert(g.denied)
        g:add(hl.get_active_window())
        "#,
        s,
    );
    assert_errors(&config, &["HL.Group:add: target group is denied"]);
    assert!(host.commands.borrow().is_empty());
}

fn two_groups_state() -> Snapshot {
    use meguri_core::{GroupId, WindowId, Workspace};
    let mut s = grouped_state();
    for w in &mut s.windows {
        match w.id.0 {
            3 => {
                w.workspace = Some(Workspace::numbered(1));
                w.monitor = Some(s.workspaces[0].monitor);
                w.group = Some(GroupId(8));
            }
            4 => w.mapped = true,
            _ => {}
        }
    }
    s.workspaces[0].group_count = 2;
    s.groups.push(crate::query::GroupInfo {
        id: GroupId(8),
        workspace: Some(Workspace::numbered(1)),
        locked: false,
        denied: false,
        current_index: 0,
        members: vec![WindowId(3)],
    });
    s
}

#[test]
fn a_window_is_not_added_to_a_group_locked_nor_out_of_one() {
    let adds = r#"
        local ws = hl.get_active_workspace()
        local g, h = ws:get_groups()[1], ws:get_groups()[2]
        g:add(hl.get_window("address:0x2"))
        g:add(hl.get_window("address:0x3"))
    "#;
    let refused = "HL.Group:add: window cannot be added to group";
    let check = |s: Snapshot, errors: &[&str], added: &[u32]| {
        let (config, host) = load_with(adds, s);
        assert_errors(&config, errors);
        let windows: Vec<u32> = host
            .commands
            .borrow()
            .iter()
            .map(|c| match c {
                Command::Group(meguri_core::GroupCommand::AddToGroup { window, .. }) => window.0,
                c => panic!("{c:?}"),
            })
            .collect();
        assert_eq!(windows, added);
    };
    check(two_groups_state(), &[], &[2, 3]);

    let mut target = two_groups_state();
    target.groups[0].locked = true;
    check(target, &[refused, refused], &[]);

    let mut source = two_groups_state();
    source.groups[1].locked = true;
    check(source, &[refused], &[2]);

    let mut every = two_groups_state();
    every.global_group_lock = true;
    check(every, &[refused, refused], &[]);

    let mut ignored = two_groups_state();
    ignored.global_group_lock = true;
    ignored.groups[0].locked = true;
    ignored.ignore_group_lock = true;
    check(ignored, &[], &[2, 3]);

    let mut denied = two_groups_state();
    denied.windows[1].group_denied = true;
    check(denied, &[refused], &[3]);
}

#[test]
fn a_workspace_counts_each_group_as_one_window() {
    let (config, _) = load_with(
        r#"
        local ws = hl.get_active_workspace()
        assert(ws.windows == 3, ws.windows)
        assert(#ws:get_windows() == 4)
        assert(not ws.is_empty)
        "#,
        two_groups_state(),
    );
    assert_errors(&config, &[]);
}
