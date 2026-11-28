//! Browser regression fixture for locale changes in a custom root window.

#[cfg(target_family = "wasm")]
mod browser {
    use std::cell::OnceCell;

    use rake::{
        gpui::{self, AppContext as _, AsyncApp, Context, IntoElement, Render, Window},
        locale::{self, Catalogues, LocaleMode},
    };
    use wasm_bindgen::prelude::*;

    thread_local! {
        static APP: OnceCell<AsyncApp> = const { OnceCell::new() };
    }

    #[wasm_bindgen(
        inline_js = "export function rendered(text) { window.renderedLocaleMessage = text; }"
    )]
    extern "C" {
        fn rendered(text: &str);
    }

    struct Root;

    impl Render for Root {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let message = rake::t!(cx, "greeting");
            rendered(message.as_str());
            message
        }
    }

    fn install(cx: &mut gpui::App) {
        let catalogues = Catalogues::embedded(
            "en",
            &[("en", "greeting = Hello"), ("pt", "greeting = Olá")],
        )
        .expect("fixture catalogues should be valid");
        locale::install(cx, catalogues, LocaleMode::System).expect("fixture locale should install");
    }

    #[wasm_bindgen]
    pub fn start() -> Result<(), JsValue> {
        rake::App::new("test.web-locale")
            .root(|_, _, cx| {
                install(cx);
                assert!(APP.with(|slot| slot.set(cx.to_async()).is_ok()));
                cx.new(|_| Root).into()
            })
            .run()
            .map_err(|error| JsValue::from_str(&error.to_string()))
    }

    #[wasm_bindgen]
    pub fn reinstall() {
        update(install);
    }

    #[wasm_bindgen]
    pub fn select_english(explicit: bool) {
        let mode = if explicit {
            LocaleMode::Explicit("en-GB".parse().expect("fixture locale tag should be valid"))
        } else {
            LocaleMode::System
        };
        update(|cx| locale::set_mode(cx, mode).expect("fixture locale should resolve"));
    }

    #[wasm_bindgen]
    pub fn shutdown() {
        update(gpui::App::shutdown);
    }

    fn update(f: impl FnOnce(&mut gpui::App)) {
        APP.with(|slot| slot.get().expect("fixture window should be open").update(f));
    }
}
