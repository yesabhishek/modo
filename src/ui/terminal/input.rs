//! What the terminal sends and recognises: keystrokes, mouse reports, and
//! pastes as bytes, plus the links and file names found in its output.
use std::path::{Path, PathBuf};

use alacritty_terminal::term::TermMode;
use gpui_kit::{Keystroke, Modifiers};

/// Translate a keystroke into the bytes a terminal application expects.
///
/// `None` leaves the key alone. Plain text is left alone on purpose: it
/// arrives through the platform's text input instead, so accents, dead keys,
/// emoji, dictation, and input methods all work.
pub fn encode_key(
    keystroke: &Keystroke,
    mode: TermMode,
    mac: bool,
    option_as_meta: bool,
) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    let key = keystroke.key.as_str();
    if m.platform {
        // The line-editing keys of every other Mac text field.
        return match key {
            _ if !mac || m.control || m.alt || m.shift => None,
            "left" => Some(vec![0x01]),
            "right" => Some(vec![0x05]),
            "backspace" => Some(vec![0x15]),
            "delete" => Some(vec![0x0b]),
            _ => None,
        };
    }
    let modifier_code = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.control as u8);
    let app_cursor = mode.contains(TermMode::APP_CURSOR);
    let csi = |final_byte: char| -> Vec<u8> {
        if modifier_code > 1 {
            format!("\x1b[1;{modifier_code}{final_byte}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    // F1 to F4 use SS3 on their own and CSI with a modifier.
    let function = |final_byte: char| -> Vec<u8> {
        if modifier_code > 1 {
            format!("\x1b[1;{modifier_code}{final_byte}").into_bytes()
        } else {
            format!("\x1bO{final_byte}").into_bytes()
        }
    };
    let tilde = |code: u8| -> Vec<u8> {
        if modifier_code > 1 {
            format!("\x1b[{code};{modifier_code}~").into_bytes()
        } else {
            format!("\x1b[{code}~").into_bytes()
        }
    };
    let alt_only = m.alt && !m.control && !m.shift;
    let bytes = match key {
        "enter" if m.alt => b"\x1b\r".to_vec(),
        // A line feed: shells run the command as usual, while Claude Code,
        // Codex, and other prompts start a new line.
        "enter" if m.shift => b"\n".to_vec(),
        "enter" => b"\r".to_vec(),
        "backspace" if m.control => b"\x08".to_vec(),
        "backspace" if m.alt => b"\x1b\x7f".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "tab" if m.shift => b"\x1b[Z".to_vec(),
        "tab" => b"\t".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "up" => csi('A'),
        "down" => csi('B'),
        "right" if alt_only && mac => b"\x1bf".to_vec(),
        "right" => csi('C'),
        "left" if alt_only && mac => b"\x1bb".to_vec(),
        "left" => csi('D'),
        "home" => csi('H'),
        "end" => csi('F'),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "delete" if alt_only && mac => b"\x1bd".to_vec(),
        "delete" => tilde(3),
        "insert" => tilde(2),
        "f1" => function('P'),
        "f2" => function('Q'),
        "f3" => function('R'),
        "f4" => function('S'),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "space" if m.control => vec![0],
        _ if m.control && !m.alt => vec![control_byte(key)?],
        // AltGr reports Ctrl+Alt and brings its own character with it.
        _ if m.control && keystroke.key_char.is_some() => return None,
        _ if m.control => vec![0x1b, control_byte(key)?],
        _ if m.alt && (!mac || option_as_meta) && key.len() == 1 && key.is_ascii() => {
            let c = key.as_bytes()[0];
            vec![0x1b, if m.shift { c.to_ascii_uppercase() } else { c }]
        }
        _ => return None,
    };
    Some(bytes)
}

fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(match c {
        'a'..='z' => (c as u8) & 0x1f,
        '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' | '/' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseReport {
    Press,
    Release,
    /// The pointer moved; the flag says whether the left button is down.
    Move(bool),
    WheelUp,
    WheelDown,
}

/// A mouse event as the running program asked to hear about it, or `None`
/// when it did not ask. `column` and `line` count from zero.
pub fn encode_mouse(
    report: MouseReport,
    column: usize,
    line: usize,
    modifiers: &Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    let base = match report {
        _ if !mode.intersects(TermMode::MOUSE_MODE) => return None,
        MouseReport::Press | MouseReport::Release => 0,
        MouseReport::Move(true)
            if mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) =>
        {
            32
        }
        MouseReport::Move(false) if mode.contains(TermMode::MOUSE_MOTION) => 35,
        MouseReport::Move(_) => return None,
        MouseReport::WheelUp => 64,
        MouseReport::WheelDown => 65,
    };
    let held =
        4 * (modifiers.shift as u8) + 8 * (modifiers.alt as u8) + 16 * (modifiers.control as u8);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if report == MouseReport::Release {
            'm'
        } else {
            'M'
        };
        return Some(
            format!("\x1b[<{};{};{}{end}", base + held, column + 1, line + 1).into_bytes(),
        );
    }
    // The original encoding: one byte each, so distant cells cannot be told.
    let button = if report == MouseReport::Release {
        3
    } else {
        base
    };
    let cell = |n: usize| u8::try_from(n + 33).ok();
    Some(vec![
        0x1b,
        b'[',
        b'M',
        32 + button + held,
        cell(column)?,
        cell(line)?,
    ])
}

/// Pasted text as the program should receive it.
pub fn encode_paste(text: &str, mode: TermMode) -> Vec<u8> {
    if mode.contains(TermMode::BRACKETED_PASTE) {
        // Drop escape characters so pasted text cannot end the paste early
        // and have the rest run as typed commands.
        let text = text.replace('\x1b', "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// File names as shell words, each followed by a space, ready to type after.
pub fn shell_words(paths: &[PathBuf], windows: bool) -> String {
    let mut words = String::new();
    for path in paths {
        let path = path.to_string_lossy();
        // A newline in a name would run whatever follows it.
        let path = path.replace(['\n', '\r', '\x1b'], "");
        let safe =
            |c: char| c.is_alphanumeric() || "/._-+,:@%~".contains(c) || (windows && c == '\\');
        if !path.is_empty() && !path.starts_with('~') && path.chars().all(safe) {
            words.push_str(&path);
        } else if windows {
            words.push_str(&format!("\"{path}\""));
        } else {
            words.push_str(&format!("'{}'", path.replace('\'', r"'\''")));
        }
        words.push(' ');
    }
    words
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Url(String),
    /// A file in the project, with the line named after it.
    File(PathBuf, Option<u32>),
}

/// Only web addresses open from the terminal, whatever a program prints.
pub fn is_web_url(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// The link under character `at` of `line`, as a character range and target.
/// `root` is where relative file names start; without it only URLs are found.
pub fn link_at(line: &[char], at: usize, root: Option<&Path>) -> Option<(usize, usize, Target)> {
    let edge = |c: char| c.is_whitespace() || c.is_control() || "\"'`<>|│".contains(c);
    if edge(*line.get(at)?) {
        return None;
    }
    let mut start = line[..at]
        .iter()
        .rposition(|c| edge(*c))
        .map_or(0, |ix| ix + 1);
    let mut end = line[at..]
        .iter()
        .position(|c| edge(*c))
        .map_or(line.len(), |ix| at + ix);
    let word: String = line[start..end].iter().collect();
    // `(https://…)` and `see:https://…` start inside a word.
    let scheme = ["https://", "http://"]
        .into_iter()
        .filter_map(|scheme| word.find(scheme))
        .min();
    if let Some(ix) = scheme {
        start += word[..ix].chars().count();
    } else {
        while start < end && "([{".contains(line[start]) {
            start += 1;
        }
    }
    // Punctuation after a link belongs to the sentence; a closing bracket
    // belongs to the link only when the link opened it.
    while end > start {
        let last = line[end - 1];
        let opener = match last {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            _ => None,
        };
        let count = |c: char| line[start..end].iter().filter(|x| **x == c).count();
        let unmatched = opener.is_some_and(|opener| count(last) > count(opener));
        if ".,;:!?".contains(last) || unmatched {
            end -= 1;
        } else {
            break;
        }
    }
    if at < start || at >= end {
        return None;
    }
    let text: String = line[start..end].iter().collect();
    if is_web_url(&text) {
        return Some((start, end, Target::Url(text)));
    }
    let (path, line_number) = split_position(&text);
    let path = root?.join(path);
    // Ignore bare words that happen to match a folder.
    path.is_file()
        .then_some((start, end, Target::File(path, line_number)))
}

/// `src/main.rs:12:5` is `src/main.rs` at line 12.
fn split_position(text: &str) -> (&str, Option<u32>) {
    let mut path = text;
    let mut numbers = Vec::new();
    while numbers.len() < 2
        && let Some((rest, number)) = path.rsplit_once(':')
        && !rest.is_empty()
        && let Ok(number) = number.parse::<u32>()
    {
        numbers.push(number);
        path = rest;
    }
    (path, numbers.last().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(text: &'static str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    fn mac(text: &'static str) -> Option<Vec<u8>> {
        encode_key(&key(text), TermMode::NONE, true, true)
    }

    #[test]
    fn keys_encode_like_xterm() {
        assert_eq!(mac("enter"), Some(b"\r".to_vec()));
        assert_eq!(mac("ctrl-c"), Some(vec![3]));
        assert_eq!(mac("up"), Some(b"\x1b[A".to_vec()));
        assert_eq!(
            encode_key(&key("up"), TermMode::APP_CURSOR, true, true),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(mac("shift-up"), Some(b"\x1b[1;2A".to_vec()));
        assert_eq!(mac("shift-tab"), Some(b"\x1b[Z".to_vec()));
        assert_eq!(mac("pagedown"), Some(b"\x1b[6~".to_vec()));
        assert_eq!(mac("shift-f1"), Some(b"\x1b[1;2P".to_vec()));
        assert_eq!(mac("cmd-c"), None);
    }

    #[test]
    fn mac_editing_keys_reach_the_shell() {
        assert_eq!(mac("cmd-left"), Some(vec![0x01]));
        assert_eq!(mac("cmd-right"), Some(vec![0x05]));
        assert_eq!(mac("cmd-backspace"), Some(vec![0x15]));
        assert_eq!(mac("alt-left"), Some(b"\x1bb".to_vec()));
        assert_eq!(mac("alt-delete"), Some(b"\x1bd".to_vec()));
        assert_eq!(mac("shift-enter"), Some(b"\n".to_vec()));
        // Elsewhere the platform key belongs to the desktop.
        assert_eq!(
            encode_key(&key("cmd-left"), TermMode::NONE, false, true),
            None
        );
    }

    #[test]
    fn text_goes_through_the_platform_input() {
        assert_eq!(mac("a"), None);
        assert_eq!(mac("shift-a"), None);
        assert_eq!(mac("space"), None);
        // Option is Meta only when asked; otherwise it types @, |, ~ and so on.
        assert_eq!(mac("alt-b"), Some(b"\x1bb".to_vec()));
        assert_eq!(encode_key(&key("alt-l"), TermMode::NONE, true, false), None);
        assert_eq!(
            encode_key(&key("alt-b"), TermMode::NONE, false, false),
            Some(b"\x1bb".to_vec())
        );
        let mut altgr = key("ctrl-alt-q");
        altgr.key_char = Some("@".into());
        assert_eq!(encode_key(&altgr, TermMode::NONE, false, false), None);
    }

    #[test]
    fn mouse_reports_follow_what_the_program_asked_for() {
        let none = Modifiers::default();
        let click = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(
            encode_mouse(MouseReport::Press, 0, 0, &none, TermMode::NONE),
            None
        );
        assert_eq!(
            encode_mouse(MouseReport::Press, 4, 2, &none, click),
            Some(b"\x1b[<0;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(MouseReport::Release, 4, 2, &none, click),
            Some(b"\x1b[<0;5;3m".to_vec())
        );
        assert_eq!(
            encode_mouse(MouseReport::Move(true), 4, 2, &none, click),
            None
        );
        assert_eq!(
            encode_mouse(
                MouseReport::Move(true),
                4,
                2,
                &none,
                click | TermMode::MOUSE_DRAG
            ),
            Some(b"\x1b[<32;5;3M".to_vec())
        );
        assert_eq!(
            encode_mouse(
                MouseReport::WheelDown,
                0,
                0,
                &none,
                TermMode::MOUSE_REPORT_CLICK
            ),
            Some(vec![0x1b, b'[', b'M', 97, 33, 33])
        );
        // The old encoding has no way to name a cell this far out.
        assert_eq!(
            encode_mouse(
                MouseReport::Press,
                300,
                0,
                &none,
                TermMode::MOUSE_REPORT_CLICK
            ),
            None
        );
    }

    #[test]
    fn a_paste_cannot_end_itself() {
        assert_eq!(
            encode_paste("ls\x1b[201~\nrm", TermMode::BRACKETED_PASTE),
            b"\x1b[200~ls[201~\nrm\x1b[201~".to_vec()
        );
        assert_eq!(encode_paste("a\r\nb\n", TermMode::NONE), b"a\rb\r".to_vec());
    }

    #[test]
    fn dropped_files_become_shell_words() {
        let paths = ["/a/b.txt", "/My Files/it's.txt", "/x\nrm -rf"].map(PathBuf::from);
        assert_eq!(
            shell_words(&paths, false),
            r"/a/b.txt '/My Files/it'\''s.txt' '/xrm -rf' "
        );
        assert_eq!(shell_words(&[PathBuf::from("/$(id)")], false), "'/$(id)' ");
    }

    fn link(text: &str, needle: &str, root: Option<&Path>) -> Option<Target> {
        let chars: Vec<char> = text.chars().collect();
        let at = text[..text.find(needle).unwrap()].chars().count();
        link_at(&chars, at, root).map(|(_, _, target)| target)
    }

    #[test]
    fn links_stop_where_the_sentence_goes_on() {
        let url = |text: &str| Some(Target::Url(text.to_owned()));
        assert_eq!(
            link("see (https://a.dev/x?y=1).", "a.dev", None),
            url("https://a.dev/x?y=1")
        );
        assert_eq!(
            link("https://en.wikipedia.org/wiki/C_(language),", "wiki/", None),
            url("https://en.wikipedia.org/wiki/C_(language)")
        );
        assert_eq!(
            link("→ Local: http://localhost:3000/", "local", None),
            url("http://localhost:3000/")
        );
        assert_eq!(link("file:///etc/passwd", "etc", None), None);
        assert_eq!(link("nothing here", "here", None), None);
    }

    #[test]
    fn file_names_open_at_their_line() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("main.rs"), "").unwrap();
        let file = |line| Some(Target::File(dir.path().join("main.rs"), line));
        let root = Some(dir.path());
        assert_eq!(link("--> main.rs:12:5", "main", root), file(Some(12)));
        assert_eq!(link("at (main.rs:7)", "main", root), file(Some(7)));
        assert_eq!(link("open main.rs.", "main", root), file(None));
        assert_eq!(link("open other.rs", "other", root), None);
    }
}
