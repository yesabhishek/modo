//! The left sidebar: project switcher, navigation, and the Files / Search /
//! Changes panels, styled after Notion's quiet page tree.
use std::{
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IconName, Sizable, StyledExt as _,
    button::{Button, ButtonVariants},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenu, ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    spinner::Spinner,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, DismissEvent, Div, DragMoveEvent, Empty, Entity,
    EventEmitter, FontWeight, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement,
    Render, SharedString, Stateful, StatefulInteractiveElement, Styled, StyledText, Subscription,
    Task, TextRun, UniformListScrollHandle, WeakEntity, Window, div, prelude::FluentBuilder,
    uniform_list,
};

use super::{
    NavRow, drag_region,
    file_icon::file_icon,
    icon_button, is_mac, r, section_label,
    workspace::{
        Dismiss, FindInFiles, OpenFolder, OpenSettings, Panel, RefreshProject, ReviewChanges,
        ShowFiles, ShowTodos, ToggleSidebar, ToggleWindowColor, Workspace,
    },
};
use crate::{
    files,
    search::{self, Query, Results},
};

fn compact_project_path(path: &Path) -> SharedString {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    match home
        .as_deref()
        .and_then(|home| path.strip_prefix(home).ok())
    {
        Some(relative) => format!("~/{}", relative.display()).into(),
        None => path.display().to_string().into(),
    }
}

/// Marker carried while the sidebar edge is dragged.
#[derive(Clone)]
struct SidebarResize;

impl Render for SidebarResize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub fn status_color(badge: &str, cx: &App) -> Hsla {
    match badge {
        "A" => cx.theme().green,
        "D" => cx.theme().red,
        "!" => cx.theme().red,
        "R" => cx.theme().blue,
        _ => cx.theme().yellow,
    }
}

