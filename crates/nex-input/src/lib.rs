use nex_core::{KeyEvent, MouseEvent, Result};

#[cfg(target_os = "windows")]
pub mod win_inject;

/// 跨平台键鼠输入注入抽象接口。
pub trait InputInjector: Send {
    /// 注入鼠标事件（移动、点击、滚轮）。
    fn inject_mouse(&mut self, event: &MouseEvent) -> Result<()>;

    /// 注入键盘按键事件（支持扫描码）。
    fn inject_key(&mut self, event: &KeyEvent) -> Result<()>;
}
