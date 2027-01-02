//! Headless tests for the `deformbrush` Liquify panel and multi-stroke session workflow.

use super::prelude::*;
use crate::app::state::Tool;
use crita_brush_engine::{LiquifyMode, Rgba};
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

fn seeded_liquify_app() -> (CritaApp, Vec<Rgba>) {
    let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
    let mut app = CritaApp::with_decision(&cc, crate::window::decide());
    app.tool = Tool::Brush;
    app.select_brush_engine("deformbrush");

    let (pw, ph) = (420usize, 420usize);
    let mut img = Image::new(pw, ph, Rgba::TRANSPARENT);
    for y in 0..ph {
        for x in 0..pw {
            let band = (x / 9 + y / 13) % 5;
            img.data[y * pw + x] = Rgba {
                r: 0.2 + 0.14 * band as f32,
                g: 0.7 - 0.1 * band as f32,
                b: 0.4 + 0.05 * x as f32 / pw as f32,
                a: 1.0,
            };
        }
    }
    {
        let layer = app.document.active_layer_mut();
        layer
            .image
            .write_region(60, 60, 60 + pw as i32, 60 + ph as i32, &img);
    }
    app.tools.liquify.size = 60.0;
    app.tools.liquify.strength = 80.0;
    let original = app.document.active_layer().image.to_dense().data;
    (app, original)
}

fn do_drag(app: &mut CritaApp, start: (f32, f32), steps: &[(f32, f32)]) {
    app.begin_liquify_drag(start);
    for &(x, y) in steps {
        app.continue_liquify_drag((x, y));
    }
    app.end_liquify_drag();
}

fn layer_pixels(app: &CritaApp) -> Vec<Rgba> {
    app.document.active_layer().image.to_dense().data
}

#[test]
fn liquify_panel_renders_with_deformbrush_and_zero_raw_controls() {
    use crate::brush_editor::{LiquifyItem, ToolSettingId};
    let (app, _) = seeded_liquify_app();
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(420.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.tool_settings_panel(ui);
            },
            app,
        );
    h.run();

    assert!(
        h.query_all(By::new().label("Liquify")).count() >= 1,
        "Liquify title shown"
    );
    // Defaults expose Size, Mode and Strength immediately (ComboBox visible, no hint).
    assert_eq!(
        h.query_all(By::new().role(egui::accesskit::Role::ComboBox))
            .count(),
        1,
        "Mode dropdown shown by default"
    );
    for item in LiquifyItem::ALL {
        h.state_mut()
            .brush_editor
            .exposed
            .set_exposed(ToolSettingId::Liquify(item), false);
    }
    h.run();
    assert_eq!(
        h.query_all(By::new().label_contains("Toggle Liquify options in Advanced Tool Settings"))
            .count(),
        1,
        "hint shown when no Liquify item is exposed"
    );
    assert_eq!(
        h.query_all(By::new().role(egui::accesskit::Role::ComboBox))
            .count(),
        0,
        "Mode dropdown is not shown when its eye is off"
    );
    for name in ["Apply", "Reset", "Cancel"] {
        assert_eq!(
            h.query_all(By::new().role(egui::accesskit::Role::Button).label(name))
                .count(),
            1,
            "craft Button {name} always rendered outside the eye filter"
        );
    }

    // Expose every Liquify item through the shared registry: controls appear.
    for item in LiquifyItem::ALL {
        h.state_mut()
            .brush_editor
            .exposed
            .set_exposed(ToolSettingId::Liquify(item), true);
    }
    h.run();
    assert_eq!(
        h.query_all(By::new().role(egui::accesskit::Role::ComboBox))
            .count(),
        1,
        "exposed Mode renders one craft Select"
    );

    h.state_mut().tools.liquify.mode = LiquifyMode::Pinch;
    h.state_mut().tools.liquify.strength = 55.0;
    h.run();
    assert!(
        h.query_all(By::new().label("Pinch")).count() >= 1,
        "Select face shows Pinch after ToolState update"
    );

    assert!(h.state().tools.liquify.anti_aliasing);
    h.query_all(
        By::new()
            .role(egui::accesskit::Role::CheckBox)
            .label("Anti-aliasing"),
    )
    .next()
    .expect("Anti-aliasing craft checkbox")
    .click();
    h.run();
    assert!(
        !h.state().tools.liquify.anti_aliasing,
        "AA toggled via craft widget"
    );
}

