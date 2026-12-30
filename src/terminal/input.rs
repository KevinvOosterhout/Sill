use super::{Session, view::Geometry};
use crate::icons::{self, Icon};
use alacritty_terminal::{
    grid::{Dimensions, Scroll},
    index::Point,
    selection::{Selection, SelectionType},
    term::{self, TermMode},
};
use eframe::egui::{self, Event, Key, Modifiers, PointerButton};

pub(super) fn handle_keyboard(session: &Session, ui: &egui::Ui) {
    let events = ui.input(|input| input.events.clone());
    let modifiers = ui.input(|input| input.modifiers);
    let mode = session.mode();
    for event in events {
        match event {
            Event::Text(text) => {
                let mut bytes = text.into_bytes();
                if modifiers.alt && cfg!(not(target_os = "macos")) && bytes.is_ascii() {
                    bytes.insert(0, 0x1b);
                }
                session.type_bytes(bytes);
            }
            Event::Ime(egui::ImeEvent::Commit(text)) => session.type_bytes(text.into_bytes()),
            Event::Paste(text) => session.type_bytes(paste_bytes(&text, mode)),
            Event::Copy if cfg!(not(target_os = "macos")) && !modifiers.shift => {
                // egui-winit reports Ctrl+C as Copy instead of a key event.
                session.type_bytes(vec![3]);
            }
            Event::Copy => copy_selection(session, ui),
            Event::Cut if cfg!(not(target_os = "macos")) && !modifiers.shift => {
                session.type_bytes(vec![24]);
            }
            Event::Key {
                pressed: true,
                key,
                modifiers,
                ..
            } => {
                if modifiers == (Modifiers::CTRL | Modifiers::SHIFT)
                    && matches!(key, Key::PageUp | Key::PageDown)
                    && !mode.contains(TermMode::ALT_SCREEN)
                {
                    jump_prompt(session, key == Key::PageUp);
                    continue;
                }
                if modifiers == Modifiers::SHIFT {
                    let scroll = match key {
                        Key::PageUp => Some(Scroll::PageUp),
                        Key::PageDown => Some(Scroll::PageDown),
                        _ => None,
                    };
                    if let Some(scroll) = scroll {
                        session.term.lock().scroll_display(scroll);
                        continue;
                    }
                }
                if let Some(bytes) = key_bytes(key, modifiers, mode) {
                    session.type_bytes(bytes);
                }
            }
            _ => {}
        }
    }
}

// Search only the existing terminal grid. No command text is captured or persisted.
fn looks_like_prompt(cells: impl Iterator<Item = char>) -> bool {
    let mut previous = ' ';
    for ch in cells.take(120) {
        if ch == ' ' && matches!(previous, '$' | '%' | '❯' | '➜' | '#' | '>') {
            return true;
        }
        previous = ch;
    }
    false
}

fn jump_prompt(session: &Session, previous: bool) {
    use alacritty_terminal::index::{Column, Line};
    let mut term = session.term.lock();
    let current = term.grid().display_offset() as i32;
    let history = term.history_size() as i32;
    let step = if previous { 1 } else { -1 };
    let mut target = current;
    for _ in 0..2048 {
        target = (target + step).clamp(0, history);
        if target == 0 || target == history {
            break;
        }
        let row = &term.grid()[Line(-target)];
        if looks_like_prompt((0..term.columns()).map(|i| row[Column(i)].c)) {
            break;
        }
    }
    term.scroll_display(Scroll::Delta(target - current));
}

fn copy_selection(session: &Session, ui: &egui::Ui) {
    let text = session.term.lock().selection_to_string();
    if let Some(text) = text {
        ui.ctx().copy_text(text);
    }
}

fn paste_bytes(text: &str, mode: TermMode) -> Vec<u8> {
    let text = text.replace("\r\n", "\n");
    let sanitized = text
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\r' | '\t'))
        .collect::<String>();
    if mode.contains(TermMode::BRACKETED_PASTE) {
        format!("\x1b[200~{sanitized}\x1b[201~").into_bytes()
    } else {
        sanitized.replace('\n', "\r").into_bytes()
    }
}

