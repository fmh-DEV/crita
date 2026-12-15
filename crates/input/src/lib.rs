//! Camada de normalização do input de caneta: pressão, tilt, rotação e qual
//! ponta está em uso (caneta ou borracha) — ADR-0003, item 4.
//!
//! Os leitores nativos que a camada de janelas (winit) não entrega agora vêm
//! do `craft-tablet` (`craft::tablet`): AppKit no macOS, XInput2/Xwayland no
//! Linux, `zwp_tablet_v2` no Wayland nativo e Windows Ink/WinTab no Windows.
//! Este crate fica 100% puro e sem dependências de plataforma: só define a
//! amostra normalizada [`TabletSample`] e o helper puro
//! [`TabletSample::from_radians`] que converte o `craft::tablet::Sample` cru
//! para as convenções do workspace. Assim `crita-input` permanece livre de
//! `egui`/GUI (golden rule 1).
//!
//! Proveniência: o modelo de mapeamento vem de photocraft-tablet (PhotoCraft,
//! github.com/storytold/photocraft — Apache-2.0; o projeto é
//! GPL-3.0-or-later, reuso compatível; golden rule 5).
//!
//! Convenções: as do `PenSample` do core (ADR-0003, item 4) — tilt
//! normalizado -1..1 por eixo (GIMP: +x para a direita, +y na direção do
//! usuário; a conversão para graus W3C/-60..60° do .kpp/Krita acontece nos
//! sensores do brush engine), rotação em radianos 0..2π, mouse = pressão 1.0.

/// Uma leitura da caneta (equivalente ao `Sample` do photocraft-tablet, nas
/// convenções do `PenSample` do core).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabletSample {
    /// Pressão da ponta (ou borracha) 0..1; 0 em hover.
    pub pressure: f32,
    /// Tilt normalizado -1..1 por eixo (convenção GIMP: +x para a direita,
    /// +y na direção do usuário).
    pub tilt: (f32, f32),
    /// Rotação da caneta em torno do próprio eixo, em radianos 0..2π
    /// (horário).
    pub rotation: f32,
    /// A ponta de borracha está em uso.
    pub eraser: bool,
}

impl Default for TabletSample {
    /// Mouse/trackpad: pressão total, sem tilt nem rotação (ADR-0003).
    fn default() -> Self {
        TabletSample {
            pressure: 1.0,
            tilt: (0.0, 0.0),
            rotation: 0.0,
            eraser: false,
        }
    }
}

impl TabletSample {
    /// Builds the normalized sample from a platform reader's raw values, using    /// the W3C/craft radian conventions: `tilt_rad` is tilt toward +x/+y in
    /// radians (a pen reports at most ±60°), and `rotation_rad` is barrel
    /// rotation in radians in `−π..π`. Converts tilt to the GIMP/Krita `-1..=1`
    /// per-axis convention (`deg / 60`, clamped) and wraps rotation into
    /// `0..2π`. All axes go through [`TabletSample::sanitized`], so non-finite
    /// inputs fall back to the documented defaults (pressure NaN reads as a full
    /// mouse press, tilt/rotation NaN as 0).
    ///
    /// This is the bridge from `craft::tablet::Sample` (craft-tablet) to the
    /// workspace's normalized [`TabletSample`]; it lives here, pure and free of
    /// `craft`/`egui`, so `crita-input` stays GUI-free (golden rule 1).
    pub fn from_radians(
        pressure: f32,
        tilt_rad: [f32; 2],
        rotation_rad: f32,
        eraser: bool,
    ) -> Self {
        // A pen tilts at most ±60°; map ±60° to ±1 (clamped beyond it). A
        // non-finite tilt reads as 0, like the other axes.
        let per_axis = |rad: f32| {
            if rad.is_finite() {
                (rad.to_degrees() / 60.0).clamp(-1.0, 1.0)
            } else {
                0.0
            }
        };
        // `sanitized` wraps rotation (a reader's −π..π becomes 0..2π) and
        // replaces non-finite values with the documented defaults.
        TabletSample {
            pressure,
            tilt: (per_axis(tilt_rad[0]), per_axis(tilt_rad[1])),
            rotation: rotation_rad,
            eraser,
        }
        .sanitized()
    }

