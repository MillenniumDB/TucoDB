use std::ffi::{c_int, c_ulong, c_ushort};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;

/// Outcome of reading a single interactive REPL input (single- or multi-line).
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Line(String),
    Interrupted,
    Eof,
}

// Linux termios & ioctl constants (from <bits/termios*.h> and <asm-generic/ioctls.h>).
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
const TIOCGWINSZ: c_ulong = 0x5413;

// Terminal mode escape sequences:
// - Bracketed paste (?2004h/?2004l) so multi-line pastes insert newlines instead of executing.
// - xterm modifyOtherKeys level 1 (>4;1m / >4;0m) for Shift+Enter in xterm-compatible terminals.
// - Kitty keyboard protocol disambiguate mode (>1u / <u) for Shift+Enter in modern terminals.
const ENABLE_ENHANCED_MODES: &[u8] = b"\x1b[?2004h\x1b[>4;1m\x1b[>1u";
const DISABLE_ENHANCED_MODES: &[u8] = b"\x1b[<u\x1b[>4;0m\x1b[?2004l";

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

#[repr(C)]
struct Winsize {
    ws_row: c_ushort,
    ws_col: c_ushort,
    ws_xpixel: c_ushort,
    ws_ypixel: c_ushort,
}

unsafe extern "C" {
    fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

fn query_terminal_cols(stdout_fd: c_int) -> Option<usize> {
    let mut ws = MaybeUninit::<Winsize>::zeroed();
    // SAFETY: `TIOCGWINSZ` writes a `Winsize` struct to the pointer argument.
    if unsafe { ioctl(stdout_fd, TIOCGWINSZ, ws.as_mut_ptr()) } == 0 {
        // SAFETY: `ioctl` returned 0 and initialized `ws`.
        let ws = unsafe { ws.assume_init() };
        if ws.ws_col > 0 {
            return Some(ws.ws_col as usize);
        }
    }
    None
}

/// RAII guard that puts a TTY file descriptor into non-canonical, no-echo mode
/// with enhanced keyboard/paste reporting and always restores previous state on drop.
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

        let mut stdout = io::stdout();
        let _ = stdout.write_all(ENABLE_ENHANCED_MODES);
        let _ = stdout.flush();

        Ok(Self { fd, orig })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = stdout.write_all(DISABLE_ENHANCED_MODES);
        let _ = stdout.flush();
        // SAFETY: restoring the previously captured `Termios` state.
        let _ = unsafe { tcsetattr(self.fd, TCSANOW, &self.orig) };
    }
}

/// Interactive multi-line editor with cursor movement, line navigation, and in-session history.
#[derive(Default)]
pub struct LineEditor {
    history: Vec<String>,
}

