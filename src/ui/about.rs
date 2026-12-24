//! Who made Modo and which version this is, shared by the About dialog and
//! the About page in Settings.
use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme, Icon, WindowExt, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
};

use super::r;
use crate::brand;

/// The mark, name, version, and what Modo is for, centred.
pub fn identity(cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .flex_none()
        .items_center()
        .child(super::welcome::logo(r(56.), cx))
        .child(
            div()
                .pt(r(12.))
                .text_size(r(20.))
                .line_height(r(26.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(brand::NAME),
        )
        .child(
            div()
                .pt(r(2.))
                .text_size(r(12.))
                .text_color(theme.muted_foreground)
                .child(format!("Version {}", brand::VERSION)),
        )
        .child(
            div()
                .pt(r(10.))
                .text_size(r(13.))
                .text_color(theme.sidebar_foreground)
                .child(brand::TAGLINE),
        )
        .into_any_element()
}

/// The pages worth opening, as (icon, label, what it leads to, address).
pub fn links() -> [(Lucide, &'static str, &'static str, String); 3] {
    [
        (
            Lucide::Code,
            "Source code",
            "GitHub",
            brand::REPOSITORY.to_owned(),
        ),
        (
            Lucide::ScrollText,
            "Release notes",
            "",
            format!("{}/releases", brand::REPOSITORY),
        ),
        (
            Lucide::Globe,
            "Website",
            brand::PUBLISHER_URL
                .trim_start_matches("https://")
                .trim_start_matches("www."),
            brand::PUBLISHER_URL.to_owned(),
        ),
    ]
}

/// A full-width row that opens a page in the browser.
pub fn link_row(
    icon: Lucide,
    label: &'static str,
    detail: &'static str,
    url: String,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let hover = theme.list_hover;
    let quiet = theme.muted_foreground;
    h_flex()
        .id(SharedString::from(format!("link-{label}")))
        .w_full()
        .h(r(36.))
        .px(r(12.))
        .gap(r(10.))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(Icon::new(icon).size(r(15.)).text_color(quiet))
        .child(div().flex_1().truncate().text_size(r(13.)).child(label))
        .when(!detail.is_empty(), |row| {
            row.child(div().text_size(r(12.)).text_color(quiet).child(detail))
        })
        .child(
            Icon::new(Lucide::ArrowUpRight)
                .size(r(14.))
                .text_color(quiet),
        )
        .on_click(move |_, _, cx| cx.open_url(&url))
        .into_any_element()
}

pub fn colophon(cx: &App) -> AnyElement {
    div()
        .w_full()
        .text_center()
        .text_size(r(11.5))
        .text_color(cx.theme().muted_foreground)
        .child(format!("Made by {} · MIT license", brand::PUBLISHER))
        .into_any_element()
}

pub fn open(window: &mut Window, cx: &mut App) {
    if window.has_active_dialog(cx) {
        return;
    }
    window.open_dialog(cx, |dialog, window, cx| {
        let rows = links()
            .into_iter()
            .map(|(icon, label, detail, url)| link_row(icon, label, detail, url, cx))
            .collect();
        dialog
            .w(r(360.).to_pixels(window.rem_size()))
            .centered()
            .p(r(20.))
            .rounded(r(12.))
            .bg(cx.theme().popover)
            .close_button(true)
            .child(
                v_flex()
                    .w_full()
                    .min_w_0()
                    .pt(r(12.))
                    .gap(r(20.))
                    .child(identity(cx))
                    .child(super::settings_view::group("", rows, cx))
                    .child(colophon(cx)),
            )
    });
}
