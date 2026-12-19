//! Cross-platform input handling for Sharpray:
//! - Client physical gamepad reader & rumble (`gilrs`)
//! - Host virtual gamepad injection (Windows `ViGEmBus`, Linux `/dev/uinput`)
//! - Host desktop mouse & keyboard injection (`enigo`: Windows / Linux / macOS)

use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use enigo::{
    Axis as EnigoAxis, Button as EnigoButton, Coordinate, Direction, Enigo, Key as EnigoKey,
    Keyboard, Mouse, Settings,
};
use gilrs::{Axis, Button, EventType, GamepadId, Gilrs};
use sharpray_protocol::{
    DesktopControlInput, GamepadRumble, GamepadState, PointerDatagram, RemoteKey,
    RemoteMouseButton, buttons,
};
use tracing::{info, warn};

fn now_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

/// Host-side mouse & keyboard injector powered by `enigo` (Windows / Linux / macOS).
pub struct DesktopInputInjector {
    enigo: Option<Enigo>,
    enabled: bool,
}

impl Default for DesktopInputInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopInputInjector {
    pub fn new() -> Self {
        // On Windows, `enigo` defaults to converting `Coordinate::Rel` into
        // `MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE`, which Raw-Input FPS games
        // (e.g. Counter-Strike 2) ignore for 3D camera look. Setting
        // `windows_subject_to_mouse_speed_and_acceleration_level: true` emits
        // genuine relative `MOUSEEVENTF_MOVE` events (`MOUSE_MOVE_RELATIVE`).
        let settings = Settings {
            windows_subject_to_mouse_speed_and_acceleration_level: true,
            windows_dw_extra_info: Some(0),
            ..Settings::default()
        };
        let enigo = match Enigo::new(&settings) {
            Ok(e) => Some(e),
            Err(err) => {
                warn!(
                    "Desktop keyboard/mouse injector unavailable (check Accessibility/input permissions): {err}"
                );
                None
            }
        };
        Self {
            enigo,
            enabled: true,
        }
    }

