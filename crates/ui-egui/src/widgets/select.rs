//! Thin helpers over `craft::ui::pickers::Select` (ADR-0018 craft-first).
//!
//! `Select` is the craft dropdown field: its face shows the picked entry's
//! label, and the open popup is a virtualized, scrolling listbox of `Entry`
//! rows (which may also carry headings and separators). These helpers bind it
//! directly to the caller's value and keep the call sites terse. As with the plain
//! egui ComboBox, the closed field's accessible name is its shown value's
//! label, so a sibling `ui.label(...)` beside it never matches the same name.
//!
//! The live value is read from `out.value().is_some()`, not `response.changed()`:
//! `EditResponse::value()` returns `Some` only on a pass whose events carry a
//! proposal, commit or set, so an unchanged pass reports `false`.

use craft::ui::contract::{Bind, Entry, Props as _, Show as _};
use craft::ui::pickers::Select;
use eframe::egui;

/// A `craft` `Select` over `(value, label)` `options`, bound to `value`, with
/// `salt` as its `id_salt` so two selects never share open/scroll state.
/// Returns whether the value was edited this pass.
pub(crate) fn select<T>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, String)],
    salt: impl egui::AsIdSalt,
) -> bool
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let entries: Vec<Entry<T>> = options
        .iter()
        .map(|(value, label)| Entry::new(value.clone(), label.clone()))
        .collect();
    select_entries(ui, value, &entries, salt)
}

/// [`select`] over pre-built `Entry` rows (for lists with headings, separators
/// or per-entry hover descriptions).
pub(crate) fn select_entries<T>(
    ui: &mut egui::Ui,
    value: &mut T,
    entries: &[Entry<T>],
    salt: impl egui::AsIdSalt,
) -> bool
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let face_label = entries
        .iter()
        .find(|entry| entry.value() == Some(&*value))
        .map(|entry| entry.label().clone())
        .unwrap_or_else(|| "".into());
    let out = Select::new(face_label, Bind::bound(value), entries)
        .id_salt(salt)
        .show(ui);
    out.value().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Vec2};
    use egui_kittest::kittest::{By, Queryable as _};
    use egui_kittest::Harness;

    fn install_runtime(ctx: &egui::Context) {
        use craft::host::target::{Backend, ShellInfo};
        use craft::ui::fonts::{I18nScripts, UiFonts};
        use craft::ui::runtime::{InstallError, InstallSpec};
        use craft::window::system::SystemWindows;
        use std::sync::Arc;
        let spec = InstallSpec::new(
            ShellInfo::default().backend(Backend::from_env()),
            Arc::new(SystemWindows),
        );
        match craft::ui::shell::embed::install(ctx, spec, &UiFonts::new(&I18nScripts)) {
            Ok(_) | Err(InstallError::AlreadyInstalled) => {}
            Err(e) => panic!("craft runtime: {e}"),
        }
    }

    #[derive(Default)]
    struct State {
        first: u8,
        second: u8,
        first_reports: usize,
    }

    #[test]
    fn select_changes_value_and_keeps_instance_ids_isolated() {
        let options = [
            (0u8, "Alpha".to_string()),
            (1u8, "Beta".to_string()),
            (2u8, "Gamma".to_string()),
        ];
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(Vec2::new(500.0, 600.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                move |ui, state: &mut State| {
                    ui.vertical(|ui| {
                        if select(ui, &mut state.first, &options, "sel_first") {
                            state.first_reports += 1;
                        }
                        select(ui, &mut state.second, &options, "sel_second");
                    });
                },
                State::default(),
            );
        h.run();
        assert_eq!(
            h.state().first_reports,
            0,
            "no spurious report on idle passes"
        );

        h.query_all(By::new().role(egui::accesskit::Role::ComboBox))
            .next()
            .unwrap()
            .click();
        h.run();
        assert_eq!(
            h.query_all(By::new().role(egui::accesskit::Role::ListBox))
                .count(),
            1,
            "opening the first select opens only its own listbox"
        );
        h.get_by_label("Gamma").click();
        h.run();
        assert_eq!(
            h.state().first,
            2,
            "clicking Gamma selects it on the first select"
        );
        assert_eq!(h.state().second, 0, "the second select is untouched");
        assert_eq!(h.state().first_reports, 1, "one edit reported once");

        h.run();
        h.run();
        assert_eq!(
            h.state().first_reports,
            1,
            "later idle passes report no edit"
        );

        {
            let combos: Vec<_> = h
                .query_all(By::new().role(egui::accesskit::Role::ComboBox))
                .collect();
            combos[1].click();
        }
        h.run();
        assert_eq!(
            h.query_all(By::new().role(egui::accesskit::Role::ListBox))
                .count(),
            1,
            "only the second listbox is open now"
        );
        h.get_by_label("Beta").click();
        h.run();
        assert_eq!(h.state().first, 2);
        assert_eq!(
            h.state().second,
            1,
            "the second select updates independently"
        );
    }
}
