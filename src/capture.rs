//! Offscreen frame capture for docs and visual review, compiled only with the
//! `capture` feature.
//!
//! `modo --capture out.png --scene review <folder>` saves one frame.
//! `modo --capture frames/ --scene tour <folder>` drives a scripted walkthrough
//! and saves numbered frames plus `frames.txt` (an ffmpeg concat list).
use std::{path::PathBuf, time::Duration};

use gpui_kit::component::TitleBar;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, TitlebarOptions, Window,
    WindowBounds, WindowOptions, point, px, size,
};

use crate::{
    settings::{ReviewLayout, Settings, ThemeChoice},
    ui::{
        terminal::TerminalView,
        workspace::{Panel, Tab, Workspace},
    },
};

type Aim = Box<dyn FnOnce(&Workspace, &App) -> PlatformInput>;
type Action = Box<dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

enum Step {
    Do(Action),
    /// Click at a point in window coordinates, as the pointer would.
    Click(f32, f32),
    /// Turn the wheel by `dy` pixels over a point in window coordinates.
    Scroll(f32, f32, f32),
    /// Send an event worked out from what is on screen.
    Send(Aim),
    Key(&'static str),
    Input(&'static str),
    Wait(u64),
    /// Save a frame that the animation holds for this many milliseconds.
    Shot(u64),
}

fn act(f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static) -> Step {
    Step::Do(Box::new(f))
}

fn click(window: &mut Window, x: f32, y: f32, cx: &mut App) {
    let position = point(px(x), px(y));
    let modifiers = Modifiers::default();
    let button = if std::env::var("MODO_CAPTURE_BUTTON").is_ok_and(|button| button == "right") {
        MouseButton::Right
    } else {
        MouseButton::Left
    };
    // Move first so hover and hit testing see the pointer where it presses.
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }),
        cx,
    );
    window.draw(cx).clear(cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }),
        cx,
    );
}

fn theme_from_env() -> Option<ThemeChoice> {
    Some(match std::env::var("MODO_CAPTURE_THEME").ok()?.as_str() {
        "light" => ThemeChoice::Light,
        "dark" => ThemeChoice::Dark,
        "paper" => ThemeChoice::Paper,
        "graphite" => ThemeChoice::Graphite,
        "midnight" => ThemeChoice::Midnight,
        "black" => ThemeChoice::Black,
        _ => ThemeChoice::System,
    })
}

/// Exercises file creation and saving through the mounted workspace in a disposable project.
fn editing_smoke() -> Vec<Step> {
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            let root = ws.root().unwrap().to_path_buf();
            assert!(
                !root.join("smoke.txt").exists(),
                "Use an empty disposable project"
            );
            Settings::update(cx, |s| {
                s.auto_save = true;
                s.watch_files = false;
            });
            ws.start_new_file(root, window, cx);
        }),
        Step::Input("smoke.txt"),
        Step::Key("enter"),
        Step::Wait(800),
        act(|ws, window, cx| {
            let file = ws.active_file().expect("created file opens in editor");
            assert_eq!(std::fs::read_to_string(&file.path).unwrap(), "");
            assert!(ws.tree.rows.iter().any(|row| row.path == file.path));
            file.editor
                .update(cx, |editor, cx| editor.insert("first edit", window, cx));
        }),
        Step::Wait(100),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert!(file.dirty);
            assert_eq!(std::fs::read_to_string(&file.path).unwrap(), "");
            file.editor
                .update(cx, |editor, cx| editor.insert(" and more", window, cx));
        }),
        Step::Wait(1100),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert!(!file.dirty);
            assert_eq!(
                std::fs::read_to_string(&file.path).unwrap(),
                "first edit and more"
            );
            Settings::update(cx, |s| s.auto_save = false);
            ws.active_file()
                .unwrap()
                .editor
                .update(cx, |editor, cx| editor.insert(" manual", window, cx));
        }),
        Step::Wait(1100),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert!(file.dirty);
            assert_eq!(
                std::fs::read_to_string(&file.path).unwrap(),
                "first edit and more"
            );
            ws.save_tab(ws.active.unwrap(), false, window, cx);
        }),
        Step::Wait(400),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert!(!file.dirty);
            assert_eq!(
                std::fs::read_to_string(&file.path).unwrap(),
                "first edit and more manual"
            );
            Settings::update(cx, |s| s.auto_save = true);
            let file = ws.active_file().unwrap();
            file.editor
                .update(cx, |editor, cx| editor.insert(" conflict", window, cx));
            std::fs::write(&file.path, "external edit").unwrap();
        }),
        Step::Wait(1100),
        act(|ws, _, cx| {
            let file = ws.active_file().unwrap();
            assert!(file.dirty);
            assert_eq!(
                std::fs::read_to_string(&file.path).unwrap(),
                "external edit"
            );
            assert!(!file.auto_save_ready(), "failed revision should not retry");
            println!(
                "editing smoke: creation, debounce, autosave, toggle, manual save, and conflict protection passed"
            );
            cx.notify();
        }),
        act(|ws, window, cx| ws.start_new_file(ws.root().unwrap().to_path_buf(), window, cx)),
        Step::Input("smoke.txt"),
        Step::Key("enter"),
        Step::Wait(400),
        act(|ws, _, _| {
            assert!(ws.new_file.as_ref().unwrap().error.is_some());
            assert_eq!(
                std::fs::read_to_string(ws.root().unwrap().join("smoke.txt")).unwrap(),
                "external edit"
            );
        }),
        Step::Key("escape"),
        act(|ws, _, _| assert!(ws.new_file.is_none(), "Escape cancels file creation")),
        Step::Shot(1000),
    ]
}