impl LineEditor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one (possibly multi-line) query interactively from stdin while temporarily
    /// placing the terminal in raw mode so arrow keys, Shift+Enter, and shortcuts work natively.
    pub fn read_line(&mut self, prompt: &str) -> io::Result<LineRead> {
        let stdin = io::stdin();
        let stdout = io::stdout();
        let _guard = RawModeGuard::enter(stdin.as_raw_fd())?;
        let term_cols = query_terminal_cols(stdout.as_raw_fd());
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        self.read_line_from(&mut reader, &mut writer, prompt, term_cols)
    }

    /// Reads one edited input from arbitrary `Read`/`Write` streams (used directly in tests).
    pub fn read_line_from<R: Read, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
        prompt: &str,
        term_cols: Option<usize>,
    ) -> io::Result<LineRead> {
        let cont_prompt = make_continuation_prompt(prompt);
        let mut buf: Vec<char> = Vec::new();
        let mut cursor: usize = 0;
        let mut preferred_col: Option<usize> = None;
        let mut history_idx: Option<usize> = None;
        let mut draft: Vec<char> = Vec::new();
        let mut prev_cursor_vrow: usize = 0;
        let mut in_paste = false;
        let mut paste_last_was_cr = false;

        render(
            writer,
            prompt,
            &cont_prompt,
            &buf,
            cursor,
            term_cols,
            &mut prev_cursor_vrow,
        )?;

        while let Some(b) = read_byte(reader)? {
            if in_paste {
                if b == 0x1b {
                    if let Some(KeyEvent::PasteEnd) = parse_escape_sequence(reader)? {
                        in_paste = false;
                        paste_last_was_cr = false;
                        preferred_col = None;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                    continue;
                }
                match b {
                    b'\r' => {
                        buf.insert(cursor, '\n');
                        cursor += 1;
                        paste_last_was_cr = true;
                    }
                    b'\n' => {
                        if paste_last_was_cr {
                            paste_last_was_cr = false;
                        } else {
                            buf.insert(cursor, '\n');
                            cursor += 1;
                        }
                    }
                    b'\t' => {
                        paste_last_was_cr = false;
                        for _ in 0..4 {
                            buf.insert(cursor, ' ');
                            cursor += 1;
                        }
                    }
                    0x20..=0x7e => {
                        paste_last_was_cr = false;
                        buf.insert(cursor, b as char);
                        cursor += 1;
                    }
                    0x80..=0xff => {
                        paste_last_was_cr = false;
                        if let Some(ch) = read_utf8_char(reader, b)? {
                            buf.insert(cursor, ch);
                            cursor += 1;
                        }
                    }
                    _ => {
                        paste_last_was_cr = false;
                    }
                }
                continue;
            }

            let event = match b {
                b'\r' => Some(KeyEvent::Submit),
                // With ICRNL disabled in raw mode, Enter sends CR (0x0d) while Ctrl+J sends LF (0x0a).
                b'\n' => Some(KeyEvent::InsertNewline),
                0x01 => Some(KeyEvent::Home),
                0x02 => Some(KeyEvent::Left),
                0x03 => Some(KeyEvent::CtrlC),
                0x04 => Some(KeyEvent::CtrlD),
                0x05 => Some(KeyEvent::End),
                0x06 => Some(KeyEvent::Right),
                0x08 | 0x7f => Some(KeyEvent::Backspace),
                b'\t' => Some(KeyEvent::Tab),
                0x0b => Some(KeyEvent::KillToLineEnd),
                0x0c => Some(KeyEvent::ClearScreen),
                0x0e => Some(KeyEvent::HistoryNext),
                0x10 => Some(KeyEvent::HistoryPrev),
                0x15 => Some(KeyEvent::KillToLineStart),
                0x17 => Some(KeyEvent::DeleteWordLeft),
                0x1b => parse_escape_sequence(reader)?,
                0x20..=0x7e => Some(KeyEvent::Char(b as char)),
                0x80..=0xff => read_utf8_char(reader, b)?.map(KeyEvent::Char),
                _ => None,
            };

            let Some(event) = event else {
                continue;
            };

            match event {
                KeyEvent::PasteStart => {
                    in_paste = true;
                    paste_last_was_cr = false;
                }
                KeyEvent::PasteEnd => {}
                KeyEvent::Submit => {
                    move_to_bottom_and_newline(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        term_cols,
                        prev_cursor_vrow,
                        b"\n",
                    )?;
                    let line: String = buf.into_iter().collect();
                    let trimmed = line.trim();
                    if !trimmed.is_empty()
                        && self.history.last().map(String::as_str) != Some(trimmed)
                    {
                        self.history.push(trimmed.to_string());
                    }
                    return Ok(LineRead::Line(line));
                }
                KeyEvent::CtrlC => {
                    move_to_bottom_and_newline(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        term_cols,
                        prev_cursor_vrow,
                        b"^C\n",
                    )?;
                    return Ok(LineRead::Interrupted);
                }
                KeyEvent::CtrlD => {
                    if buf.is_empty() {
                        return Ok(LineRead::Eof);
                    }
                    preferred_col = None;
                    if cursor < buf.len() {
                        buf.remove(cursor);
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::InsertNewline => {
                    preferred_col = None;
                    buf.insert(cursor, '\n');
                    cursor += 1;
                    render(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        cursor,
                        term_cols,
                        &mut prev_cursor_vrow,
                    )?;
                }
                KeyEvent::Tab => {
                    preferred_col = None;
                    for _ in 0..4 {
                        buf.insert(cursor, ' ');
                        cursor += 1;
                    }
                    render(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        cursor,
                        term_cols,
                        &mut prev_cursor_vrow,
                    )?;
                }
                KeyEvent::Char(ch) => {
                    preferred_col = None;
                    buf.insert(cursor, ch);
                    cursor += 1;
                    render(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        cursor,
                        term_cols,
                        &mut prev_cursor_vrow,
                    )?;
                }
                KeyEvent::Left => {
                    preferred_col = None;
                    if cursor > 0 {
                        cursor -= 1;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Right => {
                    preferred_col = None;
                    if cursor < buf.len() {
                        cursor += 1;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Up => {
                    let changed = if let Some(new_cursor) =
                        move_line_up(&buf, cursor, &mut preferred_col)
                    {
                        cursor = new_cursor;
                        true
                    } else {
                        preferred_col = None;
                        history_prev(
                            &self.history,
                            &mut history_idx,
                            &mut draft,
                            &mut buf,
                            &mut cursor,
                        )
                    };
                    if changed {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Down => {
                    let changed = if let Some(new_cursor) =
                        move_line_down(&buf, cursor, &mut preferred_col)
                    {
                        cursor = new_cursor;
                        true
                    } else {
                        preferred_col = None;
                        history_next(
                            &self.history,
                            &mut history_idx,
                            &draft,
                            &mut buf,
                            &mut cursor,
                        )
                    };
                    if changed {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::HistoryPrev => {
                    preferred_col = None;
                    if history_prev(
                        &self.history,
                        &mut history_idx,
                        &mut draft,
                        &mut buf,
                        &mut cursor,
                    ) {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::HistoryNext => {
                    preferred_col = None;
                    if history_next(
                        &self.history,
                        &mut history_idx,
                        &draft,
                        &mut buf,
                        &mut cursor,
                    ) {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Home => {
                    preferred_col = None;
                    let (line_start, _) = line_bounds(&buf, cursor);
                    if cursor != line_start {
                        cursor = line_start;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::End => {
                    preferred_col = None;
                    let (_, line_end) = line_bounds(&buf, cursor);
                    if cursor != line_end {
                        cursor = line_end;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Backspace => {
                    preferred_col = None;
                    if cursor > 0 {
                        cursor -= 1;
                        buf.remove(cursor);
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::Delete => {
                    preferred_col = None;
                    if cursor < buf.len() {
                        buf.remove(cursor);
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::KillToLineEnd => {
                    preferred_col = None;
                    let (_, line_end) = line_bounds(&buf, cursor);
                    let changed = if cursor < line_end {
                        buf.drain(cursor..line_end);
                        true
                    } else if cursor < buf.len() {
                        buf.remove(cursor);
                        true
                    } else {
                        false
                    };
                    if changed {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::KillToLineStart => {
                    preferred_col = None;
                    let (line_start, _) = line_bounds(&buf, cursor);
                    let changed = if cursor > line_start {
                        buf.drain(line_start..cursor);
                        cursor = line_start;
                        true
                    } else if cursor > 0 {
                        cursor -= 1;
                        buf.remove(cursor);
                        true
                    } else {
                        false
                    };
                    if changed {
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::WordLeft => {
                    preferred_col = None;
                    let target = word_left(&buf, cursor);
                    if target != cursor {
                        cursor = target;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::WordRight => {
                    preferred_col = None;
                    let target = word_right(&buf, cursor);
                    if target != cursor {
                        cursor = target;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::DeleteWordLeft => {
                    preferred_col = None;
                    let start = word_left(&buf, cursor);
                    if start < cursor {
                        buf.drain(start..cursor);
                        cursor = start;
                        render(
                            writer,
                            prompt,
                            &cont_prompt,
                            &buf,
                            cursor,
                            term_cols,
                            &mut prev_cursor_vrow,
                        )?;
                    }
                }
                KeyEvent::ClearScreen => {
                    writer.write_all(b"\x1b[2J\x1b[H")?;
                    prev_cursor_vrow = 0;
                    render(
                        writer,
                        prompt,
                        &cont_prompt,
                        &buf,
                        cursor,
                        term_cols,
                        &mut prev_cursor_vrow,
                    )?;
                }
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
enum KeyEvent {
    Char(char),
    Submit,
    InsertNewline,
    Tab,
    Left,
    Right,
    Up,
    Down,
    HistoryPrev,
    HistoryNext,
    Home,
    End,
    Backspace,
    Delete,
    WordLeft,
    WordRight,
    DeleteWordLeft,
    KillToLineEnd,
    KillToLineStart,
    ClearScreen,
    CtrlC,
    CtrlD,
    PasteStart,
    PasteEnd,
}

fn make_continuation_prompt(prompt: &str) -> String {
    let width = prompt.chars().count();
    if width >= 2 {
        format!("{}> ", " ".repeat(width - 2))
    } else {
        "> ".to_string()
    }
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

fn parse_escape_sequence<R: Read>(reader: &mut R) -> io::Result<Option<KeyEvent>> {
    let Some(b1) = read_byte(reader)? else {
        return Ok(None);
    };

    match b1 {
        // Alt+Enter inserts a newline on terminals without Kitty/modifyOtherKeys support.
        b'\r' | b'\n' => Ok(Some(KeyEvent::InsertNewline)),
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
                if params.len() < 32 {
                    params.push(b as char);
                }
            };

            if final_byte == b'u' {
                return Ok(parse_kitty_csi_u(&params));
            }

            if final_byte == b'~'
                && let Some(ev) = parse_modify_other_keys(&params)
            {
                return Ok(Some(ev));
            }

            let event = match (params.as_str(), final_byte) {
                ("", b'D') => Some(KeyEvent::Left),
                ("", b'C') => Some(KeyEvent::Right),
                ("", b'A') => Some(KeyEvent::Up),
                ("", b'B') => Some(KeyEvent::Down),
                ("", b'H') | ("1", b'~') | ("7", b'~') => Some(KeyEvent::Home),
                ("", b'F') | ("4", b'~') | ("8", b'~') => Some(KeyEvent::End),
                ("3", b'~') => Some(KeyEvent::Delete),
                ("200", b'~') => Some(KeyEvent::PasteStart),
                ("201", b'~') => Some(KeyEvent::PasteEnd),
                ("1;5", b'D') | ("5", b'D') | ("1;3", b'D') => Some(KeyEvent::WordLeft),
                ("1;5", b'C') | ("5", b'C') | ("1;3", b'C') => Some(KeyEvent::WordRight),
                _ => None,
            };
            Ok(event)
        }
        // SS3 sequence: ESC O <final>
        b'O' => {
            let Some(b2) = read_byte(reader)? else {
                return Ok(None);
            };
            let event = match b2 {
                b'D' => Some(KeyEvent::Left),
                b'C' => Some(KeyEvent::Right),
                b'A' => Some(KeyEvent::Up),
                b'B' => Some(KeyEvent::Down),
                b'H' => Some(KeyEvent::Home),
                b'F' => Some(KeyEvent::End),
                _ => None,
            };
            Ok(event)
        }
        b'b' | b'B' => Ok(Some(KeyEvent::WordLeft)),
        b'f' | b'F' => Ok(Some(KeyEvent::WordRight)),
        0x7f | 0x08 => Ok(Some(KeyEvent::DeleteWordLeft)),
        _ => Ok(None),
    }
}

/// Parses xterm `modifyOtherKeys` sequences of the form `27;<mods>;<codepoint>~`.
fn parse_modify_other_keys(params: &str) -> Option<KeyEvent> {
    let mut parts = params.split(';');
    if parts.next()? != "27" {
        return None;
    }
    let mods: u32 = parts.next()?.parse().ok()?;
    let codepoint: u32 = parts.next()?.parse().ok()?;
    let mask = mods.saturating_sub(1);
    let shift = (mask & 1) != 0;
    let alt = (mask & 2) != 0;
    let ctrl = (mask & 4) != 0;

    match codepoint {
        13 if shift || alt || ctrl => Some(KeyEvent::InsertNewline),
        13 => Some(KeyEvent::Submit),
        10 => Some(KeyEvent::InsertNewline),
        _ => None,
    }
}

/// Parses Kitty keyboard protocol CSI `u` sequences: `<codepoint>(:<alt>)?;(<mods>(:<type>)?)?u`.
fn parse_kitty_csi_u(params: &str) -> Option<KeyEvent> {
    let mut parts = params.split(';');
    let key_part = parts.next()?;
    let codepoint: u32 = key_part.split(':').next()?.parse().ok()?;

    let (mods, event_type) = if let Some(mod_part) = parts.next() {
        let mut mp = mod_part.split(':');
        let m: u32 = mp.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        let et: u32 = mp.next().and_then(|s| s.parse().ok()).unwrap_or(1);
        (m, et)
    } else {
        (1, 1)
    };

    // Ignore key-release events (event_type == 3).
    if event_type == 3 {
        return None;
    }

    let mask = mods.saturating_sub(1);
    let shift = (mask & 1) != 0;
    let alt = (mask & 2) != 0;
    let ctrl = (mask & 4) != 0;

    match codepoint {
        13 if shift || alt || ctrl => Some(KeyEvent::InsertNewline),
        13 => Some(KeyEvent::Submit),
        10 => Some(KeyEvent::InsertNewline),
        9 if !ctrl && !alt => Some(KeyEvent::Tab),
        127 | 8 if ctrl || alt => Some(KeyEvent::DeleteWordLeft),
        127 | 8 => Some(KeyEvent::Backspace),
        27 => None,
        c if ctrl && !alt => match char::from_u32(c).map(|ch| ch.to_ascii_lowercase()) {
            Some('a') => Some(KeyEvent::Home),
            Some('b') => Some(KeyEvent::Left),
            Some('c') => Some(KeyEvent::CtrlC),
            Some('d') => Some(KeyEvent::CtrlD),
            Some('e') => Some(KeyEvent::End),
            Some('f') => Some(KeyEvent::Right),
            Some('h') => Some(KeyEvent::Backspace),
            Some('j') => Some(KeyEvent::InsertNewline),
            Some('k') => Some(KeyEvent::KillToLineEnd),
            Some('l') => Some(KeyEvent::ClearScreen),
            Some('n') => Some(KeyEvent::HistoryNext),
            Some('p') => Some(KeyEvent::HistoryPrev),
            Some('u') => Some(KeyEvent::KillToLineStart),
            Some('w') => Some(KeyEvent::DeleteWordLeft),
            _ => None,
        },
        c if alt && !ctrl => match char::from_u32(c).map(|ch| ch.to_ascii_lowercase()) {
            Some('b') => Some(KeyEvent::WordLeft),
            Some('f') => Some(KeyEvent::WordRight),
            _ => None,
        },
        c if !ctrl && !alt => char::from_u32(c).filter(|ch| !ch.is_control()).map(KeyEvent::Char),
        _ => None,
    }
}

/// Returns `(line_start, line_end)` indices in `buf` for the logical line containing `cursor`.
fn line_bounds(buf: &[char], cursor: usize) -> (usize, usize) {
    let line_start = buf[..cursor]
        .iter()
        .rposition(|&c| c == '\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let line_end = buf[cursor..]
        .iter()
        .position(|&c| c == '\n')
        .map(|off| cursor + off)
        .unwrap_or(buf.len());
    (line_start, line_end)
}

/// Moves cursor up one logical line within `buf`; returns `None` if already on the first line.
fn move_line_up(buf: &[char], cursor: usize, preferred_col: &mut Option<usize>) -> Option<usize> {
    let (line_start, _) = line_bounds(buf, cursor);
    if line_start == 0 {
        return None;
    }
    let col = preferred_col.unwrap_or(cursor - line_start);
    *preferred_col = Some(col);

    let prev_end = line_start - 1;
    let prev_start = buf[..prev_end]
        .iter()
        .rposition(|&c| c == '\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    let prev_len = prev_end - prev_start;
    Some(prev_start + col.min(prev_len))
}

/// Moves cursor down one logical line within `buf`; returns `None` if already on the last line.
fn move_line_down(buf: &[char], cursor: usize, preferred_col: &mut Option<usize>) -> Option<usize> {
    let (line_start, line_end) = line_bounds(buf, cursor);
    if line_end == buf.len() {
        return None;
    }
    let col = preferred_col.unwrap_or(cursor - line_start);
    *preferred_col = Some(col);

    let next_start = line_end + 1;
    let next_end = buf[next_start..]
        .iter()
        .position(|&c| c == '\n')
        .map(|off| next_start + off)
        .unwrap_or(buf.len());
    let next_len = next_end - next_start;
    Some(next_start + col.min(next_len))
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
    // Place cursor at end of the first line so repeated Up keeps stepping through history,
    // while Down moves into lower lines of a multi-line entry.
    *cursor = buf.iter().position(|&c| c == '\n').unwrap_or(buf.len());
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
    // Place cursor at end of the last line so repeated Down keeps stepping forward through history.
    *cursor = buf.len();
    true
}

struct LayoutMetrics {
    total_vrows: usize,
    cursor_vrow: usize,
    cursor_vcol: usize,
}

fn compute_layout(
    prompt_width: usize,
    cont_width: usize,
    buf: &[char],
    cursor: usize,
    term_cols: Option<usize>,
) -> LayoutMetrics {
    let cols = term_cols.filter(|&w| w > 0);
    let mut total_vrows = 0usize;
    let mut cursor_vrow = 0usize;
    let mut cursor_vcol = 0usize;

    let mut line_idx = 0usize;
    let mut pos = 0usize;
    loop {
        let line_start = pos;
        let line_end = buf[pos..]
            .iter()
            .position(|&c| c == '\n')
            .map(|off| pos + off)
            .unwrap_or(buf.len());

        let prefix_w = if line_idx == 0 {
            prompt_width
        } else {
            cont_width
        };
        let line_len = line_end - line_start;
        let total_chars = prefix_w + line_len;

        let line_vrows = match cols {
            Some(w) => total_chars.saturating_sub(1) / w + 1,
            None => 1,
        };

        if cursor >= line_start && cursor <= line_end {
            let abs_col = prefix_w + (cursor - line_start);
            match cols {
                Some(w) => {
                    if abs_col > 0 && abs_col == total_chars && abs_col % w == 0 {
                        cursor_vrow = total_vrows + (abs_col - 1) / w;
                        cursor_vcol = w.saturating_sub(1);
                    } else {
                        cursor_vrow = total_vrows + abs_col / w;
                        cursor_vcol = abs_col % w;
                    }
                }
                None => {
                    cursor_vrow = total_vrows;
                    cursor_vcol = abs_col;
                }
            }
        }

        total_vrows += line_vrows;
        if line_end == buf.len() {
            break;
        }
        pos = line_end + 1;
        line_idx += 1;
    }

    LayoutMetrics {
        total_vrows,
        cursor_vrow,
        cursor_vcol,
    }
}

fn render<W: Write>(
    writer: &mut W,
    prompt: &str,
    cont_prompt: &str,
    buf: &[char],
    cursor: usize,
    term_cols: Option<usize>,
    prev_cursor_vrow: &mut usize,
) -> io::Result<()> {
    // Move back to visual row 0, col 0, and erase all previously rendered lines.
    if *prev_cursor_vrow > 0 {
        write!(writer, "\x1b[{}A", *prev_cursor_vrow)?;
    }
    writer.write_all(b"\r\x1b[J")?;

    let mut line_idx = 0usize;
    let mut pos = 0usize;
    loop {
        let line_end = buf[pos..]
            .iter()
            .position(|&c| c == '\n')
            .map(|off| pos + off)
            .unwrap_or(buf.len());

        if line_idx == 0 {
            writer.write_all(prompt.as_bytes())?;
        } else {
            writer.write_all(b"\n")?;
            writer.write_all(cont_prompt.as_bytes())?;
        }

        let line_str: String = buf[pos..line_end].iter().collect();
        writer.write_all(line_str.as_bytes())?;

        if line_end == buf.len() {
            break;
        }
        pos = line_end + 1;
        line_idx += 1;
    }

    let layout = compute_layout(
        prompt.chars().count(),
        cont_prompt.chars().count(),
        buf,
        cursor,
        term_cols,
    );
    let end_vrow = layout.total_vrows.saturating_sub(1);
    let move_up = end_vrow.saturating_sub(layout.cursor_vrow);
    if move_up > 0 {
        write!(writer, "\x1b[{}A", move_up)?;
    }
    writer.write_all(b"\r")?;
    if layout.cursor_vcol > 0 {
        write!(writer, "\x1b[{}C", layout.cursor_vcol)?;
    }

    *prev_cursor_vrow = layout.cursor_vrow;
    writer.flush()
}

fn move_to_bottom_and_newline<W: Write>(
    writer: &mut W,
    prompt: &str,
    cont_prompt: &str,
    buf: &[char],
    term_cols: Option<usize>,
    prev_cursor_vrow: usize,
    suffix: &[u8],
) -> io::Result<()> {
    let layout = compute_layout(
        prompt.chars().count(),
        cont_prompt.chars().count(),
        buf,
        buf.len(),
        term_cols,
    );
    let end_vrow = layout.total_vrows.saturating_sub(1);
    let move_down = end_vrow.saturating_sub(prev_cursor_vrow);
    if move_down > 0 {
        write!(writer, "\x1b[{}B", move_down)?;
    }
    writer.write_all(b"\r")?;
    if layout.cursor_vcol > 0 {
        write!(writer, "\x1b[{}C", layout.cursor_vcol)?;
    }
    writer.write_all(suffix)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn run_input(editor: &mut LineEditor, input: &[u8]) -> (LineRead, Vec<u8>) {
        let mut reader = Cursor::new(input);
        let mut out = Vec::new();
        let res = editor
            .read_line_from(&mut reader, &mut out, "rust-db> ", None)
            .unwrap();
        (res, out)
    }

    #[test]
    fn left_and_right_arrows_insert_and_delete_in_middle() {
        let mut editor = LineEditor::new();
        let (res, _) = run_input(&mut editor, b"MTH\x1b[D\x1b[DA\x1b[CC\x1b[F\r");
        assert_eq!(res, LineRead::Line("MATCH".to_string()));
    }

    #[test]
    fn home_end_delete_and_backspace_work() {
        let mut editor = LineEditor::new();
        let (res, _) = run_input(&mut editor, b"xbc\x1b[H\x1b[3~a\x1b[Fd\x1b[D\x7f\r");
        assert_eq!(res, LineRead::Line("abd".to_string()));
    }

    #[test]
    fn ctrl_left_right_and_word_delete_work() {
        let mut editor = LineEditor::new();
        let (res, _) = run_input(
            &mut editor,
            b"MATCH (?x) RETURN ?x\x1b[1;5D\x17\x1b[FLIMIT 5\r",
        );
        assert_eq!(res, LineRead::Line("MATCH (?x) xLIMIT 5".to_string()));
    }

    #[test]
    fn shift_enter_and_fallbacks_create_multiline_queries() {
        let mut editor = LineEditor::new();
        // Kitty Shift+Enter (\x1b[13;2u), xterm modifyOtherKeys Shift+Enter (\x1b[27;2;13~),
        // Alt+Enter (\x1b\r), and Ctrl+J (\n) all insert newlines; Enter (\r) submits.
        let (res, _) = run_input(
            &mut editor,
            b"MATCH (?p)\x1b[13;2uWHERE ?p.age > 20\x1b[27;2;13~ORDER BY ?p.age\x1b\rLIMIT 5\nRETURN ?p\r",
        );
        assert_eq!(
            res,
            LineRead::Line(
                "MATCH (?p)\nWHERE ?p.age > 20\nORDER BY ?p.age\nLIMIT 5\nRETURN ?p".to_string()
            )
        );
    }

    #[test]
    fn up_and_down_navigate_multiline_and_fall_back_to_history() {
        let mut editor = LineEditor::new();

        // Seed history with two queries (one single-line, one multi-line).
        let (r1, _) = run_input(&mut editor, b"MATCH (?a) RETURN ?a\r");
        assert_eq!(r1, LineRead::Line("MATCH (?a) RETURN ?a".to_string()));

        let (r2, _) = run_input(&mut editor, b"MATCH (?b)\x1b[13;2uRETURN ?b\r");
        assert_eq!(r2, LineRead::Line("MATCH (?b)\nRETURN ?b".to_string()));

        // Type a 2-line query, press Up to edit line 1 (NOT history!), then Down to edit line 2.
        let (r3, _) = run_input(
            &mut editor,
            b"MATCH (?p)\x1b[13;2uRETURN ?p\x1b[A\x1b[F :Person\x1b[B\x1b[F.name\r",
        );
        assert_eq!(
            r3,
            LineRead::Line("MATCH (?p) :Person\nRETURN ?p.name".to_string())
        );

        // From empty prompt (line 0), Up recalls r3 (cursor on line 0), second Up recalls r2
        // (cursor on line 0), Down moves into line 2 of r2, second Down steps forward to r3!
        let (r4, _) = run_input(&mut editor, b"\x1b[A\x1b[A\x1b[B\x1b[B\r");
        assert_eq!(
            r4,
            LineRead::Line("MATCH (?p) :Person\nRETURN ?p.name".to_string())
        );
    }

    #[test]
    fn up_down_preserves_preferred_column_across_short_lines() {
        let mut editor = LineEditor::new();
        // Line 1: "ABCDEF" (len 6), Line 2: "X" (len 1), Line 3: "012345" (len 6)
        // Start at end of line 3 (col 6), Up -> col 1 of line 2, Up -> col 6 of line 1, insert '!'
        let (res, _) = run_input(&mut editor, b"ABCDEF\nX\n012345\x1b[A\x1b[A!\r");
        assert_eq!(res, LineRead::Line("ABCDEF!\nX\n012345".to_string()));
    }

    #[test]
    fn bracketed_paste_inserts_multiline_without_submitting() {
        let mut editor = LineEditor::new();
        let (res, _) = run_input(
            &mut editor,
            b"\x1b[200~MATCH (?p)\r\nRETURN ?p\x1b[201~\r",
        );
        assert_eq!(res, LineRead::Line("MATCH (?p)\nRETURN ?p".to_string()));
    }

    #[test]
    fn kitty_ctrl_shortcuts_work() {
        let mut editor = LineEditor::new();
        // Kitty Ctrl+C (\x1b[99;5u)
        let (r1, out) = run_input(&mut editor, b"partial\x1b[99;5u");
        assert_eq!(r1, LineRead::Interrupted);
        assert!(String::from_utf8_lossy(&out).contains("^C\n"));

        // Kitty Ctrl+D (\x1b[100;5u) on empty line -> EOF
        let (r2, _) = run_input(&mut editor, b"\x1b[100;5u");
        assert_eq!(r2, LineRead::Eof);

        // Kitty Ctrl+A (\x1b[97;5u) and Ctrl+E (\x1b[101;5u)
        let (r3, _) = run_input(&mut editor, b"bc\x1b[97;5ua\x1b[101;5ud\r");
        assert_eq!(r3, LineRead::Line("abcd".to_string()));
    }

    #[test]
    fn ctrl_c_and_ctrl_d_behave_like_linux_shell() {
        let mut editor = LineEditor::new();
        let (r1, out) = run_input(&mut editor, b"partial\x03");
        assert_eq!(r1, LineRead::Interrupted);
        assert!(String::from_utf8_lossy(&out).contains("^C\n"));

        let (r2, _) = run_input(&mut editor, b"\x04");
        assert_eq!(r2, LineRead::Eof);

        let (r3, _) = run_input(&mut editor, b"ab\x1b[D\x04\r");
        assert_eq!(r3, LineRead::Line("a".to_string()));
    }

    #[test]
    fn utf8_characters_and_cursor_movement_work() {
        let mut editor = LineEditor::new();
        let (res, _) = run_input(&mut editor, "café\x1b[D\x1b[DX\r".as_bytes());
        assert_eq!(res, LineRead::Line("caXfé".to_string()));
    }
}
