use std::ffi::c_int;
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;

/// Outcome of reading a single interactive REPL line.
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Line(String),
    Interrupted,
    Eof,
}

// Linux termios constants (from <bits/termios*.h>).
const TCSANOW: c_int = 0;
const ICRNL: u32 = 0o000_400;
const IXON: u32 = 0o002_000;
const ISIG: u32 = 0o000_001;
const ICANON: u32 = 0o000_002;
const ECHO: u32 = 0o000_010;
const IEXTEN: u32 = 0o100_000;
const VTIME: usize = 5;
const VMIN: usize = 6;
const NCCS: usize = 32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Termios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; NCCS],
    c_ispeed: u32,
    c_ospeed: u32,
}

unsafe extern "C" {
    fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
}

/// RAII guard that puts a TTY file descriptor into non-canonical, no-echo mode
/// and always restores the previous terminal attributes on drop.
struct RawModeGuard {
    fd: c_int,
    orig: Termios,
}

impl RawModeGuard {
    fn enter(fd: c_int) -> io::Result<Self> {
        let mut orig = MaybeUninit::<Termios>::zeroed();
        // SAFETY: `orig` is a valid writable `Termios` buffer and `tcgetattr` initializes it on 0.
        if unsafe { tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `tcgetattr` succeeded and populated `orig`.
        let orig = unsafe { orig.assume_init() };

        let mut raw = orig;
        raw.c_iflag &= !(ICRNL | IXON);
        raw.c_lflag &= !(ICANON | ECHO | ISIG | IEXTEN);
        raw.c_cc[VMIN] = 1;
        raw.c_cc[VTIME] = 0;

        // SAFETY: `raw` is a valid initialized `Termios` struct.
        if unsafe { tcsetattr(fd, TCSANOW, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self { fd, orig })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        // SAFETY: restoring the previously captured `Termios` state.
        let _ = unsafe { tcsetattr(self.fd, TCSANOW, &self.orig) };
    }
}

/// Interactive line editor with cursor movement, editing shortcuts, and in-session history.
#[derive(Default)]
pub struct LineEditor {
    history: Vec<String>,
}

impl LineEditor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one line interactively from stdin while temporarily placing the terminal
    /// in non-canonical mode so arrow keys and editing shortcuts work natively on Linux.
    pub fn read_line(&mut self, prompt: &str) -> io::Result<LineRead> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let _guard = RawModeGuard::enter(stdin.as_raw_fd())?;
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        self.read_line_from(&mut reader, &mut writer, prompt)
    }

