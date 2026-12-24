//! The integrated terminal: a native PTY driven by alacritty_terminal, painted
//! directly on the GPU one styled run at a time.
use std::{borrow::Cow, collections::HashMap, path::PathBuf, sync::Arc};

use alacritty_terminal::{
    event::{Event as TermEvent, EventListener, Notify, OnResize, WindowSize},
    event_loop::{EventLoop, Msg, Notifier},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as GridPoint, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{Config, Osc52, Term, TermMode, cell::Flags, point_to_viewport, viewport_to_point},
    tty,
    vte::ansi::{Color as AnsiColor, CursorShape, NamedColor, Rgb},
};
use futures::{StreamExt, channel::mpsc};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable, Theme,
    button::{Button, ButtonVariants},
    h_flex, input as field,
    menu::{ContextMenuExt, DropdownMenu, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext, Bounds, ClipboardEntry, ClipboardItem, Context,
    CursorStyle, DragMoveEvent, Element, ElementId, Empty, Entity, EventEmitter, ExternalPaths,
    FocusHandle, Focusable, Font, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior,
    Hsla, InputHandler, InspectorElementId, InteractiveElement, IntoElement, KeyBinding,
    KeyDownEvent, LayoutId, Modifiers, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NoAction, ParentElement, Pixels, Point, Render, ScrollDelta,
    ScrollEvent, SharedString, StatefulInteractiveElement, Style, Styled, Subscription, Task,
    TextAlign, TextRun, UTF16Selection, WeakEntity, Window, actions, div, fill, outline, point,
    prelude::FluentBuilder, px, relative, size,
};

mod find;
mod input;
mod view;

use super::{
    icon_button, is_mac, r,
    workspace::{
        NewTerminal, NextTab, PreviousTab, SplitTerminalHorizontal, SplitTerminalVertical,
    },
};
use crate::{
    settings::Settings,
    shells::{self, Profile},
};

pub use view::TerminalView;

actions!(
    terminal,
    [Copy, Paste, Clear, SelectAll, FindInTerminal, CloseFind]
);

const CONTEXT: &str = "Terminal";
const SCROLLBACK: usize = 10_000;
/// The most a program may put on the clipboard with an OSC 52 escape.
const MAX_CLIPBOARD_WRITE: usize = 1024 * 1024;

/// The longest wrapped line searched for a link under the pointer.
const MAX_LINK_LINE: usize = 4096;

pub enum TerminalEvent {
    /// A running program replaced the clipboard (OSC 52). The workspace says
    /// so, because the user did not copy anything themselves.
    ClipboardWritten,
    /// A file name in the output was clicked.
    Open(PathBuf, Option<u32>),
}

