use super::*;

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
}

impl Host for Recorder {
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
        "border_color of hl.window_rule",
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
        hl.on("window.open", function() end)
        assert(hl.on("nope", function() end) == nil)
        "#,
    );
    assert_eq!(config.errors().len(), 1, "{:?}", config.errors());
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
        fullscreen: false,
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
            },
            WorkspaceInfo {
                workspace: two,
                monitor: b,
                last_window: None,
            },
            WorkspaceInfo {
                workspace: scratch,
                monitor: a,
                last_window: None,
            },
        ],
        monitors: vec![
            MonitorInfo {
                display: display(1, a, "Built-in", 0.0),
                shown: Some(1),
                special: Some(Special::named("scratch")),
                numbers: vec![1, 3, 4],
            },
            MonitorInfo {
                display: display(2, b, "DELL U2720Q", 1000.0),
                shown: Some(2),
                special: None,
                numbers: vec![2],
            },
        ],
        focused_window: Some(WindowId(2)),
        focused_monitor: Some(a),
        focus_order: [2, 1, 3, 4].map(WindowId).to_vec(),
        workspace_history: vec![(two, b), (one, a)],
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
    config.monitor_focused(Monitor::named("BBBB-2"));
    config
        .eval(r#"assert(focused == hl.get_active_monitor() and focused.name == "DELL U2720Q")"#)
        .unwrap();
}
