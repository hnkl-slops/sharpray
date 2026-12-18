//! Converts `winit` 0.30 window/input events into `iced_core` 0.14 events and `sharpray_protocol` remote input events.

use iced_core::keyboard::key::Named;
use iced_core::keyboard::{self, Key, Location, Modifiers};
use iced_core::mouse;
use iced_core::{Event, Point, SmolStr};
use sharpray_protocol::{RemoteKey, RemoteMouseButton};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key as WinitKey, ModifiersState, NamedKey};

pub fn convert_modifiers(mods: ModifiersState) -> Modifiers {
    let mut out = Modifiers::empty();
    if mods.shift_key() {
        out |= Modifiers::SHIFT;
    }
    if mods.control_key() {
        out |= Modifiers::CTRL;
    }
    if mods.alt_key() {
        out |= Modifiers::ALT;
    }
    if mods.super_key() {
        out |= Modifiers::LOGO;
    }
    out
}

pub fn to_remote_mouse_button(button: MouseButton) -> Option<RemoteMouseButton> {
    match button {
        MouseButton::Left => Some(RemoteMouseButton::Left),
        MouseButton::Right => Some(RemoteMouseButton::Right),
        MouseButton::Middle => Some(RemoteMouseButton::Middle),
        MouseButton::Back => Some(RemoteMouseButton::Back),
        MouseButton::Forward => Some(RemoteMouseButton::Forward),
        MouseButton::Other(_) => None,
    }
}

pub fn to_remote_key(key: &WinitKey) -> Option<RemoteKey> {
    match key {
        WinitKey::Character(s) => {
            let mut chars = s.chars();
            let c = chars.next()?;
            if chars.next().is_none() {
                Some(RemoteKey::Char(c.to_ascii_lowercase()))
            } else {
                None
            }
        }
        WinitKey::Named(named) => match named {
            NamedKey::Enter => Some(RemoteKey::Enter),
            NamedKey::Escape => Some(RemoteKey::Escape),
            NamedKey::Backspace => Some(RemoteKey::Backspace),
            NamedKey::Tab => Some(RemoteKey::Tab),
            NamedKey::Space => Some(RemoteKey::Space),
            NamedKey::Delete => Some(RemoteKey::Delete),
            NamedKey::Home => Some(RemoteKey::Home),
            NamedKey::End => Some(RemoteKey::End),
            NamedKey::PageUp => Some(RemoteKey::PageUp),
            NamedKey::PageDown => Some(RemoteKey::PageDown),
            NamedKey::ArrowUp => Some(RemoteKey::ArrowUp),
            NamedKey::ArrowDown => Some(RemoteKey::ArrowDown),
            NamedKey::ArrowLeft => Some(RemoteKey::ArrowLeft),
            NamedKey::ArrowRight => Some(RemoteKey::ArrowRight),
            NamedKey::Shift => Some(RemoteKey::Shift),
            NamedKey::Control => Some(RemoteKey::Control),
            NamedKey::Alt => Some(RemoteKey::Alt),
            NamedKey::Super => Some(RemoteKey::Meta),
            NamedKey::CapsLock => Some(RemoteKey::CapsLock),
            NamedKey::F1 => Some(RemoteKey::F1),
            NamedKey::F2 => Some(RemoteKey::F2),
            NamedKey::F3 => Some(RemoteKey::F3),
            NamedKey::F4 => Some(RemoteKey::F4),
            NamedKey::F5 => Some(RemoteKey::F5),
            NamedKey::F6 => Some(RemoteKey::F6),
            NamedKey::F7 => Some(RemoteKey::F7),
            NamedKey::F8 => Some(RemoteKey::F8),
            NamedKey::F11 => Some(RemoteKey::F11),
            NamedKey::F12 => Some(RemoteKey::F12),
            _ => None,
        },
        _ => None,
    }
}