fn key_bytes(key: Key, mods: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    if mods.mac_cmd {
        return None;
    }
    let parameter = 1 + u8::from(mods.shift) + u8::from(mods.alt) * 2 + u8::from(mods.ctrl) * 4;
    let navigation = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        Key::F1 => Some('P'),
        Key::F2 => Some('Q'),
        Key::F3 => Some('R'),
        Key::F4 => Some('S'),
        _ => None,
    };
    if let Some(code) = navigation {
        let sequence = if parameter != 1 {
            format!("\x1b[1;{parameter}{code}")
        } else if mode.contains(TermMode::APP_CURSOR)
            || matches!(key, Key::F1 | Key::F2 | Key::F3 | Key::F4)
        {
            format!("\x1bO{code}")
        } else {
            format!("\x1b[{code}")
        };
        return Some(sequence.into_bytes());
    }
    let function = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::F5 => Some(15),
        Key::F6 => Some(17),
        Key::F7 => Some(18),
        Key::F8 => Some(19),
        Key::F9 => Some(20),
        Key::F10 => Some(21),
        Key::F11 => Some(23),
        Key::F12 => Some(24),
        _ => None,
    };
    if let Some(code) = function {
        let sequence = if parameter == 1 {
            format!("\x1b[{code}~")
        } else {
            format!("\x1b[{code};{parameter}~")
        };
        return Some(sequence.into_bytes());
    }

    let byte = match key {
        Key::Enter => b'\r',
        Key::Tab if mods.shift => return Some(b"\x1b[Z".to_vec()),
        Key::Tab => b'\t',
        Key::Backspace => {
            if mods.ctrl {
                8
            } else {
                127
            }
        }
        Key::Escape => 27,
        _ if mods.ctrl => match key {
            Key::Space | Key::Num2 => 0,
            Key::OpenBracket | Key::Num3 => 27,
            Key::Backslash | Key::Num4 => 28,
            Key::CloseBracket | Key::Num5 => 29,
            Key::Num6 => 30,
            Key::Minus | Key::Num7 => 31,
            Key::Questionmark | Key::Num8 => 127,
            _ => match key.name().as_bytes() {
                [letter @ b'A'..=b'Z'] => letter & 0x1f,
                _ => return None,
            },
        },
        _ => return None,
    };
    Some(if mods.alt { vec![27, byte] } else { vec![byte] })
}

#[derive(Default)]
pub(super) struct PointerState {
    selecting: bool,
    reporting: Option<u8>,
    last_cell: Option<Point<usize>>,
    wheel: f32,
}

