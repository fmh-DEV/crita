//! Campos de tablet do `NSEvent` do AppKit → [`TabletSample`]s. Puro (sem
//! chamadas AppKit), então é testado em qualquer plataforma; `macos.rs` lê
//! os campos e alimenta aqui.
//!
//! Port de photocraft-tablet/src/appkit.rs (PhotoCraft — Apache-2.0; o
//! projeto é GPL-3.0-or-later). Diferenças conscientes: o tilt fica
//! normalizado -1..1 (o photocraft converte para graus W3C) e a rotação é
//! emitida em radianos (o photocraft emite graus).
//!
//! - Eventos de mouse down/up/dragged/moved cujo `subtype` é
//!   `NSEventSubtypeTabletPoint` vêm de uma caneta: `pressure` (0..1),
//!   `tilt` (-1..1 por eixo) e `rotation` são válidos. Evento de mouse com
//!   outro subtype é mouse ou trackpad: volta para `None`. O button-up da
//!   caneta reporta pressão 0 e MANTÉM a amostra anterior: ele chega à UI no
//!   mesmo frame dos últimos moves do traço, que devem manter a pressão com
//!   que foram desenhados.
//! - Eventos `NSEventTypeTabletPoint` carregam os mesmos campos sem evento
//!   de mouse.
//! - Eventos `NSEventTypeTabletProximity` (e eventos de mouse com o subtype
//!   de proximidade) dizem que uma ferramenta entrou ou saiu de proximidade
//!   e qual (`pointingDeviceType`: pen, eraser, cursor).

use crate::{TabletSample, Update};

/// Valores de `NSEventType` (headers do AppKit; estáveis desde 10.0/10.4).
pub mod event_type {
    pub const LEFT_MOUSE_DOWN: usize = 1;
    pub const LEFT_MOUSE_UP: usize = 2;
    pub const RIGHT_MOUSE_DOWN: usize = 3;
    pub const RIGHT_MOUSE_UP: usize = 4;
    pub const MOUSE_MOVED: usize = 5;
    pub const LEFT_MOUSE_DRAGGED: usize = 6;
    pub const RIGHT_MOUSE_DRAGGED: usize = 7;
    pub const TABLET_POINT: usize = 23;
    pub const TABLET_PROXIMITY: usize = 24;
    pub const OTHER_MOUSE_DOWN: usize = 25;
    pub const OTHER_MOUSE_UP: usize = 26;
    pub const OTHER_MOUSE_DRAGGED: usize = 27;
}

/// Valores de `NSEventSubtype` dos eventos de mouse.
pub mod subtype {
    pub const MOUSE: i16 = 0;
    pub const TABLET_POINT: i16 = 1;
    pub const TABLET_PROXIMITY: i16 = 2;
    pub const TOUCH: i16 = 3;
}

/// Valores de `NSPointingDeviceType`.
pub mod device {
    pub const UNKNOWN: usize = 0;
    pub const PEN: usize = 1;
    pub const CURSOR: usize = 2;
    pub const ERASER: usize = 3;
}

/// Os campos de tablet de um `NSEvent`, lidos como valores simples.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RawEvent {
    /// `NSEventType`.
    pub kind: usize,
    /// `subtype` (só significativo em eventos de mouse).
    pub subtype: i16,
    pub pressure: f32,
    /// `tilt` (x, y), cada um -1..1.
    pub tilt: (f64, f64),
    /// `rotation`, em graus (como o AppKit reporta; convertido para radianos
    /// no mapeamento).
    pub rotation: f32,
    /// `pointingDeviceType` (só eventos de proximidade).
    pub device: usize,
    /// `isEnteringProximity` (só eventos de proximidade).
    pub entering: bool,
}

/// A máscara de tipos de evento que [`State::handle`] mapeia (bits de
/// `NSEventMask` são `1 << type`).
pub fn event_mask() -> u64 {
    use event_type::{
        LEFT_MOUSE_DOWN, LEFT_MOUSE_DRAGGED, LEFT_MOUSE_UP, MOUSE_MOVED, OTHER_MOUSE_DOWN,
        OTHER_MOUSE_DRAGGED, OTHER_MOUSE_UP, RIGHT_MOUSE_DOWN, RIGHT_MOUSE_DRAGGED, RIGHT_MOUSE_UP,
        TABLET_POINT, TABLET_PROXIMITY,
    };
    [
        LEFT_MOUSE_DOWN,
        LEFT_MOUSE_UP,
        RIGHT_MOUSE_DOWN,
        RIGHT_MOUSE_UP,
        MOUSE_MOVED,
        LEFT_MOUSE_DRAGGED,
        RIGHT_MOUSE_DRAGGED,
        TABLET_POINT,
        TABLET_PROXIMITY,
        OTHER_MOUSE_DOWN,
        OTHER_MOUSE_UP,
        OTHER_MOUSE_DRAGGED,
    ]
    .iter()
    .fold(0u64, |m, t| m | 1u64.checked_shl(*t as u32).unwrap_or(0))
}