/// Uses disposable fixtures to check native search, formatting, undo, and autosave.
fn data_smoke() -> Vec<Step> {
    const JSON: &str =
        r#"{"outer":{"needle":"café"},"precise":1.234567890123456789,"duplicate":1,"duplicate":2}"#;
    let find = if crate::ui::is_mac() {
        "cmd-f"
    } else {
        "ctrl-f"
    };
    let undo = if crate::ui::is_mac() {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            Settings::update(cx, |s| {
                s.auto_save = false;
                s.watch_files = false;
            });
            let path = crate::document::create(ws.root().unwrap(), "data-smoke.json").unwrap();
            std::fs::write(&path, JSON).unwrap();
            ws.open_file(path, None, window, cx);
        }),
        Step::Wait(800),
        act(|ws, _, cx| {
            assert_eq!(
                ws.active_file().unwrap().capture_data_state(cx),
                Some((5, false, None))
            );
        }),
        Step::Key(find),
        Step::Input("CAFÉ"),
        Step::Wait(400),
        act(|ws, window, cx| {
            assert_eq!(
                ws.active_file().unwrap().capture_data_state(cx),
                Some((3, false, None))
            );
            ws.format_document(window, cx);
        }),
        Step::Wait(500),
        act(|ws, window, cx| {
            let ix = ws.active.unwrap();
            let Tab::File(file) = &mut ws.tabs[ix] else {
                panic!()
            };
            let text = file.editor.read(cx).value();
            assert!(file.dirty);
            assert!(text.contains("\n"));
            assert!(text.contains("1.234567890123456789"));
            assert_eq!(text.matches("\"duplicate\":").count(), 2);
            assert_eq!(file.capture_data_state(cx), Some((3, false, None)));
            file.toggle_preview(window, cx);
        }),
        Step::Key(undo),
        Step::Wait(100),
        act(|ws, window, cx| {
            assert_eq!(
                ws.active_file().unwrap().editor.read(cx).value().as_ref(),
                JSON
            );
            Settings::update(cx, |s| {
                s.auto_save = true;
                s.format_on_save_trim = true;
            });
            let path = crate::document::create(ws.root().unwrap(), "data-smoke.csv").unwrap();
            std::fs::write(
                &path,
                "\"name\",\"value\"\nAda,\"hello,\nworld\"\nLin, padded  \n",
            )
            .unwrap();
            ws.open_file(path, None, window, cx);
        }),
        Step::Wait(800),
        act(|ws, _, cx| {
            assert_eq!(
                ws.active_file().unwrap().capture_data_state(cx),
                Some((2, false, None))
            )
        }),
        Step::Key(find),
        Step::Input("world"),
        Step::Wait(400),
        act(|ws, window, cx| {
            assert_eq!(
                ws.active_file().unwrap().capture_data_state(cx),
                Some((1, false, None))
            );
            ws.format_document(window, cx);
        }),
        Step::Wait(1200),
        act(|ws, _, cx| {
            let file = ws.active_file().unwrap();
            assert!(!file.dirty);
            let disk = std::fs::read_to_string(&file.path).unwrap();
            assert_eq!(disk, "name,value\nAda,\"hello,\nworld\"\nLin, padded  \n");
            assert_eq!(file.capture_data_state(cx), Some((1, false, None)));
            println!(
                "data smoke: JSON tree search, lossless format, undo, CSV search, formatting, and autosave passed"
            );
        }),
        Step::Shot(1000),
    ]
}

fn save_race_smoke() -> Vec<Step> {
    let result = std::rc::Rc::new(std::cell::RefCell::new(None));
    let save_result = result.clone();
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            Settings::update(cx, |s| {
                s.auto_save = false;
                s.watch_files = false;
            });
            let path = crate::document::create(ws.root().unwrap(), "save-race.txt").unwrap();
            ws.open_file(path, None, window, cx);
        }),
        Step::Wait(500),
        Step::Input("snapshot"),
        Step::Wait(100),
        act(move |ws, _, cx| {
            let Tab::File(file) = &mut ws.tabs[ws.active.unwrap()] else {
                panic!()
            };
            *save_result.borrow_mut() = Some(file.begin_save(cx).unwrap().run());
        }),
        Step::Input(" + newer edit"),
        Step::Wait(100),
        act(move |ws, window, cx| {
            let Tab::File(file) = &mut ws.tabs[ws.active.unwrap()] else {
                panic!()
            };
            file.finish_save(result.borrow_mut().take().unwrap(), cx)
                .unwrap();
            assert!(
                file.dirty,
                "a completed old snapshot must not clear newer edits"
            );
            assert_eq!(std::fs::read_to_string(&file.path).unwrap(), "snapshot");
            Settings::update(cx, |s| s.auto_save = true);
            let other = crate::document::create(ws.root().unwrap(), "other.txt").unwrap();
            ws.open_file(other, None, window, cx);
        }),
        Step::Wait(1200),
        act(|ws, _, _| {
            let path = ws.root().unwrap().join("save-race.txt");
            let ix = ws.tab_for_path(&path).unwrap();
            assert_ne!(ws.active, Some(ix));
            let Tab::File(file) = &ws.tabs[ix] else {
                panic!()
            };
            assert!(!file.dirty);
            assert_eq!(
                std::fs::read_to_string(path).unwrap(),
                "snapshot + newer edit"
            );
            println!(
                "save race smoke: newer edits survive an in-flight save and background tabs autosave"
            );
        }),
        Step::Shot(1000),
    ]
}

/// Whether the port the terminal scenario serves on can be used.
fn port_is_free() -> bool {
    std::net::TcpListener::bind(("127.0.0.1", 38417)).is_ok()
}

/// Press, move, or release the left button over a terminal cell.
fn pointer(
    kind: &'static str,
    modifiers: Modifiers,
    cell: impl Fn(&TerminalView) -> (f32, f32) + 'static,
) -> Step {
    Step::Send(Box::new(move |ws, cx| {
        let view = ws.terminal.read(cx).capture_active().expect("a terminal");
        let view = view.read(cx);
        let (column, line) = cell(view);
        let position = view.capture_cell(column, line);
        let button = MouseButton::Left;
        match kind {
            "down" => PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            "up" => PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }),
            _ => PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: (kind == "drag").then_some(button),
                modifiers,
            }),
        }
    }))
}

fn drop_files(event: fn(gpui_kit::Point<gpui_kit::Pixels>) -> gpui_kit::FileDropEvent) -> Step {
    Step::Send(Box::new(move |ws, cx| {
        let view = ws.terminal.read(cx).capture_active().expect("a terminal");
        PlatformInput::FileDrop(event(view.read(cx).capture_cell(3., 1.)))
    }))
}