    pub fn is_available(&self) -> bool {
        self.enigo.is_some()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn apply_pointer(
        &mut self,
        ev: PointerDatagram,
        target_bounds: Option<(i32, i32, u32, u32)>,
    ) {
        if !self.enabled {
            return;
        }
        let Some(enigo) = self.enigo.as_mut() else {
            return;
        };
        match ev {
            PointerDatagram::MoveNormalized { x_norm, y_norm } => {
                if let Some((bx, by, bw, bh)) = target_bounds {
                    let x = bx + ((u64::from(x_norm) * u64::from(bw.max(1))) / 65535) as i32;
                    let y = by + ((u64::from(y_norm) * u64::from(bh.max(1))) / 65535) as i32;
                    let _ = enigo.move_mouse(x, y, Coordinate::Abs);
                } else if let Ok((disp_w, disp_h)) = enigo.main_display() {
                    let x = ((u64::from(x_norm) * disp_w.max(1) as u64) / 65535) as i32;
                    let y = ((u64::from(y_norm) * disp_h.max(1) as u64) / 65535) as i32;
                    let _ = enigo.move_mouse(x, y, Coordinate::Abs);
                }
            }
            PointerDatagram::MoveRelative { dx, dy } => {
                if dx != 0 || dy != 0 {
                    let _ = enigo.move_mouse(i32::from(dx), i32::from(dy), Coordinate::Rel);
                }
            }
            PointerDatagram::Wheel { delta_x, delta_y } => {
                if delta_y != 0 {
                    let steps = (i32::from(-delta_y) / 10).clamp(-12, 12);
                    let len = if steps == 0 {
                        -i32::from(delta_y.signum())
                    } else {
                        steps
                    };
                    let _ = enigo.scroll(len, EnigoAxis::Vertical);
                }
                if delta_x != 0 {
                    let steps = (i32::from(delta_x) / 10).clamp(-12, 12);
                    let len = if steps == 0 {
                        i32::from(delta_x.signum())
                    } else {
                        steps
                    };
                    let _ = enigo.scroll(len, EnigoAxis::Horizontal);
                }
            }
        }
    }

    pub fn apply_control(&mut self, ev: DesktopControlInput) {
        if !self.enabled {
            return;
        }
        let Some(enigo) = self.enigo.as_mut() else {
            return;
        };
        match ev {
            DesktopControlInput::MouseButton { button, pressed } => {
                let dir = if pressed {
                    Direction::Press
                } else {
                    Direction::Release
                };
                let btn = match button {
                    RemoteMouseButton::Left => EnigoButton::Left,
                    RemoteMouseButton::Right => EnigoButton::Right,
                    RemoteMouseButton::Middle => EnigoButton::Middle,
                    RemoteMouseButton::Back => EnigoButton::Back,
                    RemoteMouseButton::Forward => EnigoButton::Forward,
                };
                let _ = enigo.button(btn, dir);
            }
            DesktopControlInput::Key { key, pressed } => {
                let dir = if pressed {
                    Direction::Press
                } else {
                    Direction::Release
                };
                let mapped = match key {
                    RemoteKey::Char(c) => EnigoKey::Unicode(c),
                    RemoteKey::Enter => EnigoKey::Return,
                    RemoteKey::Escape => EnigoKey::Escape,
                    RemoteKey::Backspace => EnigoKey::Backspace,
                    RemoteKey::Tab => EnigoKey::Tab,
                    RemoteKey::Space => EnigoKey::Space,
                    RemoteKey::Delete => EnigoKey::Delete,
                    RemoteKey::Home => EnigoKey::Home,
                    RemoteKey::End => EnigoKey::End,
                    RemoteKey::PageUp => EnigoKey::PageUp,
                    RemoteKey::PageDown => EnigoKey::PageDown,
                    RemoteKey::ArrowUp => EnigoKey::UpArrow,
                    RemoteKey::ArrowDown => EnigoKey::DownArrow,
                    RemoteKey::ArrowLeft => EnigoKey::LeftArrow,
                    RemoteKey::ArrowRight => EnigoKey::RightArrow,
                    RemoteKey::Shift => EnigoKey::Shift,
                    RemoteKey::Control => EnigoKey::Control,
                    RemoteKey::Alt => EnigoKey::Alt,
                    RemoteKey::Meta => EnigoKey::Meta,
                    RemoteKey::CapsLock => EnigoKey::CapsLock,
                    RemoteKey::F1 => EnigoKey::F1,
                    RemoteKey::F2 => EnigoKey::F2,
                    RemoteKey::F3 => EnigoKey::F3,
                    RemoteKey::F4 => EnigoKey::F4,
                    RemoteKey::F5 => EnigoKey::F5,
                    RemoteKey::F6 => EnigoKey::F6,
                    RemoteKey::F7 => EnigoKey::F7,
                    RemoteKey::F8 => EnigoKey::F8,
                    RemoteKey::F9 => EnigoKey::F9,
                    RemoteKey::F10 => EnigoKey::F10,
                    RemoteKey::F11 => EnigoKey::F11,
                    RemoteKey::F12 => EnigoKey::F12,
                };
                let _ = enigo.key(mapped, dir);
            }
        }
    }
}

/// Reads physical controllers connected to the client machine (Windows / Linux / macOS).
pub struct PhysicalGamepadReader {
    gilrs: Option<Gilrs>,
    active_gamepad: Option<GamepadId>,
    seq: u32,
    latest_state: GamepadState,
}

impl Default for PhysicalGamepadReader {
    fn default() -> Self {
        Self::new()
    }
}

impl PhysicalGamepadReader {
    pub fn new() -> Self {
        match Gilrs::new() {
            Ok(gilrs) => {
                let active_gamepad = gilrs.gamepads().next().map(|(id, _)| id);
                if let Some(id) = active_gamepad {
                    info!("Detected physical gamepad: {}", gilrs.gamepad(id).name());
                }
                Self {
                    gilrs: Some(gilrs),
                    active_gamepad,
                    seq: 0,
                    latest_state: GamepadState::default(),
                }
            }
            Err(err) => {
                warn!("Failed to initialize gilrs gamepad subsystem: {err}");
                Self {
                    gilrs: None,
                    active_gamepad: None,
                    seq: 0,
                    latest_state: GamepadState::default(),
                }
            }
        }
    }

