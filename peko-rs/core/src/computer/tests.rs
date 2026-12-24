//! The desk against a fake computer (ADR-123 §5): frame mapping, the
//! focus guard, the owner's hand, one run at a time, and keeping awake.

#![allow(clippy::many_single_char_names)]

use std::sync::Arc;

use super::fake::FakePlatform;
use super::*;

fn caller(run: &str) -> Caller {
    Caller {
        principal_id: "p1".into(),
        peko: "mochi".into(),
        session_id: Some(format!("s-{run}")),
        run_id: run.into(),
    }
}

fn desk() -> (Arc<FakePlatform>, Arc<ComputerDesk>) {
    let fake = FakePlatform::new();
    let desk = ComputerDesk::with_platform(Arc::new(Arc::clone(&fake)));
    (fake, desk)
}

fn shot(desk: &ComputerDesk, who: &Caller, req: ShotRequest) -> Shot {
    match desk.screenshot(who, &req).unwrap() {
        Outcome::Done(shot) => shot,
        Outcome::Refused(r) => panic!("screenshot refused: {r:?}"),
    }
}

fn act(desk: &ComputerDesk, who: &Caller, input: Input) -> Outcome<Acted> {
    desk.act(who, &input).unwrap()
}

fn refused(outcome: Outcome<Acted>) -> Refusal {
    match outcome {
        Outcome::Refused(r) => r,
        Outcome::Done(a) => panic!("expected a refusal, got {}", a.done),
    }
}

fn presses(fake: &FakePlatform) -> Vec<(f64, f64)> {
    fake.posted()
        .into_iter()
        .filter_map(|e| match e {
            InputEvent::Press {
                x, y, down: true, ..
            } => Some((x, y)),
            _ => None,
        })
        .collect()
}

fn click(frame: u64, x: f64, y: f64, window: u64) -> Input {
    Input::Click {
        frame,
        x,
        y,
        button: Button::Left,
        count: 1,
        window,
    }
}

#[test]
fn a_screen_frame_maps_picture_pixels_back_to_points() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    // 1440×900 points at scale 2 is 2880×1800 pixels; the model gets at
    // most 1568 pixels on the long edge.
    let (w, h) = s.frame.picture;
    assert!(w <= picture::MAX_EDGE && h <= picture::MAX_EDGE);
    assert_eq!(&s.jpeg[..2], &[0xFF, 0xD8]);
    // The middle of Peko's window (100,50 800×600) in picture pixels.
    let sx = f64::from(w) / 1440.0;
    let (px, py) = ((500.0 * sx).floor(), (350.0 * sx).floor());
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, px, py, 1)),
        Outcome::Done(_)
    ));
    let (x, y) = presses(&fake)[0];
    assert!(
        (x - 500.0).abs() < 1.5 && (y - 350.0).abs() < 1.5,
        "{x},{y}"
    );
}

#[test]
fn a_window_frame_follows_the_window_when_it_moves() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(
        &desk,
        &me,
        ShotRequest {
            window: Some(1),
            ..ShotRequest::default()
        },
    );
    assert_eq!(s.frame.target, Target::Window(1));
    // 800×600 points at scale 2: 1600×1200 pixels, fitted to 1.2 MP.
    let (w, _) = s.frame.picture;
    let k = f64::from(w) / 800.0;
    fake.window_mut(1, |w| w.bounds = Rect::new(400.0, 200.0, 800.0, 600.0));
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 10.0 * k, 20.0 * k, 1)),
        Outcome::Done(_)
    ));
    let (x, y) = presses(&fake)[0];
    assert!(
        (x - 410.0).abs() < 1.5 && (y - 220.0).abs() < 1.5,
        "{x},{y}"
    );

    // A window that changed size needs a new screenshot; nothing is sent.
    fake.window_mut(1, |w| w.bounds.width = 700.0);
    let before = fake.posted().len();
    let r = refused(act(&desk, &me, click(s.frame.id, 5.0, 5.0, 1)));
    assert_eq!(r.status(), "stale");
    assert!(r.message().contains("new screenshot"));
    assert_eq!(fake.posted().len(), before);
}

#[test]
fn a_region_zooms_into_an_earlier_frame() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let full = shot(&desk, &me, ShotRequest::default());
    let (w, _) = full.frame.picture;
    let k = f64::from(w) / 1440.0;
    // Zoom on the 100×100 points at (600, 400).
    let zoom = shot(
        &desk,
        &me,
        ShotRequest {
            region: Some((full.frame.id, 600.0 * k, 400.0 * k, 100.0 * k, 100.0 * k)),
            ..ShotRequest::default()
        },
    );
    assert!((zoom.frame.area.x - 600.0).abs() < 1.0);
    assert!((zoom.frame.area.width - 100.0).abs() < 1.5);
    // Shown at full resolution: 200×200 pixels for 100 points at scale 2.
    assert!(zoom.frame.picture.0 >= 198);
    let (zw, _) = zoom.frame.picture;
    let zk = f64::from(zw) / zoom.frame.area.width;
    assert!(matches!(
        act(&desk, &me, click(zoom.frame.id, 50.0 * zk, 50.0 * zk, 1)),
        Outcome::Done(_)
    ));
    let (x, y) = presses(&fake)[0];
    assert!(
        (x - 650.0).abs() < 1.5 && (y - 450.0).abs() < 1.5,
        "{x},{y}"
    );
}

