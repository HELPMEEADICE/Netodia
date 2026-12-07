//! Has the window painted lately?
//!
//! The strip's Timer fires off the event loop, so it keeps ticking for a window the
//! compositor has stopped showing. A tray hide and our own minimize button both drop
//! [`tray_bridge`](crate::ui::shell::tray_bridge)'s visibility shadow, but an OS-driven
//! minimize only sometimes does and Wayland never tells a client it was minimized at all.
//! Frames cover the rest: a window nobody is showing gets no frame callbacks, which
//! catches a Wayland minimize and, for free, a fully covered window.
//!
//! An inference rather than a fact, so it gates only the expensive half and never stops
//! the Timer. The tick can see frames come back with no event to wait for. The tick drives
//! redraws by dirtying a property, so the count means nothing across a span where the tick
//! wasn't running. See [`FRAME_STALL_TICKS`](super::FRAME_STALL_TICKS).

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use i_slint_renderer_femtovg::FrameCounter;
use slint::{RenderingState, Window};

use netodia_core::error::describe;

/// One window's frame signal, initialized when the visualizer first mounts. Hiding the
/// window suspends the graphics context while retaining the renderer and its counter.
#[derive(Default)]
pub(super) struct FramePulse {
    counter: OnceCell<Option<Counter>>,
}

enum Counter {
    FemtoVg(FrameCounter),
    RenderingNotifier(Rc<Cell<u64>>),
}

impl FramePulse {
    pub(super) fn start(&self, window: &Window) {
        self.counter.get_or_init(|| {
            if let Some(counter) = i_slint_renderer_femtovg::frame_counter(window) {
                return Some(Counter::FemtoVg(counter));
            }

            let counter = Rc::new(Cell::<u64>::new(0));
            let callback_counter = counter.clone();
            match window.set_rendering_notifier(move |state, _| {
                if matches!(state, RenderingState::BeforeRendering) {
                    callback_counter.set(callback_counter.get().wrapping_add(1));
                }
            }) {
                Ok(()) => Some(Counter::RenderingNotifier(counter)),
                Err(e) => {
                    log::warn!(
                        "visualizer: no frame notifier ({}) — falling back to the shadow",
                        describe(&e)
                    );
                    None
                }
            }
        });
    }

    /// `None` leaves painting unknown, so the caller can assume the window is being painted.
    pub(super) fn frames(&self) -> Option<u64> {
        match self.counter.get()?.as_ref()? {
            Counter::FemtoVg(counter) => Some(counter.get()),
            Counter::RenderingNotifier(counter) => Some(counter.get()),
        }
    }
}
