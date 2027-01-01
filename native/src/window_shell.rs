//! The shell around the listening room: compact modes, the close prompt,
//! the tray icon and the global shortcut.
//!
//! The state machine and the event-to-action mapping in this file are pure so
//! the recovery rules can be checked without a desktop. The Windows objects
//! at the bottom are deliberately lazy: they may only be created after the
//! event loop has started. A missing tray or an occupied shortcut degrades to
//! a warning; it must never silently remove the only way back to the room.

pub const TRAY_RESTORE_ID: &str = "muran.tray.restore";
pub const TRAY_QUIT_ID: &str = "muran.tray.quit";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WindowMode {
    #[default]
    Main,
    Floating,
    Sill,
    Tray,
}

impl WindowMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "main" => Some(Self::Main),
            "floating" => Some(Self::Floating),
            "sill" => Some(Self::Sill),
            "tray" => Some(Self::Tray),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "main",
            Self::Floating => "floating",
            Self::Sill => "sill",
            Self::Tray => "tray",
        }
    }

    /// The tray icon is a recovery affordance while the room is put away.
    /// Left clicks on it do nothing in the ordinary main-window mode.
    pub fn tray_click_restores(self) -> bool {
        self != Self::Main
    }

    /// Ctrl+Alt+B is registered by the old shell for the two visible compact
    /// surfaces only, not while the main window is open or hidden to tray.
    pub fn hotkey_restores(self) -> bool {
        matches!(self, Self::Floating | Self::Sill)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseChoice {
    Sill,
    Tray,
    Exit,
}

impl CloseChoice {
    pub const ALL: [Self; 3] = [Self::Sill, Self::Tray, Self::Exit];

    pub fn index(self) -> usize {
        match self {
            Self::Sill => 0,
            Self::Tray => 1,
            Self::Exit => 2,
        }
    }

    pub fn busy_text(self) -> &'static str {
        match self {
            Self::Exit => "正在安放最后的位置并退出…",
            Self::Sill | Self::Tray => "正在收起窗口…",
        }
    }
}

/// The close prompt is a modal decision, not a second close implementation.
/// A chosen transition marks it busy before touching the runtime; only an
/// explicit failure clears busy while keeping the prompt and its message.
#[derive(Debug)]
pub struct CloseDialog {
    open: bool,
    busy: Option<CloseChoice>,
    problem: Option<String>,
    /// The choice that produced the current problem, so the failure sentence
    /// can say what did not happen (sill, tray or exit) instead of always
    /// claiming the app did not exit.
    attempted: Option<CloseChoice>,
    /// 0/1/2 are the three choices, 3 is the cancel button.
    focus: usize,
}

impl Default for CloseDialog {
    fn default() -> Self {
        Self {
            open: false,
            busy: None,
            problem: None,
            attempted: None,
            focus: Self::FOCUS_CANCEL,
        }
    }
}

impl CloseDialog {
    pub const FOCUS_CANCEL: usize = 3;
    pub const FOCUS_COUNT: usize = 4;

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn busy(&self) -> Option<CloseChoice> {
        self.busy
    }

    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn open(&mut self) {
        // A repeated click on the title-bar X, or a second OS close request,
        // must not clear an in-flight choice or its error message.
        if self.open {
            return;
        }
        self.open = true;
        self.busy = None;
        self.problem = None;
        self.attempted = None;
        self.focus = Self::FOCUS_CANCEL;
    }

    pub fn begin(&mut self, choice: CloseChoice) -> bool {
        if !self.open || self.busy.is_some() {
            return false;
        }
        self.busy = Some(choice);
        self.problem = None;
        self.attempted = Some(choice);
        self.focus = choice.index();
        true
    }

    pub fn fail(&mut self, message: impl Into<String>) {
        if self.open {
            self.busy = None;
            self.problem = Some(message.into());
        }
    }

    pub fn succeed(&mut self) {
        *self = Self::default();
    }

    pub fn cancel(&mut self) -> bool {
        if !self.open || self.busy.is_some() {
            return false;
        }
        *self = Self::default();
        true
    }

    pub fn escape(&mut self) -> bool {
        self.cancel()
    }

