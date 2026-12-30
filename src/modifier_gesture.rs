use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::HashSet,
    rc::Rc,
    time::{Duration, Instant},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, ElementState, StartCause, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{KeyCode, PhysicalKey},
    window::WindowId,
};

const TAP_LIMIT: Duration = Duration::from_millis(300);
const TAP_GAP: Duration = Duration::from_millis(350);

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ModifierGesture {
    Shift,
    Control,
    Alt,
    Super,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Gesture {
    Tap(ModifierGesture),
    CloneCaret { above: bool },
}

impl ModifierGesture {
    pub(crate) const ALL: [Self; 4] = [Self::Shift, Self::Control, Self::Alt, Self::Super];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Shift => "Double Shift",
            Self::Control => "Double Ctrl",
            Self::Alt => "Double Alt/Option",
            Self::Super => "Double Super/Command",
        }
    }

    fn for_key(key: PhysicalKey) -> Option<Self> {
        use KeyCode::*;
        match key {
            PhysicalKey::Code(ShiftLeft | ShiftRight) => Some(Self::Shift),
            PhysicalKey::Code(ControlLeft | ControlRight) => Some(Self::Control),
            PhysicalKey::Code(AltLeft | AltRight) => Some(Self::Alt),
            PhysicalKey::Code(SuperLeft | SuperRight) => Some(Self::Super),
            _ => None,
        }
    }
}

#[derive(Default)]
struct TapSequence {
    held: HashSet<PhysicalKey>,
    pressed: Option<(PhysicalKey, Instant)>,
    last_tap: Option<(ModifierGesture, Instant)>,
    caret_control: Option<PhysicalKey>,
}

impl TapSequence {
    fn cancel(&mut self) {
        self.pressed = None;
        self.last_tap = None;
        self.caret_control = None;
    }