impl PointerState {
    pub fn handle(
        &mut self,
        session: &Session,
        ui: &egui::Ui,
        response: &egui::Response,
        geometry: &Geometry,
    ) {
        if !response.enabled() {
            return;
        }
        let mode = session.mode();
        let pointer = ui.input(|input| input.pointer.hover_pos());
        let offset = session.term.lock().grid().display_offset();
        let modifiers = ui.input(|input| input.modifiers);
        let reports_mouse =
            session.is_running() && offset == 0 && mode.intersects(TermMode::MOUSE_MODE);
        let menu_open = response.context_menu_opened();
        let events = if menu_open {
            Vec::new()
        } else {
            ui.input(|input| input.events.clone())
        };
        let mut reported_middle = false;

        for event in events {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } => {
                    let hovered = geometry.rect.contains(pos)
                        && (response.hovered() || response.is_pointer_button_down_on());
                    let (cell, side) = geometry.at(pos);
                    if (reports_mouse && !modifiers.shift && hovered) || self.reporting.is_some() {
                        let code = match button {
                            PointerButton::Primary => 0,
                            PointerButton::Middle => 1,
                            PointerButton::Secondary => 2,
                            _ => continue,
                        };
                        reported_middle |= button == PointerButton::Middle;
                        if pressed {
                            self.reporting = Some(code);
                        } else {
                            self.reporting = None;
                        }
                        self.last_cell = Some(cell);
                        session.send(mouse_bytes(mode, code, cell, modifiers, pressed));
                    } else if button == PointerButton::Primary {
                        if pressed && hovered {
                            self.selecting = true;
                            let point = term::viewport_to_point(offset, cell);
                            session.select(Some(Selection::new(
                                SelectionType::Simple,
                                point,
                                side,
                            )));
                        } else if !pressed {
                            self.selecting = false;
                        }
                    }
                }
                Event::PointerMoved(pos) if self.selecting => {
                    let (cell, side) = geometry.at(pos);
                    let point = term::viewport_to_point(offset, cell);
                    if let Some(selection) = &mut session.term.lock().selection {
                        selection.update(point, side);
                    }
                }
                Event::PointerMoved(pos)
                    if reports_mouse
                        && !modifiers.shift
                        && geometry.rect.contains(pos)
                        && (response.hovered() || self.reporting.is_some())
                        && (mode.contains(TermMode::MOUSE_MOTION)
                            || (mode.contains(TermMode::MOUSE_DRAG)
                                && self.reporting.is_some())) =>
                {
                    let (cell, _) = geometry.at(pos);
                    if self.last_cell != Some(cell) {
                        let code = self.reporting.unwrap_or(3) + 32;
                        session.send(mouse_bytes(mode, code, cell, modifiers, true));
                        self.last_cell = Some(cell);
                    }
                }
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } if response.hovered() => {
                    let Some(pos) = pointer else { continue };
                    let lines = match unit {
                        egui::MouseWheelUnit::Point => {
                            delta.y / f32::from(geometry.window.cell_height)
                        }
                        egui::MouseWheelUnit::Line => delta.y * 3.0,
                        egui::MouseWheelUnit::Page => {
                            delta.y * f32::from(geometry.window.num_lines)
                        }
                    };
                    self.wheel += lines;
                    let steps = self.wheel.trunc() as i32;
                    self.wheel = self.wheel.fract();
                    if reports_mouse && !modifiers.shift {
                        let code = if steps > 0 { 64 } else { 65 };
                        let (cell, _) = geometry.at(pos);
                        let bytes = mouse_bytes(mode, code, cell, modifiers, true);
                        session.send(bytes.repeat(steps.unsigned_abs().min(50) as usize));
                    } else if session.is_running()
                        && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL)
                        && !modifiers.shift
                    {
                        let key = if steps > 0 {
                            Key::ArrowUp
                        } else {
                            Key::ArrowDown
                        };
                        if let Some(bytes) = key_bytes(key, Modifiers::NONE, mode) {
                            session.send(bytes.repeat(steps.unsigned_abs().min(50) as usize));
                        }
                    } else if steps != 0 {
                        session.term.lock().scroll_display(Scroll::Delta(steps));
                    }
                }
                Event::PointerGone | Event::WindowFocused(false) => {
                    self.selecting = false;
                    self.reporting = None;
                    self.last_cell = None;
                }
                _ => {}
            }
        }

        let mouse_captured = reports_mouse && !modifiers.shift;
        if mouse_captured && !menu_open {
            return;
        }
        if !mouse_captured
            && !menu_open
            && let Some(pos) = pointer
        {
            if !reported_middle
                && response.middle_clicked()
                && geometry.rect.contains(pos)
                && session.is_running()
            {
                response.request_focus();
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            let kind = if response.triple_clicked() {
                Some(SelectionType::Lines)
            } else if response.double_clicked() {
                Some(SelectionType::Semantic)
            } else {
                None
            };
            if let Some(kind) = kind {
                let (cell, side) = geometry.at(pos);
                let point = term::viewport_to_point(offset, cell);
                session.select(Some(Selection::new(kind, point, side)));
            }
        }
        crate::theme::context_menu(response).show(|ui| {
            let (has_selection, history_size) = {
                let term = session.term.lock();
                (
                    term.selection
                        .as_ref()
                        .is_some_and(|selection| !selection.is_empty()),
                    term.history_size(),
                )
            };
            if ui
                .add_enabled(has_selection, icons::button(Icon::Copy, "Copy"))
                .clicked()
            {
                copy_selection(session, ui);
                ui.close();
            }
            if ui
                .add_enabled(session.is_running(), icons::button(Icon::Paste, "Paste"))
                .clicked()
            {
                response.request_focus();
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                ui.close();
            }
            ui.separator();
            if !session.mode().contains(TermMode::ALT_SCREEN) {
                for (previous, enabled, label) in [
                    (true, offset < history_size, "Previous prompt"),
                    (false, offset > 0, "Next prompt"),
                ] {
                    if ui
                        .add_enabled(enabled, icons::button(None, label))
                        .on_hover_text("Jump to a common shell prompt in the scrollback buffer")
                        .clicked()
                    {
                        jump_prompt(session, previous);
                        ui.close();
                    }
                }
            }
            for (enabled, label, scroll) in [
                (offset < history_size, "Scroll to Top", Scroll::Top),
                (offset > 0, "Scroll to Bottom", Scroll::Bottom),
            ] {
                if ui
                    .add_enabled(enabled, icons::button(None, label))
                    .clicked()
                {
                    session.term.lock().scroll_display(scroll);
                    ui.close();
                }
            }
        });
    }
}