    pub fn active_controller_name(&self) -> Option<String> {
        let gilrs = self.gilrs.as_ref()?;
        let id = self.active_gamepad?;
        let pad = gilrs.gamepad(id);
        pad.is_connected().then(|| pad.name().to_string())
    }

    pub fn latest_state(&self) -> GamepadState {
        self.latest_state
    }

    /// Drains OS controller events and returns `Some(GamepadState)` whenever state changed.
    pub fn poll(&mut self) -> Option<GamepadState> {
        let gilrs = self.gilrs.as_mut()?;

        while let Some(event) = gilrs.next_event() {
            match event.event {
                EventType::Connected => {
                    if self.active_gamepad.is_none() {
                        self.active_gamepad = Some(event.id);
                        info!("Gamepad connected: {}", gilrs.gamepad(event.id).name());
                    }
                }
                EventType::Disconnected => {
                    if self.active_gamepad == Some(event.id) {
                        self.active_gamepad = gilrs
                            .gamepads()
                            .find(|(_, gp)| gp.is_connected())
                            .map(|(id, _)| id);
                    }
                }
                EventType::ButtonPressed(_, _)
                | EventType::ButtonReleased(_, _)
                | EventType::ButtonChanged(_, _, _)
                | EventType::AxisChanged(_, _, _)
                    if self.active_gamepad.is_none() =>
                {
                    self.active_gamepad = Some(event.id);
                }
                _ => {}
            }
        }

        let id = self.active_gamepad?;
        let pad = gilrs.gamepad(id);
        if !pad.is_connected() {
            return None;
        }

        let mut mask: u16 = 0;
        let map_btn = [
            (Button::South, buttons::SOUTH),
            (Button::East, buttons::EAST),
            (Button::West, buttons::WEST),
            (Button::North, buttons::NORTH),
            (Button::LeftTrigger, buttons::LEFT_BUMPER),
            (Button::RightTrigger, buttons::RIGHT_BUMPER),
            (Button::Select, buttons::SELECT),
            (Button::Start, buttons::START),
            (Button::Mode, buttons::GUIDE),
            (Button::LeftThumb, buttons::LEFT_THUMB),
            (Button::RightThumb, buttons::RIGHT_THUMB),
            (Button::DPadUp, buttons::DPAD_UP),
            (Button::DPadDown, buttons::DPAD_DOWN),
            (Button::DPadLeft, buttons::DPAD_LEFT),
            (Button::DPadRight, buttons::DPAD_RIGHT),
        ];
        for (btn, flag) in map_btn {
            if pad.is_pressed(btn) {
                mask |= flag;
            }
        }

        let axis_i16 = |axis: Axis| -> i16 {
            let v = pad.value(axis).clamp(-1.0, 1.0);
            (v * 32767.0) as i16
        };

        let trigger_u8 = |btn: Button, axis: Axis| -> u8 {
            let b_val = pad
                .button_data(btn)
                .map(|d| d.value().clamp(0.0, 1.0))
                .unwrap_or(0.0);
            let a_val = ((pad.value(axis) + 1.0) * 0.5).clamp(0.0, 1.0);
            let merged = if b_val > 0.01 {
                b_val
            } else if pad.value(axis) != 0.0 {
                a_val
            } else if pad.is_pressed(btn) {
                1.0
            } else {
                0.0
            };
            (merged * 255.0) as u8
        };

        let next = GamepadState {
            seq: self.seq.wrapping_add(1),
            client_timestamp_us: now_micros(),
            buttons: mask,
            left_stick_x: axis_i16(Axis::LeftStickX),
            left_stick_y: axis_i16(Axis::LeftStickY),
            right_stick_x: axis_i16(Axis::RightStickX),
            right_stick_y: axis_i16(Axis::RightStickY),
            left_trigger: trigger_u8(Button::LeftTrigger2, Axis::LeftZ),
            right_trigger: trigger_u8(Button::RightTrigger2, Axis::RightZ),
        };

        let changed = next.buttons != self.latest_state.buttons
            || next.left_stick_x != self.latest_state.left_stick_x
            || next.left_stick_y != self.latest_state.left_stick_y
            || next.right_stick_x != self.latest_state.right_stick_x
            || next.right_stick_y != self.latest_state.right_stick_y
            || next.left_trigger != self.latest_state.left_trigger
            || next.right_trigger != self.latest_state.right_trigger;

        if changed {
            self.seq = next.seq;
            self.latest_state = next;
            Some(next)
        } else {
            None
        }
    }