pub fn render(
    this: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let width = this.sidebar_width;
    let top_pad = if is_mac() && !window.is_fullscreen() {
        r(78.)
    } else {
        r(10.)
    };
    let review_count = {
        let review = this.review.read(cx);
        if review.is_loaded() {
            review.files().len()
        } else {
            this.change_count()
        }
    };
    let panel = this.panel;

    let header = drag_region("sidebar-drag")
        .flex()
        .flex_none()
        .items_center()
        .h(r(38.))
        .pl(top_pad)
        .pr(r(8.))
        .child(div().flex_1())
        .child(
            icon_button("collapse-sidebar", Lucide::PanelLeft, cx)
                .tooltip(|window, cx| tooltip("Hide sidebar", &ToggleSidebar, window, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_open = false;
                    cx.notify();
                })),
        );

    let project_row = {
        let name = this
            .project
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| crate::brand::NAME.into());
        let letter = name
            .chars()
            .next()
            .unwrap_or('M')
            .to_uppercase()
            .to_string();
        let workspace = cx.entity().downgrade();
        Button::new("project-switcher")
            .ghost()
            .w_full()
            .h(r(34.))
            .px(r(12.))
            .child(
                h_flex()
                    .w_full()
                    .gap(r(8.))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(r(22.))
                            .rounded(r(6.))
                            .bg(this.project_color(cx).unwrap_or(theme.foreground))
                            .text_color(theme.background)
                            .text_size(r(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(letter),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(r(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        Icon::new(Lucide::ChevronsUpDown)
                            .size(r(14.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .dropdown_menu(move |menu, window, cx| {
                let recent = crate::settings::Session::get(cx).recent.clone();
                let current = workspace
                    .upgrade()
                    .and_then(|workspace| workspace.read(cx).root().map(Path::to_path_buf));
                let color_on = workspace
                    .upgrade()
                    .is_some_and(|workspace| workspace.read(cx).project_color(cx).is_some());
                let menu_entity = cx.entity().downgrade();
                let width =
                    gpui_kit::px(360.).min(window.viewport_size().width - gpui_kit::px(24.));
                let height =
                    gpui_kit::px(440.).min(window.viewport_size().height - gpui_kit::px(96.));
                let mut menu = menu
                    .min_w(width)
                    .max_w(width)
                    .max_h(height)
                    .scrollable(true)
                    .item(
                        PopupMenuItem::new("Open folder…")
                            .icon(Lucide::FolderOpen)
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(OpenFolder), cx)
                            }),
                    )
                    .separator()
                    .label("Recent folders");
                for (ix, path) in recent.into_iter().enumerate() {
                    let selected = current.as_ref() == Some(&path);
                    let name: SharedString = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string())
                        .into();
                    let display_path = compact_project_path(&path);
                    let open_path = path.clone();
                    let new_path = path.clone();
                    let menu_entity = menu_entity.clone();
                    let workspace = workspace.clone();
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| {
                            let menu_entity = menu_entity.clone();
                            let new_path = new_path.clone();
                            h_flex()
                                .w_full()
                                .min_w_0()
                                .max_w(width - gpui_kit::px(24.))
                                .py(r(5.))
                                .gap(r(8.))
                                .child(
                                    Icon::new(if selected {
                                        Lucide::Check
                                    } else {
                                        Lucide::FolderGit2
                                    })
                                    .size(r(15.))
                                    .flex_none()
                                    .text_color(if selected {
                                        cx.theme().primary
                                    } else {
                                        cx.theme().muted_foreground
                                    }),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(r(2.))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(r(13.))
                                                .font_medium()
                                                .child(name.clone()),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(r(11.5))
                                                .text_color(cx.theme().muted_foreground)
                                                .child(display_path.clone()),
                                        ),
                                )
                                .child(
                                    icon_button(
                                        ("recent-new-window", ix),
                                        Lucide::ExternalLink,
                                        cx,
                                    )
                                    .tooltip(|window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(
                                            "Open in new window",
                                        )
                                        .build(window, cx)
                                    })
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.stop_propagation();
                                            let _ = menu_entity
                                                .update(cx, |_, cx| cx.emit(DismissEvent));
                                            crate::open_window(Some(new_path.clone()), cx);
                                        },
                                    ),
                                )
                        })
                        .on_click(move |_, window, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                if this.root() != Some(open_path.as_path()) {
                                    this.open_path(open_path.clone(), window, cx);
                                }
                            });
                        }),
                    );
                }
                menu.separator().item(
                    PopupMenuItem::new("Project gradient")
                        .icon(Lucide::Paintbrush)
                        .checked(color_on)
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(ToggleWindowColor), cx)
                        }),
                )
            })
    };

    // One quiet row of panel tabs instead of a stack of rows; the labels and
    // shortcuts live in tooltips. Go to file stays a command (⌘P).
    let tab = |id: &'static str,
               icon: Lucide,
               target: Panel,
               label: &'static str,
               action: Box<dyn gpui_kit::Action>,
               cx: &mut Context<Workspace>| {
        let selected = panel == target;
        let hover = theme.list_hover;
        let tip_action = action.boxed_clone();
        h_flex()
            .id(id)
            .h(r(26.))
            .px(r(7.))
            .gap(r(4.))
            .rounded(r(6.))
            .cursor_pointer()
            .text_size(r(11.5))
            .when(selected, |t| {
                t.bg(theme.list_active).text_color(theme.foreground)
            })
            .when(!selected, |t| {
                t.text_color(theme.muted_foreground)
                    .hover(move |s| s.bg(hover))
            })
            .child(Icon::new(icon).size(r(15.)))
            .tooltip(move |window, cx| tooltip(label, tip_action.as_ref(), window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.panel == target && target != Panel::Files {
                    this.panel = Panel::Files;
                    cx.notify();
                } else {
                    window.dispatch_action(action.boxed_clone(), cx);
                }
            }))
    };
    let nav = h_flex()
        .flex_none()
        .px(r(8.))
        .py(r(4.))
        .gap(r(2.))
        .child(tab(
            "nav-files",
            Lucide::ListTree,
            Panel::Files,
            "Files",
            Box::new(ShowFiles),
            cx,
        ))
        .child(tab(
            "nav-search",
            Lucide::TextSearch,
            Panel::Search,
            "Search",
            Box::new(FindInFiles),
            cx,
        ))
        .child(
            tab(
                "nav-review",
                Lucide::GitCompare,
                Panel::Changes,
                "Review changes",
                Box::new(ReviewChanges),
                cx,
            )
            .when(review_count > 0, |t| {
                t.child(
                    div()
                        .font_medium()
                        .text_color(theme.yellow)
                        .child(review_count.to_string()),
                )
            }),
        )
        .child(tab(
            "nav-todos",
            Lucide::ListTodo,
            Panel::Todos,
            "To-dos",
            Box::new(ShowTodos),
            cx,
        ))
        .child(div().flex_1())
        .child(
            icon_button("nav-settings", IconName::Settings, cx)
                .tooltip(|window, cx| tooltip("Settings", &OpenSettings, window, cx))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenSettings), cx)),
        );

    let body: AnyElement = if this.project.is_none() {
        v_flex()
            .px(r(14.))
            .pt(r(16.))
            .gap(r(8.))
            .text_size(r(13.))
            .text_color(theme.muted_foreground)
            .child("No folder open")
            .child(
                div()
                    .id("sidebar-open")
                    .text_color(theme.primary)
                    .cursor_pointer()
                    .child("Open a folder…")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(OpenFolder), cx)),
            )
            .into_any_element()
    } else {
        match panel {
            Panel::Files => render_files(this, cx),
            Panel::Search => v_flex()
                .size_full()
                .child(panel_header("Search", [], cx))
                .child(div().flex_1().min_h_0().child(this.search.clone()))
                .into_any_element(),
            Panel::Changes => render_changes(this, cx),
            Panel::Todos => render_todos(this, cx),
        }
    };

    v_flex()
        .id("sidebar")
        .relative()
        .flex_none()
        .w(gpui_kit::px(width))
        .h_full()
        .bg(theme.sidebar)
        .border_r_1()
        .border_color(theme.sidebar_border)
        .child(header)
        .child(project_row)
        .child(nav)
        .child(div().flex_1().min_h_0().pt(r(6.)).child(body))
        .child(
            div()
                .id("sidebar-resize")
                .absolute()
                .top_0()
                .bottom_0()
                .right(gpui_kit::px(-3.))
                .w(gpui_kit::px(6.))
                .cursor_col_resize()
                .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| SidebarResize))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        )
        .on_drag_move(
            cx.listener(|this, event: &DragMoveEvent<SidebarResize>, _, cx| {
                let x: f32 = (event.event.position.x - event.bounds.left()).into();
                this.sidebar_width = x.clamp(190., 520.);
                cx.notify();
            }),
        )
        .into_any_element()
}