#[test]
fn frames_are_kept_for_the_runs_last_eight_screenshots() {
    let (_fake, desk) = desk();
    let me = caller("r1");
    let first = shot(&desk, &me, ShotRequest::default());
    for _ in 0..KEPT_FRAMES {
        shot(&desk, &me, ShotRequest::default());
    }
    let r = refused(act(&desk, &me, click(first.frame.id, 1.0, 1.0, 1)));
    assert!(r.message().contains("no frame"));
    // Another run has no frames of this one.
    let other = caller("r2");
    let last = shot(&desk, &me, ShotRequest::default());
    let r = refused(act(&desk, &other, click(last.frame.id, 1.0, 1.0, 1)));
    assert_eq!(r.status(), "stale");
}

#[test]
fn a_point_outside_the_picture_sends_nothing() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    let (w, _) = s.frame.picture;
    let r = refused(act(
        &desk,
        &me,
        click(s.frame.id, f64::from(w) + 5.0, 1.0, 1),
    ));
    assert!(r.message().contains("outside frame"));
    assert!(fake.posted().is_empty());
}

#[test]
fn the_focus_guard_brings_the_window_forward_first() {
    let (fake, desk) = desk();
    let me = caller("r1");
    fake.bring_front(2);
    let r = act(
        &desk,
        &me,
        Input::Type {
            text: "hello".into(),
            secret: None,
            window: 1,
        },
    );
    assert!(matches!(r, Outcome::Done(_)));
    assert_eq!(fake.state().raised, vec![1]);
    assert_eq!(fake.posted(), vec![InputEvent::Text("hello".into())]);
}

#[test]
fn the_focus_guard_sends_nothing_when_another_app_stays_in_front() {
    let (fake, desk) = desk();
    let me = caller("r1");
    fake.state().raise_works = false;
    fake.bring_front(2);
    let r = refused(act(
        &desk,
        &me,
        Input::Type {
            text: "secret plans".into(),
            secret: None,
            window: 1,
        },
    ));
    assert_eq!(r.status(), "not_in_front");
    assert!(
        r.message().contains("Finder is in front"),
        "{}",
        r.message()
    );
    assert!(r.message().contains("nothing was sent"));
    assert!(fake.posted().is_empty());
}

#[test]
fn the_focus_guard_is_checked_between_pieces_of_text() {
    let (fake, desk) = desk();
    let me = caller("r1");
    fake.state().raise_works = false;
    // Finder comes in front after the first piece is typed.
    let f = Arc::clone(&fake);
    fake.state().after_post = Some(Arc::new(move |_| f.bring_front(2)));
    let text = "a".repeat(TEXT_PIECE * 3);
    let r = refused(act(
        &desk,
        &me,
        Input::Type {
            text,
            secret: None,
            window: 1,
        },
    ));
    assert_eq!(r.status(), "not_in_front");
    assert!(r.message().contains("1 of 3 pieces"), "{}", r.message());
    assert_eq!(fake.posted().len(), 1);
}

#[test]
fn a_click_on_a_point_another_app_covers_is_refused() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    let k = f64::from(s.frame.picture.0) / 1440.0;
    // Finder (300,300 600×400) is behind Peko; put it in front, then click
    // where they overlap with Peko named.
    fake.bring_front(2);
    fake.state().raise_works = false;
    let r = refused(act(&desk, &me, click(s.frame.id, 500.0 * k, 400.0 * k, 1)));
    assert_eq!(r.status(), "not_in_front");
    // Peko in front again: the overlap is Peko's.
    fake.bring_front(1);
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 500.0 * k, 400.0 * k, 1)),
        Outcome::Done(_)
    ));
    // A point outside every window of Peko (over Finder only) is refused.
    let r = refused(act(&desk, &me, click(s.frame.id, 880.0 * k, 680.0 * k, 1)));
    assert!(r.message().contains("Finder covers"), "{}", r.message());
}

#[test]
fn a_frame_of_one_window_cannot_steer_input_to_another() {
    let (_fake, desk) = desk();
    let me = caller("r1");
    let s = shot(
        &desk,
        &me,
        ShotRequest {
            window: Some(2),
            ..ShotRequest::default()
        },
    );
    let r = refused(act(&desk, &me, click(s.frame.id, 1.0, 1.0, 1)));
    assert!(r.message().contains("shows window 2"));
}

