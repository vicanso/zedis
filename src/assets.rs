use anyhow::anyhow;
use gpui::{App, AssetSource, Result, SharedString};
#[cfg(not(target_family = "wasm"))]
use gpui_kit::assets::{Assets as ComponentAssets, icon_assets};
use gpui_kit::component::ThemeRegistry;
use rust_embed::RustEmbed;
use std::borrow::Cow;

#[cfg(not(target_family = "wasm"))]
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "commands.json"]
#[include = "config_docs/*.json"]
#[include = "icon.png"]
#[include = "icon-light.png"]
#[include = "themes/*.json"]
#[include = "fonts/*.ttf"]
pub struct Assets;

/// Browser embed: fonts, `commands.json` and CONFIG help are fetched from
/// the bridge after start (no zstd inflater on wasm, so they would sit in
/// the module uncompressed). What remains is small and needed on the first
/// frame (app icons, themes).
#[cfg(target_family = "wasm")]
#[derive(RustEmbed)]
#[folder = "assets"]
#[include = "icon.png"]
#[include = "icon-light.png"]
#[include = "themes/*.json"]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path.is_empty() {
            return Ok(None);
        }
        // The kit's default icons and the app's extra catalog icons are embedded on desktop;
        // in the browser they are fetched on demand (ADR 9).
        #[cfg(not(target_family = "wasm"))]
        if let Some(f) = ComponentAssets::get(path) {
            return Ok(Some(f.data));
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(data) = AppIcons.load(path)? {
            return Ok(Some(data));
        }

        Self::get(path)
            .map(|f| Some(f.data))
            .ok_or_else(|| anyhow!(r#"could not find asset at path "{path}""#))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut files = kit_files(path);

        files.extend(
            Self::iter()
                .filter_map(|p| p.starts_with(path).then(|| p.into()))
                .collect::<Vec<_>>(),
        );

        Ok(files)
    }
}

/// The kit's and app-catalog's icon files under `path`, embedded on the desktop.
#[cfg(not(target_family = "wasm"))]
fn kit_files(path: &str) -> Vec<SharedString> {
    let mut files: Vec<SharedString> = ComponentAssets::iter()
        .filter_map(|p| p.starts_with(path).then(|| p.into()))
        .collect();
    files.extend(AppIcons.list(path).unwrap_or_default());
    files
}

/// None in the browser: the kit's source fetches them, in front of this one.
#[cfg(target_family = "wasm")]
fn kit_files(_path: &str) -> Vec<SharedString> {
    Vec::new()
}

/// Register the embedded `assets/themes/*.json` theme sets into the global
/// [`ThemeRegistry`] so they appear in the title-bar theme menu. Adapted from
/// gpui-component's `watch_dir` flow for rust-embedded assets — there is no
/// on-disk themes directory at runtime. Must run after `gpui_kit::component::init`.
pub fn register_themes(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    for path in Assets::iter().filter(|p| p.starts_with("themes/") && p.ends_with(".json")) {
        let Some(file) = Assets::get(path.as_ref()) else {
            continue;
        };
        let Ok(content) = std::str::from_utf8(&file.data) else {
            continue;
        };
        if let Err(err) = registry.load_themes_from_str(content) {
            tracing::warn!(theme = %path, error = %err, "failed to load embedded theme");
        }
    }
}

#[cfg(not(target_family = "wasm"))]
icon_assets!(
    AppIcons,
    [
        Activity,
        AudioWaveform,
        BellRing,
        Binary,
        Braces,
        ChartLine,
        ChevronsDown,
        CircleCheckBig,
        CircleDotDashed,
        CircleQuestionMark,
        Clock3,
        Code,
        Command,
        Database,
        DatabaseZap,
        Download,
        Equal,
        Eraser,
        FileCode,
        FilePenLine,
        FilePlusCorner,
        FileSearch,
        FileXCorner,
        Flame,
        FoldVertical,
        GitCompareArrows,
        KeyRound,
        Keyboard,
        Languages,
        Laptop,
        Link,
        List,
        ListCheck,
        ListChevronsDownUp,
        ListX,
        Lock,
        LockOpen,
        Power,
        Radar,
        Regex,
        Rss,
        Save,
        Snail,
        SquareCheck,
        SwatchBook,
        Table,
        UnfoldVertical,
        Unlink,
        Upload,
        UserRoundPlus,
        Users,
        X,
        Zap,
    ]
);

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::assets::IconName;
    use std::collections::HashMap;
    use std::fs;
    use std::path::{Path, PathBuf};

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_rs_files(&path, out);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }

    fn scan_icon_references(source: &str) -> Vec<String> {
        let mut names = Vec::new();
        for line in source.lines() {
            let code = line.split("//").next().unwrap_or("");
            let mut rest = code;
            while let Some(pos) = rest.find("IconName::") {
                let after = &rest[pos + "IconName::".len()..];
                let ident: String = after
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                let len = ident.len();
                if ident.starts_with(|c: char| c.is_ascii_uppercase()) && ident != "ALL" {
                    names.push(ident);
                }
                rest = &after[len..];
            }
        }
        names
    }

    /// On the desktop both the kit's default icons and the app's extra catalog
    /// icons are listed and distinct from duplicated SVGs.
    #[test]
    fn a_listing_names_the_kit_s_icons_beside_ours() {
        let listed = Assets.list("icons/").expect("list icons");
        let kit = ComponentAssets::iter()
            .find(|path| path.starts_with("icons/"))
            .expect("the kit ships default icons");
        assert!(listed.iter().any(|path| path.as_ref() == kit.as_ref()), "missing {kit}");
        let extra = IconName::Database.path();
        assert!(
            listed.iter().any(|path| path.as_ref() == extra.as_ref()),
            "missing {extra}"
        );
    }

    /// Every icon embedded in [`AppIcons`] loads through [`Assets`] and is a valid SVG.
    #[test]
    fn every_bundled_icon_loads() {
        let bundled = AppIcons.list("icons/").expect("list AppIcons");
        assert!(bundled.len() >= 44, "expected bundled app icons: {}", bundled.len());
        for path in bundled {
            let loaded = Assets
                .load(path.as_ref())
                .unwrap_or_else(|e| panic!("{path}: {e}"))
                .unwrap_or_else(|| panic!("{path} is not bundled"));
            assert!(
                String::from_utf8_lossy(&loaded).contains("<svg"),
                "{path} is not an SVG"
            );
        }
    }

    /// Every `IconName::<Variant>` referenced in app or UI sources must resolve
    /// via `ComponentAssets` + `AppIcons` so no desktop icon silently disappears.
    #[test]
    fn every_referenced_icon_name_loads_from_assets() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut by_variant = HashMap::new();
        for variant in IconName::ALL {
            let debug = format!("{variant:?}");
            by_variant.insert(debug, *variant);
        }

        let mut files = Vec::new();
        collect_rs_files(&manifest_dir.join("src"), &mut files);
        collect_rs_files(&manifest_dir.join("crates/zedis-ui/src"), &mut files);
        assert!(!files.is_empty());

        for file in files {
            let Ok(source) = fs::read_to_string(&file) else {
                continue;
            };
            for ident in scan_icon_references(&source) {
                let variant = by_variant
                    .get(&ident)
                    .unwrap_or_else(|| panic!("{}: unknown IconName::{ident}", file.display()));
                let path = variant.path();
                let loaded = Assets
                    .load(path.as_ref())
                    .unwrap_or_else(|e| panic!("{} (IconName::{ident} -> {path}): {e}", file.display()))
                    .unwrap_or_else(|| {
                        panic!(
                            "{} (IconName::{ident} -> {path}): missing from AppIcons/ComponentAssets",
                            file.display()
                        )
                    });
                assert!(
                    String::from_utf8_lossy(&loaded).contains("<svg"),
                    "{path} is not an SVG"
                );
            }
        }
    }

    /// The two the key tree's flat-list and regex toggles ask for by name.
    #[test]
    fn the_key_tree_toggle_icons_are_registered() {
        for icon in [IconName::List, IconName::Regex] {
            let path = icon.path();
            assert!(
                Assets.load(path.as_ref()).expect("load").is_some(),
                "the {path} icon is not bundled"
            );
        }
    }
}