fn tooltip(
    label: &'static str,
    action: &dyn gpui_kit::Action,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::AnyView {
    gpui_kit::component::tooltip::Tooltip::new(label)
        .key_binding(gpui_kit::component::kbd::Kbd::binding_for_action(
            action, None, window,
        ))
        .build(window, cx)
}

fn panel_header(
    title: &'static str,
    actions: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .flex_none()
        .h(r(26.))
        .pl(r(14.))
        .pr(r(8.))
        .gap(r(2.))
        .group("panel-header")
        .child(section_label(title, cx).flex_1())
        .child(
            h_flex()
                .gap(r(2.))
                .when(title != "Files", |actions| {
                    actions
                        .invisible()
                        .group_hover("panel-header", |s| s.visible())
                })
                .children(actions),
        )
}

fn render_files(this: &mut Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let count = this.tree.rows.len();
    let scroll = this.tree.scroll.clone();
    let header = panel_header(
        "Files",
        [
            icon_button("files-new", Lucide::FilePlus, cx)
                .tooltip(|window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new("New file").build(window, cx)
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    let parent = this
                        .tree
                        .selected
                        .as_ref()
                        .and_then(|path| {
                            if path.is_dir() {
                                Some(path.clone())
                            } else {
                                path.parent().map(Path::to_path_buf)
                            }
                        })
                        .or_else(|| this.root().map(Path::to_path_buf));
                    if let Some(parent) = parent {
                        this.start_new_file(parent, window, cx);
                    }
                }))
                .into_any_element(),
            icon_button("files-collapse", Lucide::ChevronsDownUp, cx)
                .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx)))
                .into_any_element(),
            icon_button("files-refresh", IconName::RefreshCw, cx)
                .on_click(|_, window, cx| window.dispatch_action(Box::new(RefreshProject), cx))
                .into_any_element(),
        ],
        cx,
    );
    let error = this.tree.error.clone();
    v_flex()
        .size_full()
        .child(header)
        .when_some(this.new_file.as_ref(), |col, draft| {
            let parent = this
                .root()
                .map(|root| files::display_relative(root, &draft.parent))
                .unwrap_or_default();
            col.child(
                v_flex()
                    .key_context("NewFile")
                    .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                        if this.new_file.as_ref().is_some_and(|draft| !draft.creating) {
                            this.new_file = None;
                            this.focus.focus(window, cx);
                            cx.notify();
                        }
                    }))
                    .px(r(14.))
                    .py(r(8.))
                    .gap(r(6.))
                    .child(
                        div()
                            .text_size(r(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "New {} in {}",
                                if draft.folder { "folder" } else { "file" },
                                if parent.is_empty() {
                                    "project"
                                } else {
                                    &parent
                                }
                            )),
                    )
                    .child(Input::new(&draft.input).small())
                    .when_some(draft.error.clone(), |col, error| {
                        col.child(
                            div()
                                .text_size(r(12.))
                                .text_color(cx.theme().red)
                                .child(error),
                        )
                    })
                    .child(
                        h_flex()
                            .gap(r(6.))
                            .child(
                                Button::new("create-file")
                                    .disabled(draft.creating)
                                    .small()
                                    .label(if draft.creating {
                                        "Creating…"
                                    } else {
                                        "Create"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.create_file(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("cancel-create-file")
                                    .disabled(draft.creating)
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.new_file = None;
                                        this.focus.focus(window, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
        })
        .when_some(error, |col, error| {
            col.child(
                div()
                    .px(r(14.))
                    .text_size(r(12.))
                    .text_color(cx.theme().red)
                    .child(error),
            )
        })
        .child(
            file_tree(this, cx).child(
                uniform_list(
                    "file-tree",
                    count,
                    cx.processor(|this: &mut Workspace, range: Range<usize>, _, cx| {
                        range
                            .filter_map(|ix| this.tree.rows.get(ix).cloned().map(|row| (ix, row)))
                            .map(|(ix, row)| render_tree_row(this, ix, row, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&scroll)
                .flex_1()
                .pb(r(12.)),
            ),
        )
        .into_any_element()
}

/// The area the tree is drawn in. Its empty space stands for the project
/// folder: right-click to add to it, drop to move there.
fn file_tree(this: &Workspace, cx: &mut Context<Workspace>) -> ContextMenu<Stateful<Div>> {
    let root = this.root().map(Path::to_path_buf).unwrap_or_default();
    let folder = root.clone();
    let workspace = cx.weak_entity();
    v_flex()
        .id("file-tree-area")
        .flex_1()
        .min_h_0()
        .w_full()
        .on_drop(cx.listener(move |this, entry: &DraggedEntry, window, cx| {
            this.move_into(&entry.path, &folder, window, cx)
        }))
        .context_menu(move |menu, _, _| new_items(menu, &workspace, &root))
}

/// A file or folder being dragged within the tree, drawn beside the pointer.
#[derive(Clone)]
struct DraggedEntry {
    path: PathBuf,
    name: SharedString,
}

impl Render for DraggedEntry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px(r(8.))
            .py(r(3.))
            .rounded(r(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(r(12.))
            .child(self.name.clone())
    }
}

type EntryAction = fn(&mut Workspace, PathBuf, &mut Window, &mut Context<Workspace>);

fn entry_item(
    label: impl Into<SharedString>,
    workspace: &WeakEntity<Workspace>,
    path: &Path,
    action: EntryAction,
) -> PopupMenuItem {
    let (workspace, path) = (workspace.clone(), path.to_path_buf());
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = workspace.update(cx, |this, cx| action(this, path.clone(), window, cx));
    })
}

/// Menu items that add to `folder`.
fn new_items(menu: PopupMenu, workspace: &WeakEntity<Workspace>, folder: &Path) -> PopupMenu {
    menu.item(entry_item(
        "New file…",
        workspace,
        folder,
        |this, folder, window, cx| this.start_new(folder, false, window, cx),
    ))
    .item(entry_item(
        "New folder…",
        workspace,
        folder,
        |this, folder, window, cx| this.start_new(folder, true, window, cx),
    ))
}

/// How far each folder level moves its contents to the right.
const TREE_INDENT: f32 = 16.;
const TREE_ROW: f32 = 25.;

/// A row joined to the folder it is in: a line comes down from the folder's
/// arrow and turns into each thing inside with a rounded corner, ending at
/// the last one. Rows touch, so the pieces read as one line.
fn tree_line(depth: usize, lines: u64, row: impl IntoElement, cx: &App) -> AnyElement {
    let theme = cx.theme();
    // Solid, so pieces that overlap do not show through each other.
    let color = theme
        .sidebar
        .blend(theme.muted_foreground.opacity(0.4))
        .alpha(1.);
    // The row's margin and padding, then half an arrow.
    let left = |level: usize| r(6. + 8. + 7. + level as f32 * TREE_INDENT);
    let runs_on = move |level: &usize| lines.checked_shr(*level as u32).unwrap_or(0) & 1 == 1;
    div()
        .relative()
        .w_full()
        .px(r(6.))
        .child(row)
        .children((0..depth).filter(runs_on).map(|level| {
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(left(level))
                .w(gpui_kit::px(1.))
                .bg(color)
        }))
        .when(depth > 0, |el| {
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .left(left(depth - 1))
                    .w(r(8.))
                    .h(r(TREE_ROW / 2.))
                    .border_l_1()
                    .border_b_1()
                    .border_color(color)
                    .rounded_bl(r(6.)),
            )
        })
        .into_any_element()
}

fn render_tree_row(
    this: &Workspace,
    ix: usize,
    row: super::workspace::TreeRow,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let selected = this.tree.selected.as_ref() == Some(&row.path)
        || this.active_file().is_some_and(|f| f.path == row.path);
    let change = (!row.directory)
        .then(|| this.change_for(&row.path))
        .flatten();
    let badge = change.map(|c| c.badge());
    let dir_dirty = row.directory && this.git.dirty_dirs.contains(&row.path);
    let hover = theme.list_hover;
    let name_color = match badge {
        _ if row.ignored => theme.muted_foreground,
        Some(b) => status_color(b, cx),
        None if row.hidden => theme.muted_foreground,
        None => theme.sidebar_foreground,
    };
    let icon = if row.directory {
        Icon::new(if row.expanded {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .size(r(14.))
        .text_color(theme.muted_foreground)
        .into_any_element()
    } else {
        file_icon(&row.path, cx).into_any_element()
    };
    let path = row.path.clone();
    let directory = row.directory;
    let workspace = cx.weak_entity();
    // Adding to or dropping on a file means the folder it is in.
    let folder = if directory {
        path.clone()
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    let renaming = this
        .renaming
        .as_ref()
        .filter(|rename| rename.path == path)
        .map(|rename| rename.input.clone());
    let row_el = h_flex()
        .id(("tree-row", ix))
        .w_full()
        .h(r(TREE_ROW))
        .pl(r(8. + row.depth as f32 * TREE_INDENT))
        .pr(r(8.))
        .gap(r(6.))
        .rounded(r(6.))
        .text_size(r(13.))
        .text_color(name_color)
        .when(row.ignored, |row| row.opacity(0.55))
        .cursor_pointer()
        .when(selected, |r| {
            r.bg(theme.list_active).text_color(theme.foreground)
        })
        .when(!selected, |r| r.hover(move |s| s.bg(hover)))
        .child(icon)
        .map(|el| match &renaming {
            Some(input) => el.child(
                div()
                    .flex_1()
                    .key_context("RenameEntry")
                    .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                        this.renaming = None;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }))
                    .child(Input::new(input).xsmall()),
            ),
            None => el.child(div().flex_1().truncate().child(row.name.clone())),
        })
        .when(dir_dirty, |r| {
            r.child(
                div()
                    .size(super::r(6.))
                    .rounded_full()
                    .bg(theme.yellow.opacity(0.8)),
            )
        })
        .when_some(badge, |r, badge| {
            r.child(
                div()
                    .text_size(super::r(11.5))
                    .font_medium()
                    .text_color(status_color(badge, cx))
                    .child(badge),
            )
        });
    if renaming.is_some() {
        return tree_line(row.depth, row.lines, row_el, cx);
    }
    let dragged = DraggedEntry {
        path: path.clone(),
        name: row.name.clone(),
    };
    let drop_color = theme.drop_target;
    let (over, into) = (folder.clone(), folder.clone());
    let menu_path = path.clone();
    let row_el = row_el
        .on_click(cx.listener(move |this, _, window, cx| {
            if directory {
                this.toggle_dir(path.clone(), cx);
            } else {
                this.tree.selected = Some(path.clone());
                this.open_file(path.clone(), None, window, cx);
            }
        }))
        .on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
        .when(directory, |el| {
            el.drag_over::<DraggedEntry>(move |style, entry, _, _| {
                if over.starts_with(&entry.path) || entry.path.parent() == Some(&*over) {
                    style
                } else {
                    style.bg(drop_color)
                }
            })
        })
        .on_drop(cx.listener(move |this, entry: &DraggedEntry, window, cx| {
            this.move_into(&entry.path, &into, window, cx)
        }))
        .context_menu(move |menu, _, _| {
            new_items(menu, &workspace, &folder)
                .separator()
                .item(entry_item(
                    "Rename…",
                    &workspace,
                    &menu_path,
                    Workspace::start_rename,
                ))
                .item(entry_item(
                    "Delete…",
                    &workspace,
                    &menu_path,
                    Workspace::delete_entry,
                ))
        });
    tree_line(row.depth, row.lines, row_el, cx)
}

fn render_changes(this: &mut Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let review = this.review.read(cx);
    let summary = review.summary(cx);
    let count = review.files().len();
    let worktrees = this
        .git
        .repo
        .as_ref()
        .map(|r| r.worktrees.clone())
        .unwrap_or_default();
    let root = this.root().map(Path::to_path_buf);
    let no_repo = this.git.repo.is_none();

    let mut col = v_flex().size_full().child(panel_header(
        "Changes",
        [icon_button("changes-refresh", IconName::RefreshCw, cx)
            .on_click(cx.listener(|this, _, _, cx| {
                this.refresh_git(cx);
                this.review.update(cx, |r, cx| r.reload(cx));
            }))
            .into_any_element()],
        cx,
    ));
    if no_repo {
        return col
            .child(
                div()
                    .px(r(14.))
                    .text_size(r(13.))
                    .text_color(theme.muted_foreground)
                    .child("This folder is not a Git repository."),
            )
            .into_any_element();
    }
    // Worktrees agents created alongside this checkout.
    if worktrees.len() > 1 {
        col = col.child(
            div()
                .px(r(14.))
                .pt(r(4.))
                .pb(r(2.))
                .child(section_label("Worktrees", cx)),
        );
        for (ix, tree) in worktrees.iter().enumerate() {
            let current = root.as_deref() == Some(tree.path.as_path());
            let path = tree.path.clone();
            col = col.child(
                NavRow::new(("worktree", ix), tree.to_string())
                    .icon(Lucide::FolderGit2)
                    .selected(current)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_worktree(path.clone(), window, cx)
                    })),
            );
        }
        col = col.child(div().h(r(8.)));
    }
    // The branch is in the status bar and what it is compared against is in
    // the Review tab's header; the panel lists the files.
    col = col.child(
        h_flex()
            .px(r(14.))
            .pt(r(8.))
            .pb(r(4.))
            .gap(r(6.))
            .text_size(r(12.))
            .text_color(theme.muted_foreground)
            .child(div().flex_1().child(summary.label))
            .when(summary.loading, |row| row.child(Spinner::new().xsmall()))
            .when(summary.additions + summary.deletions > 0, |row| {
                row.child(
                    div()
                        .text_color(theme.green)
                        .child(format!("+{}", summary.additions)),
                )
                .child(
                    div()
                        .text_color(theme.red)
                        .child(format!("−{}", summary.deletions)),
                )
            }),
    );
    // Branch reviews can touch thousands of files; draw only the visible rows.
    let list = uniform_list(
        "changes-list",
        count,
        cx.processor(|this: &mut Workspace, range: Range<usize>, _, cx| {
            let files = this.review.read(cx).files();
            range
                .filter_map(|ix| files.get(ix).cloned().map(|file| (ix, file)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|(ix, file)| render_change_row(ix, file, cx))
                .collect::<Vec<_>>()
        }),
    )
    .track_scroll(&this.changes_scroll)
    .flex_1()
    .pb(r(12.));
    col.child(list).into_any_element()
}

fn render_change_row(
    ix: usize,
    file: super::review::ReviewFile,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let hover = theme.list_hover;
    let path = file.path.clone();
    let review_path = path.clone();
    let name = Path::new(path.as_ref())
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = Path::new(path.as_ref())
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let color = status_color(file.badge, cx);
    let count = |text: String, color: Hsla| {
        div()
            .flex_none()
            .text_size(r(11.5))
            .text_color(color)
            .child(text)
    };
    let row = h_flex()
        .id(("change", ix))
        .w_full()
        .h(r(25.))
        .px(r(8.))
        .gap(r(6.))
        .rounded(r(6.))
        .text_size(r(13.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(
            icon_button(
                SharedString::from(format!("review-check-{ix}")),
                if file.reviewed {
                    Lucide::Check
                } else {
                    Lucide::Square
                },
                cx,
            )
            .when(file.reviewed, |button| button.text_color(theme.green))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.review
                    .update(cx, |review, cx| review.toggle_reviewed(&review_path, cx));
            })),
        )
        .when(file.reviewed, |row| row.opacity(0.65))
        .child(file_icon(Path::new(path.as_ref()), cx).flex_none())
        .child(
            // The folder only takes space the name leaves; a long name truncates
            // before it can run into the counts.
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(r(6.))
                .overflow_hidden()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.sidebar_foreground)
                        .child(name),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(r(12.))
                        .text_color(theme.muted_foreground)
                        .child(dir),
                ),
        )
        .when(file.additions > 0, |r| {
            r.child(count(format!("+{}", file.additions), theme.green))
        })
        .when(file.deletions > 0, |r| {
            r.child(count(format!("−{}", file.deletions), theme.red))
        })
        .child(
            div()
                .flex_none()
                .w(r(10.))
                .text_size(r(11.5))
                .font_medium()
                .text_color(color)
                .child(file.badge),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_review(window, cx);
            let path = path.clone();
            this.review
                .update(cx, |review, cx| review.scroll_to_file(&path, cx));
        }));
    div().w_full().px(r(6.)).child(row).into_any_element()
}