    /// Clamp nos intervalos documentados e substitui valores não-finitos
    /// (pressão NaN lê como pressão total, como um mouse; tilt/rotação NaN
    /// como 0).
    pub fn sanitized(self) -> Self {
        let f = |v: f32, lo: f32, hi: f32, d: f32| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let rotation = if self.rotation.is_finite() {
            self.rotation.rem_euclid(std::f32::consts::TAU)
        } else {
            0.0
        };
        TabletSample {
            pressure: f(self.pressure, 0.0, 1.0, 1.0),
            tilt: (
                f(self.tilt.0, -1.0, 1.0, 0.0),
                f(self.tilt.1, -1.0, 1.0, 0.0),
            ),
            // rem_euclid pode arredondar para exatamente 2π com entradas
            // negativas minúsculas
            rotation: if rotation >= std::f32::consts::TAU {
                0.0
            } else {
                rotation
            },
            eraser: self.eraser,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_clamps_and_replaces_non_finite() {
        let s = TabletSample {
            pressure: 1.7,
            tilt: (-2.0, f32::NAN),
            rotation: -1.0,
            eraser: true,
        }
        .sanitized();
        let tau = std::f32::consts::TAU;
        assert_eq!(
            s,
            TabletSample {
                pressure: 1.0,
                tilt: (-1.0, 0.0),
                rotation: tau - 1.0,
                eraser: true
            }
        );
        let s = TabletSample {
            pressure: f32::NAN,
            tilt: (f32::INFINITY, f32::NEG_INFINITY),
            rotation: f32::INFINITY,
            eraser: false,
        }
        .sanitized();
        assert_eq!(s, TabletSample::default());
        let s = TabletSample {
            pressure: -0.5,
            rotation: -1e-9,
            ..Default::default()
        }
        .sanitized();
        assert_eq!((s.pressure, s.rotation), (0.0, 0.0));
        assert!(
            (TabletSample {
                rotation: 2.5 * tau,
                ..Default::default()
            }
            .sanitized()
            .rotation
                - 0.5 * tau)
                .abs()
                < 1e-5
        );
    }

    #[test]
    fn from_radians_converts_tilt_and_wraps_rotation() {
        use std::f32::consts::{PI, TAU};
        let deg60 = 60.0_f32.to_radians();
        // ±60° maps exactly onto the GIMP ±1 convention; tilt beyond clamps.
        let s = TabletSample::from_radians(0.5, [deg60, -deg60], 0.0, false);
        assert!(
            (s.tilt.0 - 1.0).abs() < 1e-5,
            "tilt +60° -> +1: {}",
            s.tilt.0
        );
        assert!(
            (s.tilt.1 + 1.0).abs() < 1e-5,
            "tilt -60° -> -1: {}",
            s.tilt.1
        );
        assert_eq!(s.pressure, 0.5);
        assert!(!s.eraser);
        // A smaller tilt scales linearly (30° -> 0.5).
        let s = TabletSample::from_radians(1.0, [30.0_f32.to_radians(), 0.0], 0.0, true);
        assert!((s.tilt.0 - 0.5).abs() < 1e-5);
        assert!(s.eraser);
        // Tilts past the pen's range clamp to ±1, never beyond.
        let s = TabletSample::from_radians(1.0, [2.0, -2.0], 0.0, false);
        assert_eq!((s.tilt.0, s.tilt.1), (1.0, -1.0));
        // Rotation −π..π wraps into 0..2π (clockwise).
        let s = TabletSample::from_radians(1.0, [0.0, 0.0], -PI / 2.0, false);
        assert!(
            (s.rotation - (TAU - PI / 2.0)).abs() < 1e-5,
            "{}",
            s.rotation
        );
        let s = TabletSample::from_radians(1.0, [0.0, 0.0], PI / 3.0, false);
        assert!((s.rotation - PI / 3.0).abs() < 1e-5, "positive unchanged");
        let s = TabletSample::from_radians(1.0, [0.0, 0.0], -PI, false);
        assert!((s.rotation - PI).abs() < 1e-5, "−π reads as π");
    }

    #[test]
    fn from_radians_is_non_finite_safe() {
        // NaN pressure reads as a full mouse press; NaN tilt/rotation as 0 —
        // the same defaults `sanitized` documents (a 0-axis pen reports 0).
        let s = TabletSample::from_radians(
            f32::NAN,
            [f32::NAN, f32::INFINITY],
            f32::NEG_INFINITY,
            false,
        );
        assert_eq!(s, TabletSample::default());
        // Out-of-range pressure clamps to 0..=1.
        let s = TabletSample::from_radians(1.9, [0.0, 0.0], 0.0, false);
        assert_eq!(s.pressure, 1.0);
        let s = TabletSample::from_radians(-0.3, [0.0, 0.0], 0.0, false);
        assert_eq!(s.pressure, 0.0);
    }
}
