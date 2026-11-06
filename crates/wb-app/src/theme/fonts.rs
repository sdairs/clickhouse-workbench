//! The bundled faces, so headless snapshots are identical on every machine. `AppSpec::fonts`
//! replaces Rune's built-in Inter, and native Rune bundles no mono face.
//!
//! - Inter Regular, Medium, SemiBold: from Rune at the pinned rev (`crates/rune/assets/`), OFL.
//! - Inconsolata 3.001 Regular, Medium: the Google Fonts build, converted from WOFF2 to TTF
//!   (tables unchanged), OFL. Licences sit beside the files in `assets/fonts/`.

/// Font files for `AppSpec::fonts`.
pub const FONTS: &[&[u8]] = &[
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/Inconsolata-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inconsolata-Medium.ttf"),
];

/// `AppSpec::families`: (sans, mono). SQL, chctl commands, the terminal and the results grid's
/// numbers use `Family::Mono`.
pub const FAMILIES: (&str, &str) = ("Inter", "Inconsolata");