fn render_todos(this: &mut Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let theme = cx.theme().clone();
    let completed = this
        .todos
        .iter()
        .filter(|todo| this.completed_todos.contains(&todo.key))
        .count();
    let rows: Vec<_> = this
        .todos
        .iter()
        .enumerate()
        .filter(|(_, todo)| {
            (this.show_completed_todos || !this.completed_todos.contains(&todo.key))
                && this.todo_filter.as_ref().is_none_or(|tag| tag == &todo.tag)
        })
        .map(|(ix, _)| ix)
        .collect();
    let count = rows.len();
    let workspace = cx.entity().downgrade();
    v_flex().size_full()
        .child(panel_header("To-dos", [icon_button("todos-refresh", IconName::RefreshCw, cx)
            .on_click(cx.listener(|this, _, _, cx| this.start_todos(cx))).into_any_element()], cx))
        .child(h_flex().px(r(10.)).py(r(6.)).gap(r(4.))
            .child(Button::new("todo-filter").ghost().xsmall().label(this.todo_filter.clone().unwrap_or_else(|| "All tags".into())).dropdown_caret(true)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for tag in std::iter::once(None).chain(crate::todos::TAGS.iter().map(|tag| Some((*tag).to_owned()))) {
                        let workspace = workspace.clone();
                        menu = menu.item(PopupMenuItem::new(tag.clone().unwrap_or_else(|| "All tags".into())).on_click(move |_, _, cx| {
                            let _ = workspace.update(cx, |this, cx| { this.todo_filter = tag.clone(); cx.notify(); });
                        }));
                    }
                    menu
                }))
            .child(div().flex_1())
            .when(this.todo_loading, |row| row.child(Spinner::new().xsmall()))
            .child(icon_button("todos-completed", Lucide::Check, cx)
                .when(this.show_completed_todos, |button| button.bg(theme.list_active))
                .tooltip(|window, cx| gpui_kit::component::tooltip::Tooltip::new("Show or hide completed tasks").build(window, cx))
                .on_click(cx.listener(|this, _, _, cx| { this.show_completed_todos = !this.show_completed_todos; cx.notify(); }))))
        .child(div().px(r(14.)).pb(r(8.)).text_size(r(12.)).text_color(theme.muted_foreground)
            .child(format!("{} open · {completed} completed{}", this.todos.len() - completed, if this.todo_limited { " · results limited" } else { "" })))
        .when_some(this.todo_error.clone(), |col, error| col.child(div().px(r(14.)).text_color(theme.red).child(error)))
        .when(count == 0 && !this.todo_loading, |col| col.child(div().px(r(14.)).py(r(12.)).text_size(r(13.)).text_color(theme.muted_foreground)
            .child("No matching tasks. Source comments tagged TODO, FIXME, BUG, HACK, NOTE or XXX appear here.")))
        .child(uniform_list("todo-list", count, cx.processor(move |this: &mut Workspace, range: Range<usize>, _, cx| {
            range.filter_map(|row| rows.get(row).and_then(|ix| this.todos.get(*ix)).cloned())
                .map(|todo| render_todo_row(this, todo, cx)).collect::<Vec<_>>()
        })).w_full().min_w_0().overflow_x_hidden().flex_1()).into_any_element()
}