fn on_terminal(check: impl Fn(&TerminalView) + 'static) -> Step {
    act(move |ws, _, cx| {
        let view = ws.terminal.read(cx).capture_active().expect("a terminal");
        check(view.read(cx));
    })
}

/// The pointer over a row of the file tree, found by name, or over the empty
/// space below the rows.
fn over_tree(kind: &'static str, button: MouseButton, name: Option<&'static str>) -> Step {
    Step::Send(Box::new(move |ws, _| {
        let rows = &ws.tree.rows;
        let row = match name {
            Some(name) => rows
                .iter()
                .position(|row| row.name.as_ref() == name)
                .unwrap_or_else(|| panic!("{name} is in the tree")),
            None => rows.len() + 4,
        };
        let area = ws.tree.scroll.0.borrow().base_handle.bounds();
        let position = area.origin + point(px(70.), px(25. * (row as f32 + 0.5)));
        let modifiers = Modifiers::default();
        match kind {
            "down" => PlatformInput::MouseDown(MouseDownEvent {
                button,
                position,
                modifiers,
                click_count: 1,
                first_mouse: false,
            }),
            "up" => PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers,
                click_count: 1,
            }),
            _ => PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: (kind == "drag").then_some(button),
                modifiers,
            }),
        }
    }))
}

/// Drives the file tree in an empty disposable project through its real
/// menus: new files and folders, renaming, dragging, and following open tabs.
fn tree_smoke() -> Vec<Step> {
    // Right-click, then choose the item `down` presses below the top.
    let menu = |name: Option<&'static str>, down: usize| {
        let mut steps = vec![
            over_tree("move", MouseButton::Right, name),
            over_tree("down", MouseButton::Right, name),
            over_tree("up", MouseButton::Right, name),
            Step::Wait(300),
        ];
        steps.extend((0..down).map(|_| Step::Key("down")));
        steps.extend([Step::Key("enter"), Step::Wait(300)]);
        steps
    };
    let drag = |from: &'static str, to: Option<&'static str>| {
        let left = MouseButton::Left;
        vec![
            over_tree("move", left, Some(from)),
            over_tree("down", left, Some(from)),
            over_tree("drag", left, to),
            over_tree("drag", left, to),
            over_tree("up", left, to),
            Step::Wait(500),
        ]
    };
    let exists = |path: &'static str, wanted: bool| {
        act(move |ws, _, _| {
            let found = ws.root().unwrap().join(path).exists();
            assert_eq!(found, wanted, "{path} exists");
        })
    };
    let active = |path: &'static str| {
        act(move |ws, _, _| {
            let file = ws.active_file().expect("a file is open");
            assert_eq!(file.path, ws.root().unwrap().join(path), "the tab follows");
        })
    };
    let mut steps = vec![Step::Wait(900)];
    // The empty space adds to the project folder, with any extension.
    steps.extend(menu(None, 1));
    steps.extend([
        Step::Input("notes.txt"),
        Step::Key("enter"),
        Step::Wait(700),
        exists("notes.txt", true),
        active("notes.txt"),
    ]);
    steps.extend(menu(None, 2));
    steps.extend([
        Step::Input("docs"),
        Step::Key("enter"),
        Step::Wait(700),
        exists("docs", true),
    ]);
    // Only the part before the extension is replaced by typing.
    steps.extend(menu(Some("notes.txt"), 3));
    steps.extend([
        act(|ws, _, _| assert!(ws.renaming.is_some(), "the name is being edited")),
        Step::Input("plan"),
        Step::Key("enter"),
        Step::Wait(700),
        exists("notes.txt", false),
        active("plan.txt"),
    ]);
    // Escape leaves the name alone, and a taken name is refused.
    steps.extend(menu(Some("plan.txt"), 3));
    steps.extend([
        Step::Input("other"),
        Step::Key("escape"),
        Step::Wait(300),
        act(|ws, _, _| assert!(ws.renaming.is_none(), "Escape cancels")),
        exists("plan.txt", true),
        act(|ws, window, cx| {
            let root = ws.root().unwrap().to_path_buf();
            std::fs::write(root.join("docs/plan.txt"), "kept").unwrap();
            ws.move_into(&root.join("plan.txt"), &root.join("docs"), window, cx);
            assert!(root.join("plan.txt").exists(), "nothing is replaced");
            let kept = std::fs::read_to_string(root.join("docs/plan.txt")).unwrap();
            assert_eq!(kept, "kept");
            std::fs::remove_file(root.join("docs/plan.txt")).unwrap();
            // Unsaved edits travel with the file.
            Settings::update(cx, |s| s.auto_save = false);
            let ix = ws.active.unwrap();
            let Tab::File(file) = &mut ws.tabs[ix] else {
                panic!()
            };
            file.focus(window, cx);
        }),
        Step::Input("draft"),
        Step::Wait(300),
    ]);
    steps.extend(drag("plan.txt", Some("docs")));
    steps.extend([
        exists("plan.txt", false),
        exists("docs/plan.txt", true),
        active("docs/plan.txt"),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert!(file.dirty, "the edit is still unsaved");
            assert_eq!(file.editor.read(cx).value().as_ref(), "draft");
            let ix = ws.active.unwrap();
            ws.save_tab(ix, false, window, cx);
        }),
        Step::Wait(500),
        act(|ws, _, cx| {
            let path = ws.root().unwrap().join("docs/plan.txt");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "draft");
            assert!(!ws.root().unwrap().join("plan.txt").exists());
            ws.reveal(&path, cx);
        }),
        Step::Wait(500),
    ]);
    // Renaming a folder carries its open file; the empty space takes it out.
    steps.extend(menu(Some("docs"), 3));
    steps.extend([
        Step::Input("guide"),
        Step::Key("enter"),
        Step::Wait(700),
        active("guide/plan.txt"),
    ]);
    steps.extend(drag("plan.txt", None));
    steps.extend([exists("plan.txt", true), active("plan.txt")]);
    // The right-click menu, as it looks.
    steps.extend([
        over_tree("move", MouseButton::Right, Some("plan.txt")),
        over_tree("down", MouseButton::Right, Some("plan.txt")),
        over_tree("up", MouseButton::Right, Some("plan.txt")),
        Step::Wait(300),
        Step::Shot(1000),
        Step::Key("escape"),
        act(|ws, window, cx| {
            let path = ws.root().unwrap().join("plan.txt");
            ws.trash_entry(path, window, cx);
        }),
        Step::Wait(1500),
        exists("plan.txt", false),
        act(|ws, _, _| {
            assert!(ws.tabs.is_empty(), "the deleted file's tab closes");
            println!("tree smoke: new, rename, move, open tabs, and delete passed");
        }),
    ]);
    steps
}