pub fn init(cx: &mut App) {
    let mut bindings = vec![
        // Keys the shell needs more than the workspace does. The window root
        // binds Tab to focus cycling, which would swallow completion.
        KeyBinding::new("tab", NoAction, Some(CONTEXT)),
        KeyBinding::new("shift-tab", NoAction, Some(CONTEXT)),
        KeyBinding::new("ctrl-g", NoAction, Some(CONTEXT)),
        KeyBinding::new("escape", NoAction, Some(CONTEXT)),
        // Option and Alt chords are the shell's (word motions, fzf).
        KeyBinding::new("alt-z", NoAction, Some(CONTEXT)),
        KeyBinding::new("alt-shift-f", NoAction, Some(CONTEXT)),
        KeyBinding::new("escape", CloseFind, Some("TerminalFind")),
    ];
    if cfg!(windows) {
        // Like Windows Terminal: Ctrl+V pastes. Ctrl+C is handled on key down.
        bindings.push(KeyBinding::new("ctrl-v", Paste, Some(CONTEXT)));
    }
    if is_mac() {
        bindings.extend([
            KeyBinding::new("cmd-c", Copy, Some(CONTEXT)),
            KeyBinding::new("cmd-v", Paste, Some(CONTEXT)),
            KeyBinding::new("cmd-k", Clear, Some(CONTEXT)),
            KeyBinding::new("cmd-a", SelectAll, Some(CONTEXT)),
            KeyBinding::new("cmd-f", FindInTerminal, Some(CONTEXT)),
            KeyBinding::new("cmd-t", NewTerminal, Some(CONTEXT)),
            KeyBinding::new("cmd-d", SplitTerminalHorizontal, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-d", SplitTerminalVertical, Some(CONTEXT)),
        ]);
    } else {
        bindings.extend([
            KeyBinding::new("ctrl-shift-c", Copy, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-v", Paste, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-k", Clear, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-a", SelectAll, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-f", FindInTerminal, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-t", NewTerminal, Some(CONTEXT)),
            KeyBinding::new("ctrl-insert", Copy, Some(CONTEXT)),
            KeyBinding::new("shift-insert", Paste, Some(CONTEXT)),
        ]);
        for key in [
            // The root binds Ctrl+C to copy; here it interrupts unless text is selected.
            "ctrl-c", "ctrl-p", "ctrl-k", "ctrl-b", "ctrl-w", "ctrl-s", "ctrl-o", "ctrl-q",
        ] {
            bindings.push(KeyBinding::new(key, NoAction, Some(CONTEXT)));
        }
    }
    cx.bind_keys(bindings);
}

// ---- Panel ------------------------------------------------------------------

#[derive(Clone)]
struct PanelResize;

impl Render for PanelResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SplitAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone)]
enum Pane {
    Terminal(Entity<TerminalView>),
    Split(SplitAxis, Box<Pane>, Box<Pane>),
}

impl Pane {
    fn contains(&self, view: &Entity<TerminalView>) -> bool {
        match self {
            Self::Terminal(leaf) => leaf == view,
            Self::Split(_, a, b) => a.contains(view) || b.contains(view),
        }
    }
    fn split(&mut self, target: &Entity<TerminalView>, new: Entity<TerminalView>, axis: SplitAxis) {
        match self {
            Self::Terminal(leaf) if leaf == target => {
                *self = Self::Split(axis, Box::new(self.clone()), Box::new(Self::Terminal(new)));
            }
            Self::Split(_, a, b) => {
                if a.contains(target) {
                    a.split(target, new, axis);
                } else {
                    b.split(target, new, axis);
                }
            }
            _ => {}
        }
    }
    fn without(self, target: &Entity<TerminalView>) -> Option<Self> {
        match self {
            Self::Terminal(leaf) => (leaf != *target).then_some(Self::Terminal(leaf)),
            Self::Split(axis, a, b) => match (a.without(target), b.without(target)) {
                (Some(a), Some(b)) => Some(Self::Split(axis, Box::new(a), Box::new(b))),
                (a, b) => a.or(b),
            },
        }
    }
    fn render(&self, cx: &App) -> AnyElement {
        match self {
            Self::Terminal(view) => div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .size_full()
                .child(view.clone())
                .into_any_element(),
            Self::Split(axis, a, b) => div()
                .flex()
                .size_full()
                .min_w_0()
                .min_h_0()
                .when(*axis == SplitAxis::Horizontal, |d| d.flex_row())
                .when(*axis == SplitAxis::Vertical, |d| d.flex_col())
                .gap(px(2.))
                .bg(cx.theme().border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(cx.theme().background)
                        .child(a.render(cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(cx.theme().background)
                        .child(b.render(cx)),
                )
                .into_any_element(),
        }
    }
}

/// The terminals of a project that is not showing. They keep running, so a
/// dev server survives a look at another project.
struct Parked {
    panes: Vec<Pane>,
    sessions: Vec<Entity<TerminalView>>,
    active: usize,
    maximized: bool,
}

pub struct TerminalPanel {
    pub open: bool,
    pub maximized: bool,
    panes: Vec<Pane>,
    height: f32,
    sessions: Vec<Entity<TerminalView>>,
    active: usize,
    cwd: Option<PathBuf>,
    parked: HashMap<Option<PathBuf>, Parked>,
    next_id: u64,
}

impl TerminalPanel {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self {
            open: false,
            maximized: false,
            panes: Vec::new(),
            height: 260.,
            sessions: Vec::new(),
            active: 0,
            cwd: None,
            parked: HashMap::new(),
            next_id: 1,
        }
    }

    /// Show the terminals of the project at `root`, starting a shell there if
    /// the panel is open and the project has none yet.
    pub fn switch_project(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.cwd.as_ref() == Some(&root) {
            return;
        }
        let previous = self.cwd.replace(root);
        if !self.sessions.is_empty() {
            let parked = Parked {
                panes: std::mem::take(&mut self.panes),
                sessions: std::mem::take(&mut self.sessions),
                active: self.active,
                maximized: self.maximized,
            };
            self.parked.insert(previous, parked);
        }
        self.active = 0;
        self.maximized = false;
        if let Some(parked) = self.parked.remove(&self.cwd) {
            self.panes = parked.panes;
            self.sessions = parked.sessions;
            self.active = parked.active;
            self.maximized = parked.maximized;
        }
        if self.open {
            self.show(window, cx);
        }
        cx.notify();
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.open
            && self
                .sessions
                .iter()
                .any(|s| s.read(cx).has_focus(window, cx))
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        if self.sessions.is_empty() {
            self.new_session(window, cx);
        } else if let Some(session) = self.sessions.get(self.active) {
            {
                let handle = session.read(cx).focus.clone();
                handle.focus(window, cx)
            };
        }
        cx.notify();
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open && self.is_focused(window, cx) {
            self.open = false;
            cx.notify();
        } else {
            self.show(window, cx);
        }
    }

    pub fn toggle_maximized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.maximized = !self.open || !self.maximized;
        self.show(window, cx);
    }