#[test]
fn the_owners_hand_pauses_the_run_and_continue_lifts_it() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    fake.owner_presses_escape();
    let pause = desk.paused().expect("paused");
    assert_eq!(pause.session_id.as_deref(), Some("s-r1"));
    let r = refused(act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)));
    assert_eq!(r, Refusal::Paused);
    assert!(r.message().contains("You are told when you may continue"));
    assert!(r.message().contains("by `ref` still work"));
    // Looking still works while paused.
    shot(&desk, &me, ShotRequest::default());
    // Every run is held while the owner has the computer.
    let other = caller("r2");
    let o = shot(&desk, &other, ShotRequest::default());
    assert_eq!(
        refused(act(&desk, &other, click(o.frame.id, 1.0, 1.0, 1))),
        Refusal::Paused
    );
    assert_eq!(desk.state_view()["paused"]["peko"], "mochi");
    // Let it continue.
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    assert!(rt.block_on(desk.resume()).is_some());
    assert!(desk.paused().is_none());
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
}

#[test]
fn an_owner_message_in_the_paused_session_lifts_the_pause() {
    let (fake, desk) = desk();
    let me = caller("r1");
    shot(&desk, &me, ShotRequest::default());
    fake.owner_presses_escape();
    desk.owner_spoke("s-other");
    assert!(desk.paused().is_some());
    desk.owner_spoke("s-r1");
    assert!(desk.paused().is_none());
}

#[test]
fn the_owners_hand_stops_a_long_action_between_events() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let f = Arc::clone(&fake);
    fake.state().after_post = Some(Arc::new(move |n| {
        if n == 1 {
            f.owner_presses_escape();
        }
    }));
    let r = refused(act(
        &desk,
        &me,
        Input::Type {
            text: "b".repeat(TEXT_PIECE * 4),
            secret: None,
            window: 1,
        },
    ));
    assert_eq!(r, Refusal::Paused);
    assert_eq!(fake.posted().len(), 1);
}

#[test]
fn a_drag_cut_short_never_leaves_the_button_down() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    let f = Arc::clone(&fake);
    fake.state().after_post = Some(Arc::new(move |n| {
        if n == 3 {
            f.owner_presses_escape();
        }
    }));
    let r = refused(act(
        &desk,
        &me,
        Input::Drag {
            frame: s.frame.id,
            from: (300.0, 200.0),
            to: (500.0, 300.0),
            window: 1,
        },
    ));
    assert_eq!(r, Refusal::Paused);
    let last = fake.posted().last().cloned().unwrap();
    assert!(
        matches!(last, InputEvent::Press { down: false, .. }),
        "{last:?}"
    );
}

#[test]
fn the_owner_idle_does_not_pause_anything() {
    let (fake, desk) = desk();
    fake.owner_presses_escape();
    assert!(desk.paused().is_none());
}