fn render_todo_row(
    this: &Workspace,
    todo: crate::todos::Todo,
    cx: &mut Context<Workspace>,
) -> AnyElement {
    let theme = cx.theme().clone();
    let checked = this.completed_todos.contains(&todo.key);
    let key = todo.key.clone();
    let hover = theme.list_hover;
    let detail: SharedString = todo.text.clone().into();
    let row = h_flex()
        .w_full()
        .id(SharedString::from(format!("todo-{}", todo.key)))
        .px(r(6.))
        .h(r(64.))
        .gap(r(6.))
        .rounded(r(6.))
        .min_w_0()
        .overflow_hidden()
        .cursor_pointer()
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(detail.clone()).build(window, cx)
        })
        .hover(move |s| s.bg(hover))
        .when(checked, |row| row.opacity(0.55))
        .child(
            icon_button(
                SharedString::from(format!("todo-check-{}", todo.key)),
                if checked {
                    Lucide::Check
                } else {
                    Lucide::Circle
                },
                cx,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_todo(&key, cx);
            })),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(r(3.))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(r(6.))
                        .child(
                            div()
                                .flex_none()
                                .text_size(r(11.5))
                                .font_medium()
                                .text_color(theme.primary)
                                .child(todo.tag),
                        )
                        .child(div().flex_1().min_w_0().truncate().text_size(r(13.)).child(
                            if todo.text.is_empty() {
                                "Untitled task".to_owned()
                            } else {
                                todo.text
                            },
                        )),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(r(11.5))
                        .text_color(theme.muted_foreground)
                        .child(format!("{}:{}", todo.relative, todo.line)),
                ),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_file(todo.path.clone(), Some(todo.line), window, cx)
        }))
        .into_any_element();
    div()
        .w_full()
        .min_w_0()
        .px(r(6.))
        .overflow_hidden()
        .child(row)
        .into_any_element()
}