    pub fn split(&mut self, axis: SplitAxis, window: &mut Window, cx: &mut Context<Self>) {
        self.show(window, cx);
        let Some(target) = self.sessions.get(self.active).cloned() else {
            return;
        };
        let Some(group) = self.panes.iter().position(|pane| pane.contains(&target)) else {
            return;
        };
        self.new_session(window, cx);
        let Some(new) = self.sessions.last().cloned() else {
            return;
        };
        self.panes.pop();
        self.panes[group].split(&target, new, axis);
        cx.notify();
    }

    pub fn new_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_session_with(None, window, cx);
    }

    /// Open a terminal running `profile`, or the default profile from Settings.
    pub fn new_session_with(
        &mut self,
        profile: Option<Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_id;
        self.next_id += 1;
        let cwd = self.cwd.clone();
        let view = cx.new(|cx| TerminalView::new(id, cwd, profile, window, cx));
        cx.subscribe(&view, |_, _, event: &TerminalEvent, cx| {
            cx.emit(match event {
                TerminalEvent::ClipboardWritten => TerminalEvent::ClipboardWritten,
                TerminalEvent::Open(path, line) => TerminalEvent::Open(path.clone(), *line),
            })
        })
        .detach();
        cx.observe(&view, |this, view, cx| {
            if view.read(cx).exited {
                this.remove(&view, cx);
            }
            cx.notify();
        })
        .detach();
        {
            let handle = view.read(cx).focus.clone();
            handle.focus(window, cx)
        };
        let focused = view.downgrade();
        cx.on_focus(&view.read(cx).focus.clone(), window, move |this, _, cx| {
            if let Some(focused) = focused.upgrade()
                && let Some(ix) = this.sessions.iter().position(|view| view == &focused)
            {
                this.active = ix;
            }
            cx.notify();
        })
        .detach();
        self.panes.push(Pane::Terminal(view.clone()));
        self.sessions.push(view);
        self.active = self.sessions.len() - 1;
        self.open = true;
        cx.notify();
    }

    fn remove(&mut self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        // A shell that exits while its project is not showing.
        for parked in self.parked.values_mut() {
            if let Some(ix) = parked.sessions.iter().position(|s| s == view) {
                parked.sessions.remove(ix);
                parked.panes = std::mem::take(&mut parked.panes)
                    .into_iter()
                    .filter_map(|pane| pane.without(view))
                    .collect();
                if parked.active > ix || parked.active >= parked.sessions.len() {
                    parked.active = parked.active.saturating_sub(1);
                }
            }
        }
        self.parked.retain(|_, parked| !parked.sessions.is_empty());
        if let Some(ix) = self.sessions.iter().position(|s| s == view) {
            self.sessions.remove(ix);
            self.panes = std::mem::take(&mut self.panes)
                .into_iter()
                .filter_map(|pane| pane.without(view))
                .collect();
            if self.active > ix {
                self.active -= 1;
            }
            if self.active >= self.sessions.len() {
                self.active = self.sessions.len().saturating_sub(1);
            }
            if self.sessions.is_empty() {
                self.open = false;
                self.maximized = false;
            }
            cx.notify();
        }
    }

    /// Move to the next or previous terminal tab.
    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.sessions.len();
        if count > 0 {
            self.active = (self.active + if back { count - 1 } else { 1 }) % count;
            self.show(window, cx);
        }
    }

    #[cfg(feature = "capture")]
    pub fn capture_active(&self) -> Option<Entity<TerminalView>> {
        self.sessions.get(self.active).cloned()
    }

    /// Type into the active session (used by the scripted capture tour).
    #[cfg(feature = "capture")]
    pub fn send_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if let Some(view) = self.sessions.get(self.active).cloned() {
            let bytes = text.as_bytes().to_vec();
            view.update(cx, |view, cx| {
                view.input(bytes);
                cx.notify();
            });
        }
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.sessions.get(self.active).cloned() {
            view.update(cx, |view, _| view.shutdown());
            self.remove(&view, cx);
            if let Some(next) = self.sessions.get(self.active) {
                next.read(cx).focus.clone().focus(window, cx);
            }
        }
    }
}