#[test]
fn one_run_has_the_screen_at_a_time() {
    let (_fake, desk) = desk();
    let a = caller("r1");
    let b = Caller {
        principal_id: "p2".into(),
        peko: "taro".into(),
        ..caller("r2")
    };
    let sa = shot(&desk, &a, ShotRequest::default());
    assert!(matches!(
        act(&desk, &a, click(sa.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    // The other peko may look, but not act.
    let sb = shot(&desk, &b, ShotRequest::default());
    let r = refused(act(&desk, &b, click(sb.frame.id, 500.0, 300.0, 1)));
    assert_eq!(r, Refusal::Busy("mochi".into()));
    // The holder keeps going.
    assert!(matches!(
        act(&desk, &a, click(sa.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
}

#[test]
fn stop_refuses_the_run_from_then_on() {
    let (_fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    let stopped = desk.stop().expect("a run to stop");
    assert_eq!(stopped.run_id, "r1");
    assert_eq!(
        refused(act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1))),
        Refusal::Stopped
    );
    assert!(desk.stop().is_none());
    // Another run may use the computer.
    let other = caller("r2");
    let o = shot(&desk, &other, ShotRequest::default());
    assert!(matches!(
        act(&desk, &other, click(o.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
}

#[test]
fn a_locked_screen_stops_everything() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    fake.state().obstruction = Some("The screen is locked.".into());
    let r = refused(act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)));
    assert_eq!(r.status(), "blocked");
    assert!(matches!(
        desk.screenshot(&me, &ShotRequest::default()).unwrap(),
        Outcome::Refused(Refusal::Blocked(_))
    ));
    assert!(fake.posted().is_empty());
}

#[test]
fn a_secret_is_never_typed_into_a_secure_prompt_and_is_scrubbed_from_titles() {
    let (fake, desk) = desk();
    let me = caller("r1");
    fake.state().secure_input = true;
    let r = refused(act(
        &desk,
        &me,
        Input::Type {
            text: "hunter2-hunter2".into(),
            secret: Some("PASS".into()),
            window: 1,
        },
    ));
    assert_eq!(r.status(), "blocked");
    assert!(fake.posted().is_empty());
    fake.state().secure_input = false;
    assert!(matches!(
        act(
            &desk,
            &me,
            Input::Type {
                text: "hunter2-hunter2".into(),
                secret: Some("PASS".into()),
                window: 1,
            },
        ),
        Outcome::Done(_)
    ));
    fake.window_mut(1, |w| w.title = "Signed in with hunter2-hunter2".into());
    let Outcome::Done(list) = desk.windows(&me, None).unwrap() else {
        panic!("windows refused")
    };
    assert_eq!(list[0].title, "Signed in with [secret:PASS]");
    assert_eq!(desk.secrets_typed("p1"), vec!["PASS".to_string()]);
}

#[test]
fn the_indicator_is_never_listed() {
    let (fake, desk) = desk();
    fake.state().windows.insert(
        0,
        WindowInfo {
            id: 9,
            pid: 300,
            app: "Peko".into(),
            title: INDICATOR_TITLE.into(),
            bounds: Rect::new(0.0, 0.0, 300.0, 40.0),
            minimized: false,
        },
    );
    let Outcome::Done(list) = desk.windows(&caller("r1"), None).unwrap() else {
        panic!("windows refused")
    };
    assert!(list.iter().all(|w| w.id != 9));
    let Outcome::Done(by_pid) = desk.windows(&caller("r1"), Some("200")).unwrap() else {
        panic!("windows refused")
    };
    assert_eq!(by_pid.len(), 1);
    assert_eq!(by_pid[0].app, "Finder");
}

#[test]
fn the_display_is_kept_awake_while_in_use() {
    let (fake, desk) = desk();
    assert!(!desk.keeping_awake());
    shot(&desk, &caller("r1"), ShotRequest::default());
    assert!(desk.keeping_awake());
    assert_eq!(fake.state().awake_holds, 1);
    desk.tidy();
    assert!(
        desk.keeping_awake(),
        "kept for a minute after the last action"
    );
    desk.state().last_action = std::time::Instant::now().checked_sub(AWAKE_LINGER * 2);
    desk.tidy();
    assert!(!desk.keeping_awake());
    assert_eq!(fake.state().awake_holds, 0);
}

#[test]
fn text_goes_in_pieces_that_never_split_a_character() {
    let text = format!("{}\nline two\tend", "😀".repeat(15));
    let events = pieces(&text);
    for e in &events {
        if let InputEvent::Text(t) = e {
            assert!(t.encode_utf16().count() <= TEXT_PIECE);
        }
    }
    let joined: String = events
        .iter()
        .map(|e| match e {
            InputEvent::Text(t) => t.clone(),
            InputEvent::Chord(c) if c.key == Key::Enter => "\n".into(),
            InputEvent::Chord(c) if c.key == Key::Tab => "\t".into(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(joined, text);
}

#[test]
fn the_state_shows_who_uses_the_screen_without_the_text() {
    let (_fake, desk) = desk();
    let me = caller("r1");
    act(
        &desk,
        &me,
        Input::Type {
            text: "my diary".into(),
            secret: None,
            window: 1,
        },
    );
    let view = desk.state_view();
    assert_eq!(view["using"]["peko"], "mochi");
    let action = view["using"]["action"].as_str().unwrap();
    assert_eq!(action, "typing 8 characters in Peko");
    assert!(!view.to_string().contains("diary"));
}

#[test]
fn turned_off_in_config_means_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime.toml");
    assert!(enabled_in(&path));
    std::fs::write(&path, "[computer]\nenabled = false\n").unwrap();
    assert!(!enabled_in(&path));
    std::fs::write(&path, "[computer]\nenabled = true\n").unwrap();
    assert!(enabled_in(&path));
}

#[test]
fn a_run_that_ended_lets_go_of_the_screen() {
    let (fake, desk) = desk();
    let first = caller("r1");
    let next = caller("r2");
    let s1 = shot(&desk, &first, ShotRequest::default());
    assert!(matches!(
        act(&desk, &first, click(s1.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    // The hand is asked for before the frame.
    assert_eq!(
        refused(act(&desk, &next, click(99, 500.0, 300.0, 1))),
        Refusal::Busy("another of your runs".into())
    );
    desk.run_ended("r1");
    // The owner's hand pauses nothing of a run that is over, and the
    // indicator goes away.
    fake.owner_presses_escape();
    assert!(desk.paused().is_none());
    assert!(desk.state_view()["using"].is_null());
    let s2 = shot(&desk, &next, ShotRequest::default());
    // The next run has the screen at once, and the owner's hand pauses it.
    assert!(matches!(
        act(&desk, &next, click(s2.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    fake.owner_presses_escape();
    assert_eq!(desk.paused().unwrap().run_id, "r2");
    // Another run's end changes nothing.
    desk.run_ended("r1");
    assert!(desk.paused().is_some());
}

#[test]
fn a_pause_outlives_the_run_it_paused() {
    let (fake, desk) = desk();
    let me = caller("r1");
    let s = shot(&desk, &me, ShotRequest::default());
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 500.0, 300.0, 1)),
        Outcome::Done(_)
    ));
    fake.owner_presses_escape();
    // Told it is paused, the run ends its turn; the pause waits for the
    // owner, and the indicator still shows it.
    desk.run_ended("r1");
    assert!(desk.paused().is_some());
    assert_eq!(desk.state_view()["paused"]["peko"], "mochi");
    desk.owner_spoke("s-r1");
    assert!(desk.paused().is_none());
}

#[test]
fn a_point_off_the_screen_sends_nothing() {
    let (fake, desk) = desk();
    let me = caller("r1");
    // Peko's window (800×600) hangs 360 points past the right edge.
    fake.window_mut(1, |w| w.bounds = Rect::new(1000.0, 50.0, 800.0, 600.0));
    fake.bring_front(1);
    let s = shot(
        &desk,
        &me,
        ShotRequest {
            window: Some(1),
            ..ShotRequest::default()
        },
    );
    let k = f64::from(s.frame.picture.0) / 800.0;
    let r = refused(act(&desk, &me, click(s.frame.id, 600.0 * k, 100.0 * k, 1)));
    assert_eq!(r.status(), "not_in_front");
    assert!(r.message().contains("off the screen"), "{}", r.message());
    let r = refused(act(
        &desk,
        &me,
        Input::Drag {
            frame: s.frame.id,
            from: (100.0 * k, 10.0 * k),
            to: (700.0 * k, 10.0 * k),
            window: 1,
        },
    ));
    assert!(r.message().contains("off the screen"), "{}", r.message());
    let r = refused(act(
        &desk,
        &me,
        Input::Move {
            frame: s.frame.id,
            x: 600.0 * k,
            y: 100.0 * k,
        },
    ));
    assert!(r.message().contains("off the screen"), "{}", r.message());
    assert!(fake.posted().is_empty(), "{:?}", fake.posted());
    // The part on the screen still works.
    assert!(matches!(
        act(&desk, &me, click(s.frame.id, 100.0 * k, 100.0 * k, 1)),
        Outcome::Done(_)
    ));
}

#[test]
fn the_result_names_the_window_as_the_input_left_it() {
    let (fake, desk) = desk();
    let me = caller("r1");
    fake.window_mut(1, |w| w.title = "*c6.txt - Notepad".into());
    let f = Arc::clone(&fake);
    fake.state().after_post = Some(Arc::new(move |_| {
        f.window_mut(1, |w| w.title = "c6.txt - Notepad".into());
    }));
    let save = Input::Key {
        chord: keys::parse("ctrl+s", false).unwrap(),
        window: 1,
    };
    let Outcome::Done(acted) = act(&desk, &me, save) else {
        panic!("ctrl+s refused")
    };
    assert_eq!(acted.window.unwrap().title, "c6.txt - Notepad");

    // A window the input closed is said to be gone.
    let f = Arc::clone(&fake);
    fake.state().after_post = Some(Arc::new(move |_| {
        f.state().windows.retain(|w| w.id != 1);
    }));
    let close = Input::Key {
        chord: keys::parse("ctrl+w", false).unwrap(),
        window: 1,
    };
    let Outcome::Done(acted) = act(&desk, &me, close) else {
        panic!("ctrl+w refused")
    };
    assert!(acted.window.is_none());
    assert!(
        acted.done.contains("window 1 is gone now"),
        "{}",
        acted.done
    );
}

// ─── Controls (ADR-135) ────────────────────────────────────────────────

use super::controls::Abilities;
use super::fake::FakeControl;

/// Finder's window (2, behind Peko's) gets a form: a name field, a
/// password field, a Save button that shows "Saved", a checkbox, a canvas
/// with no action, and a field that ignores what is put in it.
fn form(fake: &FakePlatform) {
    let press = Abilities {
        press: true,
        ..Abilities::default()
    };
    let value = Abilities {
        set_value: true,
        ..Abilities::default()
    };
    let mut name = FakeControl::new(21, 2, Role::Field, "Name");
    name.abilities = Abilities {
        set_value: true,
        confirm: true,
        ..Abilities::default()
    };
    let mut pw = FakeControl::new(22, 2, Role::Field, "Password");
    pw.password = true;
    pw.abilities = value;
    let mut save = FakeControl::new(23, 2, Role::Button, "Save");
    save.abilities = press;
    save.shows = Some("Saved".into());
    let mut paid = FakeControl::new(24, 2, Role::Checkbox, "Paid");
    paid.abilities = press;
    paid.checked = Some(false);
    let canvas = FakeControl::new(25, 2, Role::Button, "Canvas");
    let mut stubborn = FakeControl::new(26, 2, Role::Field, "Stubborn");
    stubborn.abilities = value;
    stubborn.ignores_values = true;
    stubborn.value = Some("old".into());
    let mut noop = FakeControl::new(27, 2, Role::Button, "Nothing");
    noop.abilities = press;
    for c in [name, pw, save, paid, canvas, stubborn, noop] {
        fake.add_control(c);
    }
}

fn read(desk: &ComputerDesk, who: &Caller, window: u64) -> Reading {
    match desk.read(who, window).unwrap() {
        Outcome::Done(r) => {
            desk.saw(who, &r, &controls::Given::UpTo(usize::MAX));
            r
        }
        Outcome::Refused(r) => panic!("read refused: {r:?}"),
    }
}

fn number(text: &str, label: &str) -> u64 {
    let line = text
        .lines()
        .find(|l| l.starts_with('[') && l.contains(&format!("\"{label}\"")))
        .unwrap_or_else(|| panic!("no control {label:?} in:\n{text}"));
    line[1..line.find(']').unwrap()].parse().unwrap()
}

fn control(
    desk: &ComputerDesk,
    who: &Caller,
    window: u64,
    n: u64,
    verb: ControlVerb,
) -> Outcome<Acted> {
    desk.act_control(
        who,
        &ControlInput {
            window,
            reference: n,
            verb,
        },
    )
    .unwrap()
}

fn typing(text: &str) -> ControlVerb {
    ControlVerb::Type {
        text: text.into(),
        secret: None,
        submit: false,
    }
}

fn done(outcome: Outcome<Acted>) -> Acted {
    match outcome {
        Outcome::Done(a) => a,
        Outcome::Refused(r) => panic!("refused: {r:?}"),
    }
}

#[test]
fn a_window_is_read_and_its_controls_used_without_the_screen() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    assert!(r.complete);
    assert!(r.text.contains("field \"Name\" = (empty)"), "{}", r.text);
    assert!(
        r.text.contains("checkbox \"Paid\" (not checked)"),
        "{}",
        r.text
    );

    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Name"),
        typing("Ada"),
    ));
    assert_eq!(
        (a.effect, a.route, a.screen),
        (Effect::Confirmed, Route::Control, ScreenUse::Background)
    );
    assert!(a.reading.unwrap().text.contains("\"Name\" = \"Ada\""));
    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Save"),
        ControlVerb::Click,
    ));
    assert_eq!(a.effect, Effect::Confirmed);
    assert!(a.reading.unwrap().text.contains("Saved"));
    // Finder's window stayed behind Peko's: nothing was brought forward,
    // and no event went through the screen.
    assert!(fake.state().raised.is_empty());
    assert!(fake.posted().is_empty());
    assert_eq!(fake.front().unwrap().window, Some(1));
}

/// ADR-138: an action's result says only what changed since the run last
/// saw the window; a batch's, since before its first step.
#[test]
fn an_action_returns_only_what_changed_since_the_run_last_saw_the_window() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    assert_eq!(r.changed, None, "a read is always the whole window");
    let name = number(&r.text, "Name");
    let a = done(control(&desk, &me, 2, name, typing("Ada")));
    let reading = a.reading.unwrap();
    let changed = reading
        .changed
        .clone()
        .expect("a small change is said alone");
    assert_eq!(changed, format!("~ [{name}] field \"Name\" = \"Ada\""));
    assert!(
        reading.text.contains("\"Paid\""),
        "the whole window is still kept"
    );
    desk.saw(&me, &reading, &controls::Given::UpTo(usize::MAX));

    // The same action again changes nothing.
    let a = done(control(&desk, &me, 2, name, typing("Ada")));
    assert_eq!(a.reading.unwrap().changed.as_deref(), Some(""));

    // A look at part of the window leaves out what else changed, so that is
    // still told later.
    let grace = done(control(&desk, &me, 2, name, typing("Grace")));
    desk.saw(
        &me,
        &grace.reading.unwrap(),
        &controls::Given::Parts(vec![]),
    );
    let a = done(control(&desk, &me, 2, name, typing("Grace")));
    let changed = a.reading.unwrap().changed.unwrap();
    assert_eq!(changed, format!("~ [{name}] field \"Name\" = \"Grace\""));
    done(control(&desk, &me, 2, name, typing("Ada")));

    // A batch says what changed since before its first step: both steps.
    let save = number(&r.text, "Save");
    let paid = number(&r.text, "Paid");
    let batch = match desk
        .act_controls(
            &me,
            2,
            &[(paid, ControlVerb::Click), (save, ControlVerb::Click)],
        )
        .unwrap()
    {
        Outcome::Done(b) => b,
        Outcome::Refused(r) => panic!("{r:?}"),
    };
    let changed = batch.reading.unwrap().changed.unwrap();
    assert!(
        changed.contains(&format!("~ [{paid}] checkbox \"Paid\" (checked)")),
        "{changed}"
    );
    assert!(changed.contains("+ Saved"), "{changed}");

    // Another run has seen nothing yet: its first look is the whole window.
    let other = caller("r2");
    let r2 = read(&desk, &other, 2);
    assert_eq!(r2.changed, None);

    // Calls that name no run may each be another caller's.
    let (fake, desk) = self::desk();
    form(&fake);
    let nobody = caller("");
    let r = read(&desk, &nobody, 2);
    let name = number(&r.text, "Name");
    let a = done(control(&desk, &nobody, 2, name, typing("Bo")));
    assert_eq!(a.reading.unwrap().changed, None);
}

#[test]
fn the_owners_input_pauses_the_screen_but_not_the_controls() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    assert!(matches!(desk.windows(&me, None).unwrap(), Outcome::Done(_)));
    let r = read(&desk, &me, 2);
    fake.owner_presses_escape();
    assert!(
        desk.paused().is_none(),
        "listing and reading take no screen"
    );
    let paid = number(&r.text, "Paid");
    let a = done(control(&desk, &me, 2, paid, ControlVerb::Click));
    assert_eq!(a.effect, Effect::Confirmed);
    assert!(a.reading.unwrap().text.contains("(checked)"));
    fake.owner_presses_escape();
    assert!(desk.paused().is_none());
    // The strip shows the peko working in the background.
    let view = desk.state_view();
    assert_eq!(view["using"]["background"], true, "{view}");

    // Taking the screen is still paused by the owner's hand.
    let s = shot(&desk, &me, ShotRequest::default());
    fake.owner_presses_escape();
    assert_eq!(
        refused(act(&desk, &me, click(s.frame.id, 10.0, 10.0, 1))),
        Refusal::Paused
    );
    // A pause leaves the controls alone.
    let a = done(control(&desk, &me, 2, paid, ControlVerb::Click));
    assert!(a.reading.unwrap().text.contains("(not checked)"));
}

#[test]
fn what_did_not_take_effect_is_said() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Stubborn"),
        typing("new"),
    ));
    assert_eq!(a.effect, Effect::Unchanged);
    assert!(
        a.done.contains("nothing in the window changed"),
        "{}",
        a.done
    );
    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Nothing"),
        ControlVerb::Click,
    ));
    assert_eq!(a.effect, Effect::Unchanged);
    // A control with no action of its own needs the screen; nothing is
    // sent, and the peko is told what to do instead.
    let canvas = number(&r.text, "Canvas");
    let refusal = refused(control(&desk, &me, 2, canvas, ControlVerb::Click));
    assert_eq!(refusal.status(), "needs_screen");
    assert!(refusal.message().contains("screenshot"));
    // Submitting a field that has no submit of its own is refused before
    // the text is put in.
    let save = number(&r.text, "Save");
    let before = fake.acted().len();
    let refusal = refused(control(
        &desk,
        &me,
        2,
        save,
        ControlVerb::Type {
            text: "x".into(),
            secret: None,
            submit: true,
        },
    ));
    assert_eq!(refusal.status(), "needs_screen");
    assert_eq!(fake.acted().len(), before);
}

#[test]
fn a_secret_put_in_a_password_field_is_never_read_back() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Password"),
        ControlVerb::Type {
            text: "correct-horse-battery".into(),
            secret: Some("SHOP".into()),
            submit: false,
        },
    ));
    assert_eq!(a.effect, Effect::Sent);
    assert!(a.done.contains("secret SHOP"));
    let text = a.reading.unwrap().text;
    assert!(text.contains("\"Password\" = (filled)"), "{text}");
    assert!(!text.contains("correct-horse"));
    // Shown anywhere else later, it is replaced by its name.
    let name = number(&r.text, "Name");
    let a = done(control(
        &desk,
        &me,
        2,
        name,
        typing("correct-horse-battery"),
    ));
    assert!(a.reading.unwrap().text.contains("[secret:SHOP]"));
}