fn convert_key(key: &WinitKey) -> Key {
    match key {
        WinitKey::Character(c) => Key::Character(SmolStr::new(c.as_str())),
        WinitKey::Named(named) => {
            let mapped = match named {
                NamedKey::Enter => Some(Named::Enter),
                NamedKey::Tab => Some(Named::Tab),
                NamedKey::Space => Some(Named::Space),
                NamedKey::Backspace => Some(Named::Backspace),
                NamedKey::Delete => Some(Named::Delete),
                NamedKey::Escape => Some(Named::Escape),
                NamedKey::ArrowUp => Some(Named::ArrowUp),
                NamedKey::ArrowDown => Some(Named::ArrowDown),
                NamedKey::ArrowLeft => Some(Named::ArrowLeft),
                NamedKey::ArrowRight => Some(Named::ArrowRight),
                NamedKey::Home => Some(Named::Home),
                NamedKey::End => Some(Named::End),
                NamedKey::F9 => Some(Named::F9),
                NamedKey::F10 => Some(Named::F10),
                _ => None,
            };
            mapped.map_or(Key::Unidentified, Key::Named)
        }
        _ => Key::Unidentified,
    }
}

pub fn convert_window_event(
    event: &WindowEvent,
    scale_factor: f64,
    modifiers: Modifiers,
) -> Option<Event> {
    match event {
        WindowEvent::CursorMoved { position, .. } => {
            let logical = position.to_logical::<f32>(scale_factor);
            Some(Event::Mouse(mouse::Event::CursorMoved {
                position: Point::new(logical.x, logical.y),
            }))
        }
        WindowEvent::CursorEntered { .. } => Some(Event::Mouse(mouse::Event::CursorEntered)),
        WindowEvent::CursorLeft { .. } => Some(Event::Mouse(mouse::Event::CursorLeft)),
        WindowEvent::MouseInput { state, button, .. } => {
            let btn = match button {
                MouseButton::Left => mouse::Button::Left,
                MouseButton::Right => mouse::Button::Right,
                MouseButton::Middle => mouse::Button::Middle,
                MouseButton::Back => mouse::Button::Back,
                MouseButton::Forward => mouse::Button::Forward,
                MouseButton::Other(code) => mouse::Button::Other(*code),
            };
            Some(Event::Mouse(match state {
                ElementState::Pressed => mouse::Event::ButtonPressed(btn),
                ElementState::Released => mouse::Event::ButtonReleased(btn),
            }))
        }
        WindowEvent::MouseWheel { delta, .. } => {
            let scroll = match delta {
                MouseScrollDelta::LineDelta(x, y) => mouse::ScrollDelta::Lines { x: *x, y: *y },
                MouseScrollDelta::PixelDelta(pos) => {
                    let logical = pos.to_logical::<f32>(scale_factor);
                    mouse::ScrollDelta::Pixels {
                        x: logical.x,
                        y: logical.y,
                    }
                }
            };
            Some(Event::Mouse(mouse::Event::WheelScrolled { delta: scroll }))
        }
        WindowEvent::ModifiersChanged(new_mods) => Some(Event::Keyboard(
            keyboard::Event::ModifiersChanged(convert_modifiers(new_mods.state())),
        )),
        WindowEvent::KeyboardInput { event: key_ev, .. } => {
            let logical_key = convert_key(&key_ev.logical_key);
            let physical_key = iced_core::keyboard::key::Physical::Unidentified(
                iced_core::keyboard::key::NativeCode::Unidentified,
            );
            match key_ev.state {
                ElementState::Pressed => Some(Event::Keyboard(keyboard::Event::KeyPressed {
                    key: logical_key.clone(),
                    modified_key: logical_key,
                    physical_key,
                    location: Location::Standard,
                    modifiers,
                    text: key_ev.text.as_ref().map(|s| SmolStr::new(s.as_str())),
                    repeat: key_ev.repeat,
                })),
                ElementState::Released => Some(Event::Keyboard(keyboard::Event::KeyReleased {
                    key: logical_key.clone(),
                    modified_key: logical_key,
                    physical_key,
                    location: Location::Standard,
                    modifiers,
                })),
            }
        }
        _ => None,
    }
}
