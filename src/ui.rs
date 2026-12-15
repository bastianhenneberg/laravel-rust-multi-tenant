//! The console's pages and components for the application's frontend. They come with the crate, so `cargo update`
//! brings the pages that belong to the handlers; `laravel multi-tenant:ui` writes them into the application, where Vite
//! builds them with its own pages.
//!
//! The pages are built from the application's shadcn/ui components, which shadcn puts at `@/components/ui/<name>` in
//! every application, so they look like the rest of it. The command checks they are there before it writes anything.

use std::path::Path;

use laravel::config::Section;
use laravel::config::app::App;
use laravel::console::{Console, command};
use laravel_rust_support::Pages;
use serde::Serialize;

/// What the pages show after a change, as `flash.toast`: `message` is a key of the package's wording.
#[derive(Debug, Serialize)]
pub(crate) struct Toast {
    pub(crate) r#type: &'static str,
    pub(crate) message: &'static str,
}

/// Every file the package writes, by its path under `resources/js`, the same in this repository and in the
/// application. A test checks the list against the folders.
const PAGES: Pages = laravel_rust_support::pages![
    "pages/vendor/multi-tenant/Create.tsx",
    "pages/vendor/multi-tenant/Index.tsx",
    "pages/vendor/multi-tenant/Show.tsx",
    "vendor/multi-tenant/frame.tsx",
    "vendor/multi-tenant/i18n.ts",
    "vendor/multi-tenant/toasts.ts",
    "vendor/multi-tenant/ui.tsx",
];

/// Write the console's pages into `resources/js`, replacing what an earlier version wrote there.
///
/// Writes nothing while a shadcn/ui component the pages use is missing, or while a file of the application's own or a
/// symbolic link is where a page goes, and says what to do.
#[command("multi-tenant:ui")]
pub async fn write(app: Section<App>, console: &mut Console) -> laravel::Result<u8> {
    match PAGES.write(&app.resource_path("js")) {
        Ok(written) => {
            console.success(written.to_string());
            Ok(0)
        }
        Err(refusal) => {
            console.error(refusal.to_string());
            Ok(1)
        }
    }
}

/// Fails the test when the application's copy of the pages, in `resources_js`, isn't the one of this version.
///
/// Call it in a test of the application, so `cargo update` turns the suite red until `laravel multi-tenant:ui` ran.
///
/// ```no_run
/// #[test]
/// fn the_pages_of_the_packages_are_current() {
///     laravel_rust_multi_tenant::assert_ui_current("resources/js");
/// }
/// ```
///
/// # Panics
///
/// When a file is missing, differs, or doesn't belong to the package.
pub fn assert_ui_current(resources_js: impl AsRef<Path>) {
    PAGES.assert_current(resources_js.as_ref());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_names_every_file_of_the_package_folders() -> std::io::Result<()> {
        let unlisted = PAGES.unlisted(&Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/js"))?;

        assert!(unlisted.is_empty(), "not in PAGES: {unlisted:?}");
        Ok(())
    }
}