    pub fn apply_rumble(&mut self, rumble: GamepadRumble) {
        use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Replay, Ticks};

        let (Some(gilrs), Some(id)) = (self.gilrs.as_mut(), self.active_gamepad) else {
            return;
        };
        if !gilrs.gamepad(id).is_ff_supported() {
            return;
        }
        let duration = Ticks::from_ms(u32::from(rumble.duration_ms.max(50)));
        let strong = u16::from(rumble.large_motor) * 257;
        let weak = u16::from(rumble.small_motor) * 257;

        let _ = EffectBuilder::new()
            .add_effect(BaseEffect {
                kind: BaseEffectType::Strong { magnitude: strong },
                scheduling: Replay {
                    play_for: duration,
                    ..Default::default()
                },
                envelope: Default::default(),
            })
            .add_effect(BaseEffect {
                kind: BaseEffectType::Weak { magnitude: weak },
                scheduling: Replay {
                    play_for: duration,
                    ..Default::default()
                },
                envelope: Default::default(),
            })
            .gamepads(&[id])
            .finish(gilrs)
            .and_then(|effect| effect.play());
        let _ = Duration::from_millis(1);
    }
}

trait VirtualPadSlot: Send {
    fn update(&mut self, state: &GamepadState) -> anyhow::Result<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VirtualPadBackend {
    WindowsViGEm,
    LinuxUinput,
    MacOsMonitorOnly,
    DriverUnavailable(String),
}

pub struct VirtualGamepadManager {
    slots: HashMap<u8, Box<dyn VirtualPadSlot>>,
    live_states: HashMap<u8, GamepadState>,
    backend: VirtualPadBackend,
}

impl Default for VirtualGamepadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualGamepadManager {
    pub fn new() -> Self {
        Self {
            slots: HashMap::new(),
            live_states: HashMap::new(),
            backend: platform::default_backend(),
        }
    }

    pub fn backend(&self) -> &VirtualPadBackend {
        &self.backend
    }

    pub fn live_states(&self) -> &HashMap<u8, GamepadState> {
        &self.live_states
    }

    pub fn attach_slot(&mut self, slot: u8) {
        self.live_states.entry(slot).or_default();
        if self.slots.contains_key(&slot) {
            return;
        }
        match platform::create_slot(slot) {
            Ok(Some(dev)) => {
                info!("Virtual gamepad attached on Player {}", slot + 1);
                self.slots.insert(slot, dev);
            }
            Ok(None) => {}
            Err(err) => {
                warn!(
                    "Could not create OS virtual gamepad for slot {} ({err:#}); input monitor remains active",
                    slot + 1
                );
                self.backend = VirtualPadBackend::DriverUnavailable(err.to_string());
            }
        }
    }

