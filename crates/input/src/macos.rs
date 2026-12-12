//! Monitor local de eventos do AppKit para dados de tablet. O único módulo
//! do workspace que permite `unsafe`: três chamadas à API Objective-C do
//! AppKit que o objc2 não consegue provar sound por conta própria (cada uma
//! com comentário SAFETY). Tudo o que o monitor lê passa pelo mapeamento
//! puro e testado em [`crate::appkit`].
//!
//! Port de photocraft-tablet/src/macos.rs (PhotoCraft — Apache-2.0; o
//! projeto é GPL-3.0-or-later).
//!
//! Um monitor *local* vê só os eventos deste app, na main thread, dentro de
//! `-[NSApplication sendEvent:]` antes de o evento chegar à view do winit,
//! então a amostra está corrente quando a UI trata o evento de ponteiro
//! correspondente. O monitor passa todos os eventos adiante sem alterar.

#![allow(unsafe_code)]

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSEventMask};

use crate::appkit::{RawEvent, State};
use crate::{deliver, Error, TabletSample, Update};

/// Mantém o monitor instalado; ao dropar, remove o monitor. Main-thread
/// only (não é `Send`).
pub struct Monitor {
    token: Retained<AnyObject>,
    _handler: RcBlock<dyn Fn(NonNull<NSEvent>) -> *mut NSEvent>,
}

impl Monitor {
    /// Instala o monitor. `callback` recebe `Some(sample)` em eventos de
    /// caneta e `None` quando um mouse se move; roda na main thread. Chamar
    /// na main thread (antes ou depois de o event loop começar).
    pub fn install(callback: impl Fn(Option<TabletSample>) + 'static) -> Result<Self, Error> {
        if MainThreadMarker::new().is_none() {
            return Err(Error::NotMainThread);
        }
        let state = RefCell::new(State::default());
        let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: o AppKit chama o handler de um monitor local com o
            // evento que está prestes a despachar, um NSEvent válido que ele
            // mantém vivo durante a chamada; só o tomamos emprestado dentro
            // da chamada.
            let e: &NSEvent = unsafe { event.as_ref() };
            let raw = read(e);
            // O handler não pode reentrar a si mesmo (o AppKit o roda
            // sincronamente na main thread), mas try_borrow_mut evita panic
            // mesmo numa chamada reentrante.
            if let Ok(mut st) = state.try_borrow_mut() {
                if let Update::Set(sample) = st.handle(&raw) {
                    deliver(&callback, sample);
                }
            }
            // Passa o evento adiante sem alterar.
            event.as_ptr()
        });
        let mask = NSEventMask(crate::appkit::event_mask());
        // SAFETY: o handler retorna o evento (válido, não-nulo) que recebeu,
        // como a API exige ("o retorno do block deve ser um ponteiro válido
        // ou null"). Mantemos o block vivo em `Monitor`, embora o AppKit o
        // copie.
        let token =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
        let token = token.ok_or_else(|| {
            Error::Platform("addLocalMonitorForEventsMatchingMask retornou nil".into())
        })?;
        Ok(Self {
            token,
            _handler: handler,
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: `token` é exatamente o objeto que
        // `addLocalMonitorForEventsMatchingMask:handler:` retornou, removido
        // uma única vez (aqui). `Monitor` não é Send, então isto roda na
        // main thread.
        unsafe { NSEvent::removeMonitor(&self.token) };
    }
}

/// Lê os campos de tablet de um evento. Todo getter é seguro para qualquer
/// tipo de evento: o AppKit retorna 0 / pontos zerados para campos que o
/// evento não carrega (`subtype` e os campos de proximidade só são lidos
/// para os tipos que os definem — ver [`crate::appkit`]).
fn read(e: &NSEvent) -> RawEvent {
    let kind = e.r#type().0;
    let tabletish = matches!(
        kind,
        crate::appkit::event_type::TABLET_POINT | crate::appkit::event_type::TABLET_PROXIMITY
    );
    let mouse = !tabletish && is_mouse(kind);
    // `subtype` lança exceção para tipos sem subtype; perguntar só a eventos
    // de mouse.
    let subtype = if mouse { e.subtype().0 } else { 0 };
    let proximity = kind == crate::appkit::event_type::TABLET_PROXIMITY
        || (mouse && subtype == crate::appkit::subtype::TABLET_PROXIMITY);
    let point = kind == crate::appkit::event_type::TABLET_POINT
        || (mouse && subtype == crate::appkit::subtype::TABLET_POINT);
    let (pressure, tilt, rotation) = if point {
        let t = e.tilt();
        (e.pressure(), (t.x, t.y), e.rotation())
    } else {
        (0.0, (0.0, 0.0), 0.0)
    };
    let (device, entering) = if proximity {
        (e.pointingDeviceType().0, e.isEnteringProximity())
    } else {
        (0, false)
    };
    RawEvent {
        kind,
        subtype,
        pressure,
        tilt,
        rotation,
        device,
        entering,
    }
}

