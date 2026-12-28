//! One terminal session: the shell process, its grid, and how it is painted.
use std::ops::Range;

use super::{
    find::Find,
    input::{MouseReport, Target},
    *,
};

// ---- Session ----------------------------------------------------------------

#[derive(Clone)]
pub(super) struct Listener(mpsc::UnboundedSender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.unbounded_send(event);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct GridSize {
    columns: usize,
    lines: usize,
    cell_width: Pixels,
    line_height: Pixels,
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

impl GridSize {
    fn window_size(&self) -> WindowSize {
        WindowSize {
            num_lines: self.lines as u16,
            num_cols: self.columns as u16,
            cell_width: f32::from(self.cell_width) as u16,
            cell_height: f32::from(self.line_height) as u16,
        }
    }
}

pub struct TerminalView {
    term: Option<Arc<FairMutex<Term<Listener>>>>,
    notifier: Option<Notifier>,
    /// The process id of the running shell.
    shell: Option<u32>,
    /// Everything needed to start the shell, held until the first layout
    /// knows the real grid size, so the prompt never draws at a wrong width.
    pending: Option<Spawn>,
    pub focus: FocusHandle,
    pub title: SharedString,
    /// The program name, shown when the shell's own title is just `user@host:path`.
    program: SharedString,
    pub exited: bool,
    error: Option<SharedString>,
    size: GridSize,
    origin: Point<Pixels>,
    width: Pixels,
    scroll_remainder: f32,
    drag: Option<Drag>,
    /// Where the pointer last was, so a selection can grow as the text scrolls.
    pointer: Point<Pixels>,
    autoscroll: Option<Task<()>>,
    /// The cell last told to a program that follows the mouse.
    reported: Option<(usize, usize)>,
    /// The link under the pointer while the modifier that opens it is held.
    link: Option<Link>,
    /// Where file names in the output are looked up.
    root: Option<PathBuf>,
    /// Text an input method is still composing, drawn at the cursor.
    marked: Option<String>,
    pub(super) find: Option<Find>,
    _events: Task<()>,
    _focus: [Subscription; 2],
}

/// What the pointer is doing while its button is down.
#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Select,
    /// Moving the scrollbar, held this far below the top of its thumb.
    Scrollbar(f32),
    /// The running program asked for the mouse and is being told about it.
    Report,
}

struct Link {
    start: GridPoint,
    end: GridPoint,
    target: Target,
}

struct Spawn {
    id: u64,
    options: tty::Options,
    listener: Listener,
}

/// The program to start, run directly rather than through `/usr/bin/login`,
/// which would print a "Last login" banner on macOS.
fn tty_shell(profile: &Profile) -> tty::Shell {
    // On Windows the program goes into a command line unescaped, so a path
    // with spaces (C:\Program Files\...) must arrive quoted.
    let program =
        if cfg!(windows) && profile.program.contains(' ') && !profile.program.starts_with('"') {
            format!("\"{}\"", profile.program)
        } else {
            profile.program.clone()
        };
    tty::Shell::new(program, profile.args.clone())
}

/// Shell prompts often title the terminal `user@host:~/path`; that is noise in a tab.
fn clean_title(title: &str, program: &str) -> SharedString {
    let title = title.trim();
    let user_host_path = title
        .split_once(':')
        .is_some_and(|(left, _)| left.contains('@') && !left.contains(' '));
    if title.is_empty() || user_host_path {
        program.to_owned().into()
    } else {
        title.to_owned().into()
    }
}

impl TerminalView {
    pub(super) fn new(
        id: u64,
        cwd: Option<PathBuf>,
        profile: Option<Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let size = GridSize {
            columns: 100,
            lines: 24,
            cell_width: px(8.),
            line_height: px(17.),
        };
        let (tx, mut rx) = mpsc::unbounded();
        let profile = profile.or_else(|| {
            let settings = Settings::get(cx);
            shells::resolve(&settings.terminal_profile, &settings.terminal_shell)
        });
        let program = match &profile {
            // A custom command is better named by what it runs.
            Some(p) if p.name == shells::CUSTOM => p
                .program
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("shell")
                .trim_end_matches(".exe")
                .to_owned(),
            Some(p) => p.name.clone(),
            None => "PowerShell".into(),
        };
        let shell = profile.as_ref().map(tty_shell);
        let mut env = HashMap::new();
        env.insert("TERM".to_owned(), "xterm-256color".to_owned());
        env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
        env.insert("TERM_PROGRAM".to_owned(), crate::brand::NAME.to_owned());
        env.insert(
            "TERM_PROGRAM_VERSION".to_owned(),
            crate::brand::VERSION.to_owned(),
        );
        // Apps opened from the Finder have no locale, which garbles accents.
        if is_mac()
            && ["LANG", "LC_ALL", "LC_CTYPE"]
                .iter()
                .all(|v| std::env::var_os(v).is_none())
        {
            env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
        }
        let root = cwd.clone();
        let options = tty::Options {
            shell,
            // `\\?\C:\...` paths make PowerShell treat local scripts as remote
            // and break path completion.
            working_directory: cwd
                .filter(|p| p.is_dir())
                .map(|p| dunce::simplified(&p).to_path_buf()),
            drain_on_exit: true,
            env,
            #[cfg(target_os = "windows")]
            escape_args: true,
        };
        let events = cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                // Coalesce bursts of output into one repaint.
                let mut events = vec![event];
                while let Ok(more) = rx.try_recv() {
                    events.push(more);
                }
                let alive = this
                    .update(cx, |this, cx| {
                        for event in events {
                            this.handle_event(event, cx);
                        }
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        let focus = cx.focus_handle();
        // Editors and prompts dim or reload when they are told about focus.
        let on_focus = cx.on_focus(&focus, window, |this, _, _| this.report_focus(b"\x1b[I"));
        let on_blur = cx.on_blur(&focus, window, |this, _, cx| {
            this.marked = None;
            this.link = None;
            this.report_focus(b"\x1b[O");
            cx.notify();
        });
        Self {
            term: None,
            notifier: None,
            shell: None,
            pending: Some(Spawn {
                id,
                options,
                listener: Listener(tx),
            }),
            focus,
            title: program.clone().into(),
            program: program.into(),
            exited: false,
            error: None,
            size,
            origin: Point::default(),
            width: px(0.),
            scroll_remainder: 0.,
            drag: None,
            pointer: Point::default(),
            autoscroll: None,
            reported: None,
            link: None,
            root,
            marked: None,
            find: None,
            _events: events,
            _focus: [on_focus, on_blur],
        }
    }

    /// Start the shell at `size`. Called once, from the first layout.
    fn start(&mut self, size: GridSize) {
        let Some(spawn) = self.pending.take() else {
            return;
        };
        self.size = size;
        let config = Config {
            scrolling_history: SCROLLBACK,
            // Programs may copy (tmux, Neovim over SSH) but never read the
            // clipboard: output must not be able to read a pasted password.
            osc52: Osc52::OnlyCopy,
            ..Config::default()
        };
        match tty::new(&spawn.options, size.window_size(), spawn.id) {
            Ok(pty) => {
                let shell = processes::shell_id(&pty);
                let term = Arc::new(FairMutex::new(Term::new(
                    config,
                    &size,
                    spawn.listener.clone(),
                )));
                match EventLoop::new(term.clone(), spawn.listener, pty, true, false) {
                    Ok(event_loop) => {
                        self.notifier = Some(Notifier(event_loop.channel()));
                        let _ = event_loop.spawn();
                        self.shell = shell.inspect(|pid| processes::track(*pid));
                        self.term = Some(term);
                    }
                    Err(e) => self.error = Some(format!("Cannot start the terminal: {e}").into()),
                }
            }
            Err(e) => self.error = Some(format!("Cannot start a shell: {e}").into()),
        }
    }

    fn handle_event(&mut self, event: TermEvent, cx: &mut Context<Self>) {
        match event {
            TermEvent::Title(title) => self.title = clean_title(&title, &self.program),
            TermEvent::ResetTitle => self.title = self.program.clone(),
            TermEvent::PtyWrite(text) => self.write(text.into_bytes()),
            TermEvent::ClipboardStore(_, text) if text.len() <= MAX_CLIPBOARD_WRITE => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                cx.emit(TerminalEvent::ClipboardWritten);
            }
            TermEvent::TextAreaSizeRequest(format) => {
                self.write(format(self.size.window_size()).into_bytes())
            }
            TermEvent::ColorRequest(index, format) => {
                let theme = cx.theme().clone();
                let color = default_color(index, &theme);
                let rgba = color.to_rgb();
                let rgb = Rgb {
                    r: (rgba.r * 255.) as u8,
                    g: (rgba.g * 255.) as u8,
                    b: (rgba.b * 255.) as u8,
                };
                self.write(format(rgb).into_bytes());
            }
            TermEvent::Exit | TermEvent::ChildExit(_) => {
                self.exited = true;
                if let Some(shell) = self.shell.take() {
                    processes::forget(shell);
                }
            }
            _ => {}
        }
    }

    fn report_focus(&self, bytes: &'static [u8]) {
        if self.mode().contains(TermMode::FOCUS_IN_OUT) {
            self.write(bytes);
        }
    }

    /// End the shell and every program it started, so their ports are free.
    pub fn shutdown(&mut self) {
        let Some(Notifier(sender)) = self.notifier.take() else {
            return;
        };
        let close = move || {
            let _ = sender.send(Msg::Shutdown);
        };
        match self.shell.take() {
            Some(shell) => processes::stop(shell, close),
            None => close(),
        }
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(notifier) = &self.notifier {
            notifier.notify(bytes);
        }
    }

    pub(super) fn input(&mut self, bytes: impl Into<Cow<'static, [u8]>>) {
        if let Some(term) = &self.term {
            let mut term = term.lock();
            term.scroll_display(Scroll::Bottom);
            term.selection = None;
        }
        self.write(bytes);
    }

    fn resize(&mut self, size: GridSize) {
        if self.pending.is_some() {
            self.start(size);
            return;
        }
        if size == self.size {
            return;
        }
        self.size = size;
        if let Some(term) = &self.term {
            term.lock().resize(size);
        }
        if let Some(notifier) = &mut self.notifier {
            notifier.on_resize(size.window_size());
        }
    }

    fn has_selection(&self) -> bool {
        self.term
            .as_ref()
            .is_some_and(|t| t.lock().selection.as_ref().is_some_and(|s| !s.is_empty()))
    }

    fn mode(&self) -> TermMode {
        self.term
            .as_ref()
            .map(|t| *t.lock().mode())
            .unwrap_or(TermMode::NONE)
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let m = &keystroke.modifiers;
        // Off macOS, Ctrl+C copies a selection like Windows Terminal; with
        // nothing selected it interrupts as usual.
        if !is_mac()
            && keystroke.key == "c"
            && m.control
            && !m.shift
            && !m.alt
            && self.has_selection()
        {
            self.copy(&Copy, window, cx);
            if let Some(term) = &self.term {
                term.lock().selection = None;
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let mode = self.mode();
        // Shift with the paging keys reads back through the output, unless a
        // full-screen program has the whole view.
        if m.shift && !m.control && !m.alt && !mode.contains(TermMode::ALT_SCREEN) {
            let scroll = match keystroke.key.as_str() {
                "pageup" => Some(Scroll::PageUp),
                "pagedown" => Some(Scroll::PageDown),
                "home" => Some(Scroll::Top),
                "end" => Some(Scroll::Bottom),
                _ => None,
            };
            if let Some(scroll) = scroll {
                self.scroll(scroll);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }
        let option_as_meta = Settings::get(cx).terminal_option_meta;
        if let Some(bytes) = input::encode_key(keystroke, mode, is_mac(), option_as_meta) {
            self.input(bytes);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn scroll(&self, scroll: Scroll) {
        if let Some(term) = &self.term {
            term.lock().scroll_display(scroll);
        }
    }

    /// The cell under a point, counted from the top left of what is showing.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize) {
        let along = |distance: Pixels, cell: Pixels, count: usize| {
            let cells = f32::from(distance).max(0.) / f32::from(cell).max(1.);
            (cells as usize).min(count.saturating_sub(1))
        };
        (
            along(
                position.x - self.origin.x,
                self.size.cell_width,
                self.size.columns,
            ),
            along(
                position.y - self.origin.y,
                self.size.line_height,
                self.size.lines,
            ),
        )
    }

    /// Tell the running program about the mouse, if it asked. Holding Shift
    /// keeps the mouse for selecting text.
    fn report_mouse(
        &self,
        report: MouseReport,
        position: Point<Pixels>,
        modifiers: &Modifiers,
    ) -> bool {
        if modifiers.shift {
            return false;
        }
        let (column, line) = self.cell_at(position);
        let mode = self.mode();
        match input::encode_mouse(report, column, line, modifiers, mode) {
            Some(bytes) => {
                self.write(bytes);
                true
            }
            None => false,
        }
    }

    /// The web address or project file at a point, if any.
    fn link_at(&self, position: Point<Pixels>) -> Option<Link> {
        let (at, _) = self.grid_point(position);
        let term = self.term.as_ref()?.lock();
        let grid = term.grid();
        // A program can attach an address to any text (OSC 8).
        if let Some(link) = grid[at].hyperlink() {
            let same = |column: &usize| {
                let cell = &grid[at.line][Column(*column)];
                cell.hyperlink().as_ref() == Some(&link)
            };
            let start = (0..=at.column.0).rev().take_while(same).last()?;
            let end = (at.column.0..term.columns()).take_while(same).last()?;
            let uri = link.uri().to_owned();
            return input::is_web_url(&uri).then_some(Link {
                start: GridPoint::new(at.line, Column(start)),
                end: GridPoint::new(at.line, Column(end)),
                target: Target::Url(uri),
            });
        }
        // Long addresses wrap, so read the whole logical line.
        let (first, last) = (term.line_search_left(at), term.line_search_right(at));
        let mut text = Vec::new();
        let mut points = Vec::new();
        let mut index = None;
        for cell in grid.iter_from(first).take(MAX_LINK_LINE) {
            if points.is_empty() && cell.point != first {
                // `iter_from` starts after its point.
                text.push(grid[first].c);
                points.push(first);
            }
            if cell.point > last {
                break;
            }
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            points.push(cell.point);
        }
        for (ix, point) in points.iter().enumerate() {
            if *point <= at {
                index = Some(ix);
            }
        }
        drop(term);
        let (start, end, target) = input::link_at(&text, index?, self.root.as_deref())?;
        Some(Link {
            start: points[start],
            end: points[end - 1],
            target,
        })
    }

    /// Underline the link under the pointer while Cmd (or Ctrl) is held.
    fn update_link(&mut self, held: bool, cx: &mut Context<Self>) {
        let link = held.then(|| self.link_at(self.pointer)).flatten();
        if link.is_some() || self.link.is_some() {
            self.link = link;
            cx.notify();
        }
    }

    /// Height and top of the scrollbar thumb, when there is anything above.
    fn thumb(&self) -> Option<(f32, f32)> {
        let term = self.term.as_ref()?.lock();
        let (history, offset) = (term.grid().history_size(), term.grid().display_offset());
        drop(term);
        thumb(
            history,
            offset,
            self.size.lines,
            f32::from(self.size.line_height) * self.size.lines as f32,
        )
    }

    fn drag_scrollbar(&self, held: f32) {
        let (Some((height, _)), Some(term)) = (self.thumb(), &self.term) else {
            return;
        };
        let track = f32::from(self.size.line_height) * self.size.lines as f32 - height;
        let top = f32::from(self.pointer.y - self.origin.y) - held;
        let mut term = term.lock();
        let history = term.grid().history_size() as f32;
        let from_top = (top / track.max(1.)).clamp(0., 1.) * history;
        let wanted = (history - from_top).round() as i32;
        let offset = term.grid().display_offset() as i32;
        term.scroll_display(Scroll::Delta(wanted - offset));
    }

    fn grid_point(&self, position: Point<Pixels>) -> (GridPoint, Side) {
        let x = f32::from(position.x - self.origin.x).max(0.);
        let cell = f32::from(self.size.cell_width).max(1.);
        let (column, line) = self.cell_at(position);
        let side = if x % cell > cell / 2. {
            Side::Right
        } else {
            Side::Left
        };
        let offset = self
            .term
            .as_ref()
            .map(|t| t.lock().grid().display_offset())
            .unwrap_or(0);
        (
            viewport_to_point(offset, GridPoint::new(line, Column(column))),
            side,
        )
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        self.pointer = event.position;
        // The strip beside the text belongs to the scrollbar.
        let right = self.origin.x + self.size.cell_width * self.size.columns as f32;
        let edge = right.max(self.origin.x + self.width - px(4.));
        if event.position.x >= edge
            && let Some((height, top)) = self.thumb()
        {
            let y = f32::from(event.position.y - self.origin.y);
            let held = if (top..top + height).contains(&y) {
                y - top
            } else {
                height / 2.
            };
            self.drag = Some(Drag::Scrollbar(held));
            self.drag_scrollbar(held);
            cx.notify();
            return;
        }
        if event.modifiers.secondary(cx)
            && let Some(link) = self.link_at(event.position)
        {
            match link.target {
                Target::Url(url) => cx.open_url(&url),
                Target::File(path, line) => cx.emit(TerminalEvent::Open(path, line)),
            }
            return;
        }
        if self.report_mouse(MouseReport::Press, event.position, &event.modifiers) {
            self.reported = Some(self.cell_at(event.position));
            self.drag = Some(Drag::Report);
            return;
        }
        let (point, side) = self.grid_point(event.position);
        // Shift-click grows the selection, across any amount of scrolling.
        if event.modifiers.shift && self.has_selection() {
            self.extend_selection();
            self.drag = Some(Drag::Select);
            cx.notify();
            return;
        }
        let kind = match event.click_count {
            2 => SelectionType::Semantic,
            3 => SelectionType::Lines,
            // Like most terminals: Option or Alt drags out a rectangle.
            _ if event.modifiers.alt => SelectionType::Block,
            _ => SelectionType::Simple,
        };
        if let Some(term) = &self.term {
            term.lock().selection = Some(Selection::new(kind, point, side));
        }
        self.drag = Some(Drag::Select);
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.pointer = event.position;
        match self.drag {
            Some(_) if event.pressed_button != Some(MouseButton::Left) => {
                // The button came up where no window could see it.
                self.drag = None;
                return;
            }
            Some(Drag::Select) => self.extend_selection(),
            Some(Drag::Scrollbar(held)) => {
                self.drag_scrollbar(held);
                cx.notify();
                return;
            }
            Some(Drag::Report) | None => {
                let cell = self.cell_at(event.position);
                let down = self.drag.is_some();
                if self.reported != Some(cell) {
                    self.reported = Some(cell);
                    self.report_mouse(MouseReport::Move(down), event.position, &event.modifiers);
                }
                if !down {
                    self.update_link(event.modifiers.secondary(cx), cx);
                }
                return;
            }
        }
        if self.overshoot() != 0 && self.autoscroll.is_none() {
            self.autoscroll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(40))
                        .await;
                    let more = this.update(cx, |this, cx| {
                        let lines = this.overshoot();
                        if this.drag != Some(Drag::Select) || lines == 0 {
                            this.autoscroll = None;
                            return false;
                        }
                        if let Some(term) = &this.term {
                            term.lock().scroll_display(Scroll::Delta(lines));
                        }
                        this.extend_selection();
                        cx.notify();
                        true
                    });
                    if !more.unwrap_or(false) {
                        break;
                    }
                }
            }));
        }
        cx.notify();
    }

    /// Lines to scroll while a selection is dragged past the top (positive)
    /// or bottom (negative) edge, faster the further out the pointer is.
    fn overshoot(&self) -> i32 {
        let line = f32::from(self.size.line_height).max(1.);
        let y = f32::from(self.pointer.y - self.origin.y);
        let bottom = line * self.size.lines as f32;
        if y < 0. {
            (1. - y / line).min(10.) as i32
        } else if y > bottom {
            -((1. + (y - bottom) / line).min(10.) as i32)
        } else {
            0
        }
    }

    fn extend_selection(&self) {
        let (point, side) = self.grid_point(self.pointer);
        if let Some(term) = &self.term
            && let Some(selection) = term.lock().selection.as_mut()
        {
            selection.update(point, side);
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.take() == Some(Drag::Report) {
            self.report_mouse(MouseReport::Release, event.position, &event.modifiers);
            return;
        }
        self.autoscroll = None;
        if let Some(term) = &self.term {
            let mut term = term.lock();
            if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
                term.selection = None;
            }
        }
        if Settings::get(cx).terminal_copy_on_select
            && let Some(text) = self.selected_text()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        #[cfg(target_os = "linux")]
        if let Some(text) = self.selected_text() {
            cx.write_to_primary(ClipboardItem::new_string(text));
        }
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    fn paste_primary(&mut self, _: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
            self.input(input::encode_paste(&text, self.mode()));
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let line_height = f32::from(self.size.line_height).max(1.);
        let lines = match event.delta {
            ScrollDelta::Lines(delta) => delta.y,
            ScrollDelta::Pixels(delta) => f32::from(delta.y) / line_height,
        } + self.scroll_remainder;
        let whole = lines.trunc() as i32;
        self.scroll_remainder = lines.fract();
        if whole == 0 {
            return;
        }
        let mode = self.mode();
        let report = if whole > 0 {
            MouseReport::WheelUp
        } else {
            MouseReport::WheelDown
        };
        if self.drag != Some(Drag::Select)
            && self.report_mouse(report, event.position, &event.modifiers)
        {
            for _ in 1..whole.unsigned_abs() {
                self.report_mouse(report, event.position, &event.modifiers);
            }
            return;
        }
        if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
            && !event.modifiers.shift
        {
            // Full-screen apps (less, vim) expect arrow keys for the wheel.
            let key: &[u8] = if whole > 0 {
                if mode.contains(TermMode::APP_CURSOR) {
                    b"\x1bOA"
                } else {
                    b"\x1b[A"
                }
            } else if mode.contains(TermMode::APP_CURSOR) {
                b"\x1bOB"
            } else {
                b"\x1b[B"
            };
            let bytes: Vec<u8> = key.repeat(whole.unsigned_abs() as usize);
            self.write(bytes);
        } else if let Some(term) = &self.term {
            term.lock().scroll_display(Scroll::Delta(whole));
        }
        self.pointer = event.position;
        if self.drag == Some(Drag::Select) {
            self.extend_selection();
        }
        cx.notify();
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        let text = self.term.as_ref()?.lock().selection_to_string()?;
        (!text.is_empty()).then_some(text)
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let files = item.entries().iter().find_map(|entry| match entry {
            ClipboardEntry::ExternalPaths(paths) => Some(paths.paths().to_vec()),
            _ => None,
        });
        if let Some(files) = files.filter(|files| !files.is_empty()) {
            self.paste_files(&files, cx);
        } else if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            self.input(input::encode_paste(&text, self.mode()));
        } else if !item.entries().is_empty() {
            // An image: Ctrl+V is how agents such as Claude Code pick it up.
            self.input(vec![0x16]);
        }
        cx.notify();
    }

    fn paste_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let words = input::shell_words(paths, cfg!(windows));
        self.input(input::encode_paste(&words, self.mode()));
        cx.notify();
    }

    fn clear(&mut self, _: &Clear, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(term) = &self.term {
            let mut term = term.lock();
            term.grid_mut().clear_history();
        }
        // Form feed asks the shell to redraw its prompt at the top.
        self.input(b"\x0c".to_vec());
        cx.notify();
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(term) = &self.term {
            let mut term = term.lock();
            let start = GridPoint::new(Line(-(term.grid().history_size() as i32)), Column(0));
            let end = GridPoint::new(
                Line(term.screen_lines() as i32 - 1),
                Column(term.columns() - 1),
            );
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(end, Side::Right);
            term.selection = Some(selection);
        }
        cx.notify();
    }

    pub(super) fn term(&self) -> Option<&Arc<FairMutex<Term<Listener>>>> {
        self.term.as_ref()
    }

    /// Whether typing goes to this terminal or its find bar.
    pub(super) fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
            || self
                .find
                .as_ref()
                .is_some_and(|find| find.has_focus(window, cx))
    }
}