#[test]
fn advanced_tool_settings_shows_liquify_and_hides_brush_tip() {
    let (app, _) = seeded_liquify_app();
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(460.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.brush_editor_panel(ui);
            },
            app,
        );
    h.run();

    assert!(
        h.query_all(By::new().label("Advanced Tool Settings"))
            .count()
            >= 1
    );
    assert!(h.query_all(By::new().label("Liquify")).count() >= 1);
    for label in [
        "Show Size in Tool Settings",
        "Show Mode in Tool Settings",
        "Show Hardness in Tool Settings",
    ] {
        assert!(
            h.query_all(By::new().label(label)).count() >= 1,
            "Liquify row with EyeToggle present: {label}"
        );
    }
    for hidden in [
        "Brush Tip",
        "Diameter",
        "Ratio",
        "Fade",
        "Live Preview",
        "Precision",
    ] {
        assert_eq!(
            h.query_all(By::new().label_contains(hidden)).count(),
            0,
            "{hidden} must be hidden for deformbrush"
        );
    }
}

#[test]
fn tool_settings_respects_liquify_eye_toggle() {
    use crate::brush_editor::{LiquifyItem, ToolSettingId};
    let (mut app, _) = seeded_liquify_app();
    for item in LiquifyItem::ALL {
        app.brush_editor
            .exposed
            .set_exposed(ToolSettingId::Liquify(item), false);
    }

    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(420.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.tool_settings_panel(ui);
            },
            app,
        );
    h.run();

    let hardness_sliders = |h: &Harness<'static, CritaApp>| {
        h.query_all(
            By::new()
                .role(egui::accesskit::Role::Slider)
                .label_contains("Hardness"),
        )
        .count()
    };
    assert_eq!(hardness_sliders(&h), 0, "Hardness hidden initially");

    h.state_mut()
        .brush_editor
        .exposed
        .set_exposed(ToolSettingId::Liquify(LiquifyItem::Hardness), true);
    h.run();
    assert!(
        hardness_sliders(&h) >= 1,
        "Hardness appears when eye toggled on"
    );

    h.state_mut()
        .brush_editor
        .exposed
        .set_exposed(ToolSettingId::Liquify(LiquifyItem::Hardness), false);
    h.run();
    assert_eq!(
        hardness_sliders(&h),
        0,
        "Hardness hides again when eye toggled off"
    );
}

#[test]
fn liquify_smooth_empty_session_shows_hint() {
    let (mut app, _) = seeded_liquify_app();
    app.tools.liquify.mode = LiquifyMode::Smooth;

    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(420.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.tool_settings_panel(ui);
            },
            app,
        );
    h.run();
    let hint = |h: &Harness<'static, CritaApp>| {
        h.query_all(By::new().label_contains("No active deformation to smooth/reconstruct"))
            .count()
    };
    assert!(
        hint(&h) >= 1,
        "hint shown with Smooth and no session deformation"
    );

    // Build a real deformation in Push mode, then switch back to Smooth: hint clears.
    h.state_mut().tools.liquify.mode = LiquifyMode::Push;
    do_drag(
        h.state_mut(),
        (180.0, 200.0),
        &[(205.0, 210.0), (225.0, 225.0)],
    );
    h.state_mut().flush_liquify_preview();
    h.state_mut().tools.liquify.mode = LiquifyMode::Smooth;
    h.run();
    assert_eq!(
        hint(&h),
        0,
        "hint hidden once the session has active deformation"
    );
}