/// Drives a real shell in a disposable project: typing, selecting past the
/// edge, find, mouse reports, file links, and terminals that end with their
/// project.
fn terminal_smoke() -> Vec<Step> {
    let plain = Modifiers::default();
    let shift = Modifiers {
        shift: true,
        ..plain
    };
    let mac = crate::ui::is_mac();
    let open = Modifiers {
        platform: mac,
        control: !mac,
        ..plain
    };
    let name = |t: &TerminalView| (3., t.capture_row("main.txt:2").unwrap() as f32);
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            let root = ws.root().unwrap().to_path_buf();
            std::fs::write(root.join("main.txt"), "one\ntwo\nthree\n").unwrap();
            std::fs::create_dir_all(root.join("other-project")).unwrap();
            Settings::update(cx, |s| {
                s.terminal_shell = "/bin/bash --noprofile --norc".into();
                s.terminal_profile = crate::shells::CUSTOM.into();
            });
            ws.terminal.update(cx, |t, cx| t.show(window, cx));
        }),
        Step::Wait(1200),
        Step::Input("echo café-$((40+2))"),
        Step::Key("enter"),
        Step::Wait(500),
        on_terminal(|t| assert!(t.capture_text().contains("café-42"), "typing runs")),
        Step::Input("seq 1000 1300"),
        Step::Key("enter"),
        Step::Wait(600),
        // Drag from the output to above the pane and hold the pointer there.
        pointer("move", plain, |_| (2., 5.)),
        pointer("down", plain, |_| (2., 5.)),
        pointer("drag", plain, |_| (0., -3.)),
        Step::Wait(900),
        on_terminal(|t| {
            assert!(t.capture_offset() > 20, "a held drag keeps scrolling");
            let lines = t.capture_selection().unwrap().lines().count();
            assert!(lines > 25, "the selection follows the scroll: {lines}");
        }),
        // Turning the wheel with the button still down grows it further.
        pointer("drag", plain, |_| (0., 1.)),
        Step::Send(Box::new(|ws, cx| {
            let view = ws.terminal.read(cx).capture_active().expect("a terminal");
            PlatformInput::Scroll(gpui_kit::ScrollEvent {
                position: view.read(cx).capture_cell(0., 1.),
                delta: gpui_kit::ScrollDelta::Lines(point(0., 60.)),
                ..Default::default()
            })
        })),
        on_terminal(|t| {
            let lines = t.capture_selection().unwrap().lines().count();
            assert!(lines > 80, "the wheel extends the selection: {lines}");
        }),
        pointer("up", plain, |_| (0., 1.)),
        // Shift-click after scrolling away extends the same selection.
        Step::Key("shift-home"),
        pointer("down", shift, |_| (0., 0.)),
        pointer("up", shift, |_| (0., 0.)),
        on_terminal(|t| {
            let text = t.capture_selection().unwrap();
            assert!(text.contains("1000\n1001"), "shift-click extends");
        }),
        Step::Key("shift-end"),
        on_terminal(|t| assert_eq!(t.capture_offset(), 0)),
        Step::Key(if mac { "cmd-f" } else { "ctrl-shift-f" }),
        Step::Wait(200),
        Step::Key(if mac { "cmd-a" } else { "ctrl-a" }),
        Step::Input("1137"),
        Step::Wait(200),
        on_terminal(|t| {
            assert_eq!(t.capture_selection().as_deref(), Some("1137"));
            assert!(t.capture_offset() > 0, "find scrolls to the match");
        }),
        Step::Key("escape"),
        // The mouse goes to a program that asks for it.
        Step::Input(r"printf '\e[?1000h\e[?1006h'; cat -v"),
        Step::Key("enter"),
        Step::Wait(400),
        pointer("down", plain, |_| (4., 2.)),
        pointer("up", plain, |_| (4., 2.)),
        Step::Wait(300),
        Step::Key("enter"),
        Step::Wait(300),
        on_terminal(|t| {
            let text = t.capture_text();
            assert!(text.contains("^[[<0;5;3M^[[<0;5;3m"), "clicks arrive");
        }),
        Step::Key("f5"),
        Step::Key("ctrl-right"),
        Step::Key("alt-b"),
        Step::Key("shift-tab"),
        Step::Key("enter"),
        Step::Wait(300),
        on_terminal(|t| {
            let text = t.capture_text();
            assert!(text.contains("^[[15~^[[1;5C^[b^[[Z"), "keys arrive: {text}");
        }),
        Step::Key("ctrl-c"),
        Step::Input(r"printf '\e[?1000l\e[?1006l'; echo main.txt:2"),
        Step::Key("enter"),
        Step::Wait(500),
        pointer("move", open, name),
        pointer("down", open, name),
        Step::Wait(700),
        // Files dropped on the pane arrive as shell words.
        drop_files(|position| gpui_kit::FileDropEvent::Entered {
            position,
            paths: gpui_kit::ExternalPaths(["/tmp/a b.txt".into()].into_iter().collect()),
        }),
        drop_files(|position| gpui_kit::FileDropEvent::Submit { position }),
        Step::Wait(300),
        on_terminal(|t| {
            let text = t.capture_text();
            assert!(text.contains("'/tmp/a b.txt'"), "drops are quoted: {text}");
        }),
        Step::Key("ctrl-c"),
        act(|ws, _, _| {
            let file = ws.active_file().expect("a file name opens its file");
            assert!(file.path.ends_with("main.txt"));
        }),
        // A server that ignores a hangup, as some dev servers do.
        act(|ws, window, cx| {
            ws.terminal.update(cx, |t, cx| t.show(window, cx));
        }),
        Step::Input("(trap '' HUP; exec nc -l 127.0.0.1 38417)"),
        Step::Key("enter"),
        Step::Wait(700),
        act(|ws, window, cx| {
            assert!(!port_is_free(), "the server is running");
            // Another project gets its own shell, in its own folder.
            let other = ws.root().unwrap().join("other-project");
            ws.open_project(other, window, cx);
        }),
        Step::Wait(1200),
        Step::Input("pwd"),
        Step::Key("enter"),
        Step::Wait(500),
        on_terminal(|t| {
            let text = t.capture_text();
            assert!(
                text.contains("/other-project"),
                "a shell starts there: {text}"
            );
            assert!(!text.contains("café"), "the old terminal is not reused");
        }),
        act(|ws, window, cx| {
            assert!(port_is_free(), "leaving a project stops its server");
            let first = ws.root().unwrap().parent().unwrap().to_path_buf();
            ws.open_project(first, window, cx);
        }),
        Step::Wait(700),
        on_terminal(|t| {
            assert!(
                !t.capture_text().contains("café-42"),
                "coming back starts a new shell"
            );
            println!(
                "terminal smoke: typing, keys, selection, find, mouse, links, drops, and projects passed"
            );
        }),
        Step::Shot(1000),
    ]
}

