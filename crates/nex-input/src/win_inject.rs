use crate::InputInjector;
use nex_core::{KeyEvent, MouseButton, MouseEvent, NexError, Result};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, VIRTUAL_KEY,
};

/// Windows 平台基于 `SendInput` 的键鼠注入器。
pub struct WindowsInputInjector;

impl WindowsInputInjector {
    pub fn new() -> Self {
        Self
    }

    fn send_mouse_input(mi: MOUSEINPUT) -> Result<()> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi },
        };
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(NexError::Input("SendInput 鼠标注入失败".into()));
        }
        Ok(())
    }
}

impl Default for WindowsInputInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl InputInjector for WindowsInputInjector {
    fn inject_mouse(&mut self, event: &MouseEvent) -> Result<()> {
        let mi = match *event {
            MouseEvent::MoveAbsolute { x, y } => {
                // Windows 绝对坐标范围为 [0, 65535]。
                let abs_x = (x.clamp(0.0, 1.0) * 65535.0) as i32;
                let abs_y = (y.clamp(0.0, 1.0) * 65535.0) as i32;
                MOUSEINPUT {
                    dx: abs_x,
                    dy: abs_y,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                }
            }
            MouseEvent::MoveRelative { dx, dy } => MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
            MouseEvent::ButtonDown { button } => {
                let (flags, data) = match button {
                    MouseButton::Left => (MOUSEEVENTF_LEFTDOWN, 0),
                    MouseButton::Right => (MOUSEEVENTF_RIGHTDOWN, 0),
                    MouseButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    MouseButton::Back => (MOUSEEVENTF_XDOWN, 1),
                    MouseButton::Forward => (MOUSEEVENTF_XDOWN, 2),
                };
                MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                }
            }
            MouseEvent::ButtonUp { button } => {
                let (flags, data) = match button {
                    MouseButton::Left => (MOUSEEVENTF_LEFTUP, 0),
                    MouseButton::Right => (MOUSEEVENTF_RIGHTUP, 0),
                    MouseButton::Middle => (MOUSEEVENTF_MIDDLEUP, 0),
                    MouseButton::Back => (MOUSEEVENTF_XUP, 1),
                    MouseButton::Forward => (MOUSEEVENTF_XUP, 2),
                };
                MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                }
            }
            MouseEvent::Wheel { delta_x, delta_y } => {
                if delta_y != 0 {
                    Self::send_mouse_input(MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta_y as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    })?;
                }
                if delta_x != 0 {
                    Self::send_mouse_input(MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: delta_x as u32,
                        dwFlags: MOUSEEVENTF_HWHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    })?;
                }
                return Ok(());
            }
        };

        Self::send_mouse_input(mi)
    }

    fn inject_key(&mut self, event: &KeyEvent) -> Result<()> {
        let mut flags = KEYEVENTF_SCANCODE;
        if event.extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !event.pressed {
            flags |= KEYEVENTF_KEYUP;
        }

        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: event.scan_code,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };

        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(NexError::Input("SendInput 键盘注入失败".into()));
        }
        Ok(())
    }
}