#[test]
fn a_control_must_still_be_in_its_window() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    let name = number(&r.text, "Name");
    // A number this run never read.
    assert_eq!(
        refused(control(&desk, &me, 2, 999, ControlVerb::Click)).status(),
        "stale"
    );
    // A number read in another window does not reach this one.
    assert_eq!(
        refused(control(&desk, &me, 1, name, ControlVerb::Click)).status(),
        "stale"
    );
    // The control moved to another window since it was read.
    fake.control_mut(21, |c| c.window = 1);
    let refusal = refused(control(&desk, &me, 2, name, typing("Ada")));
    assert!(
        refusal.message().contains("no longer in window 2"),
        "{refusal:?}"
    );
    assert!(fake.acted().is_empty());
    // Another run has not read the window: its numbers are its own.
    assert_eq!(
        refused(control(&desk, &caller("r2"), 2, name, ControlVerb::Click)).status(),
        "stale"
    );
}

#[test]
fn one_run_at_a_time_works_in_a_window() {
    let (fake, desk) = desk();
    form(&fake);
    let mut peko = FakeControl::new(31, 1, Role::Button, "Send");
    peko.abilities.press = true;
    fake.add_control(peko);
    let (a, b) = (caller("r1"), caller("r2"));
    let ra = read(&desk, &a, 2);
    let rb = read(&desk, &b, 2);
    done(control(
        &desk,
        &a,
        2,
        number(&ra.text, "Name"),
        typing("Ada"),
    ));
    let refusal = refused(control(
        &desk,
        &b,
        2,
        number(&rb.text, "Name"),
        typing("Bob"),
    ));
    assert_eq!(refusal, Refusal::WindowBusy("another of your runs".into()));
    // Another window is free.
    let rb1 = read(&desk, &b, 1);
    done(control(
        &desk,
        &b,
        1,
        number(&rb1.text, "Send"),
        ControlVerb::Click,
    ));
    // Once the first run ends, the window is free.
    desk.run_ended("r1");
    done(control(
        &desk,
        &b,
        2,
        number(&rb.text, "Name"),
        typing("Bob"),
    ));
}

