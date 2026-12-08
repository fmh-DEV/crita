//! Color panel composed from craft's primitives (ADR-0009), mirroring
//! Pigment.O's Picker: foreground/background wells, a persistent
//! hue-ring + saturation/brightness triangle (`ColorWheel`), the channel
//! rows of the chosen model with gradient tracks (`ChannelRow`), and a
//! swatch palette with a recent row.
//!
//! Everything is a craft widget; this module only arranges them and maps
//! their edit events onto one working colour (`Srgba`, sRGB 0..1). It does
//! not draw color itself and does not use the monolithic `ColorPanel`
//! (whose built-in cube/ramp does not match Pigment.O's layout).

use craft::color_ui::ui::{ChannelRow, ChannelRule, ChannelUnit, ColorWheel, PairWell, SwatchPair, SwatchPalette};
use craft::color_ui::CmykModel;
use craft::theme::{ColorModel as _, HsbModel, LabModel, ModelValues, RgbModel, Srgba};
use craft::ui::contract::{Bind, Show as _};
use craft::ui::runtime::env::Label;
use eframe::egui;

/// The slider model shown under the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Rows {
    #[default]
    Rgb,
    Hsb,
    Cmyk,
    Lab,
}

/// State the color panel keeps across frames.
pub struct ColorPanelCtx {
    pub rows: Rows,
    /// HSB values driving the wheel; hue survives a drag through grey.
    wheel: ModelValues,
    /// The colour the wheel last produced, to detect external changes.
    wheel_echo: Srgba,
    /// Which foreground/background well is active.
    active_well: craft::color_ui::ui::Well,
    /// Background well colour.
    background: Srgba,
}

impl Default for ColorPanelCtx {
    fn default() -> Self {
        let echo = Srgba::rgb(0.078, 0.078, 0.102);
        Self {
            rows: Rows::Rgb,
            wheel: HsbModel.from_srgb(echo),
            wheel_echo: echo,
            active_well: craft::color_ui::ui::Well::Primary,
            background: Srgba::rgb(1.0, 1.0, 1.0),
        }
    }
}

impl ColorPanelCtx {
    /// Which well the wheel/rows/palette edit: foreground (Primary) or
    /// background (Secondary). Clicking a well in the pair switches it.
    pub fn active_is_background(&self) -> bool {
        matches!(self.active_well, craft::color_ui::ui::Well::Secondary)
    }

    /// Select the active well programmatically (used by tests and shortcuts).
    pub fn set_active_background(&mut self, on: bool) {
        self.active_well = if on {
            craft::color_ui::ui::Well::Secondary
        } else {
            craft::color_ui::ui::Well::Primary
        };
    }

    /// Current background colour (for the brush's Mix/Gradient source).
    pub fn background(&self) -> Srgba {
        self.background
    }

    /// Sets the background colour (kept in sync with the well).
    pub fn set_background(&mut self, c: Srgba) {
        self.background = c;
    }

    /// Swaps foreground (passed by the caller) and background.
    pub fn swap_with(&mut self, color: &mut Srgba) {
        std::mem::swap(color, &mut self.background);
        self.wheel = HsbModel.from_srgb(*color);
        self.wheel_echo = *color;
    }