#[test]
fn liquify_multi_drag_coalesces_and_apply_records_one_undo() {
    let (mut app, original) = seeded_liquify_app();

    do_drag(
        &mut app,
        (180.0, 200.0),
        &[(195.0, 208.0), (215.0, 218.0), (235.0, 228.0)],
    );
    do_drag(&mut app, (220.0, 245.0), &[(238.0, 255.0), (258.0, 268.0)]);
    assert!(
        app.liquify_session.is_some(),
        "session stays open across drags"
    );

    app.flush_liquify_preview();
    assert!(!app.liquify_session.as_ref().unwrap().has_pending_preview());
    app.commit_liquify_session();

    assert!(app.liquify_session.is_none());
    assert_eq!(
        app.history.applied_len(),
        1,
        "Apply records exactly one undo"
    );
    let committed = layer_pixels(&app);
    assert_ne!(committed, original, "commit changed pixels from original");
    assert!(app.tools.liquify.anti_aliasing, "commit filter is Bicubic");

    assert!(app.history.undo(&mut app.document).is_some());
    assert_eq!(
        layer_pixels(&app),
        original,
        "undo restores original bit-exact"
    );
    assert!(app.history.redo(&mut app.document).is_some());
    assert_eq!(
        layer_pixels(&app),
        committed,
        "redo restores Bicubic commit bit-exact"
    );
}

#[test]
fn liquify_cancel_and_reset_leave_zero_history() {
    let (mut app, original) = seeded_liquify_app();

    do_drag(&mut app, (180.0, 200.0), &[(210.0, 215.0), (235.0, 230.0)]);
    app.flush_liquify_preview();
    assert_ne!(layer_pixels(&app), original);
    app.reset_liquify_session();
    assert_eq!(
        layer_pixels(&app),
        original,
        "Reset restores original without History"
    );
    assert_eq!(app.history.applied_len(), 0);
    assert!(app.liquify_session.as_ref().is_some_and(|s| s.is_empty()));

    do_drag(&mut app, (200.0, 220.0), &[(230.0, 235.0), (250.0, 245.0)]);
    app.flush_liquify_preview();
    assert_ne!(layer_pixels(&app), original);
    app.cancel_liquify_session();
    assert_eq!(
        layer_pixels(&app),
        original,
        "Cancel restores original without History"
    );
    assert_eq!(app.history.applied_len(), 0);
    assert!(app.liquify_session.is_none());
}

#[test]
fn liquify_engine_switch_commits_pending_session() {
    let (mut app, original) = seeded_liquify_app();
    do_drag(&mut app, (180.0, 200.0), &[(210.0, 215.0), (230.0, 230.0)]);
    app.flush_liquify_preview();

    app.select_brush_engine("defaultbrush");
    assert_eq!(app.tools.engine_id, "defaultbrush");
    assert!(
        app.liquify_session.is_none(),
        "session committed and closed on engine switch"
    );
    assert_eq!(app.history.applied_len(), 1);
    assert_ne!(layer_pixels(&app), original);
}

#[test]
fn liquify_gpu_mode_keeps_cpu_mirror_none() {
    let (mut app, _) = seeded_liquify_app();
    app.gpu_canvas.set_force_gpu_for_test(true);
    app.canvas = None;

    do_drag(&mut app, (180.0, 200.0), &[(210.0, 215.0), (230.0, 230.0)]);
    app.flush_liquify_preview();
    app.commit_liquify_session();

    assert!(app.canvas.is_none(), "CPU mirror stays None in GPU mode");
    assert_eq!(app.history.applied_len(), 1);
}

struct LiquifyKeyTestState {
    app: CritaApp,
    text: String,
    want_text_focus: bool,
    leaked_enter_after_apply: bool,
    field_has_focus: bool,
}

