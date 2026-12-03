//! Window policy for the shell (craft-window): who draws the frame, and the
//! viewport that follows it (ADR-0011).
//!
//! macOS gets the integrated frame (`Inset`): a full-size content view with
//! the traffic lights over the app's top bar. Elsewhere the desktop draws
//! the frame until Crita has its own caption buttons; `CRITA_TITLEBAR=app`
//! still forces the integrated frame.

pub use craft::window::policy::{self as window_policy, Backend, Decision, Frame, TitleBarPref};
pub use craft::window::Prefix;

/// The app name in menus and the window title.
pub const APP_NAME: &str = "Crita";
/// Wayland app id (dock icon and window rules).
pub const APP_ID: &str = "dev.crita";

/// The frame decision for the root window. The preference is per platform
/// for now: macOS draws its own bar (with the inset for the traffic lights);
/// Windows/Linux keep the system frame until Crita draws caption buttons.
/// The `CRITA_TITLEBAR` environment variable still overrides both.
pub fn decide() -> Decision {
    let pref = if cfg!(target_os = "macos") {
        TitleBarPref::Integrated
    } else {
        TitleBarPref::System
    };
    window_policy::decide_for(Prefix::new("CRITA"), Backend::from_env(), pref)
}

/// The main window's options, with the decided frame applied.
pub fn native_options(decision: &Decision) -> eframe::NativeOptions {
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_app_id(APP_ID)
        .with_title(APP_NAME)
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([960.0, 600.0])
        .with_drag_and_drop(true);
    eframe::NativeOptions {
        viewport: window_policy::apply(viewport, &decision.frame),
        ..Default::default()
    }
}

/// Installs the macOS menu bar (the app menu with About/Hide/Quit, the
/// Window menu and Help). Returns the driver to poll each frame; `None`
/// elsewhere or when AppKit refuses it.
#[cfg(target_os = "macos")]
pub fn install_menu(ctx: &eframe::egui::Context) -> Option<craft::menu::NativeMenu> {
    let bar = craft::menu::MenuBar::new(Vec::new());
    let options = craft::menu::LayoutOptions::new(APP_NAME);
    let layout = craft::menu::mac_layout(&bar, &options);
    craft::menu::mac::install(ctx, &layout.bar)
}

/// Polls the native menu and runs its built-in items (Quit through craft-quit,
/// Minimize). Custom commands would go through the app's command system.
#[cfg(target_os = "macos")]
pub fn poll_menu(menu: &mut craft::menu::NativeMenu, ctx: &eframe::egui::Context) {
    menu.poll(ctx);
    let _ = menu.take_clicks(ctx);
}