#[test]
fn an_app_that_comes_forward_takes_the_screen_and_is_said_to() {
    let (fake, desk) = desk();
    form(&fake);
    fake.control_mut(23, |c| c.activates = true);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    let a = done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Save"),
        ControlVerb::Click,
    ));
    assert_eq!(a.screen, ScreenUse::Foreground);
    // From then on the owner's hand pauses it, as for the screen.
    fake.owner_presses_escape();
    assert!(desk.paused().is_some());
}

#[test]
fn stop_reaches_a_run_working_in_the_background() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    done(control(
        &desk,
        &me,
        2,
        number(&r.text, "Name"),
        typing("Ada"),
    ));
    let stopped = desk.stop().expect("the background run is stopped");
    assert_eq!(stopped.run_id, "r1");
    assert_eq!(
        refused(control(
            &desk,
            &me,
            2,
            number(&r.text, "Save"),
            ControlVerb::Click
        )),
        Refusal::Stopped
    );
    assert!(matches!(
        desk.read(&me, 2).unwrap(),
        Outcome::Refused(Refusal::Stopped)
    ));
}

#[test]
fn several_actions_go_in_one_call_and_stop_at_the_first_refused() {
    let (fake, desk) = desk();
    form(&fake);
    let me = caller("r1");
    let r = read(&desk, &me, 2);
    let (name, paid, save, canvas) = (
        number(&r.text, "Name"),
        number(&r.text, "Paid"),
        number(&r.text, "Save"),
        number(&r.text, "Canvas"),
    );
    let batch = match desk
        .act_controls(
            &me,
            2,
            &[
                (name, typing("Ada")),
                (paid, ControlVerb::Click),
                (save, ControlVerb::Click),
            ],
        )
        .unwrap()
    {
        Outcome::Done(b) => b,
        Outcome::Refused(r) => panic!("refused: {r:?}"),
    };
    assert_eq!(batch.steps.len(), 3);
    assert!(batch.stopped.is_none());
    assert!(batch.steps.iter().all(|a| a.effect == Effect::Confirmed));
    let text = batch.reading.unwrap().text;
    assert!(text.contains("\"Name\" = \"Ada\""), "{text}");
    assert!(
        text.contains("(checked)") && text.contains("Saved"),
        "{text}"
    );
    assert!(fake.posted().is_empty());

    // A step that needs the screen stops the rest; what came before stays done.
    let batch = match desk
        .act_controls(
            &me,
            2,
            &[
                (paid, ControlVerb::Click),
                (canvas, ControlVerb::Click),
                (name, typing("Bob")),
            ],
        )
        .unwrap()
    {
        Outcome::Done(b) => b,
        Outcome::Refused(r) => panic!("refused: {r:?}"),
    };
    assert_eq!(batch.steps.len(), 1);
    let stopped = batch.stopped.unwrap();
    assert!(stopped.starts_with("step 2"), "{stopped}");
    assert!(batch.reading.unwrap().text.contains("\"Name\" = \"Ada\""));
    // A first step refused is a plain refusal: nothing was done.
    assert_eq!(
        match desk
            .act_controls(&me, 2, &[(999, ControlVerb::Click)])
            .unwrap()
        {
            Outcome::Refused(r) => r.status(),
            Outcome::Done(_) => "done",
        },
        "stale"
    );
}