/// What the scripted smoke test looks at.
#[cfg(feature = "capture")]
impl TerminalView {
    pub fn capture_text(&self) -> String {
        let Some(term) = &self.term else {
            return String::new();
        };
        let term = term.lock();
        let start = GridPoint::new(term.topmost_line(), Column(0));
        let end = GridPoint::new(term.bottommost_line(), term.last_column());
        term.bounds_to_string(start, end)
    }

    pub fn capture_selection(&self) -> Option<String> {
        self.selected_text()
    }

    pub fn capture_offset(&self) -> usize {
        self.term
            .as_ref()
            .map_or(0, |term| term.lock().grid().display_offset())
    }

    /// The middle of a cell in window coordinates; it may lie past the edges.
    pub fn capture_cell(&self, column: f32, line: f32) -> Point<Pixels> {
        point(
            self.origin.x + self.size.cell_width * (column + 0.5),
            self.origin.y + self.size.line_height * (line + 0.5),
        )
    }

    /// The lowest row showing `text` at its start.
    pub fn capture_row(&self, text: &str) -> Option<usize> {
        let term = self.term.as_ref()?.lock();
        let offset = term.grid().display_offset() as i32;
        (0..self.size.lines).rev().find(|row| {
            let line = Line(*row as i32 - offset);
            let end = GridPoint::new(line, term.last_column());
            term.bounds_to_string(GridPoint::new(line, Column(0)), end)
                .starts_with(text)
        })
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> gpui_kit::FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let theme = cx.theme().clone();
        let above = self
            .term
            .as_ref()
            .is_some_and(|term| term.lock().grid().display_offset() > 0);
        let menu_view = cx.weak_entity();
        let terminal = div()
            .id("terminal")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .pl(r(12.))
            .pr(r(12.))
            .pt(r(2.))
            .pb(r(6.))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.focus.focus(window, cx);
                this.paste_files(paths.paths(), cx);
            }))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::clear))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::open_find))
            // The Edit menu sends the text field's version of these.
            .on_action(
                cx.listener(|this, _: &field::Copy, window, cx| this.copy(&Copy, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &field::Paste, window, cx| this.paste(&Paste, window, cx)),
            )
            .on_action(cx.listener(|this, _: &field::SelectAll, window, cx| {
                this.select_all(&SelectAll, window, cx)
            }));
        #[cfg(target_os = "linux")]
        let terminal =
            terminal.on_mouse_down(MouseButton::Middle, cx.listener(Self::paste_primary));
        let terminal = match &self.error {
            Some(error) => terminal
                .text_size(r(13.))
                .text_color(theme.red)
                .child(error.clone())
                .into_any_element(),
            None => terminal
                .child(TerminalElement {
                    view: cx.entity(),
                    focused,
                })
                .context_menu(move |menu, window, cx| {
                    let Some(view) = menu_view.upgrade() else {
                        return menu;
                    };
                    view.update(cx, |view, cx| {
                        view.focus.focus(window, cx);
                        let selected = view.has_selection();
                        menu.action_context(view.focus.clone())
                            .min_w(px(190.))
                            .menu_with_disabled("Copy", Box::new(Copy), !selected)
                            .menu("Paste", Box::new(Paste))
                            .menu("Select all", Box::new(SelectAll))
                            .separator()
                            .menu("Find…", Box::new(FindInTerminal))
                            .menu("Clear", Box::new(Clear))
                            .separator()
                            .menu("Split side by side", Box::new(SplitTerminalHorizontal))
                            .menu("Split above and below", Box::new(SplitTerminalVertical))
                            .menu("New terminal", Box::new(NewTerminal))
                    })
                })
                .into_any_element(),
        };
        div()
            .relative()
            .size_full()
            .child(terminal)
            .when(above, |root| {
                root.child(
                    div().absolute().right(r(22.)).bottom(r(12.)).child(
                        icon_button("term-latest", IconName::ArrowDown, cx)
                            .size(r(26.))
                            .rounded_full()
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .occlude()
                            .tooltip(|window, cx| {
                                Tooltip::new("Back to the latest output").build(window, cx)
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.scroll(Scroll::Bottom);
                                this.focus.focus(window, cx);
                                cx.notify();
                            })),
                    ),
                )
            })
            .children(self.render_find(cx))
    }
}