fn loaded_tabs(ws: &Workspace) -> usize {
    ws.tabs
        .iter()
        .filter(|tab| matches!(tab, Tab::File(_)))
        .count()
}

/// Opens more files than stay mounted, in a disposable project, and checks
/// that idle tabs give up their editor, come back when shown, and that a tab
/// with unsaved edits is never unloaded.
fn tabs_smoke() -> Vec<Step> {
    const FILES: usize = crate::ui::workspace::LOADED_TABS + 8;
    let mut steps = vec![
        Step::Wait(900),
        act(|ws, _, cx| {
            Settings::update(cx, |s| {
                s.auto_save = false;
                s.watch_files = false;
            });
            let root = ws.root().unwrap().to_path_buf();
            for ix in 0..FILES {
                let name = format!("tab-{ix:02}.txt");
                assert!(
                    !root.join(&name).exists(),
                    "Use an empty disposable project"
                );
                std::fs::write(root.join(name), format!("file {ix}\nsecond line\n")).unwrap();
            }
        }),
    ];
    for ix in 0..FILES {
        steps.push(act(move |ws, window, cx| {
            let path = ws.root().unwrap().join(format!("tab-{ix:02}.txt"));
            ws.open_file(path, None, window, cx);
        }));
        steps.push(Step::Wait(120));
        if ix == 0 {
            // Unsaved work in the first tab: it must stay mounted throughout.
            steps.push(Step::Input("unsaved "));
            steps.push(Step::Wait(60));
        }
    }
    steps.extend([
        act(|ws, window, cx| {
            assert_eq!(ws.tabs.len(), FILES);
            assert_eq!(
                loaded_tabs(ws),
                crate::ui::workspace::LOADED_TABS,
                "idle tabs beyond the limit are unloaded"
            );
            let Tab::File(first) = &ws.tabs[0] else {
                panic!("a tab with unsaved edits was unloaded")
            };
            assert!(first.dirty);
            assert!(first.editor.read(cx).value().starts_with("unsaved "));
            assert!(matches!(ws.tabs[1], Tab::Pending(_)));
            // Showing an unloaded tab reads its file again.
            ws.activate(1, window, cx);
        }),
        Step::Wait(400),
        act(|ws, _, cx| {
            let Tab::File(second) = &ws.tabs[1] else {
                panic!("an unloaded tab did not come back when shown")
            };
            assert_eq!(
                second.editor.read(cx).value().as_ref(),
                "file 1\nsecond line\n"
            );
            assert_eq!(ws.active, Some(1));
            assert!(loaded_tabs(ws) <= crate::ui::workspace::LOADED_TABS);
            assert_eq!(ws.tabs.len(), FILES);
            println!(
                "tabs smoke: idle tabs unload, return when shown, and unsaved tabs stay mounted"
            );
        }),
        Step::Shot(0),
    ]);
    steps
}

/// An agent edits an open file on disk: a clean tab follows it, a tab with
/// unsaved edits keeps them and shows the conflict banner, and Modo's own
/// saves are not mistaken for outside edits.
fn follow_smoke() -> Vec<Step> {
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            Settings::update(cx, |s| {
                s.auto_save = true;
                s.watch_files = true;
            });
            let path = crate::document::create(ws.root().unwrap(), "follow.txt").unwrap();
            std::fs::write(&path, "first").unwrap();
            ws.open_file(path, None, window, cx);
        }),
        Step::Wait(1200),
        act(|ws, _, cx| {
            let file = ws.active_file().expect("the file opened");
            assert_eq!(file.editor.read(cx).value().as_ref(), "first");
            std::fs::write(&file.path, "second, written by an agent").unwrap();
        }),
        Step::Wait(1200),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            assert_eq!(
                file.editor.read(cx).value().as_ref(),
                "second, written by an agent",
                "a clean tab follows the file on disk"
            );
            assert!(!file.dirty && !file.disk_changed);
            // Modo's own save must not come back as an outside change.
            file.editor
                .update(cx, |editor, cx| editor.insert("mine: ", window, cx));
        }),
        Step::Wait(1500),
        act(|ws, window, cx| {
            let file = ws.active_file().unwrap();
            let text = file.editor.read(cx).value().to_string();
            assert!(text.contains("mine: "), "own save kept the edit: {text:?}");
            assert!(
                !file.dirty && !file.disk_changed,
                "own save is not a conflict"
            );
            assert_eq!(std::fs::read_to_string(&file.path).unwrap(), text);
            // Now a real conflict: unsaved edits here, a different file there.
            Settings::update(cx, |s| s.auto_save = false);
            file.editor
                .update(cx, |editor, cx| editor.insert("unsaved ", window, cx));
            std::fs::write(&file.path, "third, from outside").unwrap();
        }),
        Step::Wait(1200),
        act(|ws, _, cx| {
            let file = ws.active_file().unwrap();
            assert!(file.dirty && file.disk_changed, "the conflict is flagged");
            assert!(file.editor.read(cx).value().contains("unsaved "));
            assert_eq!(
                std::fs::read_to_string(&file.path).unwrap(),
                "third, from outside"
            );
            println!(
                "follow smoke: clean tabs follow the disk, own saves are quiet, conflicts are kept"
            );
        }),
        Step::Shot(0),
    ]
}

