//! UI localisation (ADR-0012). Strings in code stay English and are the
//! default lookup keys; the craft-i18n catalogs map them at draw time. A
//! missing translation is the English itself, so nothing fails and an
//! English-only build (no `CRAFT_I18N_DIR`) still works.
//!
//! The current language is a thread-local set each frame from the preference
//! (`set_current`), so `t("Size")` reads it without every call site passing a
//! language. Changing the language takes effect on the next frame — no
//! restart — because egui redraws; the craft widgets follow the `Host`, which
//! the app rebuilds with `Host::with_lang`/`build_host` when the code changes.
//!
//! Catalogs live in storytold/craft-i18n (`locales/<code>/crita.tsv` and the
//! shared `common.tsv`), embedded by `build.rs`. Adding a language is one row
//! in [`LANGUAGES`] plus the catalog.

use std::cell::Cell;
use std::sync::{Arc, LazyLock};

use craft::i18n::I18n;

include!(concat!(env!("OUT_DIR"), "/craft_i18n.rs"));

/// The embedded catalogs, offering exactly the languages in [`LANGUAGES`].
static I18N: LazyLock<Arc<I18n>> = LazyLock::new(|| {
    let offered: Vec<&str> = LANGUAGES.iter().map(|l| l.code).collect();
    let (i18n, problems) = I18n::new(CRAFT_I18N, &offered);
    for problem in problems {
        eprintln!("interface catalogs: {problem}");
    }
    Arc::new(i18n)
});

/// The same catalogs as a shared handle for the craft framework's components,
/// which read their words through the `Host`.
pub fn framework_i18n() -> &'static Arc<I18n> {
    &I18N
}

/// One offered UI language. Its name and translations come from craft-i18n.
pub struct LangInfo {
    /// BCP 47 code, lowercase (`ja`, `pt-br`, `zh-hans`).
    pub code: &'static str,
}

/// The registry; English first (the source and fallback). Add a row to offer
/// a language whose catalog is embedded.
pub static LANGUAGES: &[LangInfo] = &[
    LangInfo { code: "en" },
    LangInfo { code: "pt-br" },
    LangInfo { code: "es" },
];

thread_local! {
    // App/test threads must not change each other's drawing language.
    static CURRENT: Cell<craft::i18n::Lang> = const { Cell::new(craft::i18n::Lang::EN) };
}

/// Set the UI language for drawing (the shell calls this once per frame).
pub fn set_current(lang: craft::i18n::Lang) {
    CURRENT.set(lang);
}

/// The language the UI is drawn in.
pub fn current() -> craft::i18n::Lang {
    CURRENT.get()
}

/// Translate an English UI string into the current language; unknown strings
/// come back unchanged (English).
pub fn t(source: &str) -> String {
    I18N.t(current(), source).to_owned()
}

/// A language by preference: a code, or `auto` (or unknown) to follow the
/// system locale, then English.
pub fn lang_from_pref(pref: &str) -> craft::i18n::Lang {
    if pref.eq_ignore_ascii_case("auto") {
        return system_lang();
    }
    I18N.from_code(pref).unwrap_or_else(system_lang)
}

/// Apply a language to the context: set the drawing language, and when it
/// changed rebuild the fonts (Han/Arabic scripts) and repaint. The next frame
/// draws in the new language; no restart.
pub fn sync_context(ctx: &eframe::egui::Context, lang: craft::i18n::Lang) {
    set_current(lang);
    let id = eframe::egui::Id::unique("crita-ui-language");
    let changed = ctx.data(|data| data.get_temp::<craft::i18n::Lang>(id) != Some(lang));
    if changed {
        ctx.data_mut(|data| data.insert_temp(id, lang));
        let _ = craft::ui::fonts::UiFonts::new(&craft::ui::fonts::I18nScripts).install(ctx);
        ctx.request_repaint();
    }
}

/// The craft framework's host in `lang`: the components (Color panel, docks)
/// read their words through it; a new generation follows a language change.
pub fn build_host(lang: craft::i18n::Lang) -> Arc<craft::host::Host> {
    let builder = craft::host::Host::builder(craft::host::AppInfo {
        id: "dev.crita",
        name: "Crita",
        version: env!("CARGO_PKG_VERSION"),
    })
    .i18n(Arc::clone(framework_i18n()))
    .lang(lang);
    Arc::new(builder.build())
}

/// The offered languages, each with its code and its name in itself. English
/// first, then the others by code.
pub fn languages() -> Vec<(craft::i18n::Lang, String)> {
    Lang::all().map(|l| (l.lang, l.name().to_owned())).collect()
}

/// The system language when offered, else English.
/// The code of `lang` (`en`, `pt-br`).
pub fn code(lang: craft::i18n::Lang) -> &'static str {
    I18N.code(lang)
}

pub fn system_lang() -> craft::i18n::Lang {
    let system = I18N.system_lang();
    if Lang::all().any(|l| l.lang == system) {
        system
    } else {
        craft::i18n::Lang::EN
    }
}

/// A thin wrapper over `craft_i18n::Lang` giving code, name and membership.
#[derive(Clone, Copy)]
struct Lang {
    lang: craft::i18n::Lang,
}

impl Lang {
    fn all() -> impl Iterator<Item = Lang> {
        LANGUAGES
            .iter()
            .filter_map(|l| I18N.from_code(l.code).map(|lang| Lang { lang }))
    }

    fn name(self) -> &'static str {
        I18N.name(self.lang)
    }
}