    fn key(
        &mut self,
        key: PhysicalKey,
        state: ElementState,
        repeat: bool,
        now: Instant,
    ) -> Option<Gesture> {
        let gesture = ModifierGesture::for_key(key);
        match state {
            ElementState::Pressed => {
                if self.caret_control.is_some()
                    && let PhysicalKey::Code(direction @ (KeyCode::ArrowUp | KeyCode::ArrowDown)) =
                        key
                {
                    self.held.insert(key);
                    self.pressed = None;
                    self.last_tap = None;
                    return Some(Gesture::CloneCaret {
                        above: direction == KeyCode::ArrowUp,
                    });
                }
                if repeat {
                    if gesture.is_none() {
                        self.cancel();
                    }
                    return None;
                }
                let alone = self.held.is_empty();
                if !self.held.insert(key) {
                    return None;
                }
                if !alone || gesture.is_none() {
                    self.cancel();
                    return None;
                }
                if self.last_tap.is_some_and(|(previous, released)| {
                    Some(previous) != gesture || now.duration_since(released) > TAP_GAP
                }) {
                    self.last_tap = None;
                }
                self.pressed = Some((key, now));
                if gesture == Some(ModifierGesture::Control) && self.last_tap.is_some() {
                    self.caret_control = Some(key);
                }
                None
            }
            ElementState::Released => {
                self.held.remove(&key);
                if self.caret_control == Some(key) {
                    self.caret_control = None;
                }
                let (pressed_key, pressed_at) = self.pressed?;
                if pressed_key != key {
                    return None;
                }
                self.pressed = None;
                let gesture = gesture?;
                if now.duration_since(pressed_at) > TAP_LIMIT {
                    self.last_tap = None;
                    return None;
                }
                if self.last_tap.take().is_some() {
                    Some(Gesture::Tap(gesture))
                } else {
                    self.last_tap = Some((gesture, now));
                    None
                }
            }
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct GestureEvents(Rc<Cell<Option<Gesture>>>);

impl GestureEvents {
    pub(crate) fn take(&self) -> Option<Gesture> {
        self.0.take()
    }
}

pub(crate) struct GestureHandler<'a> {
    native: eframe::EframeWinitApplication<'a>,
    events: GestureEvents,
    sequence: TapSequence,
    focused: Option<WindowId>,
}

impl<'a> GestureHandler<'a> {
    pub(crate) fn new(native: eframe::EframeWinitApplication<'a>, events: GestureEvents) -> Self {
        Self {
            native,
            events,
            sequence: TapSequence::default(),
            focused: None,
        }
    }

    fn reset(&mut self) {
        self.events.take();
        self.sequence = TapSequence::default();
    }
}

impl ApplicationHandler<eframe::UserEvent> for GestureHandler<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.native.resumed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window: WindowId, event: WindowEvent) {
        match &event {
            WindowEvent::Focused(true) if self.focused != Some(window) => {
                self.reset();
                self.focused = Some(window);
            }
            WindowEvent::Focused(false) | WindowEvent::Destroyed
                if self.focused == Some(window) =>
            {
                self.reset();
                self.focused = None;
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if self.focused != Some(window) {
                    self.reset();
                    self.focused = Some(window);
                }
                if let Some(gesture) = self.sequence.key(
                    event.physical_key,
                    event.state,
                    event.repeat,
                    Instant::now(),
                ) {
                    self.events.0.set(Some(gesture));
                }
            }
            WindowEvent::ModifiersChanged(modifiers) if self.focused == Some(window) => {
                let state = modifiers.state();
                let modifier_count = [
                    state.shift_key(),
                    state.control_key(),
                    state.alt_key(),
                    state.super_key(),
                ]
                .into_iter()
                .filter(|active| *active)
                .count();
                if modifier_count > 1 {
                    self.sequence.cancel();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            } if self.focused == Some(window) => {
                self.sequence.cancel();
            }
            _ => (),
        }
        self.native.window_event(event_loop, window, event);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.native.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.native.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device: DeviceId, event: DeviceEvent) {
        self.native.device_event(event_loop, device, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.native.about_to_wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.reset();
        self.focused = None;
        self.native.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.native.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.native.memory_warning(event_loop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_standalone_taps_trigger_once_and_chords_cancel() {
        use ElementState::{Pressed, Released};
        use KeyCode::{KeyA, ShiftLeft, ShiftRight};
        let now = Instant::now();
        let mut sequence = TapSequence::default();
        let mut send = |key, state, time| {
            sequence.key(
                PhysicalKey::Code(key),
                state,
                false,
                now + Duration::from_millis(time),
            )
        };
        assert_eq!(send(ShiftLeft, Pressed, 0), None);
        assert_eq!(send(ShiftLeft, Released, 20), None);
        assert_eq!(send(ShiftRight, Pressed, 40), None);
        assert_eq!(
            send(ShiftRight, Released, 60),
            Some(Gesture::Tap(ModifierGesture::Shift))
        );
        assert_eq!(send(ShiftLeft, Pressed, 80), None);
        assert_eq!(send(KeyA, Pressed, 100), None);
        assert_eq!(send(KeyA, Released, 120), None);
        assert_eq!(send(ShiftLeft, Released, 140), None);
        assert_eq!(send(ShiftLeft, Pressed, 160), None);
        assert_eq!(send(ShiftLeft, Released, 180), None);
        assert_eq!(send(ShiftLeft, Pressed, 600), None);
        assert_eq!(send(ShiftLeft, Released, 620), None);
    }

    #[test]
    fn held_second_control_tap_runs_caret_clones_and_suppresses_run_anything() {
        use ElementState::{Pressed, Released};
        use KeyCode::{ArrowDown, ArrowUp, ControlLeft};
        let now = Instant::now();
        let mut sequence = TapSequence::default();
        let mut send = |key, state, time| {
            sequence.key(
                PhysicalKey::Code(key),
                state,
                false,
                now + Duration::from_millis(time),
            )
        };
        assert_eq!(send(ControlLeft, Pressed, 0), None);
        assert_eq!(send(ControlLeft, Released, 20), None);
        assert_eq!(send(ControlLeft, Pressed, 60), None);
        assert_eq!(
            send(ArrowUp, Pressed, 100),
            Some(Gesture::CloneCaret { above: true })
        );
        assert_eq!(send(ArrowUp, Released, 120), None);
        assert_eq!(
            send(ArrowDown, Pressed, 200),
            Some(Gesture::CloneCaret { above: false })
        );
        assert_eq!(send(ArrowDown, Released, 210), None);
        assert_eq!(send(ControlLeft, Released, 220), None);
        assert_eq!(send(ControlLeft, Pressed, 240), None);
        assert_eq!(send(ControlLeft, Released, 260), None);
        assert_eq!(send(ControlLeft, Pressed, 280), None);
        assert_eq!(
            send(ControlLeft, Released, 300),
            Some(Gesture::Tap(ModifierGesture::Control))
        );
    }
}
