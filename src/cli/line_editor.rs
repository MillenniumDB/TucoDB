#[cfg(any(target_os = "linux", target_os = "macos", test))]
use std::io::Read;
use std::io::{self, Write};

/// Outcome of reading a single interactive REPL input (single- or multi-line).
#[derive(Debug, PartialEq, Eq)]
pub enum LineRead {
    Line(String),
    Interrupted,
    Eof,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use std::ffi::{c_int, c_ulong, c_ushort};
    use std::io::{self, Write};
    use std::mem::MaybeUninit;

    // Linux termios & ioctl constants (from <bits/termios*.h> and <asm-generic/ioctls.h>).
    #[cfg(target_os = "linux")]
    mod sys {
        use std::ffi::{c_int, c_ulong};
        pub type TcFlag = u32;
        pub type Speed = u32;
        pub const TCSANOW: c_int = 0;
        pub const ICRNL: TcFlag = 0o000_400;
        pub const IXON: TcFlag = 0o002_000;
        pub const ISIG: TcFlag = 0o000_001;
        pub const ICANON: TcFlag = 0o000_002;
        pub const ECHO: TcFlag = 0o000_010;
        pub const IEXTEN: TcFlag = 0o100_000;
        pub const VTIME: usize = 5;
        pub const VMIN: usize = 6;
        pub const NCCS: usize = 32;
        pub const TIOCGWINSZ: c_ulong = 0x5413;

        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct Termios {
            pub c_iflag: TcFlag,
            pub c_oflag: TcFlag,
            pub c_cflag: TcFlag,
            pub c_lflag: TcFlag,
            pub c_line: u8,
            pub c_cc: [u8; NCCS],
            pub c_ispeed: Speed,
            pub c_ospeed: Speed,
        }
    }

    // macOS termios & ioctl constants (from <sys/termios.h> and <sys/ttycom.h>).
    // Darwin uses `unsigned long` flags/speeds, a 20-entry `c_cc`, and no `c_line`.
    #[cfg(target_os = "macos")]
    mod sys {
        use std::ffi::{c_int, c_ulong};
        pub type TcFlag = c_ulong;
        pub type Speed = c_ulong;
        pub const TCSANOW: c_int = 0;
        pub const ICRNL: TcFlag = 0x0000_0100;
        pub const IXON: TcFlag = 0x0000_0200;
        pub const ISIG: TcFlag = 0x0000_0080;
        pub const ICANON: TcFlag = 0x0000_0100;
        pub const ECHO: TcFlag = 0x0000_0008;
        pub const IEXTEN: TcFlag = 0x0000_0400;
        pub const VMIN: usize = 16;
        pub const VTIME: usize = 17;
        pub const NCCS: usize = 20;
        pub const TIOCGWINSZ: c_ulong = 0x4008_7468;

        #[repr(C)]
        #[derive(Clone, Copy)]
        pub struct Termios {
            pub c_iflag: TcFlag,
            pub c_oflag: TcFlag,
            pub c_cflag: TcFlag,
            pub c_lflag: TcFlag,
            pub c_cc: [u8; NCCS],
            pub c_ispeed: Speed,
            pub c_ospeed: Speed,
        }
    }

    use sys::{ECHO, ICANON, ICRNL, IEXTEN, ISIG, IXON, TCSANOW, TIOCGWINSZ, Termios, VMIN, VTIME};

    // Terminal mode escape sequences:
    // - Bracketed paste (?2004h/?2004l) so multi-line pastes insert newlines instead of executing.
    // - xterm modifyOtherKeys level 1 (>4;1m / >4;0m) for Shift+Enter in xterm-compatible terminals.
    // - Kitty keyboard protocol disambiguate mode (>1u / <u) for Shift+Enter in modern terminals.
    const ENABLE_ENHANCED_MODES: &[u8] = b"\x1b[?2004h\x1b[>4;1m\x1b[>1u";
    const DISABLE_ENHANCED_MODES: &[u8] = b"\x1b[<u\x1b[>4;0m\x1b[?2004l";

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

