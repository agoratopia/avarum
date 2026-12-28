//! In-app **Settings -> About & Licenses** panel and embedded legal notices.
//!
//! Embeds the GNU General Public License v3.0, verbatim SIL OFL 1.1 font
//! licenses (`Marcellus-LICENSE.txt`, `InstrumentSans-LICENSE.txt`,
//! `IBMPlex-LICENSE.txt`), the Path of Building Community MIT notice, and
//! MPL-2.0 §3.2/§3.3 source links directly inside `avarum.exe` so standalone
//! binaries always carry readable attribution.

use dioxus::prelude::*;

use crate::ui::glyphs::{Glyph, GlyphKind};

/// Mandatory Grinding Gear Games non-affiliation disclaimer.
pub const GGG_NON_AFFILIATION_NOTICE: &str =
    "This product isn't affiliated with or endorsed by Grinding Gear Games in any way.";

/// Concise GPL-3.0 summary shown alongside the verbatim license text.
pub const GPL_V3_SUMMARY: &str = "Copyright (c) 2026 agoratopia. Provided with no warranty; you may redistribute it under the GNU General Public License v3.0.";

/// Verbatim GNU General Public License v3.0 text embedded in the binary.
pub const APP_LICENSE_TEXT: &str = include_str!("../../../../LICENSE");

/// Verbatim SIL OFL 1.1 license text for Marcellus SC.
pub const MARCELLUS_LICENSE_TEXT: &str = include_str!("../../assets/fonts/Marcellus-LICENSE.txt");

/// Verbatim SIL OFL 1.1 license text for Instrument Sans.
pub const INSTRUMENT_SANS_LICENSE_TEXT: &str =
    include_str!("../../assets/fonts/InstrumentSans-LICENSE.txt");

/// Verbatim SIL OFL 1.1 license text for IBM Plex Mono.
pub const IBM_PLEX_LICENSE_TEXT: &str = include_str!("../../assets/fonts/IBMPlex-LICENSE.txt");

/// Verbatim Path of Building Community MIT license notice (`PathOfBuilding` and
/// `PathOfBuilding-PoE2`).
pub const POB_MIT_LICENSE_TEXT: &str = "\
Copyright (c) 2016 David Gowor

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the \"Software\"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.";

