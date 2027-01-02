//! 进程级系统能力：防休眠（`caffeinate` / `systemd-inhibit`）与全局热键（`global-hotkey`）。
//!
//! 全模块零 `unsafe`：防休眠走系统自带守卫进程（`-w <pid>` 保证主进程异常退出时
//! 自动释放断言），全局热键走 `global-hotkey` 0.11 安全 API 并在主线程注册。

use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::time::Duration;

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use gpui_kit::{App, Task};

/// 防休眠守卫：存活期间阻止系统空闲休眠。
pub struct SleepGuard {
    child: Option<Child>,
}

impl Default for SleepGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl SleepGuard {
    /// 创建一个未激活的防休眠守卫。
    pub fn new() -> Self {
        Self { child: None }
    }

    /// 是否正在阻止系统休眠。
    pub fn is_active(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    self.child = None;
                }
            }
        }
        false
    }

    /// 开启或关闭防休眠。
    pub fn set_enabled(&mut self, enabled: bool) -> Result<(), String> {
        if !enabled {
            self.stop();
            return Ok(());
        }
        if self.is_active() {
            return Ok(());
        }
        let child = spawn_sleep_inhibitor()?;
        self.child = Some(child);
        Ok(())
    }

    /// 立即释放防休眠断言。
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for SleepGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_sleep_inhibitor() -> Result<Child, String> {
    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        Command::new("/usr/bin/caffeinate")
            .args(["-i", "-w", &pid])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 caffeinate 失败：{e}"))
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("systemd-inhibit")
            .args([
                "--what=idle",
                "--who=Melody Alpha",
                "--why=User enabled prevent sleep",
                "sleep",
                "infinity",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 systemd-inhibit 失败：{e}"))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        Err("当前平台暂不支持免 unsafe 防休眠守卫".to_string())
    }
}

/// 当前平台是否支持免 `unsafe` 防休眠守卫。
pub fn prevent_sleep_supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "linux"))
}

/// 全局热键服务（必须在主线程创建与注册）。
pub struct GlobalHotkeyService {
    manager: Option<GlobalHotKeyManager>,
    registered: Option<(HotKey, String)>,
    poll_task: Option<Task<()>>,
}

impl Default for GlobalHotkeyService {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobalHotkeyService {
    /// 创建一个未注册热键的服务实例（延迟初始化 manager，避免启动开销）。
    pub fn new() -> Self {
        Self {
            manager: None,
            registered: None,
            poll_task: None,
        }
    }

    /// 当前已注册的热键字符串。
    pub fn current(&self) -> Option<&str> {
        self.registered.as_ref().map(|(_, spec)| spec.as_str())
    }

    /// 注册或注销「全局唤起主窗口」热键。
    pub fn set_toggle_shortcut(&mut self, spec: Option<&str>, cx: &mut App) -> Result<(), String> {
        let spec = spec.map(str::trim).filter(|s| !s.is_empty());
        if self.current() == spec {
            return Ok(());
        }

        // 先注销旧热键。
        if let Some((old_key, _)) = self.registered.take() {
            if let Some(manager) = self.manager.as_ref() {
                let _ = manager.unregister(old_key);
            }
        }
        self.poll_task = None;

        let Some(spec) = spec else {
            return Ok(());
        };

        let hotkey = HotKey::from_str(spec).map_err(|e| format!("无法解析热键「{spec}」：{e}"))?;

        if self.manager.is_none() {
            let manager =
                GlobalHotKeyManager::new().map_err(|e| format!("初始化全局热键管理器失败：{e}"))?;
            self.manager = Some(manager);
        }

        let Some(manager) = self.manager.as_ref() else {
            return Err("全局热键管理器不可用".to_string());
        };
        manager
            .register(hotkey)
            .map_err(|e| format!("注册热键「{spec}」失败（可能已被其他应用占用）：{e}"))?;

        let target_id = hotkey.id();
        self.registered = Some((hotkey, spec.to_string()));
        self.poll_task = Some(cx.spawn(async move |cx| {
            let receiver = GlobalHotKeyEvent::receiver();
            loop {
                while let Ok(event) = receiver.try_recv() {
                    if event.id == target_id && event.state == HotKeyState::Pressed {
                        cx.update(crate::tray::toggle_main_window);
                    }
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
        }));
        Ok(())
    }

    /// 释放已注册热键并停止轮询。
    pub fn shutdown(&mut self) {
        self.poll_task = None;
        if let Some((old_key, _)) = self.registered.take() {
            if let Some(manager) = self.manager.as_ref() {
                let _ = manager.unregister(old_key);
            }
        }
    }
}

impl Drop for GlobalHotkeyService {
    fn drop(&mut self) {
        self.shutdown();
    }
}