    /// Reads one edited line from arbitrary `Read`/`Write` streams (used directly in tests).
    pub fn read_line_from<R: Read, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
        prompt: &str,
    ) -> io::Result<LineRead> {
        let mut buf: Vec<char> = Vec::new();
        let mut cursor: usize = 0;
        let mut history_idx: Option<usize> = None;
        let mut draft: Vec<char> = Vec::new();

        render_line(writer, prompt, &buf, cursor)?;

        while let Some(b) = read_byte(reader)? {
            match b {
                // Enter (CR or LF)
                b'\r' | b'\n' => {
                    move_cursor_to_end(writer, buf.len(), cursor)?;
                    writer.write_all(b"\n")?;
                    writer.flush()?;

                    let line: String = buf.into_iter().collect();
                    let trimmed = line.trim();
                    if !trimmed.is_empty()
                        && self.history.last().map(String::as_str) != Some(trimmed)
                    {
                        self.history.push(trimmed.to_string());
                    }
                    return Ok(LineRead::Line(line));
                }
                // Ctrl+C: cancel current input line and re-prompt cleanly
                0x03 => {
                    move_cursor_to_end(writer, buf.len(), cursor)?;
                    writer.write_all(b"^C\n")?;
                    writer.flush()?;
                    return Ok(LineRead::Interrupted);
                }
                // Ctrl+D: EOF on empty line, forward-delete when non-empty
                0x04 => {
                    if buf.is_empty() {
                        return Ok(LineRead::Eof);
                    }
                    if cursor < buf.len() {
                        buf.remove(cursor);
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+A: Home
                0x01 => {
                    if cursor != 0 {
                        cursor = 0;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+B: Left
                0x02 => {
                    if cursor > 0 {
                        cursor -= 1;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+E: End
                0x05 => {
                    if cursor != buf.len() {
                        cursor = buf.len();
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+F: Right
                0x06 => {
                    if cursor < buf.len() {
                        cursor += 1;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Backspace (DEL 0x7f or Ctrl+H 0x08)
                0x7f | 0x08 => {
                    if cursor > 0 {
                        cursor -= 1;
                        buf.remove(cursor);
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+K: kill to end of line
                0x0b => {
                    if cursor < buf.len() {
                        buf.truncate(cursor);
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+L: clear screen and redraw
                0x0c => {
                    writer.write_all(b"\x1b[2J\x1b[H")?;
                    render_line(writer, prompt, &buf, cursor)?;
                }
                // Ctrl+N: history next
                0x0e => {
                    if history_next(&self.history, &mut history_idx, &draft, &mut buf, &mut cursor) {
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+P: history previous
                0x10 => {
                    if history_prev(&self.history, &mut history_idx, &mut draft, &mut buf, &mut cursor) {
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+U: kill to start of line
                0x15 => {
                    if cursor > 0 {
                        buf.drain(..cursor);
                        cursor = 0;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Ctrl+W: delete previous word
                0x17 => {
                    let start = word_left(&buf, cursor);
                    if start < cursor {
                        buf.drain(start..cursor);
                        cursor = start;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Escape sequences (arrow keys, Home/End/Delete, Ctrl+Arrow, Alt+B/F)
                0x1b => {
                    if let Some(action) = parse_escape_sequence(reader)? {
                        let changed = match action {
                            EscAction::Left => {
                                if cursor > 0 {
                                    cursor -= 1;
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::Right => {
                                if cursor < buf.len() {
                                    cursor += 1;
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::Up => history_prev(
                                &self.history,
                                &mut history_idx,
                                &mut draft,
                                &mut buf,
                                &mut cursor,
                            ),
                            EscAction::Down => history_next(
                                &self.history,
                                &mut history_idx,
                                &draft,
                                &mut buf,
                                &mut cursor,
                            ),
                            EscAction::Home => {
                                if cursor != 0 {
                                    cursor = 0;
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::End => {
                                if cursor != buf.len() {
                                    cursor = buf.len();
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::Delete => {
                                if cursor < buf.len() {
                                    buf.remove(cursor);
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::WordLeft => {
                                let target = word_left(&buf, cursor);
                                if target != cursor {
                                    cursor = target;
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::WordRight => {
                                let target = word_right(&buf, cursor);
                                if target != cursor {
                                    cursor = target;
                                    true
                                } else {
                                    false
                                }
                            }
                            EscAction::DeleteWordLeft => {
                                let start = word_left(&buf, cursor);
                                if start < cursor {
                                    buf.drain(start..cursor);
                                    cursor = start;
                                    true
                                } else {
                                    false
                                }
                            }
                        };
                        if changed {
                            render_line(writer, prompt, &buf, cursor)?;
                        }
                    }
                }
                // Printable ASCII
                0x20..=0x7e => {
                    buf.insert(cursor, b as char);
                    cursor += 1;
                    render_line(writer, prompt, &buf, cursor)?;
                }
                // Multi-byte UTF-8 character
                0x80..=0xff => {
                    if let Some(ch) = read_utf8_char(reader, b)? {
                        buf.insert(cursor, ch);
                        cursor += 1;
                        render_line(writer, prompt, &buf, cursor)?;
                    }
                }
                // Other control characters are ignored
                _ => {}
            }
        }

        if buf.is_empty() {
            Ok(LineRead::Eof)
        } else {
            Ok(LineRead::Line(buf.into_iter().collect()))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscAction {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Delete,
    WordLeft,
    WordRight,
    DeleteWordLeft,
}

fn read_byte<R: Read>(reader: &mut R) -> io::Result<Option<u8>> {
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(byte[0])),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

fn read_utf8_char<R: Read>(reader: &mut R, first: u8) -> io::Result<Option<char>> {
    let expected_len = if first & 0b1110_0000 == 0b1100_0000 {
        2
    } else if first & 0b1111_0000 == 0b1110_0000 {
        3
    } else if first & 0b1111_1000 == 0b1111_0000 {
        4
    } else {
        return Ok(None);
    };

    let mut bytes = [0u8; 4];
    bytes[0] = first;
    for slot in bytes.iter_mut().take(expected_len).skip(1) {
        match read_byte(reader)? {
            Some(next) => *slot = next,
            None => return Ok(None),
        }
    }

    Ok(std::str::from_utf8(&bytes[..expected_len])
        .ok()
        .and_then(|s| s.chars().next()))
}

fn parse_escape_sequence<R: Read>(reader: &mut R) -> io::Result<Option<EscAction>> {
    let Some(b1) = read_byte(reader)? else {
        return Ok(None);
    };

    match b1 {
        // CSI sequence: ESC [ <params> <final>
        b'[' => {
            let mut params = String::new();
            let final_byte = loop {
                let Some(b) = read_byte(reader)? else {
                    return Ok(None);
                };
                if (0x40..=0x7e).contains(&b) {
                    break b;
                }
                if params.len() < 16 {
                    params.push(b as char);
                }
            };

            let action = match (params.as_str(), final_byte) {
                ("", b'D') => Some(EscAction::Left),
                ("", b'C') => Some(EscAction::Right),
                ("", b'A') => Some(EscAction::Up),
                ("", b'B') => Some(EscAction::Down),
                ("", b'H') | ("1", b'~') | ("7", b'~') => Some(EscAction::Home),
                ("", b'F') | ("4", b'~') | ("8", b'~') => Some(EscAction::End),
                ("3", b'~') => Some(EscAction::Delete),
                ("1;5", b'D') | ("5", b'D') | ("1;3", b'D') => Some(EscAction::WordLeft),
                ("1;5", b'C') | ("5", b'C') | ("1;3", b'C') => Some(EscAction::WordRight),
                _ => None,
            };
            Ok(action)
        }
        // SS3 sequence: ESC O <final>
        b'O' => {
            let Some(b2) = read_byte(reader)? else {
                return Ok(None);
            };
            let action = match b2 {
                b'D' => Some(EscAction::Left),
                b'C' => Some(EscAction::Right),
                b'A' => Some(EscAction::Up),
                b'B' => Some(EscAction::Down),
                b'H' => Some(EscAction::Home),
                b'F' => Some(EscAction::End),
                _ => None,
            };
            Ok(action)
        }
        b'b' | b'B' => Ok(Some(EscAction::WordLeft)),
        b'f' | b'F' => Ok(Some(EscAction::WordRight)),
        0x7f | 0x08 => Ok(Some(EscAction::DeleteWordLeft)),
        _ => Ok(None),
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_left(buf: &[char], mut cursor: usize) -> usize {
    while cursor > 0 && !is_word_char(buf[cursor - 1]) {
        cursor -= 1;
    }
    while cursor > 0 && is_word_char(buf[cursor - 1]) {
        cursor -= 1;
    }
    cursor
}

fn word_right(buf: &[char], mut cursor: usize) -> usize {
    while cursor < buf.len() && !is_word_char(buf[cursor]) {
        cursor += 1;
    }
    while cursor < buf.len() && is_word_char(buf[cursor]) {
        cursor += 1;
    }
    cursor
}

fn history_prev(
    history: &[String],
    history_idx: &mut Option<usize>,
    draft: &mut Vec<char>,
    buf: &mut Vec<char>,
    cursor: &mut usize,
) -> bool {
    if history.is_empty() {
        return false;
    }
    let next_idx = match *history_idx {
        None => {
            *draft = buf.clone();
            history.len() - 1
        }
        Some(0) => return false,
        Some(i) => i - 1,
    };
    *history_idx = Some(next_idx);
    *buf = history[next_idx].chars().collect();
    *cursor = buf.len();
    true
}

fn history_next(
    history: &[String],
    history_idx: &mut Option<usize>,
    draft: &[char],
    buf: &mut Vec<char>,
    cursor: &mut usize,
) -> bool {
    let Some(i) = *history_idx else {
        return false;
    };
    if i + 1 < history.len() {
        *history_idx = Some(i + 1);
        *buf = history[i + 1].chars().collect();
    } else {
        *history_idx = None;
        *buf = draft.to_vec();
    }
    *cursor = buf.len();
    true
}

fn render_line<W: Write>(
    writer: &mut W,
    prompt: &str,
    buf: &[char],
    cursor: usize,
) -> io::Result<()> {
    let text: String = buf.iter().collect();
    write!(writer, "\r{}{}\x1b[K", prompt, text)?;
    let trailing = buf.len().saturating_sub(cursor);
    if trailing > 0 {
        write!(writer, "\x1b[{}D", trailing)?;
    }
    writer.flush()
}

fn move_cursor_to_end<W: Write>(writer: &mut W, len: usize, cursor: usize) -> io::Result<()> {
    let trailing = len.saturating_sub(cursor);
    if trailing > 0 {
        write!(writer, "\x1b[{}C", trailing)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run_input(editor: &mut LineEditor, input: &[u8]) -> (LineRead, Vec<u8>) {
        let mut reader = Cursor::new(input);
        let mut out = Vec::new();
        let res = editor.read_line_from(&mut reader, &mut out, "rust-db> ").unwrap();
        (res, out)
    }

    #[test]
    fn left_and_right_arrows_insert_and_delete_in_middle() {
        let mut editor = LineEditor::new();
        // Type "MTH", Left x2 -> between M and T, type "A", Right -> after T, type "C", End, type "\r"
        let (res, _) = run_input(&mut editor, b"MTH\x1b[D\x1b[DA\x1b[CC\x1b[F\r");
        assert_eq!(res, LineRead::Line("MATCH".to_string()));
    }

    #[test]
    fn home_end_delete_and_backspace_work() {
        let mut editor = LineEditor::new();
        // Type "xbc", Home, Delete ('x'), Insert 'a', End, type 'd', Left, Backspace ('c') -> "abd"
        let (res, _) = run_input(&mut editor, b"xbc\x1b[H\x1b[3~a\x1b[Fd\x1b[D\x7f\r");
        assert_eq!(res, LineRead::Line("abd".to_string()));
    }

    #[test]
    fn ctrl_left_right_and_word_delete_work() {
        let mut editor = LineEditor::new();
        // "MATCH (?x) RETURN ?x", Ctrl+Left (before "x"), Ctrl+W (deletes "RETURN ?"), insert "LIMIT 5"
        let (res, _) = run_input(
            &mut editor,
            b"MATCH (?x) RETURN ?x\x1b[1;5D\x17\x1b[FLIMIT 5\r",
        );
        // Ctrl+Left lands at 'x', Ctrl+W deletes 'RETURN ?', leaving "MATCH (?x) x", End -> append "LIMIT 5"
        assert_eq!(res, LineRead::Line("MATCH (?x) xLIMIT 5".to_string()));
    }

    #[test]
    fn history_up_and_down_preserves_draft() {
        let mut editor = LineEditor::new();
        let (r1, _) = run_input(&mut editor, b"MATCH (?a) RETURN ?a\r");
        assert_eq!(r1, LineRead::Line("MATCH (?a) RETURN ?a".to_string()));

        let (r2, _) = run_input(&mut editor, b"MATCH (?b) RETURN ?b\r");
        assert_eq!(r2, LineRead::Line("MATCH (?b) RETURN ?b".to_string()));

        // Start typing "draft", press Up twice -> first query, press Down twice -> restores "draft"
        let (r3, _) = run_input(&mut editor, b"draft\x1b[A\x1b[A\x1b[B\x1b[B\r");
        assert_eq!(r3, LineRead::Line("draft".to_string()));

        // Press Up twice to recall second query and edit it with Left arrow
        let (r4, _) = run_input(&mut editor, b"\x1b[A\x1b[A\x1b[D\x7fc\r");
        assert_eq!(r4, LineRead::Line("MATCH (?b) RETURN cb".to_string()));
    }

    #[test]
    fn ctrl_c_and_ctrl_d_behave_like_linux_shell() {
        let mut editor = LineEditor::new();
        let (r1, out) = run_input(&mut editor, b"partial\x03");
        assert_eq!(r1, LineRead::Interrupted);
        assert!(String::from_utf8_lossy(&out).contains("^C\n"));

        // Ctrl+D on empty line -> EOF
        let (r2, _) = run_input(&mut editor, b"\x04");
        assert_eq!(r2, LineRead::Eof);

        // Ctrl+D on non-empty line -> forward delete
        let (r3, _) = run_input(&mut editor, b"ab\x1b[D\x04\r");
        assert_eq!(r3, LineRead::Line("a".to_string()));
    }

    #[test]
    fn utf8_characters_and_cursor_movement_work() {
        let mut editor = LineEditor::new();
        // Type "café", Left x2 (before 'f'), insert 'X' -> "caXfé"
        let (res, _) = run_input(&mut editor, "café\x1b[D\x1b[DX\r".as_bytes());
        assert_eq!(res, LineRead::Line("caXfé".to_string()));
    }
}