/// SIL OFL 1.1 header prepended to the main embedded stylesheet after Tailwind
/// strips source CSS comments.
pub const EMBEDDED_FONT_LICENSE_HEADER: &str = "\
/*! Bundled fonts (SIL Open Font License 1.1):
 * Marcellus SC: Copyright (c) 2012, Brian J. Bonislawsky DBA Astigmatic (AOETI), with Reserved Font Names \"Marcellus\"
 * Instrument Sans: Copyright 2022 The Instrument Sans Project Authors (https://github.com/Instrument/instrument-sans)
 * IBM Plex Mono: Copyright (c) 2017 IBM Corp. with Reserved Font Name \"Plex\"
 * Full verbatim SIL OFL 1.1 texts are embedded in avarum.exe under Settings -> About & Licenses.
 */\n";

/// SIL OFL 1.1 header prepended to the auxiliary overlay stylesheet (Instrument Sans only).
pub const EMBEDDED_AUXILIARY_FONT_LICENSE_HEADER: &str = "\
/*! Bundled font (SIL Open Font License 1.1):
 * Instrument Sans: Copyright 2022 The Instrument Sans Project Authors (https://github.com/Instrument/instrument-sans)
 * Full verbatim SIL OFL 1.1 text is embedded in avarum.exe under Settings -> About & Licenses.
 */\n";

/// Repository homepage for Avarum.
pub const AVARUM_REPO_URL: &str = "https://github.com/agoratopia/avarum";

/// Upstream Path of Building (PoE 1) repository URL.
pub const POB_POE1_REPO_URL: &str = "https://github.com/PathOfBuildingCommunity/PathOfBuilding";

/// Upstream Path of Building (PoE 2) repository URL.
pub const POB_POE2_REPO_URL: &str =
    "https://github.com/PathOfBuildingCommunity/PathOfBuilding-PoE2";

/// Official Mozilla Public License 2.0 text URL.
pub const MPL_2_0_URL: &str = "https://mozilla.org/MPL/2.0/";

/// Metadata and source-code links for an active transitive `MPL-2.0` crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MplCrateNotice {
    /// Cargo crate name.
    pub name: &'static str,
    /// Locked version in `Cargo.lock`.
    pub version: &'static str,
    /// Versioned `crates.io` release page URL.
    pub crates_io_url: &'static str,
    /// Upstream source repository URL.
    pub repo_url: &'static str,
}

/// Active Windows transitive `MPL-2.0` crates linked via `wry` / `tray-icon`
/// (MPL-2.0 §3.2 / §3.3 source availability notice).
pub const MPL_CRATES: &[MplCrateNotice] = &[
    MplCrateNotice {
        name: "option-ext",
        version: "0.2.0",
        crates_io_url: "https://crates.io/crates/option-ext/0.2.0",
        repo_url: "https://github.com/soc/option-ext",
    },
    MplCrateNotice {
        name: "cssparser",
        version: "0.29.6",
        crates_io_url: "https://crates.io/crates/cssparser/0.29.6",
        repo_url: "https://github.com/servo/rust-cssparser",
    },
    MplCrateNotice {
        name: "cssparser-macros",
        version: "0.6.1",
        crates_io_url: "https://crates.io/crates/cssparser-macros/0.6.1",
        repo_url: "https://github.com/servo/rust-cssparser",
    },
    MplCrateNotice {
        name: "dtoa-short",
        version: "0.3.5",
        crates_io_url: "https://crates.io/crates/dtoa-short/0.3.5",
        repo_url: "https://github.com/upsuper/dtoa-short",
    },
    MplCrateNotice {
        name: "selectors",
        version: "0.24.0",
        crates_io_url: "https://crates.io/crates/selectors/0.24.0",
        repo_url: "https://github.com/servo/servo",
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LicenseDisclosure {
    GplV3,
    Marcellus,
    InstrumentSans,
    IbmPlex,
    PobMit,
}

fn open_external_url(url: &str) {
    if url.starts_with("https://") {
        let _ = webbrowser::open(url);
    }
}

const fn disclosure_chevron_class(open: bool) -> &'static str {
    if open {
        "rotate-180 transition-transform duration-[var(--dur-base)] motion-reduce:transition-none"
    } else {
        "transition-transform duration-[var(--dur-base)] motion-reduce:transition-none"
    }
}

/// Renders the **Settings -> About & Licenses** tab body.
#[component]
pub fn AboutLicensesPanel() -> Element {
    let mut open_license = use_signal(|| Option::<LicenseDisclosure>::None);

    let mut toggle_license = move |section: LicenseDisclosure| {
        if open_license() == Some(section) {
            open_license.set(None);
        } else {
            open_license.set(Some(section));
        }
    };

    let version = env!("CARGO_PKG_VERSION");
    let gpl_open = open_license() == Some(LicenseDisclosure::GplV3);
    let marcellus_open = open_license() == Some(LicenseDisclosure::Marcellus);
    let instrument_open = open_license() == Some(LicenseDisclosure::InstrumentSans);
    let ibm_plex_open = open_license() == Some(LicenseDisclosure::IbmPlex);
    let pob_open = open_license() == Some(LicenseDisclosure::PobMit);

    rsx! {
        div { class: "space-y-5",
            // Application overview, GGG disclaimer, and GPL-3.0 license
            section { class: "panel-card overflow-hidden",
                div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                    h2 { class: "title-pane", "Avarum" }
                    span { class: "nums text-xs text-muted", "v{version}" }
                }

                div {
                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "label-sc", "Affiliation" }
                            p { class: "text-sm text-body", "{GGG_NON_AFFILIATION_NOTICE}" }
                        }
                    }

                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "label-sc", "GNU General Public License v3.0" }
                            p { class: "text-sm text-body", "{GPL_V3_SUMMARY}" }
                        }
                        div { class: "flex shrink-0 items-center gap-2",
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| open_external_url(AVARUM_REPO_URL),
                                span { "Repository" }
                                Glyph { kind: GlyphKind::External, size: 12 }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                aria_expanded: gpl_open.to_string(),
                                aria_controls: "license-text-gplv3",
                                onclick: move |_| toggle_license(LicenseDisclosure::GplV3),
                                span { if gpl_open { "Hide License" } else { "View License" } }
                                Glyph {
                                    kind: GlyphKind::ChevronDown,
                                    size: 12,
                                    class: disclosure_chevron_class(gpl_open).to_owned(),
                                }
                            }
                        }
                    }
                    if gpl_open {
                        div {
                            id: "license-text-gplv3",
                            class: "px-4 py-3",
                            pre { class: "well max-h-72 overflow-y-auto whitespace-pre-wrap p-3.5 font-mono text-xs leading-relaxed text-body select-text",
                                "{APP_LICENSE_TEXT}"
                            }
                        }
                    }
                }
            }

            // Bundled Fonts (SIL Open Font License 1.1)
            section { class: "panel-card overflow-hidden",
                div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                    h2 { class: "title-pane", "Bundled Fonts" }
                    span { class: "label-sc", "SIL OFL 1.1" }
                }

                div {
                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "text-sm font-medium text-value", "Marcellus SC" }
                            div { class: "text-xs text-muted",
                                "Copyright (c) 2012 Brian J. Bonislawsky DBA Astigmatic (AOETI) · Reserved Font Name \"Marcellus\" (unmodified upstream .ttf)"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm shrink-0",
                            aria_expanded: marcellus_open.to_string(),
                            aria_controls: "license-text-marcellus",
                            onclick: move |_| toggle_license(LicenseDisclosure::Marcellus),
                            span { if marcellus_open { "Hide OFL 1.1" } else { "View OFL 1.1" } }
                            Glyph {
                                kind: GlyphKind::ChevronDown,
                                size: 12,
                                class: disclosure_chevron_class(marcellus_open).to_owned(),
                            }
                        }
                    }
                    if marcellus_open {
                        div {
                            id: "license-text-marcellus",
                            class: "border-b border-line px-4 py-3",
                            pre { class: "well max-h-72 overflow-y-auto whitespace-pre-wrap p-3.5 font-mono text-xs leading-relaxed text-body select-text",
                                "{MARCELLUS_LICENSE_TEXT}"
                            }
                        }
                    }

                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "text-sm font-medium text-value", "Instrument Sans" }
                            div { class: "text-xs text-muted",
                                "Copyright 2022 The Instrument Sans Project Authors · variable 400-700 (latin, latin-ext)"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm shrink-0",
                            aria_expanded: instrument_open.to_string(),
                            aria_controls: "license-text-instrument-sans",
                            onclick: move |_| toggle_license(LicenseDisclosure::InstrumentSans),
                            span { if instrument_open { "Hide OFL 1.1" } else { "View OFL 1.1" } }
                            Glyph {
                                kind: GlyphKind::ChevronDown,
                                size: 12,
                                class: disclosure_chevron_class(instrument_open).to_owned(),
                            }
                        }
                    }
                    if instrument_open {
                        div {
                            id: "license-text-instrument-sans",
                            class: "border-b border-line px-4 py-3",
                            pre { class: "well max-h-72 overflow-y-auto whitespace-pre-wrap p-3.5 font-mono text-xs leading-relaxed text-body select-text",
                                "{INSTRUMENT_SANS_LICENSE_TEXT}"
                            }
                        }
                    }

                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "text-sm font-medium text-value", "IBM Plex Mono" }
                            div { class: "text-xs text-muted",
                                "Copyright © 2017 IBM Corp. · Reserved Font Name \"Plex\" (unmodified upstream .woff2)"
                            }
                        }
                        button {
                            r#type: "button",
                            class: "btn-ghost btn-sm shrink-0",
                            aria_expanded: ibm_plex_open.to_string(),
                            aria_controls: "license-text-ibm-plex",
                            onclick: move |_| toggle_license(LicenseDisclosure::IbmPlex),
                            span { if ibm_plex_open { "Hide OFL 1.1" } else { "View OFL 1.1" } }
                            Glyph {
                                kind: GlyphKind::ChevronDown,
                                size: 12,
                                class: disclosure_chevron_class(ibm_plex_open).to_owned(),
                            }
                        }
                    }
                    if ibm_plex_open {
                        div {
                            id: "license-text-ibm-plex",
                            class: "px-4 py-3",
                            pre { class: "well max-h-72 overflow-y-auto whitespace-pre-wrap p-3.5 font-mono text-xs leading-relaxed text-body select-text",
                                "{IBM_PLEX_LICENSE_TEXT}"
                            }
                        }
                    }
                }
            }

            // Third-Party Data & Community Attributions (Path of Building MIT, poe.ninja, RePoE)
            section { class: "panel-card overflow-hidden",
                div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                    h2 { class: "title-pane", "Third-Party Attributions" }
                    span { class: "label-sc", "MIT & Data" }
                }

                div {
                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "text-sm font-medium text-value", "Path of Building Community" }
                            div { class: "text-xs text-muted",
                                "Copyright (c) 2016 David Gowor · Unique base lists from PathOfBuilding & PathOfBuilding-PoE2 (MIT)"
                            }
                        }
                        div { class: "flex shrink-0 flex-wrap items-center gap-2",
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| open_external_url(POB_POE1_REPO_URL),
                                span { "PoB PoE 1" }
                                Glyph { kind: GlyphKind::External, size: 12 }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                onclick: move |_| open_external_url(POB_POE2_REPO_URL),
                                span { "PoB PoE 2" }
                                Glyph { kind: GlyphKind::External, size: 12 }
                            }
                            button {
                                r#type: "button",
                                class: "btn-ghost btn-sm",
                                aria_expanded: pob_open.to_string(),
                                aria_controls: "license-text-pob-mit",
                                onclick: move |_| toggle_license(LicenseDisclosure::PobMit),
                                span { if pob_open { "Hide MIT" } else { "View MIT" } }
                                Glyph {
                                    kind: GlyphKind::ChevronDown,
                                    size: 12,
                                    class: disclosure_chevron_class(pob_open).to_owned(),
                                }
                            }
                        }
                    }
                    if pob_open {
                        div {
                            id: "license-text-pob-mit",
                            class: "border-b border-line px-4 py-3",
                            pre { class: "well max-h-72 overflow-y-auto whitespace-pre-wrap p-3.5 font-mono text-xs leading-relaxed text-body select-text",
                                "{POB_MIT_LICENSE_TEXT}"
                            }
                        }
                    }

                    div { class: "settings-row",
                        div { class: "min-w-0 max-w-[70ch] space-y-0.5",
                            div { class: "text-sm font-medium text-value", "Market & Game Metadata" }
                            div { class: "text-xs text-muted",
                                "poe.ninja · RePoE · repoe-fork/dat-export"
                            }
                        }
                    }
                }
            }

            // MPL-2.0 Transitive Dependencies (MPL-2.0 §3.2 / §3.3)
            section { class: "panel-card overflow-hidden",
                div { class: "flex flex-wrap items-center justify-between gap-2 border-b border-line px-4 py-3",
                    h2 { class: "title-pane", "MPL-2.0 Source Availability" }
                    button {
                        r#type: "button",
                        class: "btn-ghost btn-sm",
                        onclick: move |_| open_external_url(MPL_2_0_URL),
                        span { "MPL-2.0 License" }
                        Glyph { kind: GlyphKind::External, size: 12 }
                    }
                }

                div { class: "overflow-x-auto",
                    table { class: "w-full border-collapse text-left",
                        thead {
                            tr { class: "h-[34px] border-b border-line bg-raised",
                                th { class: "label-sc px-4 font-medium", "Crate" }
                                th { class: "label-sc px-4 font-medium", "Version" }
                                th { class: "label-sc px-4 font-medium", "License" }
                                th { class: "label-sc px-4 text-right font-medium", "Source Code" }
                            }
                        }
                        tbody {
                            for crate_info in MPL_CRATES {
                                tr {
                                    key: "{crate_info.name}",
                                    class: "h-10 border-b border-line last:border-b-0 transition-colors hover:bg-hover",
                                    td { class: "px-4 font-mono text-xs text-value", "{crate_info.name}" }
                                    td { class: "nums px-4 text-xs text-muted", "{crate_info.version}" }
                                    td { class: "px-4 text-xs text-muted", "MPL-2.0" }
                                    td { class: "px-4 text-right",
                                        div { class: "inline-flex items-center justify-end gap-3",
                                            button {
                                                r#type: "button",
                                                class: "link text-xs",
                                                onclick: move |_| open_external_url(crate_info.crates_io_url),
                                                span { "crates.io" }
                                                Glyph { kind: GlyphKind::External, size: 11 }
                                            }
                                            button {
                                                r#type: "button",
                                                class: "link text-xs",
                                                onclick: move |_| open_external_url(crate_info.repo_url),
                                                span { "GitHub" }
                                                Glyph { kind: GlyphKind::External, size: 11 }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_font_licenses_contain_verbatim_ofl_and_copyrights() {
        assert!(MARCELLUS_LICENSE_TEXT.contains("Brian J. Bonislawsky DBA Astigmatic"));
        assert!(MARCELLUS_LICENSE_TEXT.contains("Reserved Font Names \"Marcellus\""));
        assert!(MARCELLUS_LICENSE_TEXT.contains("SIL OPEN FONT LICENSE Version 1.1"));
        assert!(MARCELLUS_LICENSE_TEXT.contains("PERMISSION & CONDITIONS"));

        assert!(
            INSTRUMENT_SANS_LICENSE_TEXT
                .contains("Copyright 2022 The Instrument Sans Project Authors")
        );
        assert!(INSTRUMENT_SANS_LICENSE_TEXT.contains("SIL OPEN FONT LICENSE Version 1.1"));
        assert!(INSTRUMENT_SANS_LICENSE_TEXT.contains("PERMISSION & CONDITIONS"));

        assert!(
            IBM_PLEX_LICENSE_TEXT
                .contains("Copyright © 2017 IBM Corp. with Reserved Font Name \"Plex\"")
        );
        assert!(IBM_PLEX_LICENSE_TEXT.contains("SIL OPEN FONT LICENSE Version 1.1"));
        assert!(IBM_PLEX_LICENSE_TEXT.contains("PERMISSION & CONDITIONS"));
    }

    #[test]
    fn embedded_app_and_pob_licenses_are_complete() {
        assert!(APP_LICENSE_TEXT.contains("GNU GENERAL PUBLIC LICENSE"));
        assert!(APP_LICENSE_TEXT.contains("Version 3, 29 June 2007"));
        assert!(POB_MIT_LICENSE_TEXT.contains("Copyright (c) 2016 David Gowor"));
        assert!(POB_MIT_LICENSE_TEXT.contains("Permission is hereby granted, free of charge"));
        assert!(GGG_NON_AFFILIATION_NOTICE.contains("Grinding Gear Games"));
    }

    #[test]
    fn mpl_crate_notices_cover_all_five_active_windows_crates_with_https_links() {
        let names: Vec<&str> = MPL_CRATES.iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            vec![
                "option-ext",
                "cssparser",
                "cssparser-macros",
                "dtoa-short",
                "selectors",
            ]
        );
        for info in MPL_CRATES {
            assert!(
                info.crates_io_url.starts_with("https://crates.io/crates/"),
                "unexpected crates.io URL for {}",
                info.name
            );
            assert!(
                info.crates_io_url.contains(info.version),
                "crates.io URL missing version for {}",
                info.name
            );
            assert!(
                info.repo_url.starts_with("https://github.com/"),
                "unexpected repo URL for {}",
                info.name
            );
        }
    }

    #[test]
    fn third_party_notices_markdown_matches_embedded_licenses_and_mpl_crates() {
        const THIRD_PARTY_NOTICES_TEXT: &str = include_str!("../../../../THIRD_PARTY_NOTICES.md");
        let normalize = |s: &str| s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        let notices = normalize(THIRD_PARTY_NOTICES_TEXT);
        let marcellus = normalize(MARCELLUS_LICENSE_TEXT);
        let instrument = normalize(INSTRUMENT_SANS_LICENSE_TEXT);
        let ibm_plex = normalize(IBM_PLEX_LICENSE_TEXT);
        let pob_mit = normalize(POB_MIT_LICENSE_TEXT);
        assert!(notices.contains(marcellus.trim()));
        assert!(notices.contains(instrument.trim()));
        assert!(notices.contains(ibm_plex.trim()));
        assert!(notices.contains(pob_mit.trim()));
        assert!(notices.contains("Reserved Font Name"));
        for info in MPL_CRATES {
            assert!(
                notices.contains(info.name),
                "THIRD_PARTY_NOTICES.md missing crate {}",
                info.name
            );
            assert!(
                notices.contains(info.version),
                "THIRD_PARTY_NOTICES.md missing version {} for {}",
                info.version,
                info.name
            );
            assert!(
                notices.contains(info.crates_io_url),
                "THIRD_PARTY_NOTICES.md missing crates.io URL for {}",
                info.name
            );
            assert!(
                notices.contains(info.repo_url),
                "THIRD_PARTY_NOTICES.md missing repo URL for {}",
                info.name
            );
        }
    }

    #[test]
    fn mpl_crate_notices_match_locked_versions_in_cargo_lock() {
        const CARGO_LOCK: &str = include_str!("../../../../Cargo.lock");
        let lock = CARGO_LOCK.replace("\r\n", "\n");
        for info in MPL_CRATES {
            let expected = format!(
                "[[package]]\nname = \"{}\"\nversion = \"{}\"\n",
                info.name, info.version
            );
            assert!(
                lock.contains(&expected),
                "Cargo.lock does not match MPL_CRATES entry {} {}",
                info.name,
                info.version
            );
        }
    }
}
