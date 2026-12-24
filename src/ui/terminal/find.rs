//! Find in a terminal's output, newest match first.
use alacritty_terminal::{
    index::{Boundary, Direction},
    term::search::RegexSearch,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};

use super::{view::TerminalView, *};

pub(super) struct Find {
    input: Entity<InputState>,
    missing: bool,
    _subscription: Subscription,
}

impl Find {
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.input.focus_handle(cx).contains_focused(window, cx)
    }
}

/// `text` as a pattern that matches exactly itself.
fn literal(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

impl TerminalView {
    pub(super) fn open_find(
        &mut self,
        _: &FindInTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find.is_none() {
            let selected = self.selected_text().filter(|text| !text.contains('\n'));
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Find")
                    .default_value(selected.unwrap_or_default())
            });
            let subscription =
                cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
                    InputEvent::Change => this.find_match(true, true, cx),
                    InputEvent::PressEnter { shift, .. } => this.find_match(!shift, false, cx),
                    _ => {}
                });
            self.find = Some(Find {
                input,
                missing: false,
                _subscription: subscription,
            });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Select the next match, so it can be copied. `restart` looks again from
    /// the latest output, for when the query changed.
    pub(super) fn find_match(&mut self, older: bool, restart: bool, cx: &mut Context<Self>) {
        let Some(query) = self
            .find
            .as_ref()
            .map(|find| find.input.read(cx).value().to_string())
        else {
            return;
        };
        let mut found = false;
        if let Some(term) = self.term() {
            let mut term = term.lock();
            let bottom = GridPoint::new(term.bottommost_line(), term.last_column());
            let current = term
                .selection
                .as_ref()
                .filter(|_| !restart)
                .and_then(|selection| selection.to_range(&*term));
            term.selection = None;
            if !query.is_empty()
                && let Ok(mut pattern) = RegexSearch::new(&literal(&query))
            {
                let (origin, direction, side) = match (current, older) {
                    (Some(at), true) => (
                        at.start.sub(&*term, Boundary::None, 1),
                        Direction::Left,
                        Side::Right,
                    ),
                    (Some(at), false) => (
                        at.end.add(&*term, Boundary::None, 1),
                        Direction::Right,
                        Side::Left,
                    ),
                    (None, _) => (bottom, Direction::Left, Side::Right),
                };
                if let Some(hit) = term.search_next(&mut pattern, origin, direction, side, None) {
                    let mut selection =
                        Selection::new(SelectionType::Simple, *hit.start(), Side::Left);
                    selection.update(*hit.end(), Side::Right);
                    term.selection = Some(selection);
                    term.scroll_to_point(*hit.start());
                    found = true;
                }
            }
        }
        if let Some(find) = &mut self.find {
            find.missing = !found && !query.is_empty();
        }
        cx.notify();
    }

    pub(super) fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let theme = cx.theme().clone();
        let step = |id: &'static str, icon: IconName, tip: &'static str, older: bool| {
            icon_button(id, icon, cx)
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.find_match(older, false, cx)))
        };
        Some(
            h_flex()
                .key_context("TerminalFind")
                .absolute()
                .top(r(4.))
                .right(r(22.))
                .p(r(4.))
                .gap(r(2.))
                .occlude()
                .rounded(r(8.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_md()
                .on_action(
                    cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)),
                )
                .child(div().w(r(200.)).child(Input::new(&find.input).small()))
                .when(find.missing, |bar| {
                    bar.child(
                        div()
                            .px(r(6.))
                            .text_size(r(12.))
                            .text_color(theme.muted_foreground)
                            .child("No matches"),
                    )
                })
                .child(step("find-older", IconName::ChevronUp, "Older match", true))
                .child(step(
                    "find-newer",
                    IconName::ChevronDown,
                    "Newer match",
                    false,
                ))
                .child(
                    icon_button("find-close", IconName::Close, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_match_themselves() {
        assert_eq!(literal("a.b (c)"), r"a\.b \(c\)");
        assert!(RegexSearch::new(&literal(r"[x]{2}\d+$^|~&#-*?")).is_ok());
    }
}