fn mouse_bytes(
    mode: TermMode,
    code: u8,
    cell: Point<usize>,
    modifiers: Modifiers,
    pressed: bool,
) -> Vec<u8> {
    let flags =
        u8::from(modifiers.shift) * 4 + u8::from(modifiers.alt) * 8 + u8::from(modifiers.ctrl) * 16;
    if mode.contains(TermMode::SGR_MOUSE) {
        let suffix = if pressed { 'M' } else { 'm' };
        return format!(
            "\x1b[<{};{};{}{suffix}",
            code + flags,
            cell.column.0 + 1,
            cell.line + 1
        )
        .into_bytes();
    }
    let code = if pressed { code } else { 3 };
    let mut bytes = vec![27, b'[', b'M', 32 + code + flags];
    for coordinate in [cell.column.0, cell.line] {
        let value = coordinate + 33;
        if mode.contains(TermMode::UTF8_MOUSE) {
            let mut glyph = [0; 4];
            if let Some(chr) = char::from_u32(value as u32) {
                bytes.extend_from_slice(chr.encode_utf8(&mut glyph).as_bytes());
            }
        } else if let Ok(value) = u8::try_from(value) {
            bytes.push(value);
        } else {
            return Vec::new();
        }
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_navigation_recognizes_shell_markers() {
        for text in [
            "me@host:~$ ls",
            "~/repo % cargo test",
            ">>> print(1)",
            "❯ git status",
        ] {
            assert!(looks_like_prompt(text.chars()));
        }
        assert!(!looks_like_prompt("value costs $4".chars()));
    }

    #[test]
    fn encodes_shell_control_and_application_keys() {
        assert_eq!(
            key_bytes(Key::C, Modifiers::CTRL, TermMode::empty()).unwrap(),
            b"\x03"
        );
        assert_eq!(
            key_bytes(Key::ArrowUp, Modifiers::NONE, TermMode::APP_CURSOR).unwrap(),
            b"\x1bOA"
        );
        assert_eq!(
            key_bytes(Key::ArrowLeft, Modifiers::CTRL, TermMode::empty()).unwrap(),
            b"\x1b[1;5D"
        );
        assert_eq!(
            key_bytes(Key::F5, Modifiers::NONE, TermMode::empty()).unwrap(),
            b"\x1b[15~"
        );
    }

    #[test]
    fn brackets_paste_without_accepting_embedded_control_sequences() {
        assert_eq!(
            paste_bytes("echo a\r\necho b", TermMode::empty()),
            b"echo a\recho b"
        );
        assert_eq!(
            paste_bytes("echo a\x1b[201~\n", TermMode::BRACKETED_PASTE),
            b"\x1b[200~echo a[201~\n\x1b[201~",
        );
    }
}