#[test]
fn liquify_enter_applies_and_escape_cancels_when_canvas_focused() {
    use craft::ui::contract::Show as _;
    let (app, original) = seeded_liquify_app();
    let st = LiquifyKeyTestState {
        app,
        text: String::new(),
        want_text_focus: false,
        leaked_enter_after_apply: false,
        field_has_focus: false,
    };
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(320.0, 240.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, st: &mut LiquifyKeyTestState| {
                let had_session = st.app.liquify_session.is_some();
                st.app.liquify_session_shortcuts(ui);
                if had_session && st.app.liquify_session.is_none() {
                    // Downstream code (asset_manager.rs:759) must not still see Enter.
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        st.leaked_enter_after_apply = true;
                    }
                }
                let tf = craft::ui::text::TextField::search(
                    "Search",
                    craft::ui::contract::Bind::bound(&mut st.text),
                )
                .show(ui);
                if st.want_text_focus {
                    tf.response.request_focus();
                }
                st.field_has_focus = tf.response.has_focus();
            },
            st,
        );

    // Escape cancels under the craft runtime: 0 undo entries, pixels restored.
    do_drag(
        &mut h.state_mut().app,
        (180.0, 200.0),
        &[(210.0, 215.0), (230.0, 230.0)],
    );
    h.state_mut().app.flush_liquify_preview();
    h.run();
    assert!(h.state().app.liquify_session.is_some());
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(
        h.state().app.liquify_session.is_none(),
        "Escape cancels session under craft::install_runtime"
    );
    assert_eq!(layer_pixels(&h.state().app), original);
    assert_eq!(h.state().app.history.applied_len(), 0);

    // Enter applies under the craft runtime: 1 undo entry, pixels changed.
    do_drag(
        &mut h.state_mut().app,
        (180.0, 200.0),
        &[(210.0, 215.0), (230.0, 230.0)],
    );
    h.state_mut().app.flush_liquify_preview();
    h.run();
    assert!(h.state().app.liquify_session.is_some());
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(
        h.state().app.liquify_session.is_none(),
        "Enter commits session under craft::install_runtime"
    );
    assert_eq!(h.state().app.history.applied_len(), 1);
    assert_ne!(layer_pixels(&h.state().app), original);
    assert!(
        !h.state().leaked_enter_after_apply,
        "Enter consumed by Liquify never leaks to downstream key_pressed(Enter) (asset_manager)"
    );

    // With a craft Search TextField focused, neither Enter nor Escape touches the session.
    do_drag(
        &mut h.state_mut().app,
        (180.0, 200.0),
        &[(210.0, 215.0), (230.0, 230.0)],
    );
    h.state_mut().app.flush_liquify_preview();
    h.state_mut().want_text_focus = true;
    h.run();
    assert!(
        h.state().field_has_focus,
        "craft Search TextField actually holds focus for guard test (wants_kb={})",
        h.ctx.egui_wants_keyboard_input()
    );
    let undos_before = h.state().app.history.applied_len();
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(
        h.state().app.liquify_session.is_some(),
        "Escape with focused TextField does not cancel Liquify session"
    );
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(
        h.state().app.liquify_session.is_some(),
        "Enter with focused TextField does not apply Liquify session"
    );
    assert_eq!(h.state().app.history.applied_len(), undos_before);
}

#[test]
fn liquify_pressure_toggles_update_tool_state() {
    use crate::brush_editor::{LiquifyItem, ToolSettingId};
    let (mut app, _) = seeded_liquify_app();
    app.brush_editor
        .exposed
        .set_exposed(ToolSettingId::Liquify(LiquifyItem::SizePressure), true);
    app.brush_editor
        .exposed
        .set_exposed(ToolSettingId::Liquify(LiquifyItem::StrengthPressure), true);

    assert!(!app.tools.liquify.size_option.is_checked);
    assert!(!app.tools.liquify.strength_option.is_checked);

    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(460.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.tool_settings_panel(ui);
            },
            app,
        );
    h.run();

    let click_checkbox = |h: &mut Harness<'_, CritaApp>, label: &str| {
        h.query_all(By::new().role(egui::accesskit::Role::CheckBox).label(label))
            .next()
            .unwrap_or_else(|| panic!("checkbox {label} visible in Tool Settings"))
            .click();
        h.run();
    };

    click_checkbox(&mut h, "Size pressure");
    assert!(h.state().tools.liquify.size_option.is_checked);
    assert!(!h.state().tools.liquify.strength_option.is_checked);

    click_checkbox(&mut h, "Strength pressure");
    assert!(h.state().tools.liquify.size_option.is_checked);
    assert!(h.state().tools.liquify.strength_option.is_checked);

    // Advanced Tool Settings checkboxes drive the same ToolState fields.
    let (app2, _) = seeded_liquify_app();
    let mut h2 = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(460.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.brush_editor_panel(ui);
            },
            app2,
        );
    h2.run();
    assert!(!h2.state().tools.liquify.size_option.is_checked);
    click_checkbox(&mut h2, "Size pressure");
    assert!(h2.state().tools.liquify.size_option.is_checked);
}