    pub(super) fn query_terminal_cols(stdout_fd: c_int) -> Option<usize> {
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
    pub(super) struct RawModeGuard {
        fd: c_int,
        orig: Termios,
    }

    impl RawModeGuard {
        pub(super) fn enter(fd: c_int) -> io::Result<Self> {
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
}

#[cfg(windows)]
mod win32 {
    use std::collections::VecDeque;
    use std::ffi::c_void;
    use std::io::{self, Write};
    use std::mem::MaybeUninit;
    use std::time::{Duration, Instant};

    use super::{EditorState, KeyEvent, LineRead, parse_kitty_csi_u, parse_modify_other_keys};

    pub(super) type Handle = *mut c_void;
    type Bool = i32;
    type Dword = u32;
    type Word = u16;
    type Short = i16;
    type Wchar = u16;

    // Console input mode flags.
    const ENABLE_PROCESSED_INPUT: Dword = 0x0001;
    const ENABLE_LINE_INPUT: Dword = 0x0002;
    const ENABLE_ECHO_INPUT: Dword = 0x0004;
    const ENABLE_WINDOW_INPUT: Dword = 0x0008;
    const ENABLE_MOUSE_INPUT: Dword = 0x0010;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: Dword = 0x0200;

    // Console output mode flags.
    const ENABLE_PROCESSED_OUTPUT: Dword = 0x0001;
    const ENABLE_WRAP_AT_EOL_OUTPUT: Dword = 0x0002;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: Dword = 0x0004;
    const DISABLE_NEWLINE_AUTO_RETURN: Dword = 0x0008;

    // INPUT_RECORD event types.
    pub(super) const KEY_EVENT: Word = 0x0001;
    pub(super) const WINDOW_BUFFER_SIZE_EVENT: Word = 0x0004;

    // KEY_EVENT_RECORD control key state flags.
    pub(super) const RIGHT_ALT_PRESSED: Dword = 0x0001;
    pub(super) const LEFT_ALT_PRESSED: Dword = 0x0002;
    pub(super) const RIGHT_CTRL_PRESSED: Dword = 0x0004;
    pub(super) const LEFT_CTRL_PRESSED: Dword = 0x0008;
    pub(super) const SHIFT_PRESSED: Dword = 0x0010;

    // Virtual key codes.
    pub(super) const VK_BACK: Word = 0x08;
    pub(super) const VK_TAB: Word = 0x09;
    pub(super) const VK_RETURN: Word = 0x0D;
    pub(super) const VK_MENU: Word = 0x12;
    pub(super) const VK_ESCAPE: Word = 0x1B;
    pub(super) const VK_END: Word = 0x23;
    pub(super) const VK_HOME: Word = 0x24;
    pub(super) const VK_LEFT: Word = 0x25;
    pub(super) const VK_UP: Word = 0x26;
    pub(super) const VK_RIGHT: Word = 0x27;
    pub(super) const VK_DOWN: Word = 0x28;
    pub(super) const VK_DELETE: Word = 0x2E;

    const VK_SHIFT_I32: i32 = 0x10;
    const VK_CONTROL_I32: i32 = 0x11;
    const VK_MENU_I32: i32 = 0x12;

    const WAIT_OBJECT_0: Dword = 0x0000_0000;
    const WAIT_FAILED: Dword = 0xFFFF_FFFF;
    const PASTE_LOOKAHEAD_MS: u64 = 15;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct Coord {
        pub(super) x: Short,
        pub(super) y: Short,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmallRect {
        left: Short,
        top: Short,
        right: Short,
        bottom: Short,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct ConsoleScreenBufferInfo {
        dw_size: Coord,
        dw_cursor_position: Coord,
        w_attributes: Word,
        sr_window: SmallRect,
        dw_maximum_window_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct KeyEventRecord {
        pub(super) b_key_down: Bool,
        pub(super) w_repeat_count: Word,
        pub(super) w_virtual_key_code: Word,
        pub(super) w_virtual_scan_code: Word,
        pub(super) unicode_char: Wchar,
        pub(super) dw_control_key_state: Dword,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct WindowBufferSizeRecord {
        pub(super) dw_size: Coord,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) union InputRecordEvent {
        pub(super) key_event: KeyEventRecord,
        pub(super) window_buffer_size_event: WindowBufferSizeRecord,
        _raw: [u32; 4],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct InputRecord {
        pub(super) event_type: Word,
        pub(super) event: InputRecordEvent,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetConsoleMode(h_console_handle: Handle, lp_mode: *mut Dword) -> Bool;
        fn SetConsoleMode(h_console_handle: Handle, dw_mode: Dword) -> Bool;
        fn GetConsoleScreenBufferInfo(
            h_console_output: Handle,
            lp_console_screen_buffer_info: *mut ConsoleScreenBufferInfo,
        ) -> Bool;
        fn GetNumberOfConsoleInputEvents(
            h_console_input: Handle,
            lpc_number_of_events: *mut Dword,
        ) -> Bool;
        fn ReadConsoleInputW(
            h_console_input: Handle,
            lp_buffer: *mut InputRecord,
            n_length: Dword,
            lp_number_of_events_read: *mut Dword,
        ) -> Bool;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: Dword) -> Dword;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
    }

    pub(super) fn query_terminal_cols(stdout_handle: Handle) -> Option<usize> {
        let mut csbi = MaybeUninit::<ConsoleScreenBufferInfo>::zeroed();
        // SAFETY: `csbi` is a valid writable `ConsoleScreenBufferInfo` buffer.
        if unsafe { GetConsoleScreenBufferInfo(stdout_handle, csbi.as_mut_ptr()) } != 0 {
            // SAFETY: `GetConsoleScreenBufferInfo` returned non-zero and initialized `csbi`.
            let csbi = unsafe { csbi.assume_init() };
            let win_cols = (csbi.sr_window.right - csbi.sr_window.left + 1) as isize;
            if win_cols > 0 {
                return Some(win_cols as usize);
            }
            if csbi.dw_size.x > 0 {
                return Some(csbi.dw_size.x as usize);
            }
        }
        None
    }

    /// RAII guard that configures Windows console input for raw `ReadConsoleInputW` key events
    /// and enables ANSI virtual terminal processing on output, restoring original modes on drop.
    pub(super) struct RawModeGuard {
        stdin_handle: Handle,
        stdout_handle: Handle,
        orig_in_mode: Dword,
        orig_out_mode: Dword,
    }

    impl RawModeGuard {
        pub(super) fn enter(stdin_handle: Handle, stdout_handle: Handle) -> io::Result<Self> {
            let mut orig_in_mode: Dword = 0;
            // SAFETY: `orig_in_mode` is a valid writable pointer.
            if unsafe { GetConsoleMode(stdin_handle, &mut orig_in_mode) } == 0 {
                return Err(io::Error::last_os_error());
            }

            let mut orig_out_mode: Dword = 0;
            // SAFETY: `orig_out_mode` is a valid writable pointer.
            if unsafe { GetConsoleMode(stdout_handle, &mut orig_out_mode) } == 0 {
                return Err(io::Error::last_os_error());
            }

            let raw_in_mode = (orig_in_mode
                & !(ENABLE_PROCESSED_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_ECHO_INPUT
                    | ENABLE_MOUSE_INPUT
                    | ENABLE_VIRTUAL_TERMINAL_INPUT))
                | ENABLE_WINDOW_INPUT;

            let raw_out_mode = (orig_out_mode
                | ENABLE_PROCESSED_OUTPUT
                | ENABLE_WRAP_AT_EOL_OUTPUT
                | ENABLE_VIRTUAL_TERMINAL_PROCESSING)
                & !DISABLE_NEWLINE_AUTO_RETURN;

            // SAFETY: setting console mode on valid console handles.
            if unsafe { SetConsoleMode(stdin_handle, raw_in_mode) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { SetConsoleMode(stdout_handle, raw_out_mode) } == 0 {
                let err = io::Error::last_os_error();
                let _ = unsafe { SetConsoleMode(stdin_handle, orig_in_mode) };
                return Err(err);
            }

            Ok(Self {
                stdin_handle,
                stdout_handle,
                orig_in_mode,
                orig_out_mode,
            })
        }
    }

    impl Drop for RawModeGuard {
        fn drop(&mut self) {
            // SAFETY: restoring previously captured console modes.
            let _ = unsafe { SetConsoleMode(self.stdin_handle, self.orig_in_mode) };
            let _ = unsafe { SetConsoleMode(self.stdout_handle, self.orig_out_mode) };
        }
    }

    pub(super) trait WinInputSource {
        fn next_record(&mut self) -> io::Result<Option<InputRecord>>;
        fn next_key_down_within(&mut self, timeout: Duration)
        -> io::Result<Option<KeyEventRecord>>;
        fn has_pending_paste_continuation(&mut self, timeout: Duration) -> io::Result<bool>;
        fn pending_paste_burst_count(&self) -> usize;
        fn live_modifier_state(&self) -> Dword;
        fn current_term_cols(&self) -> Option<usize>;
    }

    pub(super) struct ConsoleInputSource {
        stdin_handle: Handle,
        stdout_handle: Handle,
        pending: VecDeque<InputRecord>,
    }

    impl ConsoleInputSource {
        pub(super) fn new(stdin_handle: Handle, stdout_handle: Handle) -> Self {
            Self {
                stdin_handle,
                stdout_handle,
                pending: VecDeque::new(),
            }
        }

        fn read_batch(&mut self, max_count: usize) -> io::Result<usize> {
            let mut buf = [MaybeUninit::<InputRecord>::uninit(); 128];
            let to_read = max_count.clamp(1, buf.len()) as Dword;
            let mut read_count: Dword = 0;
            // SAFETY: `buf` has space for `to_read` `InputRecord`s and `read_count` is writable.
            if unsafe {
                ReadConsoleInputW(
                    self.stdin_handle,
                    buf.as_mut_ptr().cast::<InputRecord>(),
                    to_read,
                    &mut read_count,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            let count = read_count as usize;
            for item in &buf[..count] {
                // SAFETY: `ReadConsoleInputW` initialized the first `read_count` entries.
                self.pending.push_back(unsafe { item.assume_init() });
            }
            Ok(count)
        }

        fn available_events(&self) -> io::Result<usize> {
            let mut count: Dword = 0;
            // SAFETY: `count` is a valid writable pointer.
            if unsafe { GetNumberOfConsoleInputEvents(self.stdin_handle, &mut count) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(count as usize)
        }
    }

    impl WinInputSource for ConsoleInputSource {
        fn next_record(&mut self) -> io::Result<Option<InputRecord>> {
            if let Some(rec) = self.pending.pop_front() {
                return Ok(Some(rec));
            }
            if self.read_batch(128)? == 0 {
                return Ok(None);
            }
            Ok(self.pending.pop_front())
        }

        fn next_key_down_within(
            &mut self,
            timeout: Duration,
        ) -> io::Result<Option<KeyEventRecord>> {
            let deadline = Instant::now() + timeout;
            loop {
                while let Some(rec) = self.pending.pop_front() {
                    if rec.event_type != KEY_EVENT {
                        continue;
                    }
                    // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union variant.
                    let key = unsafe { rec.event.key_event };
                    if key.b_key_down == 0 || is_modifier_only_key(&key) {
                        continue;
                    }
                    return Ok(Some(key));
                }

                let available = self.available_events()?;
                if available > 0 {
                    self.read_batch(available)?;
                    continue;
                }

                let now = Instant::now();
                if now >= deadline {
                    return Ok(None);
                }
                let wait_ms = (deadline - now).as_millis().clamp(1, u32::MAX as u128) as Dword;
                // SAFETY: `stdin_handle` is a valid waitable console input handle.
                let wait_res = unsafe { WaitForSingleObject(self.stdin_handle, wait_ms) };
                if wait_res == WAIT_FAILED {
                    return Err(io::Error::last_os_error());
                }
                if wait_res != WAIT_OBJECT_0 {
                    return Ok(None);
                }
            }
        }

        fn has_pending_paste_continuation(&mut self, timeout: Duration) -> io::Result<bool> {
            if let Some(found) = scan_pending_for_paste_key(&self.pending) {
                return Ok(found);
            }

            let deadline = Instant::now() + timeout;
            loop {
                let available = self.available_events()?;
                if available > 0 {
                    let prev_len = self.pending.len();
                    self.read_batch(available)?;
                    if let Some(found) =
                        scan_slice_for_paste_key(self.pending.iter().skip(prev_len))
                    {
                        return Ok(found);
                    }
                    continue;
                }

                let now = Instant::now();
                if now >= deadline {
                    return Ok(false);
                }
                let wait_ms = (deadline - now).as_millis().clamp(1, u32::MAX as u128) as Dword;
                // SAFETY: `stdin_handle` is a valid waitable console input handle.
                let wait_res = unsafe { WaitForSingleObject(self.stdin_handle, wait_ms) };
                if wait_res == WAIT_FAILED {
                    return Err(io::Error::last_os_error());
                }
                if wait_res != WAIT_OBJECT_0 {
                    return Ok(false);
                }
            }
        }

        fn pending_paste_burst_count(&self) -> usize {
            count_pending_paste_keys(&self.pending)
        }

        fn live_modifier_state(&self) -> Dword {
            let mut mods: Dword = 0;
            // SAFETY: `GetAsyncKeyState` is a thread-safe Win32 query taking a virtual-key code.
            unsafe {
                if GetAsyncKeyState(VK_SHIFT_I32) < 0 {
                    mods |= SHIFT_PRESSED;
                }
                if GetAsyncKeyState(VK_CONTROL_I32) < 0 {
                    mods |= LEFT_CTRL_PRESSED;
                }
                if GetAsyncKeyState(VK_MENU_I32) < 0 {
                    mods |= LEFT_ALT_PRESSED;
                }
            }
            mods
        }

        fn current_term_cols(&self) -> Option<usize> {
            query_terminal_cols(self.stdout_handle)
        }
    }

    /// Scans queued records for the next meaningful key-down event.
    /// Returns `Some(true)` if the next key-down is pasteable (char/tab/newline),
    /// `Some(false)` if a non-pasteable key-down (e.g. Esc, Ctrl+C, arrow) comes first,
    /// or `None` if only key-ups / non-key / modifier-only events are currently queued.
    pub(super) fn scan_pending_for_paste_key(pending: &VecDeque<InputRecord>) -> Option<bool> {
        scan_slice_for_paste_key(pending.iter())
    }

    fn scan_slice_for_paste_key<'a>(
        records: impl Iterator<Item = &'a InputRecord>,
    ) -> Option<bool> {
        for rec in records {
            if rec.event_type != KEY_EVENT {
                continue;
            }
            // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union variant.
            let key = unsafe { rec.event.key_event };
            if key.b_key_down == 0 {
                continue;
            }
            if is_modifier_only_key(&key) {
                continue;
            }
            return Some(is_pasteable_key_event(&key));
        }
        None
    }

    pub(super) fn count_pending_paste_keys(pending: &VecDeque<InputRecord>) -> usize {
        let mut count = 0usize;
        for rec in pending {
            if rec.event_type != KEY_EVENT {
                continue;
            }
            // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union variant.
            let key = unsafe { rec.event.key_event };
            if key.b_key_down == 0 || is_modifier_only_key(&key) {
                continue;
            }
            if is_pasteable_key_event(&key) {
                count += key.w_repeat_count.max(1) as usize;
            } else {
                break;
            }
        }
        count
    }

    fn is_modifier_only_key(key: &KeyEventRecord) -> bool {
        // Shift (0x10), Ctrl (0x11), Alt (0x12), CapsLock (0x14), NumLock (0x90), ScrollLock (0x91)
        key.unicode_char == 0
            && matches!(
                key.w_virtual_key_code,
                0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0x91 | 0xA0..=0xA5
            )
    }

    fn is_plain_return(key: &KeyEventRecord) -> bool {
        let state = key.dw_control_key_state;
        let has_mod = (state
            & (SHIFT_PRESSED
                | LEFT_ALT_PRESSED
                | RIGHT_ALT_PRESSED
                | LEFT_CTRL_PRESSED
                | RIGHT_CTRL_PRESSED))
            != 0;
        !has_mod
            && ((key.w_virtual_key_code == VK_RETURN && key.unicode_char != b'\n' as u16)
                || (key.w_virtual_key_code == 0 && key.unicode_char == b'\r' as u16))
    }

    fn is_lf_key(key: &KeyEventRecord) -> bool {
        let alt = (key.dw_control_key_state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED)) != 0;
        !alt && key.unicode_char == b'\n' as u16
            && matches!(key.w_virtual_key_code, 0 | VK_RETURN | 0x4A)
    }

    fn is_pasteable_key_event(key: &KeyEventRecord) -> bool {
        let state = key.dw_control_key_state;
        let ctrl = (state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
        let alt = (state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED)) != 0;
        let is_ctrl_only = ctrl && !alt;
        let is_alt_only = alt && !ctrl;

        if is_plain_return(key) || is_lf_key(key) {
            return true;
        }
        if (key.w_virtual_key_code == VK_TAB
            || (key.w_virtual_key_code == 0 && key.unicode_char == b'\t' as u16))
            && !ctrl
            && !alt
        {
            return true;
        }
        if !is_ctrl_only && !is_alt_only {
            let u = key.unicode_char;
            if (0xD800..=0xDFFF).contains(&u) || (u >= 0x20 && u != 0x7F) {
                return true;
            }
        }
        false
    }

    /// Decodes a UTF-16 code unit (handling surrogate pairs across consecutive key events).
    fn decode_utf16_unit(u: u16, pending_high_surrogate: &mut Option<u16>) -> Option<char> {
        if (0xD800..=0xDBFF).contains(&u) {
            *pending_high_surrogate = Some(u);
            return None;
        }
        if (0xDC00..=0xDFFF).contains(&u) {
            if let Some(hi) = pending_high_surrogate.take() {
                return char::decode_utf16([hi, u]).next().and_then(Result::ok);
            }
            return None;
        }
        *pending_high_surrogate = None;
        char::from_u32(u as u32)
    }

    pub(super) fn translate_key_event(
        key: &KeyEventRecord,
        pending_high_surrogate: &mut Option<u16>,
    ) -> Option<KeyEvent> {
        // Windows delivers Alt+Numpad Unicode characters on Alt key-up (`VK_MENU`, `b_key_down == 0`).
        if key.b_key_down == 0 {
            if key.w_virtual_key_code == VK_MENU && key.unicode_char != 0 {
                return decode_utf16_unit(key.unicode_char, pending_high_surrogate)
                    .filter(|ch| !ch.is_control())
                    .map(KeyEvent::Char);
            }
            return None;
        }

        let state = key.dw_control_key_state;
        let shift = (state & SHIFT_PRESSED) != 0;
        let ctrl = (state & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED)) != 0;
        let alt = (state & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED)) != 0;
        // On international keyboards (e.g. Spanish/German/French), AltGr reports both
        // LEFT_CTRL_PRESSED and RIGHT_ALT_PRESSED alongside the typed UnicodeChar.
        let is_ctrl_only = ctrl && !alt;
        let is_alt_only = alt && !ctrl;

        let vk = key.w_virtual_key_code;
        let u = key.unicode_char;

        // Handle surrogate pairs first when not a pure Ctrl/Alt command.
        if !is_ctrl_only && !is_alt_only && (0xD800..=0xDFFF).contains(&u) {
            return decode_utf16_unit(u, pending_high_surrogate).map(KeyEvent::Char);
        }
        *pending_high_surrogate = None;

        // Special virtual keys (independent of character layout).
        match vk {
            VK_RETURN => {
                if shift || alt || ctrl {
                    return Some(KeyEvent::InsertNewline);
                }
                return Some(KeyEvent::Submit);
            }
            VK_TAB if !ctrl && !alt => return Some(KeyEvent::Tab),
            VK_BACK => {
                if ctrl || alt {
                    return Some(KeyEvent::DeleteWordLeft);
                }
                return Some(KeyEvent::Backspace);
            }
            VK_DELETE => return Some(KeyEvent::Delete),
            VK_LEFT => {
                if ctrl || alt {
                    return Some(KeyEvent::WordLeft);
                }
                return Some(KeyEvent::Left);
            }
            VK_RIGHT => {
                if ctrl || alt {
                    return Some(KeyEvent::WordRight);
                }
                return Some(KeyEvent::Right);
            }
            VK_UP => return Some(KeyEvent::Up),
            VK_DOWN => return Some(KeyEvent::Down),
            VK_HOME => return Some(KeyEvent::Home),
            VK_END => return Some(KeyEvent::End),
            _ => {}
        }

        // Ctrl+<key> shortcuts (only when Alt is NOT held, preserving AltGr characters).
        if is_ctrl_only {
            return match vk {
                0x41 => Some(KeyEvent::Home),            // Ctrl+A
                0x42 => Some(KeyEvent::Left),            // Ctrl+B
                0x43 => Some(KeyEvent::CtrlC),           // Ctrl+C
                0x44 => Some(KeyEvent::CtrlD),           // Ctrl+D
                0x45 => Some(KeyEvent::End),             // Ctrl+E
                0x46 => Some(KeyEvent::Right),           // Ctrl+F
                0x48 => Some(KeyEvent::Backspace),       // Ctrl+H
                0x4A => Some(KeyEvent::InsertNewline),   // Ctrl+J
                0x4B => Some(KeyEvent::KillToLineEnd),   // Ctrl+K
                0x4C => Some(KeyEvent::ClearScreen),     // Ctrl+L
                0x4E => Some(KeyEvent::HistoryNext),     // Ctrl+N
                0x50 => Some(KeyEvent::HistoryPrev),     // Ctrl+P
                0x55 => Some(KeyEvent::KillToLineStart), // Ctrl+U
                0x57 => Some(KeyEvent::DeleteWordLeft),  // Ctrl+W
                0x5A => Some(KeyEvent::CtrlZ),           // Ctrl+Z (Windows EOF)
                _ => match u {
                    0x01 => Some(KeyEvent::Home),
                    0x02 => Some(KeyEvent::Left),
                    0x03 => Some(KeyEvent::CtrlC),
                    0x04 => Some(KeyEvent::CtrlD),
                    0x05 => Some(KeyEvent::End),
                    0x06 => Some(KeyEvent::Right),
                    0x08 => Some(KeyEvent::Backspace),
                    0x0A => Some(KeyEvent::InsertNewline),
                    0x0B => Some(KeyEvent::KillToLineEnd),
                    0x0C => Some(KeyEvent::ClearScreen),
                    0x0E => Some(KeyEvent::HistoryNext),
                    0x10 => Some(KeyEvent::HistoryPrev),
                    0x15 => Some(KeyEvent::KillToLineStart),
                    0x17 => Some(KeyEvent::DeleteWordLeft),
                    0x1A => Some(KeyEvent::CtrlZ),
                    _ => None,
                },
            };
        }

        // Alt+<key> shortcuts.
        if is_alt_only {
            return match vk {
                0x42 => Some(KeyEvent::WordLeft),  // Alt+B
                0x46 => Some(KeyEvent::WordRight), // Alt+F
                _ => match char::from_u32(u as u32).map(|c| c.to_ascii_lowercase()) {
                    Some('b') => Some(KeyEvent::WordLeft),
                    Some('f') => Some(KeyEvent::WordRight),
                    _ => None,
                },
            };
        }

        // Synthetic control characters (e.g. vk == 0 from ConPTY / paste injection).
        if vk == 0 {
            match u {
                0x03 => return Some(KeyEvent::CtrlC),
                0x04 => return Some(KeyEvent::CtrlD),
                0x09 => return Some(KeyEvent::Tab),
                0x0A => return Some(KeyEvent::InsertNewline),
                0x0D => return Some(KeyEvent::Submit),
                0x1A => return Some(KeyEvent::CtrlZ),
                _ => {}
            }
        }

        // Regular printable character (including AltGr characters where ctrl && alt).
        if u >= 0x20 && u != 0x7F {
            return char::from_u32(u as u32).map(KeyEvent::Char);
        }

        None
    }

    /// Parses escape sequences that ConPTY passes through as raw `KEY_EVENT` records
    /// (e.g. `\x1b\r`, Kitty `\x1b[13;2u`, or xterm modifyOtherKeys `\x1b[27;2;13~`).
    fn try_read_escape_sequence<S: WinInputSource>(
        source: &mut S,
        timeout: Duration,
    ) -> io::Result<Option<KeyEvent>> {
        let Some(next) = source.next_key_down_within(timeout)? else {
            return Ok(None);
        };

        if next.w_virtual_key_code == VK_RETURN
            || next.unicode_char == b'\r' as u16
            || next.unicode_char == b'\n' as u16
        {
            return Ok(Some(KeyEvent::InsertNewline));
        }

        if next.unicode_char == b'[' as u16 {
            let mut params = String::new();
            let final_byte = loop {
                let Some(k) = source.next_key_down_within(timeout)? else {
                    return Ok(None);
                };
                if k.unicode_char > 0x7E {
                    return Ok(None);
                }
                let b = k.unicode_char as u8;
                if (0x40..=0x7E).contains(&b) {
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
                ("1;5", b'D') | ("5", b'D') | ("1;3", b'D') => Some(KeyEvent::WordLeft),
                ("1;5", b'C') | ("5", b'C') | ("1;3", b'C') => Some(KeyEvent::WordRight),
                _ => None,
            };
            return Ok(event);
        }

        let event = match next.unicode_char {
            0x62 | 0x42 => Some(KeyEvent::WordLeft),  // 'b' | 'B'
            0x66 | 0x46 => Some(KeyEvent::WordRight), // 'f' | 'F'
            0x7F | 0x08 => Some(KeyEvent::DeleteWordLeft),
            _ if next.w_virtual_key_code == VK_BACK => Some(KeyEvent::DeleteWordLeft),
            _ => None,
        };
        Ok(event)
    }

    pub(super) fn read_line_win32<S: WinInputSource, W: Write>(
        history: &mut Vec<String>,
        source: &mut S,
        writer: &mut W,
        prompt: &str,
    ) -> io::Result<LineRead> {
        let mut state = EditorState::new(prompt, source.current_term_cols());
        state.render(writer)?;

        let mut pending_high_surrogate: Option<u16> = None;
        let mut in_paste = false;
        let mut paste_last_was_cr = false;
        let paste_timeout = Duration::from_millis(PASTE_LOOKAHEAD_MS);

        while let Some(rec) = source.next_record()? {
            if rec.event_type == WINDOW_BUFFER_SIZE_EVENT {
                state.term_cols = source.current_term_cols().or_else(|| {
                    // SAFETY: `event_type == WINDOW_BUFFER_SIZE_EVENT` selects this variant.
                    let wbs = unsafe { rec.event.window_buffer_size_event };
                    (wbs.dw_size.x > 0).then_some(wbs.dw_size.x as usize)
                });
                continue;
            }

            if rec.event_type != KEY_EVENT {
                continue;
            }

            // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union variant.
            let key = unsafe { rec.event.key_event };

            if key.b_key_down == 0 {
                // Only Alt+Numpad delivers characters on key-up.
                if let Some(KeyEvent::Char(ch)) =
                    translate_key_event(&key, &mut pending_high_surrogate)
                {
                    if in_paste {
                        paste_last_was_cr = false;
                        state.insert_char_no_render(ch);
                    } else if let Some(done) =
                        state.handle_event(KeyEvent::Char(ch), history, writer)?
                    {
                        return Ok(done);
                    }
                }
                continue;
            }

            if is_modifier_only_key(&key) {
                continue;
            }

            // Detect multi-character paste bursts before checking live modifiers (user may still
            // be holding Ctrl after pressing Ctrl+V).
            if !in_paste && is_pasteable_key_event(&key) && source.pending_paste_burst_count() >= 2
            {
                in_paste = true;
                paste_last_was_cr = false;
            }

            // Many Windows terminals (e.g. VS Code / xterm.js and ConPTY without win32-input-mode)
            // strip Shift/Ctrl modifiers from Enter and deliver a plain VK_RETURN. Check the live
            // keyboard modifier state immediately (before the paste-lookahead wait) so Shift+Enter,
            // Ctrl+Enter, and Alt+Enter reliably insert a newline everywhere.
            if !in_paste && is_plain_return(&key) {
                if source.live_modifier_state() != 0 {
                    if let Some(done) =
                        state.handle_event(KeyEvent::InsertNewline, history, writer)?
                    {
                        return Ok(done);
                    }
                    continue;
                }
                if source.has_pending_paste_continuation(paste_timeout)? {
                    in_paste = true;
                    paste_last_was_cr = false;
                }
            }

            if in_paste {
                if is_pasteable_key_event(&key) {
                    let repeat = key.w_repeat_count.max(1) as usize;
                    if is_plain_return(&key) {
                        for _ in 0..repeat {
                            state.insert_char_no_render('\n');
                            paste_last_was_cr = true;
                        }
                    } else if is_lf_key(&key) {
                        for _ in 0..repeat {
                            if paste_last_was_cr {
                                paste_last_was_cr = false;
                            } else {
                                state.insert_char_no_render('\n');
                            }
                        }
                    } else if key.w_virtual_key_code == VK_TAB
                        || (key.w_virtual_key_code == 0 && key.unicode_char == b'\t' as u16)
                    {
                        paste_last_was_cr = false;
                        for _ in 0..repeat {
                            state.insert_tab_no_render();
                        }
                    } else if let Some(ch) =
                        decode_utf16_unit(key.unicode_char, &mut pending_high_surrogate)
                    {
                        paste_last_was_cr = false;
                        for _ in 0..repeat {
                            state.insert_char_no_render(ch);
                        }
                    }

                    if !source.has_pending_paste_continuation(paste_timeout)? {
                        in_paste = false;
                        paste_last_was_cr = false;
                        state.preferred_col = None;
                        state.render(writer)?;
                    }
                    continue;
                } else {
                    // Non-pasteable control/navigation key arrived: finish paste and render first.
                    in_paste = false;
                    paste_last_was_cr = false;
                    state.preferred_col = None;
                    state.render(writer)?;
                }
            }

            // Handle escape sequences passed through ConPTY (e.g. \x1b\r or \x1b[13;2u).
            if key.w_virtual_key_code == VK_ESCAPE || key.unicode_char == 0x1B {
                if let Some(ev) = try_read_escape_sequence(source, paste_timeout)?
                    && let Some(done) = state.handle_event(ev, history, writer)?
                {
                    return Ok(done);
                }
                continue;
            }

            // Fallback for terminals that strip Ctrl/Alt from Backspace.
            let mut key = key;
            if key.w_virtual_key_code == VK_BACK
                && (key.dw_control_key_state
                    & (LEFT_CTRL_PRESSED
                        | RIGHT_CTRL_PRESSED
                        | LEFT_ALT_PRESSED
                        | RIGHT_ALT_PRESSED))
                    == 0
            {
                let live_mods = source.live_modifier_state();
                if (live_mods & (LEFT_CTRL_PRESSED | LEFT_ALT_PRESSED)) != 0 {
                    key.dw_control_key_state |= live_mods & (LEFT_CTRL_PRESSED | LEFT_ALT_PRESSED);
                }
            }

            let Some(event) = translate_key_event(&key, &mut pending_high_surrogate) else {
                continue;
            };

            let repeat = key.w_repeat_count.max(1) as usize;
            if repeat > 1
                && let KeyEvent::Char(ch) = event
            {
                state.preferred_col = None;
                for _ in 0..repeat {
                    state.insert_char_no_render(ch);
                }
                state.render(writer)?;
                continue;
            }

            for _ in 0..repeat {
                if let Some(done) = state.handle_event(event, history, writer)? {
                    return Ok(done);
                }
            }
        }

        Ok(state.finish_eof())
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn read_line(&mut self, prompt: &str) -> io::Result<LineRead> {
        use std::os::fd::AsRawFd;

        let stdin = io::stdin();
        let stdout = io::stdout();
        let _guard = unix::RawModeGuard::enter(stdin.as_raw_fd())?;
        let term_cols = unix::query_terminal_cols(stdout.as_raw_fd());
        let mut reader = stdin.lock();
        let mut writer = stdout.lock();
        self.read_line_from(&mut reader, &mut writer, prompt, term_cols)
    }

    /// Reads one (possibly multi-line) query interactively from the Windows console using
    /// `ReadConsoleInputW` for rich modifier keys and VT output processing for multi-line rendering.
    #[cfg(windows)]
    pub fn read_line(&mut self, prompt: &str) -> io::Result<LineRead> {
        use std::os::windows::io::AsRawHandle;

        let stdin = io::stdin();
        let stdout = io::stdout();
        let stdin_handle = stdin.as_raw_handle();
        let stdout_handle = stdout.as_raw_handle();
        let _guard = win32::RawModeGuard::enter(stdin_handle, stdout_handle)?;
        let _stdin_lock = stdin.lock();
        let mut writer = stdout.lock();
        let mut source = win32::ConsoleInputSource::new(stdin_handle, stdout_handle);
        win32::read_line_win32(&mut self.history, &mut source, &mut writer, prompt)
    }

    /// Reads one edited input from arbitrary `Read`/`Write` streams (used on Linux/macOS and in tests).
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    pub fn read_line_from<R: Read, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
        prompt: &str,
        term_cols: Option<usize>,
    ) -> io::Result<LineRead> {
        let mut state = EditorState::new(prompt, term_cols);
        let mut in_paste = false;
        let mut paste_last_was_cr = false;

        state.render(writer)?;

        while let Some(b) = read_byte(reader)? {
            if in_paste {
                if b == 0x1b {
                    if let Some(KeyEvent::PasteEnd) = parse_escape_sequence(reader)? {
                        in_paste = false;
                        paste_last_was_cr = false;
                        state.preferred_col = None;
                        state.render(writer)?;
                    }
                    continue;
                }
                match b {
                    b'\r' => {
                        state.insert_char_no_render('\n');
                        paste_last_was_cr = true;
                    }
                    b'\n' => {
                        if paste_last_was_cr {
                            paste_last_was_cr = false;
                        } else {
                            state.insert_char_no_render('\n');
                        }
                    }
                    b'\t' => {
                        paste_last_was_cr = false;
                        state.insert_tab_no_render();
                    }
                    0x20..=0x7e => {
                        paste_last_was_cr = false;
                        state.insert_char_no_render(b as char);
                    }
                    0x80..=0xff => {
                        paste_last_was_cr = false;
                        if let Some(ch) = read_utf8_char(reader, b)? {
                            state.insert_char_no_render(ch);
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
                other => {
                    if let Some(done) = state.handle_event(other, &mut self.history, writer)? {
                        return Ok(done);
                    }
                }
            }
        }

        Ok(state.finish_eof())
    }
}

struct EditorState<'a> {
    prompt: &'a str,
    cont_prompt: String,
    buf: Vec<char>,
    cursor: usize,
    preferred_col: Option<usize>,
    history_idx: Option<usize>,
    draft: Vec<char>,
    prev_cursor_vrow: usize,
    term_cols: Option<usize>,
}

impl<'a> EditorState<'a> {
    fn new(prompt: &'a str, term_cols: Option<usize>) -> Self {
        Self {
            prompt,
            cont_prompt: make_continuation_prompt(prompt),
            buf: Vec::new(),
            cursor: 0,
            preferred_col: None,
            history_idx: None,
            draft: Vec::new(),
            prev_cursor_vrow: 0,
            term_cols,
        }
    }

    fn insert_char_no_render(&mut self, ch: char) {
        self.buf.insert(self.cursor, ch);
        self.cursor += 1;
    }

    fn insert_tab_no_render(&mut self) {
        for _ in 0..4 {
            self.buf.insert(self.cursor, ' ');
            self.cursor += 1;
        }
    }

    fn render<W: Write>(&mut self, writer: &mut W) -> io::Result<()> {
        render(
            writer,
            self.prompt,
            &self.cont_prompt,
            &self.buf,
            self.cursor,
            self.term_cols,
            &mut self.prev_cursor_vrow,
        )
    }

    fn finish_eof(self) -> LineRead {
        if self.buf.is_empty() {
            LineRead::Eof
        } else {
            LineRead::Line(self.buf.into_iter().collect())
        }
    }

    fn handle_event<W: Write>(
        &mut self,
        event: KeyEvent,
        history: &mut Vec<String>,
        writer: &mut W,
    ) -> io::Result<Option<LineRead>> {
        match event {
            #[cfg(any(target_os = "linux", target_os = "macos", test))]
            KeyEvent::PasteStart | KeyEvent::PasteEnd => {}
            KeyEvent::Submit => {
                move_to_bottom_and_newline(
                    writer,
                    self.prompt,
                    &self.cont_prompt,
                    &self.buf,
                    self.term_cols,
                    self.prev_cursor_vrow,
                    b"\n",
                )?;
                let line: String = self.buf.iter().collect();
                let trimmed = line.trim();
                if !trimmed.is_empty() && history.last().map(String::as_str) != Some(trimmed) {
                    history.push(trimmed.to_string());
                }
                return Ok(Some(LineRead::Line(line)));
            }
            KeyEvent::CtrlC => {
                move_to_bottom_and_newline(
                    writer,
                    self.prompt,
                    &self.cont_prompt,
                    &self.buf,
                    self.term_cols,
                    self.prev_cursor_vrow,
                    b"^C\n",
                )?;
                return Ok(Some(LineRead::Interrupted));
            }
            KeyEvent::CtrlD => {
                if self.buf.is_empty() {
                    return Ok(Some(LineRead::Eof));
                }
                self.preferred_col = None;
                if self.cursor < self.buf.len() {
                    self.buf.remove(self.cursor);
                    self.render(writer)?;
                }
            }
            #[cfg(windows)]
            KeyEvent::CtrlZ => {
                if self.buf.is_empty() {
                    return Ok(Some(LineRead::Eof));
                }
            }
            KeyEvent::InsertNewline => {
                self.preferred_col = None;
                self.insert_char_no_render('\n');
                self.render(writer)?;
            }
            KeyEvent::Tab => {
                self.preferred_col = None;
                self.insert_tab_no_render();
                self.render(writer)?;
            }
            KeyEvent::Char(ch) => {
                self.preferred_col = None;
                self.insert_char_no_render(ch);
                self.render(writer)?;
            }
            KeyEvent::Left => {
                self.preferred_col = None;
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.render(writer)?;
                }
            }
            KeyEvent::Right => {
                self.preferred_col = None;
                if self.cursor < self.buf.len() {
                    self.cursor += 1;
                    self.render(writer)?;
                }
            }
            KeyEvent::Up => {
                let changed = if let Some(new_cursor) =
                    move_line_up(&self.buf, self.cursor, &mut self.preferred_col)
                {
                    self.cursor = new_cursor;
                    true
                } else {
                    self.preferred_col = None;
                    history_prev(
                        history,
                        &mut self.history_idx,
                        &mut self.draft,
                        &mut self.buf,
                        &mut self.cursor,
                    )
                };
                if changed {
                    self.render(writer)?;
                }
            }
            KeyEvent::Down => {
                let changed = if let Some(new_cursor) =
                    move_line_down(&self.buf, self.cursor, &mut self.preferred_col)
                {
                    self.cursor = new_cursor;
                    true
                } else {
                    self.preferred_col = None;
                    history_next(
                        history,
                        &mut self.history_idx,
                        &self.draft,
                        &mut self.buf,
                        &mut self.cursor,
                    )
                };
                if changed {
                    self.render(writer)?;
                }
            }
            KeyEvent::HistoryPrev => {
                self.preferred_col = None;
                if history_prev(
                    history,
                    &mut self.history_idx,
                    &mut self.draft,
                    &mut self.buf,
                    &mut self.cursor,
                ) {
                    self.render(writer)?;
                }
            }
            KeyEvent::HistoryNext => {
                self.preferred_col = None;
                if history_next(
                    history,
                    &mut self.history_idx,
                    &self.draft,
                    &mut self.buf,
                    &mut self.cursor,
                ) {
                    self.render(writer)?;
                }
            }
            KeyEvent::Home => {
                self.preferred_col = None;
                let (line_start, _) = line_bounds(&self.buf, self.cursor);
                if self.cursor != line_start {
                    self.cursor = line_start;
                    self.render(writer)?;
                }
            }
            KeyEvent::End => {
                self.preferred_col = None;
                let (_, line_end) = line_bounds(&self.buf, self.cursor);
                if self.cursor != line_end {
                    self.cursor = line_end;
                    self.render(writer)?;
                }
            }
            KeyEvent::Backspace => {
                self.preferred_col = None;
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.buf.remove(self.cursor);
                    self.render(writer)?;
                }
            }
            KeyEvent::Delete => {
                self.preferred_col = None;
                if self.cursor < self.buf.len() {
                    self.buf.remove(self.cursor);
                    self.render(writer)?;
                }
            }
            KeyEvent::KillToLineEnd => {
                self.preferred_col = None;
                let (_, line_end) = line_bounds(&self.buf, self.cursor);
                let changed = if self.cursor < line_end {
                    self.buf.drain(self.cursor..line_end);
                    true
                } else if self.cursor < self.buf.len() {
                    self.buf.remove(self.cursor);
                    true
                } else {
                    false
                };
                if changed {
                    self.render(writer)?;
                }
            }
            KeyEvent::KillToLineStart => {
                self.preferred_col = None;
                let (line_start, _) = line_bounds(&self.buf, self.cursor);
                let changed = if self.cursor > line_start {
                    self.buf.drain(line_start..self.cursor);
                    self.cursor = line_start;
                    true
                } else if self.cursor > 0 {
                    self.cursor -= 1;
                    self.buf.remove(self.cursor);
                    true
                } else {
                    false
                };
                if changed {
                    self.render(writer)?;
                }
            }
            KeyEvent::WordLeft => {
                self.preferred_col = None;
                let target = word_left(&self.buf, self.cursor);
                if target != self.cursor {
                    self.cursor = target;
                    self.render(writer)?;
                }
            }
            KeyEvent::WordRight => {
                self.preferred_col = None;
                let target = word_right(&self.buf, self.cursor);
                if target != self.cursor {
                    self.cursor = target;
                    self.render(writer)?;
                }
            }
            KeyEvent::DeleteWordLeft => {
                self.preferred_col = None;
                let start = word_left(&self.buf, self.cursor);
                if start < self.cursor {
                    self.buf.drain(start..self.cursor);
                    self.cursor = start;
                    self.render(writer)?;
                }
            }
            KeyEvent::ClearScreen => {
                writer.write_all(b"\x1b[2J\x1b[H")?;
                self.prev_cursor_vrow = 0;
                self.render(writer)?;
            }
        }
        Ok(None)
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
    #[cfg(windows)]
    CtrlZ,
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    PasteStart,
    #[cfg(any(target_os = "linux", target_os = "macos", test))]
    PasteEnd,
}

fn make_continuation_prompt(prompt: &str) -> String {
    let width = display_width(prompt);
    if width >= 2 {
        format!("{}> ", " ".repeat(width - 2))
    } else {
        "> ".to_string()
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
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

#[cfg(any(target_os = "linux", target_os = "macos", test))]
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

#[cfg(any(target_os = "linux", target_os = "macos", test))]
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
        c if !ctrl && !alt => char::from_u32(c)
            .filter(|ch| !ch.is_control())
            .map(KeyEvent::Char),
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

/// Terminal columns a character takes: 0 for combining marks, zero-width and control
/// characters, 2 for East Asian wide and fullwidth characters and emoji, else 1 (T8). An
/// approximation of `wcwidth` over the main ranges, without a Unicode table dependency.
fn char_width(c: char) -> usize {
    let cp = c as u32;
    if cp < 0x20 || (0x7F..0xA0).contains(&cp) {
        return 0;
    }
    if cp < 0x300 {
        return 1;
    }
    const ZERO: &[(u32, u32)] = &[
        (0x0300, 0x036F), // combining diacritics
        (0x0483, 0x0489),
        (0x0591, 0x05BD),
        (0x0610, 0x061A),
        (0x064B, 0x065F),
        (0x0E31, 0x0E31),
        (0x0E34, 0x0E3A),
        (0x0E47, 0x0E4E),
        (0x1AB0, 0x1AFF),
        (0x1DC0, 0x1DFF),
        (0x200B, 0x200F), // zero-width space, joiners, direction marks
        (0x2028, 0x202E),
        (0x2060, 0x2064),
        (0x20D0, 0x20FF),
        (0xFE00, 0xFE0F), // variation selectors
        (0xFE20, 0xFE2F),
        (0xFEFF, 0xFEFF),
        (0xE0100, 0xE01EF),
    ];
    const WIDE: &[(u32, u32)] = &[
        (0x1100, 0x115F), // Hangul Jamo
        (0x231A, 0x231B),
        (0x2329, 0x232A),
        (0x23E9, 0x23EC),
        (0x23F0, 0x23F0),
        (0x23F3, 0x23F3),
        (0x25FD, 0x25FE),
        (0x2614, 0x2615),
        (0x2648, 0x2653),
        (0x267F, 0x267F),
        (0x2693, 0x2693),
        (0x26A1, 0x26A1),
        (0x26AA, 0x26AB),
        (0x26BD, 0x26BE),
        (0x26C4, 0x26C5),
        (0x26CE, 0x26CE),
        (0x26D4, 0x26D4),
        (0x26EA, 0x26EA),
        (0x26F2, 0x26F3),
        (0x26F5, 0x26F5),
        (0x26FA, 0x26FA),
        (0x26FD, 0x26FD),
        (0x2705, 0x2705),
        (0x270A, 0x270B),
        (0x2728, 0x2728),
        (0x274C, 0x274C),
        (0x274E, 0x274E),
        (0x2753, 0x2755),
        (0x2757, 0x2757),
        (0x2795, 0x2797),
        (0x27B0, 0x27B0),
        (0x27BF, 0x27BF),
        (0x2B1B, 0x2B1C),
        (0x2B50, 0x2B50),
        (0x2B55, 0x2B55),
        (0x2E80, 0x303E), // CJK radicals, punctuation
        (0x3041, 0x33FF), // kana, CJK symbols
        (0x3400, 0x4DBF), // CJK extension A
        (0x4E00, 0x9FFF), // CJK unified ideographs
        (0xA000, 0xA4CF), // Yi
        (0xA960, 0xA97F),
        (0xAC00, 0xD7A3), // Hangul syllables
        (0xF900, 0xFAFF), // CJK compatibility ideographs
        (0xFE10, 0xFE19),
        (0xFE30, 0xFE6F),
        (0xFF00, 0xFF60), // fullwidth forms
        (0xFFE0, 0xFFE6),
        (0x16FE0, 0x16FE4),
        (0x17000, 0x18CFF), // Tangut
        (0x1B000, 0x1B2FF), // kana supplement
        (0x1F004, 0x1F004),
        (0x1F0CF, 0x1F0CF),
        (0x1F18E, 0x1F18E),
        (0x1F191, 0x1F19A),
        (0x1F200, 0x1F251),
        (0x1F300, 0x1F320), // emoji
        (0x1F32D, 0x1F335),
        (0x1F337, 0x1F37C),
        (0x1F37E, 0x1F393),
        (0x1F3A0, 0x1F3CA),
        (0x1F3CF, 0x1F3D3),
        (0x1F3E0, 0x1F3F0),
        (0x1F3F4, 0x1F3F4),
        (0x1F3F8, 0x1F43E),
        (0x1F440, 0x1F440),
        (0x1F442, 0x1F4FC),
        (0x1F4FF, 0x1F53D),
        (0x1F54B, 0x1F54E),
        (0x1F550, 0x1F567),
        (0x1F57A, 0x1F57A),
        (0x1F595, 0x1F596),
        (0x1F5A4, 0x1F5A4),
        (0x1F5FB, 0x1F64F),
        (0x1F680, 0x1F6C5),
        (0x1F6CC, 0x1F6CC),
        (0x1F6D0, 0x1F6D2),
        (0x1F6D5, 0x1F6D7),
        (0x1F6DC, 0x1F6DF),
        (0x1F6EB, 0x1F6EC),
        (0x1F6F4, 0x1F6FC),
        (0x1F7E0, 0x1F7EB),
        (0x1F7F0, 0x1F7F0),
        (0x1F90C, 0x1F93A),
        (0x1F93C, 0x1F945),
        (0x1F947, 0x1F9FF),
        (0x1FA70, 0x1FAFF),
        (0x20000, 0x2FFFD), // CJK extensions B+
        (0x30000, 0x3FFFD),
    ];
    let in_ranges = |ranges: &[(u32, u32)]| {
        ranges
            .binary_search_by(|&(lo, hi)| {
                if hi < cp {
                    std::cmp::Ordering::Less
                } else if lo > cp {
                    std::cmp::Ordering::Greater
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    };
    if in_ranges(ZERO) {
        0
    } else if in_ranges(WIDE) {
        2
    } else {
        1
    }
}

/// Terminal columns `s` takes, with ANSI escape sequences (`ESC [ ... final`, `ESC ] ... BEL`
/// or `ESC \`) taking none, so a colored prompt is measured by what it shows (T8).
fn display_width(s: &str) -> usize {
    let mut width = 0;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            width += char_width(c);
            continue;
        }
        match chars.next() {
            Some('[') => {
                // CSI: parameters and intermediates, then one final byte in '@'..='~'.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            Some(']') => {
                // OSC: up to BEL or ESC '\'.
                while let Some(c) = chars.next() {
                    if c == '\x07' {
                        break;
                    }
                    if c == '\x1b' {
                        chars.next_if_eq(&'\\');
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    width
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

        // Walk the line as the terminal lays it out, in display columns (T8): a character
        // that does not fit in what is left of the row (a wide one in the last column, or
        // any once the row is full) goes to the next row. A full row only wraps when
        // something follows, so the cursor after the last character of a full row stays in
        // its last column.
        let prefix_w = if line_idx == 0 {
            prompt_width
        } else {
            cont_width
        };
        let (mut row, mut col) = match cols {
            Some(w) if prefix_w > w => ((prefix_w - 1) / w, (prefix_w - 1) % w + 1),
            _ => (0, prefix_w),
        };
        for (i, &ch) in buf[line_start..line_end].iter().enumerate() {
            let cw = char_width(ch);
            if let Some(w) = cols
                && col > 0
                && col + cw > w
            {
                row += 1;
                col = 0;
            }
            if line_start + i == cursor {
                cursor_vrow = total_vrows + row;
                cursor_vcol = col;
            }
            col += cw;
        }
        if cursor == line_end {
            cursor_vrow = total_vrows + row;
            cursor_vcol = match cols {
                Some(w) if col >= w => w - 1,
                _ => col,
            };
        }

        total_vrows += row + 1;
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
    use std::fmt::Write as _;

    let mut out = String::with_capacity(prompt.len() + buf.len() + 64);

    // Move back to visual row 0, col 0, and erase all previously rendered lines.
    if *prev_cursor_vrow > 0 {
        let _ = write!(out, "\x1b[{}A", *prev_cursor_vrow);
    }
    out.push_str("\r\x1b[J");

    let mut line_idx = 0usize;
    let mut pos = 0usize;
    loop {
        let line_end = buf[pos..]
            .iter()
            .position(|&c| c == '\n')
            .map(|off| pos + off)
            .unwrap_or(buf.len());

        if line_idx == 0 {
            out.push_str(prompt);
        } else {
            out.push('\n');
            out.push_str(cont_prompt);
        }

        for &ch in &buf[pos..line_end] {
            out.push(ch);
        }

        if line_end == buf.len() {
            break;
        }
        pos = line_end + 1;
        line_idx += 1;
    }

    let layout = compute_layout(
        display_width(prompt),
        display_width(cont_prompt),
        buf,
        cursor,
        term_cols,
    );
    let end_vrow = layout.total_vrows.saturating_sub(1);
    let move_up = end_vrow.saturating_sub(layout.cursor_vrow);
    if move_up > 0 {
        let _ = write!(out, "\x1b[{}A", move_up);
    }
    out.push('\r');
    if layout.cursor_vcol > 0 {
        let _ = write!(out, "\x1b[{}C", layout.cursor_vcol);
    }

    *prev_cursor_vrow = layout.cursor_vrow;
    writer.write_all(out.as_bytes())?;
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
        display_width(prompt),
        display_width(cont_prompt),
        buf,
        buf.len(),
        term_cols,
    );
    let mut out = Vec::with_capacity(32 + suffix.len());
    let end_vrow = layout.total_vrows.saturating_sub(1);
    let move_down = end_vrow.saturating_sub(prev_cursor_vrow);
    if move_down > 0 {
        let _ = write!(out, "\x1b[{}B", move_down);
    }
    out.push(b'\r');
    if layout.cursor_vcol > 0 {
        let _ = write!(out, "\x1b[{}C", layout.cursor_vcol);
    }
    out.extend_from_slice(suffix);
    writer.write_all(&out)?;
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
            .read_line_from(&mut reader, &mut out, "hupaludb> ", None)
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
        let (res, _) = run_input(&mut editor, b"\x1b[200~MATCH (?p)\r\nRETURN ?p\x1b[201~\r");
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

    #[cfg(windows)]
    mod win32_tests {
        use super::super::win32::*;
        use super::*;
        use std::collections::VecDeque;
        use std::mem::{align_of, offset_of, size_of};
        use std::time::Duration;

        /// Simulates Windows console input delivered in discrete `ReadConsoleInputW` chunks
        /// (each chunk represents records available simultaneously; separate chunks represent
        /// user pauses longer than `PASTE_LOOKAHEAD_MS`).
        struct MockWinInputSource {
            chunks: VecDeque<(Vec<InputRecord>, u32)>,
            pending: VecDeque<InputRecord>,
            current_live_mods: u32,
            term_cols: Option<usize>,
        }

        impl MockWinInputSource {
            fn from_chunks(chunks: Vec<Vec<InputRecord>>) -> Self {
                Self::from_chunks_with_mods(chunks.into_iter().map(|c| (c, 0)).collect())
            }

            fn from_chunks_with_mods(chunks: Vec<(Vec<InputRecord>, u32)>) -> Self {
                Self {
                    chunks: chunks.into(),
                    pending: VecDeque::new(),
                    current_live_mods: 0,
                    term_cols: Some(80),
                }
            }
        }

        impl WinInputSource for MockWinInputSource {
            fn next_record(&mut self) -> io::Result<Option<InputRecord>> {
                while self.pending.is_empty() {
                    let Some((chunk, live_mods)) = self.chunks.pop_front() else {
                        self.current_live_mods = 0;
                        return Ok(None);
                    };
                    self.current_live_mods = live_mods;
                    self.pending.extend(chunk);
                }
                Ok(self.pending.pop_front())
            }

            fn next_key_down_within(
                &mut self,
                _timeout: Duration,
            ) -> io::Result<Option<KeyEventRecord>> {
                while let Some(rec) = self.pending.pop_front() {
                    if rec.event_type != KEY_EVENT {
                        continue;
                    }
                    // SAFETY: `event_type == KEY_EVENT` selects the `key_event` union variant.
                    let key = unsafe { rec.event.key_event };
                    if key.b_key_down != 0 {
                        return Ok(Some(key));
                    }
                }
                Ok(None)
            }

            fn has_pending_paste_continuation(&mut self, _timeout: Duration) -> io::Result<bool> {
                Ok(scan_pending_for_paste_key(&self.pending).unwrap_or(false))
            }

            fn pending_paste_burst_count(&self) -> usize {
                count_pending_paste_keys(&self.pending)
            }

            fn live_modifier_state(&self) -> u32 {
                self.current_live_mods
            }

            fn current_term_cols(&self) -> Option<usize> {
                self.term_cols
            }
        }

        fn key_down(vk: u16, ch: u16, mods: u32) -> InputRecord {
            InputRecord {
                event_type: KEY_EVENT,
                event: InputRecordEvent {
                    key_event: KeyEventRecord {
                        b_key_down: 1,
                        w_repeat_count: 1,
                        w_virtual_key_code: vk,
                        w_virtual_scan_code: 0,
                        unicode_char: ch,
                        dw_control_key_state: mods,
                    },
                },
            }
        }

        fn key_up(vk: u16, ch: u16, mods: u32) -> InputRecord {
            InputRecord {
                event_type: KEY_EVENT,
                event: InputRecordEvent {
                    key_event: KeyEventRecord {
                        b_key_down: 0,
                        w_repeat_count: 1,
                        w_virtual_key_code: vk,
                        w_virtual_scan_code: 0,
                        unicode_char: ch,
                        dw_control_key_state: mods,
                    },
                },
            }
        }

        fn typed_chars(s: &str) -> Vec<Vec<InputRecord>> {
            s.encode_utf16()
                .map(|u| vec![key_down(0, u, 0), key_up(0, u, 0)])
                .collect()
        }

        fn pasted_chunk(s: &str) -> Vec<InputRecord> {
            let mut out = Vec::new();
            for u in s.encode_utf16() {
                let vk = match u {
                    0x0D => VK_RETURN,
                    0x09 => VK_TAB,
                    _ => 0,
                };
                out.push(key_down(vk, u, 0));
                out.push(key_up(vk, u, 0));
            }
            out
        }

        #[test]
        fn win32_struct_layouts_match_abi() {
            assert_eq!(size_of::<KeyEventRecord>(), 16);
            assert_eq!(align_of::<KeyEventRecord>(), 4);
            assert_eq!(offset_of!(KeyEventRecord, unicode_char), 10);
            assert_eq!(offset_of!(KeyEventRecord, dw_control_key_state), 12);
            assert_eq!(size_of::<InputRecord>(), 20);
            assert_eq!(align_of::<InputRecord>(), 4);
            assert_eq!(offset_of!(InputRecord, event), 4);
        }

        #[test]
        fn win32_shift_ctrl_alt_enter_and_ctrl_j_insert_newlines() {
            let mut editor = LineEditor::new();
            let mut chunks = Vec::new();
            chunks.extend(typed_chars("MATCH (?p)"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, SHIFT_PRESSED)]);
            chunks.extend(typed_chars("WHERE ?p.age > 20"));
            chunks.push(vec![key_down(VK_RETURN, b'\n' as u16, LEFT_CTRL_PRESSED)]);
            chunks.extend(typed_chars("ORDER BY ?p.age"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, LEFT_ALT_PRESSED)]);
            chunks.extend(typed_chars("LIMIT 5"));
            chunks.push(vec![key_down(0x4A, 0x0A, LEFT_CTRL_PRESSED)]); // Ctrl+J
            chunks.extend(typed_chars("RETURN ?p"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]); // Submit

            let mut source = MockWinInputSource::from_chunks(chunks);
            let mut out = Vec::new();
            let res =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();

            assert_eq!(
                res,
                LineRead::Line(
                    "MATCH (?p)\nWHERE ?p.age > 20\nORDER BY ?p.age\nLIMIT 5\nRETURN ?p"
                        .to_string()
                )
            );
        }

        #[test]
        fn win32_multiline_navigation_and_history_work() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            // Submit a multi-line query using Shift+Enter, edit line 1 via Up+End, then submit.
            let mut chunks = Vec::new();
            chunks.extend(typed_chars("MATCH (?p)"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, SHIFT_PRESSED)]);
            chunks.extend(typed_chars("RETURN ?p"));
            chunks.push(vec![key_down(VK_UP, 0, 0)]);
            chunks.push(vec![key_down(VK_END, 0, 0)]);
            chunks.extend(typed_chars(" :Person"));
            chunks.push(vec![key_down(VK_DOWN, 0, 0)]);
            chunks.push(vec![key_down(VK_END, 0, 0)]);
            chunks.extend(typed_chars(".name"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);

            let mut source = MockWinInputSource::from_chunks(chunks);
            let r1 =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(
                r1,
                LineRead::Line("MATCH (?p) :Person\nRETURN ?p.name".to_string())
            );

            // Recall previous multi-line query with Up, move down to line 2, append, and submit.
            let mut chunks2 = vec![
                vec![key_down(VK_UP, 0, 0)],
                vec![key_down(VK_DOWN, 0, 0)],
                vec![key_down(VK_END, 0, 0)],
            ];
            chunks2.extend(typed_chars(", ?p.age"));
            chunks2.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);

            let mut source2 = MockWinInputSource::from_chunks(chunks2);
            let r2 =
                read_line_win32(&mut editor.history, &mut source2, &mut out, "hupaludb> ").unwrap();
            assert_eq!(
                r2,
                LineRead::Line("MATCH (?p) :Person\nRETURN ?p.name, ?p.age".to_string())
            );
        }

        #[test]
        fn win32_multiline_paste_inserts_newlines_without_early_submit() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            // Pasted CRLF query in one burst, followed by a separate Enter to submit.
            let chunks = vec![
                pasted_chunk("MATCH (?p :Person)\r\nWHERE ?p.age > 20\r\nRETURN ?p.name"),
                vec![key_down(VK_RETURN, b'\r' as u16, 0)],
            ];
            let mut source = MockWinInputSource::from_chunks(chunks);
            let res =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(
                res,
                LineRead::Line("MATCH (?p :Person)\nWHERE ?p.age > 20\nRETURN ?p.name".to_string())
            );

            // Tiny 2-line paste ("a\r\nb") with a trailing newline should stay in editor until Enter.
            let mut chunks2 = vec![pasted_chunk("a\r\nb\r\n")];
            chunks2.extend(typed_chars("c"));
            chunks2.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);
            let mut source2 = MockWinInputSource::from_chunks(chunks2);
            let res2 =
                read_line_win32(&mut editor.history, &mut source2, &mut out, "hupaludb> ").unwrap();
            assert_eq!(res2, LineRead::Line("a\nb\nc".to_string()));

            // ConPTY-style paste where '\n' in CRLF carries LEFT_CTRL_PRESSED + VK_RETURN/VK_J
            // must still collapse "\r\n" into a single '\n' without inserting blank lines.
            let conpty_paste = vec![
                key_down(0x41, b'A' as u16, SHIFT_PRESSED),
                key_up(0x41, b'A' as u16, SHIFT_PRESSED),
                key_down(VK_RETURN, b'\r' as u16, 0),
                key_up(VK_RETURN, b'\r' as u16, 0),
                key_down(VK_RETURN, b'\n' as u16, LEFT_CTRL_PRESSED),
                key_up(VK_RETURN, b'\n' as u16, LEFT_CTRL_PRESSED),
                key_down(0x42, b'B' as u16, SHIFT_PRESSED),
                key_up(0x42, b'B' as u16, SHIFT_PRESSED),
            ];
            let chunks3 = vec![conpty_paste, vec![key_down(VK_RETURN, b'\r' as u16, 0)]];
            let mut source3 = MockWinInputSource::from_chunks(chunks3);
            let res3 =
                read_line_win32(&mut editor.history, &mut source3, &mut out, "hupaludb> ").unwrap();
            assert_eq!(res3, LineRead::Line("A\nB".to_string()));
        }

        #[test]
        fn win32_altgr_and_surrogate_pairs_work() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            // AltGr sets LEFT_CTRL_PRESSED | RIGHT_ALT_PRESSED (e.g. '@' and '{' on Spanish layout).
            let altgr = LEFT_CTRL_PRESSED | RIGHT_ALT_PRESSED;
            let mut chunks = vec![
                vec![key_down(0x51, b'@' as u16, altgr)],
                vec![key_down(0xDE, b'{' as u16, altgr)],
            ];
            // UTF-16 surrogate pair for '🚀' (U+1F680 -> 0xD83D, 0xDE80).
            chunks.push(vec![key_down(0, 0xD83D, 0), key_down(0, 0xDE80, 0)]);
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);

            let mut source = MockWinInputSource::from_chunks(chunks);
            let res =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(res, LineRead::Line("@{🚀".to_string()));
        }

        #[test]
        fn win32_ctrl_c_ctrl_d_ctrl_z_and_word_shortcuts_work() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            // Ctrl+C interrupts and prints ^C\n.
            let mut chunks = typed_chars("partial");
            chunks.push(vec![key_down(0x43, 0x03, LEFT_CTRL_PRESSED)]);
            let mut source = MockWinInputSource::from_chunks(chunks);
            let r1 =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(r1, LineRead::Interrupted);
            assert!(String::from_utf8_lossy(&out).contains("^C\n"));

            // Ctrl+D on empty buffer -> EOF.
            let mut s2 = MockWinInputSource::from_chunks(vec![vec![key_down(
                0x44,
                0x04,
                LEFT_CTRL_PRESSED,
            )]]);
            assert_eq!(
                read_line_win32(&mut editor.history, &mut s2, &mut out, "hupaludb> ").unwrap(),
                LineRead::Eof
            );

            // Ctrl+Z on empty buffer -> EOF.
            let mut s3 = MockWinInputSource::from_chunks(vec![vec![key_down(
                0x5A,
                0x1A,
                LEFT_CTRL_PRESSED,
            )]]);
            assert_eq!(
                read_line_win32(&mut editor.history, &mut s3, &mut out, "hupaludb> ").unwrap(),
                LineRead::Eof
            );

            // Ctrl+Left, Ctrl+Backspace (delete word left), End, insert, Enter.
            let mut chunks4 = typed_chars("MATCH (?x) RETURN ?x");
            chunks4.push(vec![key_down(VK_LEFT, 0, LEFT_CTRL_PRESSED)]);
            chunks4.push(vec![key_down(VK_BACK, 0x7F, LEFT_CTRL_PRESSED)]);
            chunks4.push(vec![key_down(VK_END, 0, 0)]);
            chunks4.extend(typed_chars("LIMIT 5"));
            chunks4.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);
            let mut s4 = MockWinInputSource::from_chunks(chunks4);
            assert_eq!(
                read_line_win32(&mut editor.history, &mut s4, &mut out, "hupaludb> ").unwrap(),
                LineRead::Line("MATCH (?x) xLIMIT 5".to_string())
            );
        }

        #[test]
        fn win32_live_modifier_fallback_handles_stripped_shift_and_ctrl_enter() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            // Simulate VS Code / ConPTY stripping Shift & Ctrl from VK_RETURN (dwControlKeyState=0)
            // while the user is physically holding Shift or Ctrl (reported by GetAsyncKeyState).
            let mut chunks: Vec<(Vec<InputRecord>, u32)> = Vec::new();
            chunks.extend(typed_chars("MATCH (?p)").into_iter().map(|c| (c, 0)));
            chunks.push((vec![key_down(VK_RETURN, b'\r' as u16, 0)], SHIFT_PRESSED));
            chunks.extend(typed_chars("WHERE ?p.age > 20").into_iter().map(|c| (c, 0)));
            chunks.push((
                vec![key_down(VK_RETURN, b'\r' as u16, 0)],
                LEFT_CTRL_PRESSED,
            ));
            chunks.extend(typed_chars("RETURN ?p").into_iter().map(|c| (c, 0)));
            chunks.push((vec![key_down(VK_RETURN, b'\r' as u16, 0)], 0)); // Plain Enter submits

            let mut source = MockWinInputSource::from_chunks_with_mods(chunks);
            let res =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(
                res,
                LineRead::Line("MATCH (?p)\nWHERE ?p.age > 20\nRETURN ?p".to_string())
            );
        }

        #[test]
        fn win32_escape_sequences_handle_alt_enter_kitty_and_modify_other_keys() {
            let mut editor = LineEditor::new();
            let mut out = Vec::new();

            let esc_seq = |s: &str| -> Vec<InputRecord> {
                let mut v = vec![key_down(VK_ESCAPE, 0x1B, 0)];
                for b in s.bytes() {
                    let vk = if b == b'\r' { VK_RETURN } else { 0 };
                    v.push(key_down(vk, b as u16, 0));
                }
                v
            };

            let mut chunks = Vec::new();
            chunks.extend(typed_chars("MATCH (?p)"));
            chunks.push(esc_seq("\r")); // \x1b\r (Alt+Enter / VS Code sequence)
            chunks.extend(typed_chars("WHERE ?p.age > 20"));
            chunks.push(esc_seq("[13;2u")); // Kitty Shift+Enter
            chunks.extend(typed_chars("ORDER BY ?p.age"));
            chunks.push(esc_seq("[27;5;13~")); // modifyOtherKeys Ctrl+Enter
            chunks.extend(typed_chars("RETURN ?p"));
            chunks.push(vec![key_down(VK_RETURN, b'\r' as u16, 0)]);

            let mut source = MockWinInputSource::from_chunks(chunks);
            let res =
                read_line_win32(&mut editor.history, &mut source, &mut out, "hupaludb> ").unwrap();
            assert_eq!(
                res,
                LineRead::Line(
                    "MATCH (?p)\nWHERE ?p.age > 20\nORDER BY ?p.age\nRETURN ?p".to_string()
                )
            );
        }
    }

    /// T8: widths are display columns: CJK and emoji take two, combining marks none, and
    /// ANSI color codes in a prompt none.
    #[test]
    fn t8_display_width() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("日本語"), 6);
        assert_eq!(display_width("🦀"), 2);
        assert_eq!(display_width("e\u{301}"), 1);
        assert_eq!(display_width("\x1b[1;32mmql>\x1b[0m "), 5);
        assert_eq!(display_width("\x1b]0;title\x07db> "), 4);
        assert_eq!(make_continuation_prompt("\x1b[32mmql>\x1b[0m "), "   > ");
    }

    /// T8: the cursor and the row count follow display columns, and a wide character that
    /// does not fit in the last column of a row moves to the next row, as the terminal does.
    #[test]
    fn t8_layout_uses_display_columns() {
        let buf: Vec<char> = "日本語".chars().collect();
        let l = compute_layout(2, 2, &buf, 3, Some(80));
        assert_eq!((l.total_vrows, l.cursor_vrow, l.cursor_vcol), (1, 0, 8));
        let l = compute_layout(2, 2, &buf, 1, Some(80));
        assert_eq!(l.cursor_vcol, 4);

        // 7 columns: prompt (2) + 日 (2) + 本 (2) leaves one column, so 語 wraps.
        let l = compute_layout(2, 2, &buf, 2, Some(7));
        assert_eq!((l.total_vrows, l.cursor_vrow, l.cursor_vcol), (2, 1, 0));
        let l = compute_layout(2, 2, &buf, 3, Some(7));
        assert_eq!((l.cursor_vrow, l.cursor_vcol), (1, 2));

        // Combining marks take no column.
        let buf: Vec<char> = "e\u{301}x".chars().collect();
        let l = compute_layout(0, 0, &buf, 3, Some(80));
        assert_eq!(l.cursor_vcol, 2);

        // A line that exactly fills the row keeps the cursor in its last column.
        let buf: Vec<char> = "日本".chars().collect();
        let l = compute_layout(0, 0, &buf, 2, Some(4));
        assert_eq!((l.total_vrows, l.cursor_vrow, l.cursor_vcol), (1, 0, 3));
    }
}