/// With a saved session (`MODO_CONFIG_DIR`), checks that launch mounts only
/// the tab that was active and that the others load when first shown.
fn restore_smoke() -> Vec<Step> {
    vec![
        Step::Wait(900),
        act(|ws, window, cx| {
            assert!(ws.tabs.len() >= 3, "the session's tabs are all in the bar");
            assert_eq!(loaded_tabs(ws), 1, "only the active tab is read at launch");
            let active = ws.active.expect("a tab is active");
            assert!(matches!(ws.tabs[active], Tab::File(_)));
            let other = (0..ws.tabs.len()).find(|ix| *ix != active).unwrap();
            ws.activate(other, window, cx);
        }),
        Step::Wait(400),
        act(|ws, _, _| {
            assert_eq!(loaded_tabs(ws), 2);
            assert!(matches!(ws.tabs[ws.active.unwrap()], Tab::File(_)));
            println!("restore smoke: launch reads one file; the rest load when shown");
        }),
        Step::Shot(0),
    ]
}

fn single(scene: &str, file: Option<PathBuf>) -> Vec<Step> {
    let want_preview = scene == "preview";
    let want_reviewed = scene == "review-progress";
    let scene = scene.to_owned();
    let settle = std::env::var("MODO_CAPTURE_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1600);
    let mut steps = vec![
        Step::Wait(900),
        act(move |ws, window, cx| {
            match scene.as_str() {
                "review" | "review-split" | "review-progress" => {
                    if scene == "review-split" {
                        Settings::update(cx, |s| s.review_layout = ReviewLayout::Split);
                    }
                    ws.panel = Panel::Changes;
                    ws.open_review(window, cx);
                }
                "todos" => {
                    ws.panel = Panel::Todos;
                    ws.start_todos(cx);
                }
                "terminal-split" => {
                    ws.terminal.update(cx, |terminal, cx| {
                        terminal.split(crate::ui::terminal::SplitAxis::Horizontal, window, cx);
                        terminal.split(crate::ui::terminal::SplitAxis::Vertical, window, cx);
                    });
                }
                "project-gradient-settings" => {
                    ws.window_color = Some(true);
                    ws.open_settings(window, cx);
                }
                "project-gradient-terminal" => {
                    ws.window_color = Some(true);
                    ws.terminal
                        .update(cx, |terminal, cx| terminal.show(window, cx));
                    cx.notify();
                }
                "terminal-full" => ws
                    .terminal
                    .update(cx, |terminal, cx| terminal.toggle_maximized(window, cx)),
                "window-color" | "project-gradient" => {
                    ws.window_color = Some(true);
                    cx.notify();
                }
                "palette" => ws.open_palette("", window, cx),
                "commands" => ws.open_palette(">", window, cx),
                "about" => crate::ui::about::open(window, cx),
                "settings" => ws.open_settings(window, cx),
                page if page.starts_with("settings-") => {
                    ws.open_settings(window, cx);
                    if let Some(view) = ws.settings.clone() {
                        view.update(cx, |view, cx| view.show_page(&page[9..], cx));
                    }
                }
                "new-file" => {
                    if let Some(root) = ws.root().map(std::path::Path::to_path_buf) {
                        ws.start_new_file(root, window, cx);
                    }
                }
                "search" => {
                    ws.panel = Panel::Search;
                    let query =
                        std::env::var("MODO_CAPTURE_QUERY").unwrap_or_else(|_| "bucket".into());
                    ws.search
                        .update(cx, |s, cx| s.focus(Some(query), window, cx));
                }
                _ => {}
            }
            if let Some(recent) = std::env::var_os("MODO_CAPTURE_RECENT") {
                let mut session = crate::settings::Session::get(cx).clone();
                session.recent = std::env::split_paths(&recent).collect();
                cx.set_global(session);
            }
            // `MODO_CAPTURE_UPDATE=available|downloading|ready` shows an update state.
            if let Ok(state) = std::env::var("MODO_CAPTURE_UPDATE") {
                use crate::updater::{Phase, UpdateState};
                let version = "9.9.9".to_owned();
                let phase = match state.as_str() {
                    "available" => Phase::Available {
                        version,
                        url: crate::brand::REPOSITORY.to_owned(),
                        installable: true,
                    },
                    "downloading" => Phase::Downloading {
                        version,
                        percent: Some(42),
                    },
                    "ready" => Phase::Ready {
                        version: Some(version),
                    },
                    _ => Phase::UpToDate,
                };
                cx.set_global(UpdateState { phase });
            }
            if std::env::var_os("MODO_CAPTURE_TERMINAL").is_some() {
                ws.terminal.update(cx, |t, cx| t.show(window, cx));
            }
        }),
        Step::Wait(settle),
    ];
    // `MODO_CAPTURE_OPEN_DIR=dir` opens every file in a folder, to fill the tab bar.
    if let Some(dir) = std::env::var_os("MODO_CAPTURE_OPEN_DIR") {
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
            .unwrap_or_default();
        paths.retain(|path| path.is_file());
        paths.sort();
        for (ix, path) in paths.into_iter().enumerate() {
            steps.insert(
                1 + ix * 2,
                act(move |ws, window, cx| ws.open_file(path, None, window, cx)),
            );
            steps.insert(2 + ix * 2, Step::Wait(120));
        }
    }
    if let Some(file) = file {
        steps.insert(
            1,
            act(move |ws, window, cx| ws.open_file(file, None, window, cx)),
        );
        steps.insert(2, Step::Wait(400));
    }
    if want_reviewed {
        steps.extend([
            act(|ws, _, cx| {
                let path = ws
                    .review
                    .read(cx)
                    .files()
                    .first()
                    .map(|file| file.path.clone());
                if let Some(path) = path {
                    ws.review
                        .update(cx, |review, cx| review.toggle_reviewed(&path, cx));
                }
            }),
            Step::Wait(400),
        ]);
    }
    // `MODO_CAPTURE_SCROLL=x,y,dy` turns the wheel over a point before the shot.
    if let Some(at) = std::env::var("MODO_CAPTURE_SCROLL").ok().and_then(|at| {
        let mut parts = at.split(',').map(|part| part.trim().parse::<f32>().ok());
        Some((parts.next()??, parts.next()??, parts.next()??))
    }) {
        steps.extend([Step::Scroll(at.0, at.1, at.2), Step::Wait(300)]);
    }
    // `MODO_CAPTURE_CLICK=x,y` clicks a control, such as a menu, before the shot.
    if let Some((x, y)) = std::env::var("MODO_CAPTURE_CLICK").ok().and_then(|at| {
        let (x, y) = at.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    }) {
        steps.extend([Step::Click(x, y), Step::Wait(600)]);
    }
    steps.push(Step::Shot(0));
    if want_preview {
        // The file loads in the background; switch once its tab exists.
        steps.insert(
            2,
            act(|ws, window, cx| {
                if let Some(ix) = ws.active
                    && let Some(Tab::File(file)) = ws.tabs.get_mut(ix)
                    && !file.preview
                {
                    file.toggle_preview(window, cx);
                }
            }),
        );
        steps.insert(2, Step::Wait(800));
    }
    steps
}

/// A walkthrough of the review loop: find a file, review the branch, switch
/// layouts and themes, run a command, search.
fn tour(root: PathBuf) -> Vec<Step> {
    let file = root.join("src/api/mod.rs");
    let mut steps = vec![
        Step::Wait(900),
        act(move |ws, window, cx| ws.open_file(file, None, window, cx)),
        Step::Wait(900),
        Step::Shot(1500),
        act(|ws, window, cx| ws.open_palette("", window, cx)),
        Step::Wait(300),
        Step::Shot(500),
    ];
    for query in ["l", "li", "lim", "limi"] {
        steps.push(act(move |ws, window, cx| {
            if let Some(palette) = ws.palette.clone() {
                palette.update(cx, |p, cx| p.set_query(query, window, cx));
            }
        }));
        steps.push(Step::Wait(120));
        steps.push(Step::Shot(if query == "limi" { 900 } else { 180 }));
    }
    steps.extend([
        act(|ws, _, cx| {
            if let Some(palette) = ws.palette.clone() {
                palette.update(cx, |p, cx| p.confirm(cx));
            }
        }),
        Step::Wait(700),
        Step::Shot(1400),
        act(|ws, window, cx| {
            ws.panel = Panel::Changes;
            ws.open_review(window, cx);
        }),
        Step::Wait(1400),
        Step::Shot(2200),
        act(|ws, _, cx| ws.review.update(cx, |r, cx| r.next_change(cx))),
        Step::Wait(400),
        Step::Shot(1000),
        act(|ws, _, cx| ws.review.update(cx, |r, cx| r.next_change(cx))),
        Step::Wait(400),
        Step::Shot(1000),
        act(|ws, _, cx| {
            Settings::update(cx, |s| s.review_layout = ReviewLayout::Split);
            ws.review
                .update(cx, |r, cx| r.scroll_to_file("src/api/mod.rs", cx));
        }),
        Step::Wait(700),
        Step::Shot(2000),
        act(|_, _, cx| {
            Settings::update(cx, |s| {
                s.review_layout = ReviewLayout::Unified;
                s.theme = ThemeChoice::Dark;
            })
        }),
        Step::Wait(700),
        Step::Shot(1600),
        act(|ws, window, cx| ws.terminal.update(cx, |t, cx| t.show(window, cx))),
        Step::Wait(1500),
        act(|ws, _, cx| {
            ws.terminal.update(cx, |t, cx| {
                t.send_text("git --no-pager log --oneline --graph --all\r", cx)
            })
        }),
        Step::Wait(1200),
        Step::Shot(2000),
        act(|ws, window, cx| {
            ws.panel = Panel::Search;
            ws.search
                .update(cx, |s, cx| s.focus(Some("bucket".into()), window, cx));
        }),
        Step::Wait(1200),
        Step::Shot(2200),
        act(|_, _, cx| Settings::update(cx, |s| s.theme = ThemeChoice::Paper)),
        Step::Wait(700),
        Step::Shot(1600),
        act(|ws, window, cx| {
            Settings::update(cx, |s| s.theme = ThemeChoice::Light);
            ws.open_settings(window, cx);
            if let Some(view) = ws.settings.clone() {
                view.update(cx, |view, cx| view.show_page("appearance", cx));
            }
        }),
        Step::Wait(700),
        Step::Shot(2200),
    ]);
    steps
}

/// An agent edits the open file on disk; the editor, tree, and review follow.
fn live(file: PathBuf) -> Vec<Step> {
    let edited = file.clone();
    vec![
        Step::Wait(900),
        act(move |ws, window, cx| ws.open_file(file, None, window, cx)),
        Step::Wait(900),
        act(move |_, _, _| {
            let mut text = std::fs::read_to_string(&edited).unwrap_or_default();
            text.push_str("\n// Edited on disk while Modo was open.\n");
            let _ = std::fs::write(&edited, text);
        }),
        Step::Wait(1500),
        act(|ws, window, cx| {
            ws.panel = Panel::Changes;
            ws.open_review(window, cx);
        }),
        Step::Wait(1200),
        Step::Shot(0),
    ]
}

fn save_frame(handle: AnyWindowHandle, path: &PathBuf, cx: &mut AsyncApp) -> bool {
    // A window behind others may not be redrawn by the display link; draw now.
    // Draw a few frames, as the display link would, so anything that asked for
    // a follow-up frame (measured layouts) settles before the capture.
    let _ = handle.update(cx, |_, window, cx| {
        window.activate_window();
        for _ in 0..3 {
            window.draw(cx).clear(cx);
        }
    });
    handle
        .update(cx, |_, window, _| match window.render_to_image() {
            Ok(image) => image
                .save(path)
                .map_err(|e| eprintln!("capture: {e}"))
                .is_ok(),
            Err(e) => {
                eprintln!("capture: {e}");
                false
            }
        })
        .unwrap_or(false)
}

pub fn run(path: Option<PathBuf>, output: PathBuf, scene: String, cx: &mut App) {
    if let Some(theme) = theme_from_env() {
        Settings::update(cx, |s| s.theme = theme);
    }
    // Docs captures use a neutral shell instead of the user's own profile.
    if let Ok(shell) = std::env::var("MODO_CAPTURE_SHELL") {
        Settings::update(cx, |s| s.terminal_shell = shell);
    }
    // Settings observers activate after this startup cycle, so apply directly.
    crate::theme::apply(None, cx);
    let (width, height) = std::env::var("MODO_CAPTURE_SIZE")
        .ok()
        .and_then(|value| {
            let (width, height) = value.split_once('x')?;
            Some((width.parse::<f32>().ok()?, height.parse::<f32>().ok()?))
        })
        .unwrap_or((1320., 840.));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(crate::brand::NAME.into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px(13.))),
        }),
        ..TitleBar::window_options()
    };
    let root = path.clone();
    let opened = gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| Workspace::new(path, window, cx))
    });
    let file = std::env::var("MODO_CAPTURE_FILE").ok().map(PathBuf::from);
    let many = scene == "tour";
    let steps = match (many, root) {
        (true, Some(root)) => tour(root),
        _ if scene == "editing-smoke" => editing_smoke(),
        _ if scene == "data-smoke" => data_smoke(),
        _ if scene == "save-race-smoke" => save_race_smoke(),
        _ if scene == "tabs-smoke" => tabs_smoke(),
        _ if scene == "terminal-smoke" => terminal_smoke(),
        _ if scene == "tree-smoke" => tree_smoke(),
        // A long listing with a word found in it.
        _ if scene == "terminal-find" => vec![
            Step::Wait(900),
            act(|ws, window, cx| ws.terminal.update(cx, |t, cx| t.show(window, cx))),
            Step::Wait(1200),
            Step::Input("seq 1000 1300"),
            Step::Key("enter"),
            Step::Wait(500),
            Step::Key(if crate::ui::is_mac() {
                "cmd-f"
            } else {
                "ctrl-shift-f"
            }),
            Step::Wait(200),
            Step::Input("1137"),
            Step::Shot(600),
        ],
        _ if scene == "follow-smoke" => follow_smoke(),
        _ if scene == "restore-smoke" => restore_smoke(),
        _ if scene == "live" => live(file.expect("MODO_CAPTURE_FILE")),
        _ => single(&scene, file),
    };
    cx.spawn(async move |cx| {
        let Ok((handle, workspace)) = opened.await else {
            eprintln!("capture: cannot open window");
            cx.update(|cx| cx.quit());
            return;
        };
        if many {
            let _ = std::fs::create_dir_all(&output);
        }
        let mut list = String::new();
        let mut index = 0;
        for step in steps {
            match step {
                Step::Wait(ms) => {
                    // Offscreen windows have no display link. Pump frames while
                    // async loads settle, including child views mounted by a load.
                    let mut remaining = ms;
                    while remaining > 0 {
                        let delay = remaining.min(100);
                        cx.background_executor()
                            .timer(Duration::from_millis(delay))
                            .await;
                        let _ = handle.update(cx, |_, window, cx| window.draw(cx).clear(cx));
                        remaining -= delay;
                    }
                }
                Step::Send(aim) => {
                    let event = handle.update(cx, |_, _, cx| aim(workspace.read(cx), cx));
                    if let Ok(event) = event {
                        let _ = handle.update(cx, |_, window, cx| {
                            window.dispatch_event(event, cx);
                            window.draw(cx).clear(cx);
                        });
                    }
                }
                Step::Key(key) => {
                    let _ = handle.update(cx, |_, window, cx| window.press(key, cx));
                }
                Step::Input(text) => {
                    let _ = handle.update(cx, |_, window, cx| window.input(text, cx));
                }
                Step::Click(x, y) => {
                    let _ = handle.update(cx, |_, window, cx| click(window, x, y, cx));
                    let _ = handle.update(cx, |_, window, cx| window.draw(cx).clear(cx));
                }
                Step::Scroll(x, y, dy) => {
                    let _ = handle.update(cx, |_, window, cx| {
                        let position = point(px(x), px(y));
                        window.dispatch_event(
                            PlatformInput::MouseMove(MouseMoveEvent {
                                position,
                                pressed_button: None,
                                modifiers: Modifiers::default(),
                            }),
                            cx,
                        );
                        window.draw(cx).clear(cx);
                        window.dispatch_event(
                            PlatformInput::Scroll(gpui_kit::ScrollEvent {
                                position,
                                delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(dy))),
                                ..Default::default()
                            }),
                            cx,
                        );
                        window.draw(cx).clear(cx);
                    });
                }
                Step::Do(f) => {
                    let _ = handle.update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, cx| f(ws, window, cx))
                    });
                    // Offscreen windows get no display-link frames; lay out now so
                    // work that starts on first layout (like the shell) begins.
                    let _ = handle.update(cx, |_, window, cx| window.draw(cx).clear(cx));
                }
                Step::Shot(hold) => {
                    let path = if many {
                        output.join(format!("frame_{index:03}.png"))
                    } else {
                        output.clone()
                    };
                    if save_frame(handle, &path, cx) {
                        println!("capture: wrote {}", path.display());
                        list.push_str(&format!(
                            "file '{}'\nduration {:.2}\n",
                            path.display(),
                            hold as f64 / 1000.
                        ));
                        index += 1;
                    }
                }
            }
        }
        if many {
            let _ = std::fs::write(output.join("frames.txt"), list);
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}
