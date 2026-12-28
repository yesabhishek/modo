//! The small mark that says what a file is: a few letters for code and
//! documents, a picture where that reads faster. Shared by the tree, tabs,
//! search, changes, and Go to file.
use std::path::Path;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::{
    App, Div, FontWeight, Hsla, ParentElement, Styled, div, prelude::FluentBuilder as _,
};

use super::r;
use crate::files;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Red,
    Yellow,
    Green,
    Blue,
    Purple,
    Quiet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picture {
    Image,
    Secret,
    Shell,
    Git,
    Container,
    Settings,
    Font,
    Diff,
    Code,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    Letters(&'static str),
    Picture(Picture),
}

fn mark(path: &Path) -> (Mark, Tone) {
    use Mark::{Letters, Picture as Pic};
    let lower = |part: Option<&std::ffi::OsStr>| {
        part.map(|part| part.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let name = lower(path.file_name());
    // Names that say more than their extension does.
    match name.as_str() {
        _ if name == ".env" || name.starts_with(".env.") || name.ends_with(".env") => {
            return (Pic(Picture::Secret), Tone::Yellow);
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => {
            return (Pic(Picture::Git), Tone::Red);
        }
        "makefile" | "justfile" => return (Pic(Picture::Shell), Tone::Green),
        _ if name.starts_with("dockerfile")
            || name.starts_with("docker-compose.")
            || name == ".dockerignore" =>
        {
            return (Pic(Picture::Container), Tone::Blue);
        }
        _ => {}
    }
    match lower(path.extension()).as_str() {
        "js" | "mjs" | "cjs" => (Letters("JS"), Tone::Yellow),
        "jsx" => (Letters("JSX"), Tone::Yellow),
        "ts" | "mts" | "cts" => (Letters("TS"), Tone::Blue),
        "tsx" => (Letters("TSX"), Tone::Blue),
        "py" | "pyi" => (Letters("PY"), Tone::Green),
        "ipynb" => (Letters("NB"), Tone::Yellow),
        "rs" => (Letters("RS"), Tone::Red),
        "go" => (Letters("GO"), Tone::Blue),
        "java" => (Letters("JV"), Tone::Red),
        "kt" | "kts" => (Letters("KT"), Tone::Purple),
        "swift" => (Letters("SW"), Tone::Red),
        "rb" => (Letters("RB"), Tone::Red),
        "php" => (Letters("PHP"), Tone::Purple),
        "c" => (Letters("C"), Tone::Blue),
        "h" | "hpp" | "hh" => (Letters("H"), Tone::Purple),
        "cpp" | "cc" | "cxx" => (Letters("C++"), Tone::Blue),
        "cs" => (Letters("C#"), Tone::Green),
        "lua" => (Letters("LUA"), Tone::Blue),
        "zig" => (Letters("ZIG"), Tone::Yellow),
        "vue" => (Letters("VUE"), Tone::Green),
        "svelte" => (Letters("SV"), Tone::Red),
        "html" | "htm" => (Letters("<>"), Tone::Red),
        "xml" => (Letters("XML"), Tone::Quiet),
        "css" => (Letters("CSS"), Tone::Blue),
        "scss" | "sass" | "less" => (Letters("CSS"), Tone::Purple),
        "sql" => (Letters("SQL"), Tone::Purple),
        "csv" | "tsv" => (Letters("CSV"), Tone::Green),
        "json" | "jsonc" | "json5" => (Letters("{ }"), Tone::Yellow),
        "yaml" | "yml" => (Letters("YML"), Tone::Purple),
        "md" | "markdown" => (Letters("MD"), Tone::Blue),
        "mdx" => (Letters("MDX"), Tone::Blue),
        "txt" | "rst" | "log" => (Letters("TXT"), Tone::Quiet),
        "pdf" => (Letters("PDF"), Tone::Red),
        "toml" | "ini" | "conf" | "cfg" => (Pic(Picture::Settings), Tone::Quiet),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "bmp" | "ico" | "icns" => {
            (Pic(Picture::Image), Tone::Green)
        }
        "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd" => {
            (Pic(Picture::Shell), Tone::Green)
        }
        "ttf" | "otf" | "woff" | "woff2" => (Pic(Picture::Font), Tone::Quiet),
        "diff" | "patch" => (Pic(Picture::Diff), Tone::Quiet),
        _ if files::language_for(path) != "text" => (Pic(Picture::Code), Tone::Quiet),
        _ => (Pic(Picture::Plain), Tone::Quiet),
    }
}

pub fn file_icon(path: &Path, cx: &App) -> Div {
    let theme = cx.theme();
    let (mark, tone) = mark(path);
    let color: Hsla = match tone {
        Tone::Red => theme.red,
        Tone::Yellow => theme.yellow,
        Tone::Green => theme.green,
        Tone::Blue => theme.blue,
        Tone::Purple => theme.magenta,
        Tone::Quiet => theme.muted_foreground,
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(r(18.))
        .h(r(14.))
        .text_color(color)
        .map(|el| match mark {
            Mark::Letters(letters) => el
                .rounded(r(3.))
                .bg(color.opacity(0.14))
                .text_size(r(if letters.len() > 2 { 7.5 } else { 8.5 }))
                .line_height(r(14.))
                .font_weight(FontWeight::BOLD)
                .whitespace_nowrap()
                .child(letters),
            Mark::Picture(picture) => el.child(
                Icon::new(match picture {
                    Picture::Image => Lucide::FileImage,
                    Picture::Secret => Lucide::Lock,
                    Picture::Shell => Lucide::FileTerminal,
                    Picture::Git => Lucide::GitBranch,
                    Picture::Container => Lucide::Layers,
                    Picture::Settings => Lucide::SlidersHorizontal,
                    Picture::Font => Lucide::FileType,
                    Picture::Diff => Lucide::FileDiff,
                    Picture::Code => Lucide::FileCode,
                    Picture::Plain => Lucide::File,
                })
                .size(r(14.))
                .text_color(color),
            ),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_can_say_more_than_an_extension() {
        let of = |name: &str| mark(Path::new(name)).0;
        for name in [".env", ".env.local", "prod.env"] {
            assert_eq!(of(name), Mark::Picture(Picture::Secret), "{name}");
        }
        assert_eq!(of("docker-compose.yml"), Mark::Picture(Picture::Container));
        assert_eq!(of("compose.yml"), Mark::Letters("YML"));
        assert_eq!(of("App.JSX"), Mark::Letters("JSX"));
        assert_eq!(of("photo.png"), Mark::Picture(Picture::Image));
        // Not an environment file.
        assert_eq!(of("environment"), Mark::Picture(Picture::Plain));
    }
}
