//! "About Ferripost" in the menu bar: the version, the source and the license.
//! It tells nothing about mail, so it opens without a window and while the app
//! is locked too.

use std::sync::Arc;

use ferripost_core::Language;
use ferripost_core::i18n::{StringKey, t};
use ferripost_macos::about_panel::{self, About};
use gpui::App;

use super::menus::AboutFerripost;
use super::services::LiveAppServices;

/// Answers the menu item from now on.
pub fn connect(services: Arc<LiveAppServices>, cx: &mut App) {
    cx.on_action(move |_: &AboutFerripost, _| {
        about_panel::show(&about(services.language()));
    });
}

fn about(language: Language) -> About<'static> {
    About {
        version: env!("CARGO_PKG_VERSION"),
        description: t(language, StringKey::AboutDescription),
        link: (
            t(language, StringKey::AboutSource),
            env!("CARGO_PKG_REPOSITORY"),
        ),
        copyright: t(language, StringKey::AboutCopyright),
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use super::*;
    use crate::app::main_window_tests::{close, run, window};
    use crate::app::menus::app_menus;

    /// The items of the menu with the name of the app that would be gray.
    fn gray(cx: &mut gpui::App) -> Vec<String> {
        let menu = app_menus().into_iter().next().expect("app menu");
        menu.items
            .iter()
            .filter_map(|item| match item {
                gpui::MenuItem::Action { name, action, .. }
                    if !cx.is_action_available(action.as_ref()) =>
                {
                    Some(name.to_string())
                }
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn the_menu_item_works_with_and_without_a_window_and_while_locked(cx: &mut TestAppContext) {
        // These two are connected in `main`.
        let elsewhere = ["Lock Screen", "Quit Ferripost"];
        let app = run(cx);
        cx.update(|cx| connect(app.services.clone(), cx));
        window(cx).update(|window, _| window.activate_window());
        cx.run_until_parked();
        assert_eq!(cx.update(gray), elsewhere);
        app.gate.update(cx, |gate, cx| gate.set_locked(true, cx));
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.is_action_available(&AboutFerripost)));
        close(cx);
        assert_eq!(cx.update(gray), elsewhere);
    }

    #[test]
    fn the_copyright_is_the_one_of_the_license() {
        let license = include_str!("../../../../LICENSE");
        for language in [Language::En, Language::De] {
            let about = about(language);
            let holder = about.copyright.split(" · ").next().expect("holder");
            assert!(license.contains(&holder.replace('©', "Copyright (c)")));
            assert!(about.link.1.starts_with("https://"));
        }
    }
}