    /// Draws the panel. Edits target the ACTIVE well (foreground by default,
    /// or background after clicking its swatch). Returns nothing; the
    /// eyedropper is a tool, resolved by the app.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        color: &mut Srgba,
        palette: &[(Label, Srgba)],
        recent: &[Srgba],
    ) {
        // Foreground/background wells (Photoshop-style pair with swap).
        let wells = [
            PairWell::new("foreground", *color),
            PairWell::new("background", self.background),
        ];
        let out = SwatchPair::new("wells", wells, Bind::bound(&mut self.active_well))
            .popover(false)
            .frame_active(true)
            .swap_button("swap")
            .default_button("default")
            .show(ui);
        if out.swap {
            std::mem::swap(color, &mut self.background);
            self.wheel = HsbModel.from_srgb(*color);
            self.wheel_echo = *color;
        }
        if out.defaults {
            *color = Srgba::rgb(0.0, 0.0, 0.0);
            self.background = Srgba::rgb(1.0, 1.0, 1.0);
            self.wheel = HsbModel.from_srgb(*color);
            self.wheel_echo = *color;
        }
        ui.add_space(4.0);

        // The slot the wheel/rows/palette edit. Read the active colour into a
        // local, edit it, then write it back to the correct slot — so editing
        // the background never overwrites the foreground (and vice versa).
        let mut active = if self.active_is_background() { self.background } else { *color };
        if active != self.wheel_echo {
            self.wheel = HsbModel.from_srgb(active);
        }

        ColorWheel::new("color wheel", Bind::bound(&mut self.wheel)).show(ui);
        let wheel_rgb = HsbModel.to_srgb(&self.wheel.values);
        if wheel_rgb != self.wheel_echo {
            active = wheel_rgb;
            self.wheel_echo = wheel_rgb;
        }
        ui.add_space(4.0);

        // Model selector + channel rows with gradient tracks.
        ui.horizontal_wrapped(|ui| {
            for (rows, label) in [
                (Rows::Rgb, "RGB"),
                (Rows::Hsb, "HSB"),
                (Rows::Cmyk, "CMYK"),
                (Rows::Lab, "Lab"),
            ] {
                ui.selectable_value(&mut self.rows, rows, label);
            }
        });
        self.show_rows(ui, &mut active);
        ui.add_space(6.0);

        let _ = SwatchPalette::new("palette", Bind::bound(&mut active), palette)
            .recent("recent", recent)
            .show(ui);

        // Write the edited colour back to the active slot.
        if self.active_is_background() {
            self.background = active;
        } else {
            *color = active;
        }
    }

    fn show_rows(&self, ui: &mut egui::Ui, color: &mut Srgba) {
        let cmyk = CmykModel::new(craft::cms::convert::CmykConverter::coated().clone());
        let model: &dyn craft::theme::ColorModel = match self.rows {
            Rows::Rgb => &RgbModel,
            Rows::Hsb => &HsbModel,
            Rows::Cmyk => &cmyk,
            Rows::Lab => &LabModel,
        };
        let mut vals = model.from_srgb(*color).values;
        let mut changed = false;
        for (i, ch) in model.channels().iter().enumerate() {
            let track = model.track(i, &ModelValues::new(model.id(), &vals));
            let mut v = f64::from(vals[i]);
            let out = ChannelRow::new(ch.name, Bind::bound(&mut v), ChannelRule::of(ch))
                .short(ch.label)
                .unit(ChannelUnit::of(ch.unit))
                .track(track)
                .show(ui);
            if let Some(edit) = out {
                if let Some(nv) = edit.events.value() {
                    vals[i] = *nv as f32;
                    changed = true;
                }
            }
        }
        if changed {
            *color = model.to_srgb(&vals);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_well_toggles_and_defaults_to_foreground() {
        let mut ctx = ColorPanelCtx::default();
        assert!(!ctx.active_is_background(), "começa em foreground");
        ctx.set_active_background(true);
        assert!(ctx.active_is_background());
        ctx.set_active_background(false);
        assert!(!ctx.active_is_background());
    }

    #[test]
    fn background_is_independent_of_foreground() {
        let mut ctx = ColorPanelCtx::default();
        let mut fg = Srgba::rgb(0.2, 0.4, 0.6);
        let bg = Srgba::rgb(0.9, 0.8, 0.1);
        ctx.set_background(bg);
        // The foreground value is untouched by setting the background.
        assert_eq!(fg, Srgba::rgb(0.2, 0.4, 0.6));
        assert_eq!(ctx.background(), bg);
        // Editing the foreground does not change the background either.
        fg = Srgba::rgb(0.0, 0.0, 0.0);
        assert_eq!(ctx.background(), bg);
    }

    #[test]
    fn swap_exchanges_fore_and_background() {
        let mut ctx = ColorPanelCtx::default();
        let mut fg = Srgba::rgb(0.1, 0.2, 0.3);
        let bg = Srgba::rgb(0.7, 0.8, 0.9);
        ctx.set_background(bg);
        ctx.swap_with(&mut fg);
        assert_eq!(fg, bg, "foreground recebe o antigo background");
        assert_eq!(ctx.background(), Srgba::rgb(0.1, 0.2, 0.3), "background recebe o antigo foreground");
        // Swap de volta restaura.
        ctx.swap_with(&mut fg);
        assert_eq!(fg, Srgba::rgb(0.1, 0.2, 0.3));
        assert_eq!(ctx.background(), bg);
    }
}
