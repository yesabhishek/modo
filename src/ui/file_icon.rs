//! The small mark that says what a file is: the logo of its language or tool,
//! or a plain picture where there is none. Shared by the tree, tabs, search,
//! changes, and Go to file.
use std::path::Path;

use gpui_kit::assets::IconName as Lucide;
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::{App, Div, Hsla, ParentElement, Styled, div};

use super::r;
use crate::files;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picture {
    Image,
    Secret,
    Braces,
    Database,
    Table,
    Text,
    Pdf,
    Shell,
    Settings,
    Font,
    Diff,
    Code,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    /// A file in `assets/file-icons`, and the color it is known by.
    Logo(&'static str, u32),
    Picture(Picture),
}

/// The embedded logo behind an asset path, for `Assets`.
pub fn logo(path: &str) -> Option<&'static [u8]> {
    macro_rules! logos {
        ($($name:literal)*) => {
            match path.strip_prefix("file-icons/")?.strip_suffix(".svg")? {
                $($name => Some(include_bytes!(concat!(
                    "../../assets/file-icons/", $name, ".svg"
                ))),)*
                _ => None,
            }
        };
    }
    logos!(
        "astro" "c" "clojure" "cplusplus" "css" "dart"
        "docker" "elixir" "erlang" "git" "gnubash" "go"
        "graphql" "haskell" "html5" "javascript" "julia" "jupyter"
        "kotlin" "latex" "less" "lua" "markdown" "mdx"
        "nim" "npm" "ocaml" "openjdk" "perl" "php"
        "prisma" "python" "r" "react" "ruby" "rust"
        "sass" "scala" "solidity" "svelte" "swift" "terraform"
        "toml" "typescript" "vuedotjs" "yaml" "zig"
    )
}