// ---- Painting ---------------------------------------------------------------

/// Height and top of a scrollbar thumb on a track of `height`, or `None`
/// while everything fits.
fn thumb(history: usize, offset: usize, lines: usize, height: f32) -> Option<(f32, f32)> {
    if history == 0 || height <= 0. {
        return None;
    }
    let thumb = (height * lines as f32 / (history + lines) as f32)
        .max(24.)
        .min(height);
    let from_top = history.saturating_sub(offset) as f32 / history as f32;
    Some((thumb, (height - thumb) * from_top))
}

/// Receives text from the platform: typing, dead keys, input methods, the
/// emoji picker, and dictation.
struct TerminalInput {
    view: Entity<TerminalView>,
    cursor: Bounds<Pixels>,
}

impl InputHandler for TerminalInput {
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut App,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(&mut self, _: &mut Window, cx: &mut App) -> Option<Range<usize>> {
        let marked = self.view.read(cx).marked.as_ref()?;
        Some(0..marked.encode_utf16().count())
    }

    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<String> {
        None
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            view.marked = None;
            if !text.is_empty() {
                view.input(text.replace('\n', "\r").into_bytes());
            }
            cx.notify();
        });
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            view.marked = (!text.is_empty()).then(|| text.to_owned());
            view.scroll(Scroll::Bottom);
            cx.notify();
        });
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut App) {
        self.view.update(cx, |view, cx| {
            view.marked = None;
            cx.notify();
        });
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<Bounds<Pixels>> {
        Some(self.cursor)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut App,
    ) -> Option<usize> {
        None
    }

    /// Holding a key repeats it, as programs like Vim expect.
    fn apple_press_and_hold_enabled(&mut self) -> bool {
        false
    }

    fn prefers_ime_for_printable_keys(&mut self, _: &mut Window, _: &mut App) -> bool {
        true
    }
}

