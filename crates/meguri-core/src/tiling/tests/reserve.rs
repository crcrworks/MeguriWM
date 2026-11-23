//! Reservations ([`Tiling::set_reserved`]) and the work area they leave.

use super::*;

fn on_top(monitor: Monitor, top: f64) -> ReservedMap {
    let mut map = ReservedMap::default();
    map.reserve(
        monitor,
        MonitorReserve {
            visible: Insets::new(top, 0.0, 0.0, 0.0),
            ..Default::default()
        },
    );
    map
}

#[test]
fn tiles_are_laid_out_below_what_is_reserved() {
    let mut world = world();
    let mut t = started(&mut world);
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
    assert!(t.set_reserved(&world, on_top(main(), 40.0)));
    let below = Rect::new(0.0, 70.0, 1000.0, 560.0);
    assert_eq!(frame_of(&mut t, &world, 1), Some(below));
    let area = t.work_area(&world, main()).unwrap();
    assert_eq!(area.rect, below);
    assert_eq!(area.os_reserved, Insets::new(30.0, 0.0, 0.0, 0.0));
    assert_eq!(area.ipc_reserved, Insets::new(70.0, 0.0, 0.0, 0.0));
    assert!(!area.clamped);
    // The same again changes nothing.
    assert!(!t.set_reserved(&world, on_top(main(), 40.0)));
    // Anchored to the bounds, under the menu bar: the same area.
    let mut bounds = ReservedMap::default();
    bounds.reserve_global(MonitorReserve {
        bounds: Insets::new(70.0, 0.0, 0.0, 0.0),
        ..Default::default()
    });
    assert!(!t.set_reserved(&world, bounds));
    assert!(t.set_reserved(&world, ReservedMap::default()));
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
}

#[test]
fn reservations_outlive_a_reload_of_the_config() {
    let mut world = world();
    let mut t = started(&mut world);
    t.set_reserved(&world, on_top(main(), 40.0));
    reconfigure(&mut t, |c| c.gaps = Gaps::even(5.0, 10.0));
    assert_eq!(t.reserved(), &on_top(main(), 40.0));
    assert_eq!(
        frame_of(&mut t, &world, 1),
        Some(Rect::new(10.0, 80.0, 980.0, 540.0))
    );
}

#[test]
fn a_reservation_of_a_display_not_connected_changes_nothing_yet() {
    let mut world = world();
    let mut t = started(&mut world);
    assert!(!t.set_reserved(&world, on_top(Monitor::named("ELSEWHERE"), 40.0)));
    assert_eq!(frame_of(&mut t, &world, 1), Some(VISIBLE));
    assert!(t.work_area(&world, Monitor::named("ELSEWHERE")).is_none());
}

#[test]
fn too_much_reserved_leaves_the_smallest_area() {
    let mut world = world();
    let mut t = started(&mut world);
    assert!(t.set_reserved(&world, on_top(main(), 590.0)));
    let area = t.work_area(&world, main()).unwrap();
    assert!(area.clamped);
    assert_eq!(area.rect, Rect::new(0.0, 510.0, 1000.0, MIN_HEIGHT));
    assert_eq!(frame_of(&mut t, &world, 1), Some(area.rect));
}

#[test]
fn the_area_of_the_settings_takes_the_place_of_reservations() {
    let mut world = world();
    let area = Rect::new(100.0, 100.0, 400.0, 300.0);
    let mut t = tiling_with(Settings {
        border: 0.0,
        area: Some(area),
    });
    open(&mut world, 1, 10, STANDARD);
    t.update(&world);
    assert!(!t.set_reserved(&world, on_top(main(), 40.0)));
    assert_eq!(frame_of(&mut t, &world, 1), Some(area));
    assert_eq!(t.work_area(&world, main()).unwrap().rect, area);
}

#[test]
fn a_floating_window_moves_to_the_edge_of_the_work_area() {
    let mut world = world();
    let mut t = started(&mut world);
    float_at(&mut t, &mut world, 1, FLOAT);
    t.set_reserved(&world, on_top(main(), 100.0));
    assert_eq!(
        t.command(&world, Command::Move(Direction::Up), Some(WindowId(1))),
        Effect::Relayout
    );
    assert_eq!(
        frame_of(&mut t, &world, 1),
        Some(Rect::new(600.0, 130.0, 300.0, 200.0))
    );
}

#[test]
fn a_floating_window_grows_only_within_the_work_area() {
    let mut world = world();
    let mut t = started(&mut world);
    float_at(&mut t, &mut world, 1, FLOAT);
    let mut map = ReservedMap::default();
    map.reserve(
        main(),
        MonitorReserve {
            visible: Insets::new(0.0, 0.0, 100.0, 0.0),
            ..Default::default()
        },
    );
    t.set_reserved(&world, map);
    t.command(&world, Command::Resize { x: 0, y: 500 }, Some(WindowId(1)));
    assert_eq!(
        frame_of(&mut t, &world, 1),
        Some(Rect::new(600.0, 30.0, 300.0, 500.0))
    );
}

#[test]
fn a_floating_window_moved_to_another_display_lands_in_its_work_area() {
    let (mut t, mut world) = two_displays();
    open_at(&mut world, 3, FLOAT);
    t.update(&world);
    float_at(&mut t, &mut world, 3, Rect::new(100.0, 30.0, 300.0, 200.0));
    t.set_reserved(&world, on_top(lower(), 100.0));
    let to_lower = Command::MoveToMonitor {
        to: MonitorRef::Direction(Direction::Down),
        follow: false,
    };
    t.command(&world, to_lower, Some(WindowId(3)));
    assert_eq!(on(&t, 3), Some(2));
    assert_eq!(
        frame_of(&mut t, &world, 3),
        Some(Rect::new(100.0, 760.0, 300.0, 200.0))
    );
}

#[test]
fn a_tile_floated_is_kept_in_the_work_area() {
    let mut world = world();
    let mut t = started(&mut world);
    t.set_reserved(&world, on_top(main(), 100.0));
    settle(&mut t, &mut world);
    t.command(&world, Command::Float(Toggle::On), Some(WindowId(1)));
    let frame = frame_of(&mut t, &world, 1).unwrap();
    let area = t.work_area(&world, main()).unwrap().rect;
    assert!(frame.origin.y >= area.origin.y, "{frame}");
    assert!(frame.max_y() <= area.max_y(), "{frame}");
}