/// Estado da caneta entre eventos: qual ponta está em proximidade.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    /// A ferramenta em proximidade é a ponta de borracha.
    pub eraser: bool,
}

impl State {
    /// Mapeia um evento.
    pub fn handle(&mut self, e: &RawEvent) -> Update {
        use event_type::{
            LEFT_MOUSE_DOWN, LEFT_MOUSE_DRAGGED, LEFT_MOUSE_UP, MOUSE_MOVED, OTHER_MOUSE_DOWN,
            OTHER_MOUSE_DRAGGED, OTHER_MOUSE_UP, RIGHT_MOUSE_DOWN, RIGHT_MOUSE_DRAGGED,
            RIGHT_MOUSE_UP, TABLET_POINT, TABLET_PROXIMITY,
        };
        let mouse = matches!(
            e.kind,
            LEFT_MOUSE_DOWN
                | LEFT_MOUSE_UP
                | RIGHT_MOUSE_DOWN
                | RIGHT_MOUSE_UP
                | MOUSE_MOVED
                | LEFT_MOUSE_DRAGGED
                | RIGHT_MOUSE_DRAGGED
                | OTHER_MOUSE_DOWN
                | OTHER_MOUSE_UP
                | OTHER_MOUSE_DRAGGED
        );
        if e.kind == TABLET_PROXIMITY || (mouse && e.subtype == subtype::TABLET_PROXIMITY) {
            return self.proximity(e);
        }
        if e.kind == TABLET_POINT || (mouse && e.subtype == subtype::TABLET_POINT) {
            // Levantar a ponta reporta pressão 0 (o próximo hover move diz o
            // mesmo).
            if matches!(e.kind, LEFT_MOUSE_UP | RIGHT_MOUSE_UP | OTHER_MOUSE_UP) {
                return Update::Keep;
            }
            return Update::Set(Some(self.sample(e)));
        }
        if mouse {
            Update::Set(None)
        } else {
            Update::Keep
        }
    }

    fn proximity(&mut self, e: &RawEvent) -> Update {
        if !e.entering {
            self.eraser = false;
            return Update::Set(None);
        }
        // Um puck (cursor) é mouse para fins de pintura.
        if e.device == device::CURSOR {
            self.eraser = false;
            return Update::Set(None);
        }
        self.eraser = e.device == device::ERASER;
        // Hover: ainda sem pressão, mas a ponta em uso já é conhecida (a
        // troca para a borracha acontece agora).
        Update::Set(Some(TabletSample {
            pressure: 0.0,
            tilt: (0.0, 0.0),
            rotation: 0.0,
            eraser: self.eraser,
        }))
    }

