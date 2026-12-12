//! Input de caneta que a camada de janelas (winit) descarta: pressão, tilt,
//! rotação e qual ponta está em uso (caneta ou borracha) — ADR-0003, item 3.
//!
//! Port de photocraft-tablet (PhotoCraft, github.com/storytold/photocraft —
//! Apache-2.0; o projeto é GPL-3.0-or-later, reuso compatível; proveniência
//! mantida, golden rule 5). Modelo: um monitor local do AppKit (macOS) lê os
//! campos de tablet de cada NSEvent antes de o winit despachá-lo, então todo
//! evento de ponteiro que a UI trata já tem sua amostra de caneta corrente.
//! Backends Linux X11 (x11rb) e Windows (WM_POINTER/WinTab) ficam para
//! depois (ADR-0003). unsafe isolado em `macos.rs`, comentários SAFETY.
//!
//! A cola de plataforma só lê valores crus e entrega ao mapeamento puro em
//! [`appkit`], que normaliza, faz clamp e rastreia o estado da caneta.
//!
//! Convenções: as do `PenSample` do core (ADR-0003, item 4) — tilt
//! normalizado -1..1 por eixo (GIMP; o photocraft converte para graus W3C,
//! aqui a conversão para o domínio .kpp/Krita -60..60° acontece nos
//! sensores do brush engine), rotação em radianos 0..2π, mouse = pressão 1.0.
//!
//! Uma amostra é reportada por callback: `Some(sample)` enquanto a caneta
//! está em uso (hover ou tocando), `None` quando o ponteiro volta a ser
//! mouse.

pub mod appkit;

#[cfg(target_os = "macos")]
pub mod macos;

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

/// O que um evento cru de plataforma significa para a amostra corrente.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Update {
    /// Nada a reportar (evento que este módulo não mapeia).
    Keep,
    /// A nova amostra: `Some` para caneta, `None` para mouse.
    Set(Option<TabletSample>),
}

/// Por que o input de tablet não pôde ser iniciado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Deve ser chamado na main thread (AppKit).
    NotMainThread,
    /// A plataforma ou o display server não oferece o necessário.
    Unsupported(String),
    /// A chamada de plataforma falhou.
    Platform(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotMainThread => write!(f, "input de tablet deve ser iniciado na main thread"),
            Error::Unsupported(why) => write!(f, "input de tablet não suportado: {why}"),
            Error::Platform(why) => write!(f, "input de tablet falhou: {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// Sanitiza a amostra e roda o callback do usuário sem deixar um panic
/// atravessar o event loop da plataforma (um unwind por um bloco
/// Objective-C ou thread destacada abortaria ou pararia o input
/// silenciosamente).
pub fn deliver(callback: &dyn Fn(Option<TabletSample>), sample: Option<TabletSample>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        callback(sample.map(TabletSample::sanitized))
    }));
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
    fn deliver_contains_a_panicking_callback() {
        let seen = std::cell::Cell::new(None);
        deliver(
            &|s| seen.set(s),
            Some(TabletSample {
                pressure: 3.0,
                ..Default::default()
            }),
        );
        assert_eq!(
            seen.get().map(|s| s.pressure),
            Some(1.0),
            "sanitizado na saída"
        );
        deliver(&|_| panic!("boom"), None);
    }
}