impl EventEmitter<TerminalEvent> for TerminalPanel {}
impl EventEmitter<TerminalEvent> for TerminalView {}

impl Render for TerminalPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        let tabs = self.sessions.iter().enumerate().map(|(ix, view)| {
            let active = ix == self.active;
            let title = view.read(cx).title.clone();
            h_flex()
                .id(("term-tab", ix))
                .group("term-tab")
                .h(r(24.))
                .pl(r(8.))
                .pr(r(2.))
                .gap(r(6.))
                .rounded(r(6.))
                .text_size(r(12.))
                .cursor_pointer()
                .when(active, |t| {
                    t.bg(theme.list_active).text_color(theme.foreground)
                })
                .when(!active, |t| {
                    t.text_color(theme.muted_foreground)
                        .hover(move |s| s.bg(hover))
                })
                .child(
                    Icon::new(gpui_kit::assets::IconName::Terminal)
                        .size(r(13.))
                        .text_color(theme.muted_foreground),
                )
                .child(div().max_w(r(160.)).truncate().child(title))
                .child(
                    div()
                        .id(("term-close", ix))
                        .size(r(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(r(4.))
                        .invisible()
                        .group_hover("term-tab", |s| s.visible())
                        .hover(move |s| s.bg(hover))
                        .child(Icon::new(IconName::Close).size(r(11.)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.active = ix;
                            this.close_active(window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.active = ix;
                    if let Some(view) = this.sessions.get(ix) {
                        {
                            let handle = view.read(cx).focus.clone();
                            handle.focus(window, cx)
                        };
                    }
                    cx.notify();
                }))
        });
        let height = self.height;
        v_flex()
            .id("terminal-panel")
            .relative()
            .when(self.maximized, |panel| panel.flex_1().min_h_0())
            .when(!self.maximized, |panel| panel.flex_none().h(px(height)))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| this.step(true, window, cx)))
            .when(!self.maximized, |panel| {
                panel.child(
                    div()
                        .id("terminal-resize")
                        .absolute()
                        .top(px(-3.))
                        .left_0()
                        .right_0()
                        .h(px(6.))
                        .cursor_row_resize()
                        .on_drag(PanelResize, |_, _, _, cx| cx.new(|_| PanelResize)),
                )
            })
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<PanelResize>, _, cx| {
                    let bottom: f32 = event.bounds.bottom().into();
                    let y: f32 = event.event.position.y.into();
                    this.height = (bottom - y).clamp(120., 900.);
                    cx.notify();
                }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .h(r(34.))
                    .px(r(10.))
                    .gap(r(2.))
                    .child(
                        h_flex()
                            .id("terminal-tabs")
                            .min_w_0()
                            .gap(r(2.))
                            .overflow_x_scroll()
                            .children(tabs),
                    )
                    .child(
                        icon_button("term-new", IconName::Plus, cx)
                            .size(r(22.))
                            .tooltip(|window, cx| Tooltip::new("New terminal").build(window, cx))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_session(window, cx)),
                            ),
                    )
                    .child(profile_menu(cx.entity().downgrade(), cx))
                    .child(div().flex_1())
                    .child(
                        icon_button(
                            "term-split-horizontal",
                            gpui_kit::assets::IconName::Columns2,
                            cx,
                        )
                        .tooltip(|window, cx| {
                            Tooltip::new("Split terminal side by side").build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.split(SplitAxis::Horizontal, window, cx)
                        })),
                    )
                    .child(
                        icon_button("term-split-vertical", gpui_kit::assets::IconName::Rows2, cx)
                            .tooltip(|window, cx| {
                                Tooltip::new("Split terminal above and below").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.split(SplitAxis::Vertical, window, cx)
                            })),
                    )
                    .child(
                        icon_button(
                            "term-maximize",
                            if self.maximized {
                                gpui_kit::assets::IconName::Minimize2
                            } else {
                                gpui_kit::assets::IconName::Maximize2
                            },
                            cx,
                        )
                        .tooltip(|window, cx| {
                            Tooltip::new("Toggle full-window terminal").build(window, cx)
                        })
                        .on_click(
                            cx.listener(|this, _, window, cx| this.toggle_maximized(window, cx)),
                        ),
                    )
                    .child(
                        icon_button("term-hide", IconName::Close, cx)
                            .tooltip(|window, cx| {
                                Tooltip::new("Hide the terminal").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().flex_1().min_h_0().when_some(
                    self.sessions
                        .get(self.active)
                        .and_then(|active| self.panes.iter().find(|pane| pane.contains(active))),
                    |d, pane| d.child(pane.render(cx)),
                ),
            )
    }
}

/// The caret beside "+": every installed shell, so any of them is one click away.
fn profile_menu(panel: WeakEntity<TerminalPanel>, cx: &App) -> impl IntoElement {
    Button::new("term-profiles")
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::ChevronDown).size(r(13.)))
        .text_color(cx.theme().muted_foreground)
        .tab_stop(false)
        .tooltip("Open a terminal with…")
        // The panel sits at the bottom of the window, so the menu opens upward.
        .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, cx| {
            let settings = Settings::get(cx);
            let default = shells::resolve(&settings.terminal_profile, &settings.terminal_shell);
            let mut menu = menu.min_w(px(200.)).label("New terminal");
            for profile in shells::available(&settings.terminal_shell) {
                let panel = panel.clone();
                let is_default = default.as_ref().is_some_and(|d| d.name == profile.name);
                let label = if is_default {
                    format!("{} (default)", profile.name)
                } else {
                    profile.name.clone()
                };
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let profile = profile.clone();
                    panel
                        .update(cx, |panel, cx| {
                            panel.new_session_with(Some(profile), window, cx)
                        })
                        .ok();
                }));
            }
            menu
        })
}
