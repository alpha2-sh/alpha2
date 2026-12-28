//! The timer that follows a renderer's running submissions.

use std::cell::Cell;
use std::rc::Rc;

const TICK_MS: f64 = 50.0;

pub(crate) struct SubmissionTicks {
    watch: alpha2_render::SubmissionWatch,
    running: Cell<bool>,
}

impl SubmissionTicks {
    pub(crate) fn new(renderer: &alpha2_render::Renderer) -> Rc<Self> {
        Rc::new(Self {
            watch: renderer.submission_watch(),
            running: Cell::new(false),
        })
    }

    pub(crate) fn follow(self: &Rc<Self>) {
        if self.running.replace(true) {
            return;
        }
        let ticks = Rc::downgrade(self);
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                let since = web_time::Instant::now();
                let timer = crate::interop::sleep_ms(TICK_MS);
                let fired = wasm_bindgen_futures::JsFuture::from(timer).await;
                let Some(ticks) = ticks.upgrade() else {
                    return;
                };
                if fired.is_err() || !ticks.watch.check(since) {
                    ticks.running.set(false);
                    return;
                }
            }
        });
    }
}