fn mark(path: &Path) -> Mark {
    use Mark::{Logo, Picture as Pic};
    let lower = |part: Option<&std::ffi::OsStr>| {
        part.map(|part| part.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };
    let name = lower(path.file_name());
    // Names that say more than their extension does.
    match name.as_str() {
        _ if name == ".env" || name.starts_with(".env.") || name.ends_with(".env") => {
            return Pic(Picture::Secret);
        }
        ".gitignore" | ".gitattributes" | ".gitmodules" | ".gitkeep" => {
            return Logo("git", 0xF03C2E);
        }
        "package.json" | "package-lock.json" | ".npmrc" => return Logo("npm", 0xCB3837),
        "makefile" | "justfile" => return Pic(Picture::Shell),
        _ if name.starts_with("dockerfile")
            || name.starts_with("docker-compose.")
            || name == ".dockerignore" =>
        {
            return Logo("docker", 0x2496ED);
        }
        _ => {}
    }
    match lower(path.extension()).as_str() {
        "js" | "mjs" | "cjs" => Logo("javascript", 0xF7DF1E),
        "ts" | "mts" | "cts" => Logo("typescript", 0x3178C6),
        "jsx" => Logo("react", 0x61DAFB),
        "tsx" => Logo("react", 0x3178C6),
        "py" | "pyi" | "pyw" => Logo("python", 0x3776AB),
        "ipynb" => Logo("jupyter", 0xF37626),
        "rs" => Logo("rust", 0xCE422B),
        "go" => Logo("go", 0x00ADD8),
        "java" => Logo("openjdk", 0xE76F00),
        "kt" | "kts" => Logo("kotlin", 0x7F52FF),
        "swift" => Logo("swift", 0xF05138),
        "rb" | "rake" | "gemspec" => Logo("ruby", 0xCC342D),
        "php" => Logo("php", 0x777BB4),
        "c" => Logo("c", 0x5C8DBC),
        "h" => Logo("c", 0x9B6BCC),
        "cpp" | "cc" | "cxx" => Logo("cplusplus", 0x00599C),
        "hpp" | "hh" | "hxx" => Logo("cplusplus", 0x9B6BCC),
        "lua" => Logo("lua", 0x4B5BD6),
        "zig" => Logo("zig", 0xF7A41D),
        "vue" => Logo("vuedotjs", 0x4FC08D),
        "svelte" => Logo("svelte", 0xFF3E00),
        "astro" => Logo("astro", 0xBC52EE),
        "html" | "htm" | "xhtml" => Logo("html5", 0xE34F26),
        "css" => Logo("css", 0x663399),
        "scss" | "sass" => Logo("sass", 0xCC6699),
        "less" => Logo("less", 0x2A5CAA),
        "yaml" | "yml" => Logo("yaml", 0xCB171E),
        "toml" => Logo("toml", 0x9C4121),
        "md" | "markdown" => Logo("markdown", 0x4A90D9),
        "mdx" => Logo("mdx", 0xF9AC00),
        "sh" | "bash" | "zsh" | "fish" => Logo("gnubash", 0x4EAA25),
        "r" => Logo("r", 0x276DC3),
        "scala" => Logo("scala", 0xDC322F),
        "dart" => Logo("dart", 0x0175C2),
        "ex" | "exs" => Logo("elixir", 0x8847B9),
        "hs" => Logo("haskell", 0x5D4F85),
        "pl" | "pm" => Logo("perl", 0x0073A1),
        "jl" => Logo("julia", 0x9558B2),
        "clj" | "cljs" | "edn" => Logo("clojure", 0x5881D8),
        "erl" | "hrl" => Logo("erlang", 0xA90533),
        "ml" | "mli" => Logo("ocaml", 0xEC6813),
        "nim" => Logo("nim", 0xFFE953),
        "graphql" | "gql" => Logo("graphql", 0xE10098),
        "prisma" => Logo("prisma", 0x5A67D8),
        "sol" => Logo("solidity", 0x7A7A7A),
        "tf" | "tfvars" => Logo("terraform", 0x844FBA),
        "tex" => Logo("latex", 0x008080),
        "json" | "jsonc" | "json5" | "geojson" => Pic(Picture::Braces),
        "sql" | "sqlite" | "db" => Pic(Picture::Database),
        "csv" | "tsv" => Pic(Picture::Table),
        "txt" | "rst" | "log" => Pic(Picture::Text),
        "pdf" => Pic(Picture::Pdf),
        "ini" | "conf" | "cfg" => Pic(Picture::Settings),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "bmp" | "ico" | "icns" => {
            Pic(Picture::Image)
        }
        "ps1" | "bat" | "cmd" => Pic(Picture::Shell),
        "ttf" | "otf" | "woff" | "woff2" => Pic(Picture::Font),
        "diff" | "patch" => Pic(Picture::Diff),
        _ if files::language_for(path) != "text" => Pic(Picture::Code),
        _ => Pic(Picture::Plain),
    }
}

/// A logo's own color, kept light or dark enough to read on the theme.
fn readable(color: u32, dark: bool) -> Hsla {
    let mut color = Hsla::from(gpui_kit::rgb(color));
    color.l = if dark {
        color.l.max(0.58)
    } else {
        color.l.min(0.46)
    };
    color
}

pub fn file_icon(path: &Path, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color) = match mark(path) {
        Mark::Logo(name, color) => (
            Icon::empty().path(format!("file-icons/{name}.svg")),
            readable(color, theme.is_dark()),
        ),
        Mark::Picture(picture) => {
            let quiet = theme.muted_foreground;
            let (icon, color) = match picture {
                Picture::Image => (Lucide::FileImage, theme.green),
                Picture::Secret => (Lucide::Lock, theme.yellow),
                Picture::Braces => (Lucide::Braces, theme.yellow),
                Picture::Database => (Lucide::Database, theme.blue),
                Picture::Table => (Lucide::Table2, theme.green),
                Picture::Text => (Lucide::FileText, quiet),
                Picture::Pdf => (Lucide::FileText, theme.red),
                Picture::Shell => (Lucide::FileTerminal, theme.green),
                Picture::Settings => (Lucide::SlidersHorizontal, quiet),
                Picture::Font => (Lucide::FileType, quiet),
                Picture::Diff => (Lucide::FileDiff, quiet),
                Picture::Code => (Lucide::FileCode, quiet),
                Picture::Plain => (Lucide::File, quiet),
            };
            (Icon::new(icon), color)
        }
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(r(16.))
        .child(icon.size(r(14.)).text_color(color))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_can_say_more_than_an_extension() {
        let of = |name: &str| mark(Path::new(name));
        for name in [".env", ".env.local", "prod.env"] {
            assert_eq!(of(name), Mark::Picture(Picture::Secret), "{name}");
        }
        assert!(matches!(of("docker-compose.yml"), Mark::Logo("docker", _)));
        assert!(matches!(of("compose.yml"), Mark::Logo("yaml", _)));
        assert!(matches!(of("App.JSX"), Mark::Logo("react", _)));
        assert_eq!(of("photo.png"), Mark::Picture(Picture::Image));
        // Not an environment file.
        assert_eq!(of("environment"), Mark::Picture(Picture::Plain));
    }

    /// Every logo `mark` names is embedded, and every embedded one is used.
    #[test]
    fn logos_are_embedded() {
        let source = include_str!("file_icon.rs");
        let named: std::collections::BTreeSet<&str> = source
            .split("Logo(\"")
            .skip(1)
            .filter_map(|rest| rest.split_once("\", 0x").map(|(name, _)| name))
            .filter(|name| !name.contains('\n'))
            .collect();
        for name in &named {
            assert!(logo(&format!("file-icons/{name}.svg")).is_some(), "{name}");
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/file-icons");
        for entry in std::fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            if let Some(name) = name.strip_suffix(".svg") {
                assert!(named.contains(name), "{name} is unused");
            }
        }
    }
}