#[test]
fn editing_area_notice_and_shared_liquify_controls() {
    use crate::brush_editor::{LiquifyItem, ToolSettingId};
    let (mut app, _) = seeded_liquify_app();
    for item in [LiquifyItem::EditingArea, LiquifyItem::AntiAliasing] {
        app.brush_editor
            .exposed
            .set_exposed(ToolSettingId::Liquify(item), true);
    }
    app.tools.liquify.only_refer_to_editing_area = false;

    let notice_label = "No active selection — full layer is used.";
    {
        let mut h = Harness::builder()
            .allow_missing_glyphs()
            .with_accessibility_check(false)
            .with_size(Vec2::new(460.0, 1200.0))
            .with_context_setup(install_runtime)
            .build_ui_state(
                |ui, app: &mut CritaApp| {
                    app.tool_settings_panel(ui);
                },
                app,
            );
        h.run();
        let notices =
            |h: &Harness<'_, CritaApp>| h.query_all(By::new().label(notice_label)).count();
        assert_eq!(notices(&h), 0, "no notice while option is off");

        h.query_all(
            By::new()
                .role(egui::accesskit::Role::CheckBox)
                .label("Only refer to editing area"),
        )
        .next()
        .expect("EditingArea checkbox exposed in Tool Settings")
        .click();
        h.run();
        assert!(h.state().tools.liquify.only_refer_to_editing_area);
        assert_eq!(
            notices(&h),
            1,
            "notice appears when checked without selection"
        );

        h.query_all(
            By::new()
                .role(egui::accesskit::Role::CheckBox)
                .label("Only refer to editing area"),
        )
        .next()
        .expect("EditingArea checkbox still visible")
        .click();
        h.run();
        assert!(!h.state().tools.liquify.only_refer_to_editing_area);
        assert_eq!(notices(&h), 0, "notice disappears when unchecked");

        // Shared controls drive ToolState from Tool Settings.
        h.query_all(
            By::new()
                .role(egui::accesskit::Role::CheckBox)
                .label("Anti-aliasing"),
        )
        .next()
        .expect("AntiAliasing checkbox in Tool Settings")
        .click();
        h.run();
        assert!(!h.state().tools.liquify.anti_aliasing);
    }

    // Advanced Tool Settings uses the same shared control helper and notice.
    let mut app2 = seeded_liquify_app().0;
    app2.tools.liquify.only_refer_to_editing_area = true;
    let mut h2 = Harness::builder()
        .allow_missing_glyphs()
        .with_accessibility_check(false)
        .with_size(Vec2::new(460.0, 1200.0))
        .with_context_setup(install_runtime)
        .build_ui_state(
            |ui, app: &mut CritaApp| {
                app.advanced_liquify_panel(ui);
            },
            app2,
        );
    h2.run();
    assert_eq!(
        h2.query_all(By::new().label(notice_label)).count(),
        1,
        "advanced panel also shows the notice when checked without selection"
    );
    h2.query_all(
        By::new()
            .role(egui::accesskit::Role::CheckBox)
            .label("Anti-aliasing"),
    )
    .next()
    .expect("AntiAliasing checkbox in Advanced Tool Settings")
    .click();
    h2.run();
    assert!(!h2.state().tools.liquify.anti_aliasing);
}
