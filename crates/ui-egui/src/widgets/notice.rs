//! Inline status/error line built on the craft `Notice` (ADR-0018 craft-first),
//! shared by the pickers and panels that report a failed action.

use craft::theme::variant::Tone;
use craft::ui::contract::Show as _;
use craft::ui::notices::Notice;
use eframe::egui;

/// Shows an error line (`craft` `Notice`, `Bad` tone) reading `message`. A
/// no-op when `message` is empty, so callers can pass an `Option`-derived text.
pub(crate) fn notice_error(ui: &mut egui::Ui, message: &str) {
    if message.trim().is_empty() {
        return;
    }
    Notice::new(Tone::Bad, message.to_owned()).show(ui);
}