    pub fn detach_slot(&mut self, slot: u8) {
        self.slots.remove(&slot);
        self.live_states.remove(&slot);
    }

    pub fn apply_input(&mut self, slot: u8, state: GamepadState) {
        if !self.live_states.contains_key(&slot) {
            self.attach_slot(slot);
        }
        self.live_states.insert(slot, state);
        if let Some(pad) = self.slots.get_mut(&slot)
            && let Err(err) = pad.update(&state)
        {
            warn!("Virtual gamepad update error on slot {}: {err}", slot + 1);
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
    use evdev::{
        AbsInfo, AbsoluteAxisType, AttributeSet, BusType, EventType as EvType, InputEvent, InputId,
        Key, UinputAbsSetup,
    };

    pub fn default_backend() -> VirtualPadBackend {
        VirtualPadBackend::LinuxUinput
    }

    struct LinuxUinputPad {
        device: VirtualDevice,
    }

    impl VirtualPadSlot for LinuxUinputPad {
        fn update(&mut self, s: &GamepadState) -> anyhow::Result<()> {
            let hat_x = i32::from(s.is_pressed(buttons::DPAD_RIGHT))
                - i32::from(s.is_pressed(buttons::DPAD_LEFT));
            let hat_y = i32::from(s.is_pressed(buttons::DPAD_DOWN))
                - i32::from(s.is_pressed(buttons::DPAD_UP));

            let events = [
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_SOUTH.code(),
                    i32::from(s.is_pressed(buttons::SOUTH)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_EAST.code(),
                    i32::from(s.is_pressed(buttons::EAST)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_WEST.code(),
                    i32::from(s.is_pressed(buttons::WEST)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_NORTH.code(),
                    i32::from(s.is_pressed(buttons::NORTH)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_TL.code(),
                    i32::from(s.is_pressed(buttons::LEFT_BUMPER)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_TR.code(),
                    i32::from(s.is_pressed(buttons::RIGHT_BUMPER)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_SELECT.code(),
                    i32::from(s.is_pressed(buttons::SELECT)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_START.code(),
                    i32::from(s.is_pressed(buttons::START)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_MODE.code(),
                    i32::from(s.is_pressed(buttons::GUIDE)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_THUMBL.code(),
                    i32::from(s.is_pressed(buttons::LEFT_THUMB)),
                ),
                InputEvent::new(
                    EvType::KEY,
                    Key::BTN_THUMBR.code(),
                    i32::from(s.is_pressed(buttons::RIGHT_THUMB)),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_X.0,
                    i32::from(s.left_stick_x),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_Y.0,
                    -i32::from(s.left_stick_y),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_RX.0,
                    i32::from(s.right_stick_x),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_RY.0,
                    -i32::from(s.right_stick_y),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_Z.0,
                    i32::from(s.left_trigger),
                ),
                InputEvent::new(
                    EvType::ABSOLUTE,
                    AbsoluteAxisType::ABS_RZ.0,
                    i32::from(s.right_trigger),
                ),
                InputEvent::new(EvType::ABSOLUTE, AbsoluteAxisType::ABS_HAT0X.0, hat_x),
                InputEvent::new(EvType::ABSOLUTE, AbsoluteAxisType::ABS_HAT0Y.0, hat_y),
            ];
            self.device.emit(&events)?;
            Ok(())
        }
    }

    pub fn create_slot(slot: u8) -> anyhow::Result<Option<Box<dyn VirtualPadSlot>>> {
        let mut keys = AttributeSet::<Key>::new();
        for k in [
            Key::BTN_SOUTH,
            Key::BTN_EAST,
            Key::BTN_WEST,
            Key::BTN_NORTH,
            Key::BTN_TL,
            Key::BTN_TR,
            Key::BTN_SELECT,
            Key::BTN_START,
            Key::BTN_MODE,
            Key::BTN_THUMBL,
            Key::BTN_THUMBR,
        ] {
            keys.insert(k);
        }

        let stick_info = AbsInfo::new(0, -32768, 32767, 16, 128, 0);
        let trig_info = AbsInfo::new(0, 0, 255, 0, 0, 0);
        let hat_info = AbsInfo::new(0, -1, 1, 0, 0, 0);

        let name = format!("Sharpray Virtual Xbox 360 Pad #{}", slot + 1);
        let device = VirtualDeviceBuilder::new()?
            .name(&name)
            .input_id(InputId::new(BusType::BUS_USB, 0x045e, 0x028e, 0x0110))
            .with_keys(&keys)?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_X, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_Y, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_RX, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_RY, stick_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_Z, trig_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_RZ, trig_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_HAT0X, hat_info))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_HAT0Y, hat_info))?
            .build()?;

        Ok(Some(Box::new(LinuxUinputPad { device })))
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use super::*;
    use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};

    pub fn default_backend() -> VirtualPadBackend {
        VirtualPadBackend::WindowsViGEm
    }

    struct WindowsViGEmPad {
        target: Xbox360Wired<Client>,
    }

    impl VirtualPadSlot for WindowsViGEmPad {
        fn update(&mut self, s: &GamepadState) -> anyhow::Result<()> {
            let mut raw = 0u16;
            if s.is_pressed(buttons::DPAD_UP) {
                raw |= XButtons::UP;
            }
            if s.is_pressed(buttons::DPAD_DOWN) {
                raw |= XButtons::DOWN;
            }
            if s.is_pressed(buttons::DPAD_LEFT) {
                raw |= XButtons::LEFT;
            }
            if s.is_pressed(buttons::DPAD_RIGHT) {
                raw |= XButtons::RIGHT;
            }
            if s.is_pressed(buttons::START) {
                raw |= XButtons::START;
            }
            if s.is_pressed(buttons::SELECT) {
                raw |= XButtons::BACK;
            }
            if s.is_pressed(buttons::LEFT_THUMB) {
                raw |= XButtons::LTHUMB;
            }
            if s.is_pressed(buttons::RIGHT_THUMB) {
                raw |= XButtons::RTHUMB;
            }
            if s.is_pressed(buttons::LEFT_BUMPER) {
                raw |= XButtons::LB;
            }
            if s.is_pressed(buttons::RIGHT_BUMPER) {
                raw |= XButtons::RB;
            }
            if s.is_pressed(buttons::GUIDE) {
                raw |= XButtons::GUIDE;
            }
            if s.is_pressed(buttons::SOUTH) {
                raw |= XButtons::A;
            }
            if s.is_pressed(buttons::EAST) {
                raw |= XButtons::B;
            }
            if s.is_pressed(buttons::WEST) {
                raw |= XButtons::X;
            }
            if s.is_pressed(buttons::NORTH) {
                raw |= XButtons::Y;
            }

            let report = XGamepad {
                buttons: XButtons { raw },
                left_trigger: s.left_trigger,
                right_trigger: s.right_trigger,
                thumb_lx: s.left_stick_x,
                thumb_ly: s.left_stick_y,
                thumb_rx: s.right_stick_x,
                thumb_ry: s.right_stick_y,
            };
            self.target.update(&report)?;
            Ok(())
        }
    }

    pub fn create_slot(_slot: u8) -> anyhow::Result<Option<Box<dyn VirtualPadSlot>>> {
        let client = Client::connect()?;
        let mut target = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
        target.plugin()?;
        target.wait_ready()?;
        Ok(Some(Box::new(WindowsViGEmPad { target })))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod platform {
    use super::*;

    pub fn default_backend() -> VirtualPadBackend {
        VirtualPadBackend::MacOsMonitorOnly
    }

    pub fn create_slot(_slot: u8) -> anyhow::Result<Option<Box<dyn VirtualPadSlot>>> {
        Ok(None)
    }
}