struct TerminalElement {
    view: Entity<TerminalView>,
    focused: bool,
}

struct Run {
    line: usize,
    column: usize,
    /// Grid cells covered, kept so extending a run never recounts its text.
    cells: usize,
    text: String,
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

struct Prepared {
    font: Font,
    font_size: Pixels,
    cell_width: Pixels,
    line_height: Pixels,
    backgrounds: Vec<(usize, usize, usize, Hsla)>,
    selections: Vec<(usize, usize, usize)>,
    runs: Vec<Run>,
    cursor: Option<(usize, usize, CursorShape, Hsla)>,
    selection_color: Hsla,
    links: Vec<(usize, usize, usize)>,
    /// The cursor's cell, for composed text and the input method's window.
    caret: (usize, usize),
    marked: Option<String>,
    thumb: Option<(f32, f32)>,
    hitbox: Hitbox,
    pointer: CursorStyle,
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<Prepared>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Prepared> {
        let theme = Theme::global(cx).clone();
        let settings = Settings::get(cx);
        let font_size = px(settings.terminal_font_size * settings.zoom);
        let font = gpui_kit::font(theme.mono_font_family.clone());
        let text_system = window.text_system().clone();
        let font_id = text_system.resolve_font(&font);
        let cell_width = text_system
            .advance(font_id, font_size, 'm')
            .map(|s| s.width)
            .unwrap_or(font_size * 0.6);
        let line_height = (font_size * 1.35).round();
        let columns =
            ((f32::from(bounds.size.width) / f32::from(cell_width)).floor() as usize).max(2);
        let lines =
            ((f32::from(bounds.size.height) / f32::from(line_height)).floor() as usize).max(1);
        let size = GridSize {
            columns,
            lines,
            cell_width,
            line_height,
        };
        let focused = self.focused;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.view.update(cx, |view, _| {
            view.origin = bounds.origin;
            view.width = bounds.size.width;
            view.resize(size);
            let term = view.term.clone()?;
            let term = term.lock();
            let content = term.renderable_content();
            let colors = content.colors;
            let offset = content.display_offset;
            let default_bg = theme.background;
            let mut backgrounds = Vec::new();
            let mut runs: Vec<Run> = Vec::new();
            let mut row_bg: Option<(usize, usize, usize, Hsla)> = None;
            for indexed in content.display_iter {
                let Some(at) = point_to_viewport(offset, indexed.point) else {
                    continue;
                };
                let (line, column) = (at.line, at.column.0);
                let cell = &indexed.cell;
                let flags = cell.flags;
                let mut fg = resolve(cell.fg, colors, &theme);
                let mut bg = resolve(cell.bg, colors, &theme);
                if flags.contains(Flags::INVERSE) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if flags.contains(Flags::DIM) {
                    fg = fg.opacity(0.66);
                }
                // Backgrounds: merge horizontal spans of the same color.
                if bg != default_bg && !matches!(cell.bg, AnsiColor::Named(NamedColor::Background))
                    || flags.contains(Flags::INVERSE)
                {
                    match &mut row_bg {
                        Some((l, _, end, color))
                            if *l == line && *end == column && *color == bg =>
                        {
                            *end = column + 1
                        }
                        _ => {
                            if let Some(span) = row_bg.take() {
                                backgrounds.push(span);
                            }
                            row_bg = Some((line, column, column + 1, bg));
                        }
                    }
                }
                if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    continue;
                }
                if cell.c == ' ' && !flags.intersects(Flags::UNDERLINE | Flags::STRIKEOUT) {
                    continue;
                }
                if flags.contains(Flags::HIDDEN) {
                    continue;
                }
                let bold = flags.contains(Flags::BOLD);
                let italic = flags.contains(Flags::ITALIC);
                let underline = flags.intersects(Flags::ALL_UNDERLINES);
                let strike = flags.contains(Flags::STRIKEOUT);
                let wide = flags.contains(Flags::WIDE_CHAR);
                let extends = runs.last().is_some_and(|last: &Run| {
                    last.line == line
                        && last.column + last.cells == column
                        && last.color == fg
                        && last.bold == bold
                        && last.italic == italic
                        && last.underline == underline
                        && last.strike == strike
                        && !last.text.ends_with('\u{0}')
                });
                if extends && !wide {
                    let last = runs.last_mut().unwrap();
                    last.text.push(cell.c);
                    last.cells += 1;
                } else {
                    runs.push(Run {
                        line,
                        column,
                        cells: if wide { 2 } else { 1 },
                        text: cell.c.to_string(),
                        color: fg,
                        bold,
                        italic,
                        underline,
                        strike,
                    });
                    if wide {
                        // A wide glyph ends its run so the next cell restarts at its own column.
                        runs.push(Run {
                            line,
                            column: column + 2,
                            cells: 0,
                            text: String::new(),
                            color: fg,
                            bold,
                            italic,
                            underline,
                            strike,
                        });
                    }
                }
                for zero_width in cell.zerowidth().into_iter().flatten() {
                    if let Some(last) = runs.last_mut() {
                        last.text.push(*zero_width);
                    }
                }
            }
            if let Some(span) = row_bg.take() {
                backgrounds.push(span);
            }
            runs.retain(|run| !run.text.is_empty());
            let mut selections = Vec::new();
            if let Some(range) = content.selection {
                let start = point_to_viewport(offset, range.start);
                let end = point_to_viewport(offset, range.end);
                let first = start.map_or(0, |p| p.line);
                let last = end.map_or(0, |p| p.line).min(lines.saturating_sub(1));
                if let Some(end) = end {
                    for line in first..=last {
                        let from = match start {
                            Some(start) if start.line == line => start.column.0,
                            _ => 0,
                        };
                        let to = if end.line == line {
                            end.column.0 + 1
                        } else {
                            columns
                        };
                        if range.is_block {
                            selections.push((line, range.start.column.0, range.end.column.0 + 1));
                        } else {
                            selections.push((line, from, to));
                        }
                    }
                }
            }
            let cursor = (content.mode.contains(TermMode::SHOW_CURSOR) && offset == 0)
                .then(|| {
                    let at = point_to_viewport(offset, content.cursor.point)?;
                    let shape = if focused {
                        content.cursor.shape
                    } else {
                        CursorShape::HollowBlock
                    };
                    Some((at.line, at.column.0, shape, theme.foreground))
                })
                .flatten();
            let caret = point_to_viewport(offset, content.cursor.point)
                .map_or((0, 0), |at| (at.line, at.column.0));
            let mut links = Vec::new();
            if let Some(link) = &view.link {
                for line in link.start.line.0..=link.end.line.0 {
                    let Some(at) = point_to_viewport(offset, GridPoint::new(Line(line), Column(0)))
                        .filter(|at| at.line < lines)
                    else {
                        continue;
                    };
                    let from = if line == link.start.line.0 {
                        link.start.column.0
                    } else {
                        0
                    };
                    let to = if line == link.end.line.0 {
                        link.end.column.0 + 1
                    } else {
                        columns
                    };
                    links.push((at.line, from, to));
                }
            }
            let height = f32::from(line_height) * lines as f32;
            let thumb = thumb(term.grid().history_size(), offset, lines, height);
            let pointer = if view.link.is_some() {
                CursorStyle::PointingHand
            } else if content.mode.intersects(TermMode::MOUSE_MODE) {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            };
            Some(Prepared {
                links,
                caret,
                marked: view.marked.clone(),
                thumb,
                hitbox,
                pointer,
                font: font.clone(),
                font_size,
                cell_width,
                line_height,
                backgrounds,
                selections,
                runs,
                cursor,
                selection_color: theme.selection,
            })
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepared: &mut Option<Prepared>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(p) = prepared.take() else { return };
        let origin = bounds.origin;
        let at = |line: usize, column: usize| {
            point(
                origin.x + p.cell_width * column as f32,
                origin.y + p.line_height * line as f32,
            )
        };
        let theme_bg = cx.theme().background;
        let theme_fg = cx.theme().foreground;
        window.set_cursor_style(p.pointer, &p.hitbox);
        let focus = self.view.read(cx).focus.clone();
        let cursor = Bounds::new(at(p.caret.0, p.caret.1), size(p.cell_width, p.line_height));
        let handler = TerminalInput {
            view: self.view.clone(),
            cursor,
        };
        window.handle_input(&focus, handler, cx);
        // Listen on the window, so a drag keeps going outside the pane.
        let view = self.view.clone();
        let hitbox = p.hitbox.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase.bubble() && (view.read(cx).drag.is_some() || hitbox.is_hovered(window)) {
                view.update(cx, |view, cx| view.on_mouse_move(event, window, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase.bubble() && event.button == MouseButton::Left && view.read(cx).drag.is_some() {
                view.update(cx, |view, cx| view.on_mouse_up(event, window, cx));
            }
        });
        let view = self.view.clone();
        let hitbox = p.hitbox.clone();
        window.on_modifiers_changed(move |event: &ModifiersChangedEvent, window, cx| {
            let held = event.modifiers.secondary(cx) && hitbox.is_hovered(window);
            view.update(cx, |view, cx| view.update_link(held, cx));
        });
        window.paint_layer(|window| {
            for (line, start, end, color) in &p.backgrounds {
                window.paint_quad(fill(
                    Bounds::new(
                        at(*line, *start),
                        size(p.cell_width * (end - start) as f32, p.line_height),
                    ),
                    *color,
                ));
            }
            for (line, start, end) in &p.selections {
                if end > start {
                    window.paint_quad(fill(
                        Bounds::new(
                            at(*line, *start),
                            size(p.cell_width * (end - start) as f32, p.line_height),
                        ),
                        p.selection_color,
                    ));
                }
            }
            let mut cursor_text = None;
            if let Some((line, column, shape, color)) = p.cursor {
                let origin = at(line, column);
                match shape {
                    CursorShape::Beam => window.paint_quad(fill(
                        Bounds::new(origin, size(px(2.), p.line_height)),
                        color,
                    )),
                    CursorShape::Underline => window.paint_quad(fill(
                        Bounds::new(
                            point(origin.x, origin.y + p.line_height - px(2.)),
                            size(p.cell_width, px(2.)),
                        ),
                        color,
                    )),
                    CursorShape::HollowBlock => window.paint_quad(outline(
                        Bounds::new(origin, size(p.cell_width, p.line_height)),
                        color,
                        gpui_kit::BorderStyle::Solid,
                    )),
                    CursorShape::Hidden => {}
                    CursorShape::Block => {
                        window.paint_quad(fill(
                            Bounds::new(origin, size(p.cell_width, p.line_height)),
                            color,
                        ));
                        cursor_text = Some((line, column));
                    }
                }
            }
            for run in &p.runs {
                let mut font = p.font.clone();
                if run.bold {
                    font.weight = FontWeight::BOLD;
                }
                if run.italic {
                    font.style = FontStyle::Italic;
                }
                let mut color = run.color;
                if let Some((line, column)) = cursor_text
                    && run.line == line
                    && run.column == column
                    && run.text.chars().count() == 1
                {
                    color = theme_bg;
                }
                let text_run = TextRun {
                    len: run.text.len(),
                    font,
                    color,
                    background_color: None,
                    underline: run.underline.then(|| gpui_kit::UnderlineStyle {
                        thickness: px(1.),
                        color: Some(run.color),
                        wavy: false,
                    }),
                    strikethrough: run.strike.then(|| gpui_kit::StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(run.color),
                    }),
                };
                let shaped = window.text_system().shape_line(
                    SharedString::from(run.text.clone()),
                    p.font_size,
                    &[text_run],
                    Some(p.cell_width),
                );
                let _ = shaped.paint(
                    at(run.line, run.column),
                    p.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
            for (line, start, end) in &p.links {
                let left = at(*line, *start);
                window.paint_quad(fill(
                    Bounds::new(
                        point(left.x, left.y + p.line_height - px(2.)),
                        size(p.cell_width * (end - start) as f32, px(1.)),
                    ),
                    theme_fg,
                ));
            }
            if let Some((height, top)) = p.thumb {
                window.paint_quad(
                    fill(
                        Bounds::new(
                            point(bounds.right() + px(3.), origin.y + px(top)),
                            size(px(5.), px(height)),
                        ),
                        theme_fg.opacity(0.18),
                    )
                    .corner_radii(px(2.5)),
                );
            }
        });
        if let Some(marked) = p.marked.filter(|_| self.focused) {
            let run = TextRun {
                len: marked.len(),
                font: p.font.clone(),
                color: theme_fg,
                background_color: None,
                underline: Some(gpui_kit::UnderlineStyle {
                    thickness: px(1.),
                    color: Some(theme_fg),
                    wavy: false,
                }),
                strikethrough: None,
            };
            let shaped = window.text_system().shape_line(
                SharedString::from(marked),
                p.font_size,
                &[run],
                None,
            );
            window.paint_layer(|window| {
                window.paint_quad(fill(
                    Bounds::new(cursor.origin, size(shaped.width, p.line_height)),
                    theme_bg,
                ));
                let _ = shaped.paint(
                    cursor.origin,
                    p.line_height,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            });
        }
    }
}

fn resolve(
    color: AnsiColor,
    colors: &alacritty_terminal::term::color::Colors,
    theme: &Theme,
) -> Hsla {
    match color {
        AnsiColor::Spec(rgb) => rgb_to_hsla(rgb),
        AnsiColor::Named(named) => colors[named]
            .map(rgb_to_hsla)
            .unwrap_or_else(|| default_color(named as usize, theme)),
        AnsiColor::Indexed(index) => colors[index as usize]
            .map(rgb_to_hsla)
            .unwrap_or_else(|| default_color(index as usize, theme)),
    }
}

fn rgb_to_hsla(rgb: Rgb) -> Hsla {
    gpui_kit::Rgba {
        r: rgb.r as f32 / 255.,
        g: rgb.g as f32 / 255.,
        b: rgb.b as f32 / 255.,
        a: 1.,
    }
    .into()
}

fn hex(value: u32) -> Hsla {
    gpui_kit::rgb(value).into()
}

/// The 256-color palette, with the first 16 tuned to the active theme.
fn default_color(index: usize, theme: &Theme) -> Hsla {
    let dark = theme.is_dark();
    let ansi: [u32; 16] = if dark {
        [
            0x3a3a3a, 0xe06c6a, 0x6db38a, 0xd6a85a, 0x6f9be0, 0xb48ee0, 0x5fb3b3, 0xd4d4d4,
            0x6e6e6e, 0xf08a87, 0x86c99d, 0xe6bd73, 0x8db2ef, 0xc8a6ec, 0x7ecaca, 0xffffff,
        ]
    } else {
        [
            0x37352f, 0xd44c47, 0x448361, 0xb88a1e, 0x337ea9, 0x9065b0, 0x2b8a8a, 0xb4b3af,
            0x787774, 0xe03e3e, 0x2f9e62, 0xcb912f, 0x2383e2, 0xa66ac8, 0x3aa3a3, 0x37352f,
        ]
    };
    match index {
        0..16 => hex(ansi[index]),
        16..232 => {
            let i = index - 16;
            let level = |v: usize| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            hex((level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6))
        }
        232..256 => {
            let v = 8 + (index as u32 - 232) * 10;
            hex((v << 16) | (v << 8) | v)
        }
        256 => theme.foreground, // Foreground
        257 => theme.background, // Background
        258 => theme.foreground, // Cursor
        259..=266 => default_color(index - 259, theme).opacity(0.66), // Dim colors
        267 => theme.foreground, // BrightForeground
        268 => theme.foreground.opacity(0.66), // DimForeground
        _ => theme.foreground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_titles_collapse_to_the_program_name() {
        assert_eq!(clean_title("dev@laptop: ~/code/demo", "zsh"), "zsh");
        assert_eq!(clean_title("cargo test", "zsh"), "cargo test");
        assert_eq!(clean_title("", "zsh"), "zsh");
        assert_eq!(clean_title("vim notes: draft", "zsh"), "vim notes: draft");
    }

    #[test]
    fn the_scrollbar_thumb_spans_the_history() {
        assert_eq!(thumb(0, 0, 20, 400.), None);
        // At the latest output the thumb rests on the bottom, at the oldest on the top.
        assert_eq!(thumb(20, 0, 20, 400.), Some((200., 200.)));
        assert_eq!(thumb(20, 20, 20, 400.), Some((200., 0.)));
        // A long history still leaves something to hold.
        assert_eq!(thumb(10_000, 0, 20, 400.), Some((24., 376.)));
    }

    #[test]
    fn palette_has_a_color_for_every_index() {
        let theme = Theme::default();
        for index in 0..=268 {
            let _ = default_color(index, &theme);
        }
    }
}