fn is_mouse(kind: usize) -> bool {
    use crate::appkit::event_type::{
        LEFT_MOUSE_DOWN, LEFT_MOUSE_DRAGGED, LEFT_MOUSE_UP, MOUSE_MOVED, OTHER_MOUSE_DOWN,
        OTHER_MOUSE_DRAGGED, OTHER_MOUSE_UP, RIGHT_MOUSE_DOWN, RIGHT_MOUSE_DRAGGED, RIGHT_MOUSE_UP,
    };
    matches!(
        kind,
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
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventMouseSubtype, CGEventType, CGMouseButton,
    };
    use objc2_foundation::NSPoint;

    #[test]
    fn install_off_the_main_thread_is_an_error() {
        // `cargo test` roda testes em worker threads, nunca na main thread.
        let r = std::thread::spawn(|| Monitor::install(|_| {}).err())
            .join()
            .unwrap();
        assert_eq!(r, Some(Error::NotMainThread));
    }

    /// Um NSEvent real construído de um evento Quartz, como o driver do
    /// tablet os posta.
    fn event(kind: CGEventType, set: impl Fn(&CGEvent)) -> Retained<NSEvent> {
        // Quartz só constrói eventos de mouse; outros tipos começam em
        // branco e recebem o tipo.
        let cg =
            CGEvent::new_mouse_event(None, kind, NSPoint::new(10.0, 10.0), CGMouseButton::Left)
                .or_else(|| {
                    let e = CGEvent::new(None)?;
                    CGEvent::set_type(Some(&e), kind);
                    Some(e)
                })
                .expect("CGEvent");
        set(&cg);
        NSEvent::eventWithCGEvent(&cg).expect("NSEvent")
    }

    fn int(e: &CGEvent, f: CGEventField, v: i64) {
        CGEvent::set_integer_value_field(Some(e), f, v);
    }

    fn dbl(e: &CGEvent, f: CGEventField, v: f64) {
        CGEvent::set_double_value_field(Some(e), f, v);
    }

    /// Eventos de mouse de tablet lidos pelo mesmo caminho dos eventos vivos.
    #[test]
    fn tablet_events_read_through_the_monitor_path() {
        let mut st = State::default();
        let drag = event(CGEventType::LeftMouseDragged, |e| {
            int(
                e,
                CGEventField::MouseEventSubtype,
                i64::from(CGEventMouseSubtype::TabletPoint.0),
            );
            dbl(e, CGEventField::MouseEventPressure, 0.25);
            dbl(e, CGEventField::TabletEventPointPressure, 0.25);
            dbl(e, CGEventField::TabletEventTiltX, 0.5);
            dbl(e, CGEventField::TabletEventTiltY, -0.5);
            dbl(e, CGEventField::TabletEventRotation, 45.0);
        });
        let raw = read(&drag);
        assert_eq!((raw.kind, raw.subtype), (6, 1));
        let Update::Set(Some(s)) = st.handle(&raw) else {
            panic!("{raw:?}")
        };
        assert!((s.pressure - 0.25).abs() < 0.01, "{s:?}"); // Quartz guarda 8 bits de pressão de mouse
        assert!(
            (s.tilt.0 - 0.5).abs() < 0.01 && (s.tilt.1 - 0.5).abs() < 0.01,
            "{s:?}"
        );
        assert!((s.rotation - 45.0f32.to_radians()).abs() < 0.01, "{s:?}");
        assert!(!s.eraser);

        // Ponta de borracha entrando em proximidade, depois uma pressão com ela.
        let prox = event(CGEventType::TabletProximity, |e| {
            int(
                e,
                CGEventField::TabletProximityEventPointerType,
                crate::appkit::device::ERASER as i64,
            );
            int(e, CGEventField::TabletProximityEventEnterProximity, 1);
        });
        let raw = read(&prox);
        assert_eq!((raw.kind, raw.device, raw.entering), (24, 3, true));
        assert!(matches!(
            st.handle(&raw),
            Update::Set(Some(TabletSample { eraser: true, .. }))
        ));

        // Um evento de mouse comum (subtype 0) é mouse, qualquer que seja a
        // pressão.
        let mouse = event(CGEventType::LeftMouseDown, |e| {
            dbl(e, CGEventField::MouseEventPressure, 0.7)
        });
        let raw = read(&mouse);
        assert_eq!((raw.kind, raw.subtype), (1, 0));
        assert_eq!(st.handle(&raw), Update::Set(None));
    }
}
