//! Work that waits for a session or a clock, away from the UI.
//!
//! A native build gives each piece of work a thread, so it may also block on a
//! device in this process. A browser build polls it between the page's events,
//! so there it may only await. Work that has started runs to its end in both.
//! Dropping its [`Task`] discards the answer.
use crate::Desk;
use rxui::{Cx, Task, TaskResult};
use std::future::Future;
use web_time::Duration;

/// Waits for one answer. `done` receives it on the UI thread.
pub fn request<T: Send + 'static>(
    cx: &mut Cx<'_, Desk>,
    work: impl Future<Output = T> + Send + 'static,
    done: impl FnOnce(&mut Desk, TaskResult<T>, &mut Cx<'_, Desk>) + 'static,
) -> Task {
    let done = move |app: &mut Desk, result, cx: &mut Cx<'_, Desk>| {
        done(app, result, cx);
        cx.notify();
    };
    #[cfg(not(target_family = "wasm"))]
    return cx.spawn_blocking(move || verlet_client::wait(work), done);
    #[cfg(target_family = "wasm")]
    {
        let (answer, reply) = tokio::sync::oneshot::channel();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = answer.send(work.await);
        });
        cx.spawn(
            async move { reply.await.expect("the page drops no running work") },
            done,
        )
    }
}

/// A loop that runs beside the UI.
#[cfg(not(target_family = "wasm"))]
pub struct Worker<T>(std::thread::JoinHandle<T>);

#[cfg(not(target_family = "wasm"))]
impl<T: Send + 'static> Worker<T> {
    pub fn start(
        name: &str,
        work: impl Future<Output = T> + Send + 'static,
    ) -> Result<Self, String> {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || verlet_client::wait(work))
            .map(Self)
            .map_err(|e| e.to_string())
    }

    pub fn finished(&self) -> bool {
        self.0.is_finished()
    }

    /// Waits for the end. `None` if the work panicked.
    pub fn join(self) -> Option<T> {
        self.0.join().ok()
    }
}

/// A loop that runs beside the UI.
#[cfg(target_family = "wasm")]
pub struct Worker<T>(std::sync::Arc<std::sync::Mutex<Option<T>>>);

#[cfg(target_family = "wasm")]
impl<T: Send + 'static> Worker<T> {
    pub fn start(_name: &str, work: impl Future<Output = T> + 'static) -> Result<Self, String> {
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot = std::sync::Arc::clone(&result);
        wasm_bindgen_futures::spawn_local(async move {
            let value = work.await;
            *slot.lock().unwrap() = Some(value);
        });
        Ok(Self(result))
    }

    pub fn finished(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    /// Takes the result. A page cannot wait, so `None` before the end.
    pub fn join(self) -> Option<T> {
        self.0.lock().unwrap().take()
    }
}

/// Pauses a [`Worker`]. A native worker has its thread to itself.
pub async fn sleep(time: Duration) {
    #[cfg(not(target_family = "wasm"))]
    std::thread::sleep(time);
    #[cfg(target_family = "wasm")]
    {
        use wasm_bindgen::prelude::*;
        #[wasm_bindgen(
            inline_js = "export function pause(ms) { return new Promise(resolve => setTimeout(resolve, ms)) }"
        )]
        extern "C" {
            fn pause(ms: f64) -> js_sys::Promise;
        }
        let (send, recv) = tokio::sync::oneshot::channel();
        wasm_bindgen_futures::spawn_local(async move {
            let _ = wasm_bindgen_futures::JsFuture::from(pause(time.as_secs_f64() * 1000.)).await;
            let _ = send.send(());
        });
        let _ = recv.await;
    }
}