/// Return the sidebar to the file tree.
/// Inset a list row so its hover fill keeps a margin from the sidebar edge.
trait PipeRow {
    fn pipe_row(self) -> AnyElement;
}

impl PipeRow for AnyElement {
    fn pipe_row(self) -> AnyElement {
        div().w_full().px(r(6.)).child(self).into_any_element()
    }
}

// ---- Project search ---------------------------------------------------------

pub enum SearchEvent {
    Open(PathBuf, u32),
}

#[derive(Clone)]
enum SearchRow {
    File { file: usize },
    Line { file: usize, line: usize },
}

pub struct SearchPanel {
    input: Entity<InputState>,
    query: Query,
    root: Option<PathBuf>,
    results: Arc<Results>,
    rows: Vec<SearchRow>,
    collapsed: std::collections::HashSet<usize>,
    error: Option<SharedString>,
    running: Option<(Task<()>, Arc<AtomicBool>)>,
    scroll: UniformListScrollHandle,
    _subscription: Subscription,
}

impl EventEmitter<SearchEvent> for SearchPanel {}

impl SearchPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in files"));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, input, event: &InputEvent, _, cx| match event {
                InputEvent::Change => {
                    this.query.text = input.read(cx).value().to_string();
                    this.schedule(cx);
                }
                InputEvent::PressEnter { .. } => this.schedule(cx),
                _ => {}
            },
        );
        Self {
            input,
            query: Query::default(),
            root: None,
            results: Arc::default(),
            rows: Vec::new(),
            collapsed: Default::default(),
            error: None,
            running: None,
            scroll: UniformListScrollHandle::new(),
            _subscription: subscription,
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.root != root {
            self.root = root;
            self.results = Arc::default();
            self.rows.clear();
            self.schedule(cx);
        }
    }

    pub fn focus(&mut self, prefill: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            if let Some(text) = prefill {
                input.set_value(text, window, cx);
            }
            input.focus(window, cx);
        });
        if let Some(text) = Some(self.input.read(cx).value().to_string())
            && text != self.query.text
        {
            self.query.text = text;
            self.schedule(cx);
        }
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if let Some((_, cancel)) = self.running.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let query = self.query.clone();
        if query.text.trim().is_empty() {
            self.results = Arc::default();
            self.rows.clear();
            self.error = None;
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            // Debounce typing.
            cx.background_executor()
                .timer(Duration::from_millis(140))
                .await;
            if flag.load(Ordering::Relaxed) {
                return;
            }
            let background = flag.clone();
            let result = cx
                .background_executor()
                .spawn(async move { search::search(&root, &query, &background) })
                .await;
            if flag.load(Ordering::Relaxed) {
                return;
            }
            this.update(cx, |this, cx| {
                this.running = None;
                match result {
                    Ok(results) => {
                        this.error = None;
                        this.results = Arc::new(results);
                        this.collapsed.clear();
                        this.rebuild_rows();
                    }
                    Err(error) => this.error = Some(error.into()),
                }
                cx.notify();
            })
            .ok();
        });
        self.running = Some((task, cancel));
        cx.notify();
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        for (file, matches) in self.results.files.iter().enumerate() {
            self.rows.push(SearchRow::File { file });
            if !self.collapsed.contains(&file) {
                for line in 0..matches.lines.len() {
                    self.rows.push(SearchRow::Line { file, line });
                }
            }
        }
    }

    fn toggle(&mut self, option: fn(&mut Query) -> &mut bool, cx: &mut Context<Self>) {
        let flag = option(&mut self.query);
        *flag = !*flag;
        self.schedule(cx);
    }

    fn render_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let hover = theme.list_hover;
        match self.rows[ix].clone() {
            SearchRow::File { file } => {
                let matches = &self.results.files[file];
                let path = Path::new(matches.relative.as_ref());
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = path
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let collapsed = self.collapsed.contains(&file);
                h_flex()
                    .id(("search-file", ix))
                    .w_full()
                    .h(r(26.))
                    .px(r(6.))
                    .gap(r(6.))
                    .rounded(r(6.))
                    .text_size(r(13.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(
                        Icon::new(if collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .size(r(13.))
                        .text_color(theme.muted_foreground),
                    )
                    .child(file_icon(path, cx))
                    .child(div().flex_none().text_color(theme.foreground).child(name))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_size(r(12.))
                            .text_color(theme.muted_foreground)
                            .child(dir),
                    )
                    .child(
                        div()
                            .px(r(5.))
                            .rounded(r(4.))
                            .bg(theme.list_hover)
                            .text_size(r(11.5))
                            .text_color(theme.muted_foreground)
                            .child(matches.lines.len().to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&file) {
                            this.collapsed.insert(file);
                        }
                        this.rebuild_rows();
                        cx.notify();
                    }))
                    .into_any_element()
                    .pipe_row()
            }
            SearchRow::Line { file, line } => {
                let matches = &self.results.files[file];
                let found = &matches.lines[line];
                let path = matches.path.clone();
                let line_number = found.line;
                let mut runs = Vec::new();
                let base = gpui_kit::TextStyle::default();
                let _ = base;
                let font = gpui_kit::font(theme.font_family.clone());
                let mut cursor = 0;
                for range in &found.ranges {
                    if range.start > cursor {
                        runs.push(text_run(
                            range.start - cursor,
                            &font,
                            theme.sidebar_foreground,
                            None,
                        ));
                    }
                    runs.push(text_run(
                        range.end - range.start,
                        &font,
                        theme.foreground,
                        Some(theme.yellow_light),
                    ));
                    cursor = range.end;
                }
                if cursor < found.text.len() {
                    runs.push(text_run(
                        found.text.len() - cursor,
                        &font,
                        theme.sidebar_foreground,
                        None,
                    ));
                }
                h_flex()
                    .id(("search-line", ix))
                    .w_full()
                    .h(r(24.))
                    .pl(r(30.))
                    .pr(r(6.))
                    .gap(r(8.))
                    .rounded(r(6.))
                    .text_size(r(12.))
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(StyledText::new(found.text.clone()).with_runs(runs)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(r(11.5))
                            .text_color(theme.muted_foreground)
                            .child(line_number.to_string()),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SearchEvent::Open(path.clone(), line_number));
                    }))
                    .into_any_element()
                    .pipe_row()
            }
        }
    }
}