    fn sample(&self, e: &RawEvent) -> TabletSample {
        let tilt = |v: f64| {
            if v.is_finite() {
                v.clamp(-1.0, 1.0) as f32
            } else {
                0.0
            }
        };
        TabletSample {
            pressure: e.pressure,
            tilt: (
                tilt(e.tilt.0),
                // +y do AppKit aponta para longe do usuário; na convenção
                // GIMP/W3C o +y aponta para o usuário.
                -tilt(e.tilt.1),
            ),
            rotation: e.rotation.to_radians(),
            eraser: self.eraser,
        }
        .sanitized()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pen(kind: usize, pressure: f32, tilt: (f64, f64), rotation: f32) -> RawEvent {
        RawEvent {
            kind,
            subtype: subtype::TABLET_POINT,
            pressure,
            tilt,
            rotation,
            ..Default::default()
        }
    }

    fn set(u: Update) -> Option<TabletSample> {
        match u {
            Update::Set(s) => s,
            Update::Keep => panic!("expected Set, got Keep"),
        }
    }

    #[test]
    fn tablet_mouse_events_carry_pressure_tilt_and_rotation() {
        let mut st = State::default();
        let s = set(st.handle(&pen(
            event_type::LEFT_MOUSE_DRAGGED,
            0.5,
            (0.5, -0.25),
            30.0,
        )))
        .unwrap();
        assert_eq!(
            s,
            TabletSample {
                pressure: 0.5,
                tilt: (0.5, 0.25),
                rotation: 30.0f32.to_radians(),
                eraser: false,
            }
        );
        let s = set(st.handle(&pen(event_type::TABLET_POINT, 0.8, (-1.0, 1.0), 0.0))).unwrap();
        assert_eq!((s.pressure, s.tilt), (0.8, (-1.0, -1.0)));
    }

    /// A UI pinta os moves de um frame com a amostra corrente quando roda,
    /// depois de o AppKit despachar todos os eventos do frame: o pressure 0
    /// de um lift não pode afinar os últimos moves do traço.
    #[test]
    fn lifting_the_pen_keeps_the_strokes_pressure() {
        let mut st = State::default();
        assert!(
            set(st.handle(&pen(event_type::LEFT_MOUSE_DRAGGED, 0.7, (0.0, 0.0), 0.0))).is_some()
        );
        for kind in [
            event_type::LEFT_MOUSE_UP,
            event_type::RIGHT_MOUSE_UP,
            event_type::OTHER_MOUSE_UP,
        ] {
            assert_eq!(
                st.handle(&pen(kind, 0.0, (0.0, 0.0), 0.0)),
                Update::Keep,
                "tipo {kind}"
            );
        }
        // Hover depois reporta a caneta sem pressão.
        let s = set(st.handle(&pen(event_type::MOUSE_MOVED, 0.0, (0.0, 0.0), 0.0))).unwrap();
        assert_eq!(s.pressure, 0.0);
        // O button-up de um mouse continua sendo mouse.
        let e = RawEvent {
            kind: event_type::LEFT_MOUSE_UP,
            subtype: subtype::MOUSE,
            ..Default::default()
        };
        assert_eq!(st.handle(&e), Update::Set(None));
    }

    #[test]
    fn mouse_events_are_full_pressure_mice() {
        let mut st = State::default();
        for sub in [subtype::MOUSE, subtype::TOUCH, 99] {
            let e = RawEvent {
                kind: event_type::LEFT_MOUSE_DOWN,
                subtype: sub,
                pressure: 1.0,
                ..Default::default()
            };
            assert_eq!(st.handle(&e), Update::Set(None), "subtype {sub}");
        }
        // Tipos não relacionados (teclas, scroll, trackpad de pressão) não
        // tocam a amostra.
        for kind in [0, 10, 22, 29, 34, usize::MAX] {
            assert_eq!(
                st.handle(&RawEvent {
                    kind,
                    ..Default::default()
                }),
                Update::Keep,
                "tipo {kind}"
            );
        }
    }

    #[test]
    fn proximity_tracks_the_eraser_end() {
        let mut st = State::default();
        let prox = |device, entering| RawEvent {
            kind: event_type::TABLET_PROXIMITY,
            device,
            entering,
            ..Default::default()
        };
        let s = set(st.handle(&prox(device::ERASER, true))).unwrap();
        assert!(s.eraser && s.pressure == 0.0);
        assert!(
            set(st.handle(&pen(event_type::LEFT_MOUSE_DOWN, 0.4, (0.0, 0.0), 0.0)))
                .unwrap()
                .eraser
        );
        assert_eq!(st.handle(&prox(device::ERASER, false)), Update::Set(None));
        assert!(!st.eraser);
        assert!(!set(st.handle(&prox(device::PEN, true))).unwrap().eraser);
        assert!(
            !set(st.handle(&pen(event_type::LEFT_MOUSE_DRAGGED, 0.4, (0.0, 0.0), 0.0)))
                .unwrap()
                .eraser
        );
        // Um puck é mouse; dispositivos desconhecidos pintam como ponta.
        assert_eq!(st.handle(&prox(device::CURSOR, true)), Update::Set(None));
        assert!(!set(st.handle(&prox(device::UNKNOWN, true))).unwrap().eraser);
        // Proximidade como subtype de evento de mouse funciona igual.
        let e = RawEvent {
            kind: event_type::MOUSE_MOVED,
            subtype: subtype::TABLET_PROXIMITY,
            device: device::ERASER,
            entering: true,
            ..Default::default()
        };
        assert!(set(st.handle(&e)).unwrap().eraser);
    }

    #[test]
    fn malformed_values_are_clamped_not_trusted() {
        let mut st = State::default();
        let s = set(st.handle(&pen(
            event_type::LEFT_MOUSE_DRAGGED,
            f32::NAN,
            (f64::NAN, f64::INFINITY),
            f32::NAN,
        )))
        .unwrap();
        assert_eq!(
            s,
            TabletSample {
                pressure: 1.0,
                tilt: (0.0, 0.0),
                rotation: 0.0,
                eraser: false
            }
        );
        let s = set(st.handle(&pen(
            event_type::LEFT_MOUSE_DRAGGED,
            4.0,
            (7.0, -9.0),
            -30.0,
        )))
        .unwrap();
        assert_eq!(s.pressure, 1.0);
        assert_eq!(s.tilt, (1.0, 1.0));
        assert!((s.rotation - 330.0f32.to_radians()).abs() < 1e-6);
        let s = set(st.handle(&pen(
            event_type::LEFT_MOUSE_DRAGGED,
            -1.0,
            (f64::MAX, f64::MIN),
            f32::MAX,
        )))
        .unwrap();
        assert!(
            s.pressure == 0.0
                && s.tilt == (1.0, 1.0)
                && (0.0..std::f32::consts::TAU).contains(&s.rotation)
        );
    }

    #[test]
    fn mask_covers_the_mapped_types() {
        let m = event_mask();
        for t in [1, 2, 3, 4, 5, 6, 7, 23, 24, 25, 26, 27] {
            assert!(m & (1 << t) != 0, "{t}");
        }
        assert_eq!(m & (1 << 10), 0, "key down não é monitorado");
    }
}
