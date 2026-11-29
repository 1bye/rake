use futures::{StreamExt, channel::mpsc, future::ready};
use wasm_bindgen::{JsCast, closure::Closure};

use crate::gpui::{App, Subscription, Task};

use super::{LocaleGlobal, redetect};

const LANGUAGE_CHANGE: &str = "languagechange";

pub(super) struct LanguageChanges {
    window: web_sys::Window,
    callback: Closure<dyn FnMut(web_sys::Event)>,
    _task: Task<()>,
    _quit: Subscription,
}

impl LanguageChanges {
    pub(super) fn listen(cx: &App) -> Option<Self> {
        let window = web_sys::window()?;
        let (mut changes, mut pending) = mpsc::channel(0);
        // Dispatch may be synchronous while GPUI is borrowed. Queue a re-read on
        // the foreground executor and coalesce events while one is pending.
        let callback = Closure::new(move |_: web_sys::Event| {
            let _ = changes.try_send(());
        });
        if let Err(error) = window
            .add_event_listener_with_callback(LANGUAGE_CHANGE, callback.as_ref().unchecked_ref())
        {
            tracing::warn!(?error, "could not listen for browser language changes");
            return None;
        }

        let task = cx.spawn(async move |cx| {
            while pending.next().await.is_some() {
                if let Err(error) = cx.update(redetect) {
                    tracing::warn!(%error, "could not re-detect browser locale");
                }
            }
        });
        let quit = cx.on_app_quit(|cx| {
            if cx.has_global::<LocaleGlobal>() {
                cx.global_mut::<LocaleGlobal>().browser.take();
            }
            ready(())
        });

        Some(Self {
            window,
            callback,
            _task: task,
            _quit: quit,
        })
    }
}

impl Drop for LanguageChanges {
    fn drop(&mut self) {
        let _ = self.window.remove_event_listener_with_callback(
            LANGUAGE_CHANGE,
            self.callback.as_ref().unchecked_ref(),
        );
    }
}