    pub fn tab(&mut self, backwards: bool) {
        if !self.open || self.busy.is_some() {
            return;
        }
        self.focus = if backwards {
            (self.focus + Self::FOCUS_COUNT - 1) % Self::FOCUS_COUNT
        } else {
            (self.focus + 1) % Self::FOCUS_COUNT
        };
    }

    pub fn decide(&mut self, choice: CloseChoice) -> bool {
        if self.open && self.busy.is_none() {
            self.focus = choice.index();
            true
        } else {
            false
        }
    }

    pub fn status_text(&self) -> &'static str {
        if let Some(choice) = self.busy {
            choice.busy_text()
        } else {
            "也可以先不关闭，继续听下去。"
        }
    }

    pub fn problem_text(&self) -> Option<String> {
        self.problem.as_ref().map(|problem| {
            let outcome = match self.attempted {
                Some(CloseChoice::Sill) => "窗台没有打开，声音保持原样。",
                Some(CloseChoice::Tray) => "没有收进托盘，声音保持原样。",
                Some(CloseChoice::Exit) | None => "没有退出，声音保持原样。",
            };
            format!("{problem} {outcome}")
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellTrigger {
    TrayClick,
    TrayRestore,
    TrayQuit,
    GlobalHotkey,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellAction {
    Restore,
    Quit,
}

/// Map one shell trigger to an action. `minimized` only matters for a tray
/// click in the ordinary main mode: a minimized main window is invisible, and
/// clicking the tray icon is the natural way to bring it back. A visible main
/// window still ignores the click. Tray "返回幕间" is always a restore request;
/// the caller decides whether the window also needs un-minimizing.
pub fn trigger_action(
    trigger: ShellTrigger,
    mode: WindowMode,
    minimized: bool,
) -> Option<ShellAction> {
    match trigger {
        ShellTrigger::TrayClick
            if mode.tray_click_restores() || (mode == WindowMode::Main && minimized) =>
        {
            Some(ShellAction::Restore)
        }
        ShellTrigger::TrayRestore => Some(ShellAction::Restore),
        ShellTrigger::GlobalHotkey if mode.hotkey_restores() => Some(ShellAction::Restore),
        ShellTrigger::TrayQuit => Some(ShellAction::Quit),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellEvents {
    pub restore: bool,
    pub quit: bool,
}

pub fn shutdown_problem_description(error: &str) -> String {
    format!("{error}\n\n上一次成功保存的设置仍然保留。请检查磁盘空间或数据目录权限。")
}

/// A tray icon that is visible at 16 px without depending on an asset file.
/// The wine disc carries two folds of a copper curtain and its stage line.
fn tray_icon_rgba(size: u32) -> Vec<u8> {
    let size = size.max(16);
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    let half = (size as f32 - 1.0) * 0.5;
    for y in 0..size {
        for x in 0..size {
            let nx = (x as f32 - half) / half;
            let ny = (y as f32 - half) / half;
            let radius = (nx * nx + ny * ny).sqrt();
            let mut rgba = [0u8, 0, 0, 0];
            if radius <= 0.98 {
                let edge = (0.98 - radius).clamp(0.0, 0.06) / 0.06;
                let mut color = [43.0, 20.0, 31.0];
                if radius > 0.86 {
                    let blend = (radius - 0.86) / 0.12;
                    color = [
                        43.0 + (213.0 - 43.0) * blend,
                        20.0 + (164.0 - 20.0) * blend,
                        31.0 + (120.0 - 31.0) * blend,
                    ];
                }
                let curtain_top = -0.55;
                let curtain_bottom = 0.32;
                if ny >= curtain_top && ny <= curtain_bottom {
                    let progress = (ny - curtain_top) / (curtain_bottom - curtain_top);
                    let half_width = 0.25 + progress * 0.22;
                    if nx.abs() <= half_width {
                        let fold = ((nx.abs() / half_width) * std::f32::consts::PI * 2.0).cos();
                        let warmth = (fold * 0.5 + 0.5).clamp(0.0, 1.0);
                        color = [
                            165.0 + 70.0 * warmth,
                            102.0 + 70.0 * warmth,
                            76.0 + 62.0 * warmth,
                        ];
                    }
                }
                if ny >= 0.40 && ny <= 0.49 && nx.abs() <= 0.56 {
                    color = [244.0, 222.0, 196.0];
                }
                rgba = [
                    color[0].clamp(0.0, 255.0) as u8,
                    color[1].clamp(0.0, 255.0) as u8,
                    color[2].clamp(0.0, 255.0) as u8,
                    (edge * 255.0).round().clamp(0.0, 255.0) as u8,
                ];
            }
            pixels.extend_from_slice(&rgba);
        }
    }
    pixels
}

#[cfg(windows)]
mod platform {
    use super::*;
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem};
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    /// Owned by the UI thread. `TrayIcon` is deliberately not Send, which is
    /// also why this whole shell is polled from `App::logic` on that thread.
    pub struct WindowShell {
        tray: Option<TrayIcon>,
        tray_error: Option<String>,
        hotkey_manager: Option<GlobalHotKeyManager>,
        hotkey: Option<HotKey>,
        hotkey_error: Option<String>,
        hotkey_active: bool,
    }

    impl WindowShell {
        pub fn new() -> Self {
            Self {
                tray: None,
                tray_error: None,
                hotkey_manager: None,
                hotkey: None,
                hotkey_error: None,
                hotkey_active: false,
            }
        }

        /// Build the tray on demand, after the native event loop is running.
        /// A failed attempt is remembered for the UI (`tray_problem`) but is
        /// not final: Explorer may become ready later, so the next on-demand
        /// call tries again and clears the remembered error on success.
        pub fn ensure_tray(&mut self) -> Result<(), String> {
            if self.tray.is_some() {
                return Ok(());
            }
            let restored = MenuItem::with_id(TRAY_RESTORE_ID, "返回幕间", true, None);
            let quit = MenuItem::with_id(TRAY_QUIT_ID, "退出幕间", true, None);
            let build = (|| -> Result<TrayIcon, String> {
                let menu = Menu::with_items(&[&restored, &quit])
                    .map_err(|error| format!("无法创建托盘菜单：{error}"))?;
                let icon = Icon::from_rgba(tray_icon_rgba(32), 32, 32)
                    .map_err(|error| format!("无法创建托盘图标：{error}"))?;
                TrayIconBuilder::new()
                    .with_tooltip("幕间")
                    .with_icon(icon)
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(false)
                    .build()
                    .map_err(|error| format!("无法创建系统托盘图标：{error}"))
            })();
            match build {
                Ok(tray) => {
                    self.tray = Some(tray);
                    self.tray_error = None;
                    Ok(())
                }
                Err(error) => {
                    self.tray_error = Some(error.clone());
                    Err(error)
                }
            }
        }

        pub fn tray_available(&self) -> bool {
            self.tray.is_some()
        }

        pub fn tray_problem(&self) -> Option<&str> {
            self.tray_error.as_deref()
        }

        /// Register Ctrl+Alt+B for a compact surface. Failure is reported to
        /// the caller as a warning; callers decide whether the remaining
        /// recovery paths are sufficient to allow hiding the main window.
        pub fn enable_hotkey(&mut self) -> Result<(), String> {
            if self.hotkey_active {
                return Ok(());
            }
            if self.hotkey_manager.is_none() {
                match GlobalHotKeyManager::new() {
                    Ok(manager) => self.hotkey_manager = Some(manager),
                    Err(error) => {
                        let message = format!("Ctrl+Alt+B 恢复快捷键不可用：{error}");
                        self.hotkey_error = Some(message.clone());
                        return Err(message);
                    }
                }
            }
            let hotkey = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyB);
            if let Err(error) = self
                .hotkey_manager
                .as_ref()
                .expect("manager was created just above")
                .register(hotkey)
            {
                let message = format!("Ctrl+Alt+B 恢复快捷键不可用：{error}");
                self.hotkey_error = Some(message.clone());
                return Err(message);
            }
            self.hotkey = Some(hotkey);
            self.hotkey_active = true;
            self.hotkey_error = None;
            Ok(())
        }

        pub fn disable_hotkey(&mut self) {
            if !self.hotkey_active {
                return;
            }
            if let (Some(manager), Some(hotkey)) = (&self.hotkey_manager, self.hotkey.take()) {
                if let Err(error) = manager.unregister(hotkey) {
                    eprintln!("[muran-window] unregister Ctrl+Alt+B: {error}");
                    self.hotkey_error = Some(format!("Ctrl+Alt+B 恢复快捷键未能注销：{error}"));
                }
            }
            self.hotkey_active = false;
        }

        pub fn hotkey_active(&self) -> bool {
            self.hotkey_active
        }

        /// Drain every shell receiver without blocking. Tray and shortcut
        /// events are filtered through the same pure mode rules the tests
        /// pin down. Both receivers are global; no stale event is replayed
        /// into a later mode because each poll drains the whole queue.
        pub fn poll(&mut self, mode: WindowMode, minimized: bool) -> ShellEvents {
            let mut events = ShellEvents::default();
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                let trigger = match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }
                    | TrayIconEvent::DoubleClick {
                        button: MouseButton::Left,
                        ..
                    } => Some(ShellTrigger::TrayClick),
                    _ => None,
                };
                if let Some(action) = trigger.and_then(|t| trigger_action(t, mode, minimized)) {
                    match action {
                        ShellAction::Restore => events.restore = true,
                        ShellAction::Quit => events.quit = true,
                    }
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                let trigger = if event.id.as_ref() == TRAY_RESTORE_ID {
                    Some(ShellTrigger::TrayRestore)
                } else if event.id.as_ref() == TRAY_QUIT_ID {
                    Some(ShellTrigger::TrayQuit)
                } else {
                    None
                };
                if let Some(action) = trigger.and_then(|t| trigger_action(t, mode, minimized)) {
                    match action {
                        ShellAction::Restore => events.restore = true,
                        ShellAction::Quit => events.quit = true,
                    }
                }
            }
            while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                let ours = self.hotkey.is_some_and(|hotkey| hotkey.id == event.id);
                if event.state == HotKeyState::Pressed && ours {
                    if let Some(action) =
                        trigger_action(ShellTrigger::GlobalHotkey, mode, minimized)
                    {
                        match action {
                            ShellAction::Restore => events.restore = true,
                            ShellAction::Quit => events.quit = true,
                        }
                    }
                }
            }
            events
        }

        /// Drop OS registrations while the UI thread is still alive. Called
        /// once on the actual exit path; `Drop` only repeats safe clean-up.
        pub fn shutdown(&mut self) {
            self.disable_hotkey();
            self.hotkey_manager = None;
            self.hotkey = None;
            self.tray = None;
        }
    }

    impl Drop for WindowShell {
        fn drop(&mut self) {
            self.shutdown();
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    /// The unsupported-platform fallback keeps the app usable and makes the
    /// unavailable recovery surfaces explicit instead of pretending to own
    /// a tray icon or a global shortcut.
    pub struct WindowShell;

    impl WindowShell {
        pub fn new() -> Self {
            Self
        }

        pub fn ensure_tray(&mut self) -> Result<(), String> {
            Err("当前系统不支持系统托盘".into())
        }

        pub fn tray_available(&self) -> bool {
            false
        }

        pub fn tray_problem(&self) -> Option<&str> {
            Some("当前系统不支持系统托盘")
        }

        pub fn enable_hotkey(&mut self) -> Result<(), String> {
            Err("当前系统不支持 Ctrl+Alt+B 恢复快捷键".into())
        }

        pub fn disable_hotkey(&mut self) {}

        pub fn hotkey_active(&self) -> bool {
            false
        }

        pub fn poll(&mut self, _mode: WindowMode, _minimized: bool) -> ShellEvents {
            ShellEvents::default()
        }

        pub fn shutdown(&mut self) {}
    }
}

pub use platform::WindowShell;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_round_trip_and_preserve_the_original_spellings() {
        for mode in [
            WindowMode::Main,
            WindowMode::Floating,
            WindowMode::Sill,
            WindowMode::Tray,
        ] {
            assert_eq!(WindowMode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(WindowMode::parse(""), None);
        assert_eq!(WindowMode::parse("compact"), None);
        assert_eq!(WindowMode::default(), WindowMode::Main);
    }

    #[test]
    fn tray_click_restores_from_every_put_away_mode_but_not_main() {
        assert!(!WindowMode::Main.tray_click_restores());
        assert!(WindowMode::Floating.tray_click_restores());
        assert!(WindowMode::Sill.tray_click_restores());
        assert!(WindowMode::Tray.tray_click_restores());
        assert_eq!(
            trigger_action(ShellTrigger::TrayClick, WindowMode::Main, false),
            None
        );
        for mode in [WindowMode::Floating, WindowMode::Sill, WindowMode::Tray] {
            assert_eq!(
                trigger_action(ShellTrigger::TrayClick, mode, false),
                Some(ShellAction::Restore)
            );
        }
    }

    #[test]
    fn tray_click_restores_a_minimized_main_window_but_not_a_visible_one() {
        assert_eq!(
            trigger_action(ShellTrigger::TrayClick, WindowMode::Main, true),
            Some(ShellAction::Restore)
        );
        assert_eq!(
            trigger_action(ShellTrigger::TrayClick, WindowMode::Main, false),
            None
        );
        assert_eq!(
            trigger_action(ShellTrigger::TrayRestore, WindowMode::Main, true),
            Some(ShellAction::Restore)
        );
    }

    #[test]
    fn global_shortcut_only_acts_on_the_two_visible_compact_surfaces() {
        assert_eq!(
            trigger_action(ShellTrigger::GlobalHotkey, WindowMode::Main, false),
            None
        );
        assert_eq!(
            trigger_action(ShellTrigger::GlobalHotkey, WindowMode::Tray, false),
            None
        );
        for mode in [WindowMode::Floating, WindowMode::Sill] {
            assert_eq!(
                trigger_action(ShellTrigger::GlobalHotkey, mode, false),
                Some(ShellAction::Restore)
            );
        }
    }

    #[test]
    fn tray_menu_can_restore_and_quit_directly_without_the_prompt() {
        for mode in [
            WindowMode::Main,
            WindowMode::Floating,
            WindowMode::Sill,
            WindowMode::Tray,
        ] {
            assert_eq!(
                trigger_action(ShellTrigger::TrayRestore, mode, false),
                Some(ShellAction::Restore)
            );
            assert_eq!(
                trigger_action(ShellTrigger::TrayQuit, mode, false),
                Some(ShellAction::Quit)
            );
        }
        let mut dialog = CloseDialog::default();
        assert_eq!(
            trigger_action(ShellTrigger::TrayQuit, WindowMode::Main, false),
            Some(ShellAction::Quit)
        );
        assert!(!dialog.is_open());
    }

    #[test]
    fn dialog_initial_focus_is_cancel_and_tab_cycles_in_both_directions() {
        let mut dialog = CloseDialog::default();
        assert!(!dialog.is_open());
        assert!(!dialog.begin(CloseChoice::Sill));
        assert!(!dialog.cancel());
        dialog.open();
        assert!(dialog.is_open());
        assert_eq!(dialog.focus(), CloseDialog::FOCUS_CANCEL);
        dialog.tab(false);
        assert_eq!(dialog.focus(), 0);
        dialog.tab(false);
        assert_eq!(dialog.focus(), 1);
        dialog.tab(false);
        assert_eq!(dialog.focus(), 2);
        dialog.tab(false);
        assert_eq!(dialog.focus(), CloseDialog::FOCUS_CANCEL);
        dialog.tab(true);
        assert_eq!(dialog.focus(), 2);
        dialog.tab(true);
        assert_eq!(dialog.focus(), 1);
    }

    #[test]
    fn busy_choices_are_non_reentrant_and_block_cancel_escape_and_tab() {
        let mut dialog = CloseDialog::default();
        dialog.open();
        assert!(dialog.begin(CloseChoice::Sill));
        assert_eq!(dialog.busy(), Some(CloseChoice::Sill));
        dialog.open();
        assert_eq!(dialog.busy(), Some(CloseChoice::Sill));
        assert!(!dialog.begin(CloseChoice::Tray));
        assert!(!dialog.begin(CloseChoice::Exit));
        assert!(!dialog.cancel());
        assert!(!dialog.escape());
        assert!(dialog.is_open());
        let focus = dialog.focus();
        dialog.tab(false);
        assert_eq!(dialog.focus(), focus);
        assert_eq!(dialog.status_text(), "正在收起窗口…");
    }

    #[test]
    fn exit_busy_text_is_distinct_and_failure_restores_a_retryable_prompt() {
        let mut dialog = CloseDialog::default();
        dialog.open();
        assert!(dialog.begin(CloseChoice::Exit));
        assert_eq!(dialog.status_text(), "正在安放最后的位置并退出…");
        dialog.fail("没有可用的托盘");
        assert!(dialog.is_open());
        assert_eq!(dialog.busy(), None);
        assert_eq!(dialog.status_text(), "也可以先不关闭，继续听下去。");
        assert_eq!(
            dialog.problem_text().as_deref(),
            Some("没有可用的托盘 没有退出，声音保持原样。")
        );
        assert!(dialog.begin(CloseChoice::Tray));
        assert_eq!(dialog.problem(), None);
        dialog.succeed();
        assert!(!dialog.is_open());
        assert_eq!(dialog.problem(), None);
        assert_eq!(dialog.status_text(), "也可以先不关闭，继续听下去。");
    }

    #[test]
    fn success_clears_every_field_and_escape_only_closes_when_idle() {
        let mut dialog = CloseDialog::default();
        dialog.open();
        assert!(dialog.begin(CloseChoice::Tray));
        dialog.succeed();
        assert!(!dialog.is_open());
        assert_eq!(dialog.busy(), None);
        assert_eq!(dialog.problem(), None);
        dialog.open();
        dialog.fail("x");
        assert!(dialog.escape());
        assert!(!dialog.is_open());
        assert_eq!(dialog.focus(), CloseDialog::FOCUS_CANCEL);
    }

    #[test]
    fn failure_sentence_names_the_attempted_choice() {
        let mut dialog = CloseDialog::default();
        dialog.open();
        assert!(dialog.begin(CloseChoice::Tray));
        dialog.fail("托盘不可用");
        assert_eq!(
            dialog.problem_text().as_deref(),
            Some("托盘不可用 没有收进托盘，声音保持原样。")
        );
        assert!(dialog.begin(CloseChoice::Sill));
        dialog.fail("书库还是空的");
        assert_eq!(
            dialog.problem_text().as_deref(),
            Some("书库还是空的 窗台没有打开，声音保持原样。")
        );
        // Another open attempt clears the old choice before the next failure.
        dialog.succeed();
        dialog.open();
        dialog.fail("未选择");
        assert_eq!(
            dialog.problem_text().as_deref(),
            Some("未选择 没有退出，声音保持原样。")
        );
    }

    #[test]
    fn decide_only_accepts_an_idle_open_prompt() {
        let mut dialog = CloseDialog::default();
        assert!(!dialog.decide(CloseChoice::Exit));
        dialog.open();
        assert!(dialog.decide(CloseChoice::Exit));
        assert_eq!(dialog.focus(), 2);
        assert!(dialog.begin(CloseChoice::Exit));
        assert!(!dialog.decide(CloseChoice::Sill));
        assert_eq!(dialog.focus(), 2);
    }

    #[test]
    fn shutdown_failure_description_keeps_the_old_support_wording() {
        let text = shutdown_problem_description("disk full");
        assert_eq!(
            text,
            "disk full\n\n上一次成功保存的设置仍然保留。请检查磁盘空间或数据目录权限。"
        );
    }

    #[test]
    fn generated_tray_icon_has_a_visible_round_footprint_and_rgba_pixels() {
        let pixels = tray_icon_rgba(32);
        assert_eq!(pixels.len(), 32 * 32 * 4);
        assert_eq!(&pixels[0..4], &[0, 0, 0, 0]);
        let center = (16 * 32 + 16) * 4;
        assert_eq!(pixels[center + 3], 255);
        let opaque = pixels.chunks_exact(4).filter(|p| p[3] > 240).count();
        assert!(
            opaque > 400,
            "tray icon should remain legible at small sizes"
        );
    }
}