fn text_run(len: usize, font: &gpui_kit::Font, color: Hsla, background: Option<Hsla>) -> TextRun {
    TextRun {
        len,
        font: font.clone(),
        color,
        background_color: background,
        underline: None,
        strikethrough: None,
    }
}

impl Render for SearchPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let toggle = |id: &'static str, label: &'static str, on: bool, tip: &'static str| {
            let hover = theme.list_hover;
            div()
                .id(id)
                .px(r(5.))
                .h(r(20.))
                .flex()
                .items_center()
                .rounded(r(4.))
                .text_size(r(11.5))
                .font_medium()
                .cursor_pointer()
                .when(on, |d| {
                    d.bg(theme.primary.opacity(0.14)).text_color(theme.primary)
                })
                .when(!on, |d| {
                    d.text_color(theme.muted_foreground)
                        .hover(move |s| s.bg(hover))
                })
                .child(label)
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                })
        };
        let summary: SharedString = if let Some(error) = &self.error {
            error.clone()
        } else if self.running.is_some() {
            "Searching…".into()
        } else if self.query.text.is_empty() {
            "".into()
        } else if self.results.total == 0 {
            "No results".into()
        } else {
            let total = self.results.total;
            format!(
                "{total}{} {} in {}",
                if self.results.limited { "+" } else { "" },
                if total == 1 { "result" } else { "results" },
                super::review::plural(self.results.files.len(), "file", "files")
            )
            .into()
        };
        let count = self.rows.len();
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .flex_none()
                    .px(r(10.))
                    .pb(r(6.))
                    .gap(r(6.))
                    .child(
                        Input::new(&self.input)
                            .small()
                            .prefix(
                                Icon::new(IconName::Search)
                                    .size(r(14.))
                                    .text_color(theme.muted_foreground),
                            )
                            .suffix(
                                h_flex()
                                    .gap(r(1.))
                                    .child(
                                        toggle(
                                            "case",
                                            "Aa",
                                            self.query.case_sensitive,
                                            "Match case",
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.toggle(|q| &mut q.case_sensitive, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        toggle("word", "ab", self.query.whole_word, "Whole word")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle(|q| &mut q.whole_word, cx)
                                            })),
                                    )
                                    .child(
                                        toggle(
                                            "regex",
                                            ".*",
                                            self.query.regex,
                                            "Regular expression",
                                        )
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.toggle(|q| &mut q.regex, cx)
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(r(4.))
                            .text_size(r(12.))
                            .text_color(if self.error.is_some() {
                                theme.red
                            } else {
                                theme.muted_foreground
                            })
                            .child(summary),
                    ),
            )
            .child(
                uniform_list(
                    "search-results",
                    count,
                    cx.processor(|this: &mut Self, range: Range<usize>, _, cx| {
                        range.map(|ix| this.render_row(ix, cx)).collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.scroll)
                .flex_1()
                .pb(r(12.)),
            )
    }
}
