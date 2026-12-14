use crate::progress::ProgressIndicatorContext;
use crate::spinner::{IndicatorRenderer, LoadingIndicatorContext};
use crate::{Theme, ThemeColor, ThemeConfig, ThemeMode, ThemeSet, highlighter::HighlightTheme};
#[allow(unused)]
use anyhow::Result;
use gpui::{App, Global, IntoElement, SharedString, Window};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, LazyLock},
};

const DEFAULT_THEME: &str = include_str!("./default-theme.json");
pub(crate) static DEFAULT_THEME_COLORS: LazyLock<
    HashMap<ThemeMode, (Arc<ThemeColor>, Arc<HighlightTheme>)>,
> = LazyLock::new(|| {
    let mut colors = HashMap::new();

    let themes: Vec<ThemeConfig> = serde_json::from_str::<ThemeSet>(DEFAULT_THEME)
        .expect("Failed to parse themes/default.json")
        .themes;

    for theme in themes {
        let mut theme_color = ThemeColor::default();
        theme_color.apply_config(&theme, &ThemeColor::default());

        let highlight_theme = HighlightTheme {
            name: theme.name.to_string(),
            appearance: theme.mode,
            style: theme.highlight.unwrap_or_default(),
        };

        colors.insert(
            theme.mode,
            (Arc::new(theme_color), Arc::new(highlight_theme)),
        );
    }

    colors
});

pub(super) fn init(cx: &mut App) {
    cx.set_global(ThemeRegistry::default());
    ThemeRegistry::global_mut(cx).init_default_themes();

    // Observe changes to the theme registry to apply changes to the active theme
    cx.observe_global::<ThemeRegistry>(|cx| {
        let mode = Theme::global(cx).mode;
        let light_theme = Theme::global(cx).light_theme.name.clone();
        let dark_theme = Theme::global(cx).dark_theme.name.clone();

        if let Some(theme) = ThemeRegistry::global(cx)
            .themes()
            .get(&light_theme)
            .cloned()
        {
            Theme::global_mut(cx).light_theme = theme;
        }
        if let Some(theme) = ThemeRegistry::global(cx).themes().get(&dark_theme).cloned() {
            Theme::global_mut(cx).dark_theme = theme;
        }

        let theme_name = if mode.is_dark() {
            dark_theme
        } else {
            light_theme
        };

        tracing::info!("Reload active theme: {:?}...", theme_name);
        Theme::change(mode, None, cx);
        cx.refresh_windows();
    })
    .detach();
}

/// A file in the themes directory that did not load.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct ThemeLoadError {
    /// The theme file.
    pub path: PathBuf,
    /// Why it did not load: it could not be read, or is not a valid theme set.
    pub message: SharedString,
}

#[derive(Default, Debug)]
pub struct ThemeRegistry {
    themes_dir: PathBuf,
    default_themes: HashMap<ThemeMode, Rc<ThemeConfig>>,
    themes: HashMap<SharedString, Rc<ThemeConfig>>,
    /// The file in `themes_dir` each theme loaded from it came from.
    theme_paths: HashMap<SharedString, PathBuf>,
    /// The files in `themes_dir` that did not load, with why.
    failed_files: Vec<ThemeLoadError>,
    has_custom_themes: bool,
    loading_indicators: HashMap<SharedString, IndicatorRenderer<LoadingIndicatorContext>>,
    refresh_indicators: HashMap<SharedString, IndicatorRenderer<LoadingIndicatorContext>>,
    progress_indicators: HashMap<SharedString, IndicatorRenderer<ProgressIndicatorContext>>,
}

impl Global for ThemeRegistry {}

impl ThemeRegistry {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        cx.global_mut::<Self>()
    }

    /// Sets the default loading indicator for a named theme.
    ///
    /// Every default [`crate::spinner::Spinner`] uses this renderer while that
    /// theme is active, including spinners inside other components. Register
    /// both names when a theme has separate light and dark configurations.
    /// Registrations survive theme file reloads and may be made before a theme
    /// is loaded. Setting the same name replaces its previous renderer.
    ///
    /// The callback creates a fresh element for each use. It receives the
    /// requested size and optional text color and owns reduced-motion handling.
    /// Explicit `Spinner::icon` or `Spinner::ease` calls keep their own rendering.
    /// A callback returning a Spinner must set an explicit icon or easing to
    /// avoid recursively invoking itself.
    pub fn set_loading_indicator<E: IntoElement>(
        &mut self,
        theme: impl Into<SharedString>,
        render: impl Fn(LoadingIndicatorContext, &mut Window, &mut App) -> E + 'static,
    ) {
        self.loading_indicators
            .insert(theme.into(), IndicatorRenderer::new(render));
    }

    /// Removes a theme's loading indicator, restoring the built-in spinner.
    ///
    /// Returns whether a renderer was registered for that name.
    pub fn remove_loading_indicator(&mut self, theme: &str) -> bool {
        self.loading_indicators.remove(theme).is_some()
    }

    pub(crate) fn loading_indicator(
        &self,
        theme: &str,
    ) -> Option<IndicatorRenderer<LoadingIndicatorContext>> {
        self.loading_indicators.get(theme).cloned()
    }

    /// Registers/replaces the renderer for RefreshIndicator in a named theme.
    ///
    /// Independent of the spinner and other indicator registrations. Render fresh
    /// artwork, honor reduced motion, and do not return the same theme-aware
    /// component recursively. Register each light/dark theme name separately.
    /// Registrations survive theme-file reloads. Unregistered variants keep
    /// their built-in rendering. Progress artwork must fill its allocated frame.
    pub fn set_refresh_indicator<E: IntoElement>(
        &mut self,
        theme: impl Into<SharedString>,
        render: impl Fn(LoadingIndicatorContext, &mut Window, &mut App) -> E + 'static,
    ) {
        self.refresh_indicators
            .insert(theme.into(), IndicatorRenderer::new(render));
    }

    /// Removes the theme's refresh renderer, returning whether one existed.
    pub fn remove_refresh_indicator(&mut self, theme: &str) -> bool {
        self.refresh_indicators.remove(theme).is_some()
    }

    pub(crate) fn refresh_indicator(
        &self,
        theme: &str,
    ) -> Option<IndicatorRenderer<LoadingIndicatorContext>> {
        self.refresh_indicators.get(theme).cloned()
    }

    /// Registers/replaces the renderer for Progress and ProgressCircle in a named theme.
    ///
    /// Independent of the spinner and other indicator registrations. Render fresh
    /// artwork, honor reduced motion, and do not return the same theme-aware
    /// component recursively. Register each light/dark theme name separately.
    /// Registrations survive theme-file reloads. Unregistered variants keep
    /// their built-in rendering. Progress artwork must fill its allocated frame.
    pub fn set_progress_indicator<E: IntoElement>(
        &mut self,
        theme: impl Into<SharedString>,
        render: impl Fn(ProgressIndicatorContext, &mut Window, &mut App) -> E + 'static,
    ) {
        self.progress_indicators
            .insert(theme.into(), IndicatorRenderer::new(render));
    }

    /// Removes the theme's progress renderer, returning whether one existed.
    pub fn remove_progress_indicator(&mut self, theme: &str) -> bool {
        self.progress_indicators.remove(theme).is_some()
    }

    pub(crate) fn progress_indicator(
        &self,
        theme: &str,
    ) -> Option<IndicatorRenderer<ProgressIndicatorContext>> {
        self.progress_indicators.get(theme).cloned()
    }

    /// Watch themes directory.
    ///
    /// And reload themes to trigger the `on_load` callback.
    #[cfg(not(target_family = "wasm"))]
    pub fn watch_dir<F>(themes_dir: PathBuf, cx: &mut App, on_load: F) -> Result<()>
    where
        F: Fn(&mut App) + 'static,
    {
        Self::global_mut(cx).themes_dir = themes_dir.clone();

        // Load theme in the background.
        cx.spawn(async move |cx| {
            _ = cx.update(|cx| {
                if let Err(err) = Self::_watch_themes_dir(themes_dir, cx) {
                    tracing::error!("Failed to watch themes directory: {}", err);
                }

                Self::reload_themes(cx);
                on_load(cx);
            });
        })
        .detach();

        Ok(())
    }

    /// Returns a reference to the map of themes (including default themes).
    pub fn themes(&self) -> &HashMap<SharedString, Rc<ThemeConfig>> {
        &self.themes
    }

    /// Returns a sorted list of themes.
    pub fn sorted_themes(&self) -> Vec<&Rc<ThemeConfig>> {
        let mut themes = self.themes.values().collect::<Vec<_>>();
        // sort by is_default true first, then light first dark later, then by name case-insensitive
        themes.sort_by(|a, b| {
            b.is_default
                .cmp(&a.is_default)
                .then(a.mode.cmp(&b.mode))
                .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        themes
    }

    /// Returns the file in the themes directory the theme `name` was loaded
    /// from, or `None` for a default theme or one loaded from a string.
    pub fn theme_path(&self, name: &str) -> Option<&Path> {
        self.theme_paths.get(name).map(PathBuf::as_path)
    }

    /// Returns the files in the themes directory that did not load on the
    /// last reload, each with why: one that could not be read, or is not a
    /// valid theme set.
    pub fn failed_files(&self) -> &[ThemeLoadError] {
        &self.failed_files
    }

    /// Returns a reference to the map of default themes.
    pub fn default_themes(&self) -> &HashMap<ThemeMode, Rc<ThemeConfig>> {
        &self.default_themes
    }

    pub fn default_light_theme(&self) -> &Rc<ThemeConfig> {
        &self.default_themes[&ThemeMode::Light]
    }

    pub fn default_dark_theme(&self) -> &Rc<ThemeConfig> {
        &self.default_themes[&ThemeMode::Dark]
    }

    pub fn load_themes_from_str(&mut self, content: &str) -> anyhow::Result<()> {
        let theme_set = serde_json::from_str::<ThemeSet>(content)?;
        for theme in theme_set.themes {
            if !self.themes.contains_key(&theme.name) {
                let theme_name = theme.name.clone();
                self.themes.insert(theme_name, Rc::new(theme));
                self.has_custom_themes = true;
            }
        }
        Ok(())
    }

    fn init_default_themes(&mut self) {
        let default_themes: Vec<ThemeConfig> = serde_json::from_str::<ThemeSet>(DEFAULT_THEME)
            .expect("failed to parse default theme.")
            .themes;
        for theme in default_themes.into_iter() {
            if theme.mode.is_dark() {
                self.default_themes.insert(ThemeMode::Dark, Rc::new(theme));
            } else {
                self.default_themes.insert(ThemeMode::Light, Rc::new(theme));
            }
        }
        self.themes_dir = PathBuf::from("./themes");
        self.themes = self
            .default_themes
            .values()
            .map(|theme| {
                let name = theme.name.clone();
                (name, Rc::clone(theme))
            })
            .collect();
    }

    #[cfg(not(target_family = "wasm"))]
    fn _watch_themes_dir(themes_dir: PathBuf, cx: &mut App) -> anyhow::Result<()> {
        use notify::Watcher as _;

        if !themes_dir.exists() {
            std::fs::create_dir_all(&themes_dir)?;
        }

        let (tx, rx) = smol::channel::bounded(1);
        let mut watcher = notify::RecommendedWatcher::new(
            move |res: notify::Result<notify::Event>| match res {
                Ok(event) => {
                    let touched = event.need_rescan()
                        || matches!(
                            event.kind,
                            notify::EventKind::Any
                                | notify::EventKind::Create(_)
                                | notify::EventKind::Modify(_)
                                | notify::EventKind::Remove(_)
                        );
                    if touched {
                        let _ = tx.try_send(());
                    }
                }
                Err(err) => tracing::error!("Failed to receive theme event: {err}"),
            },
            notify::Config::default().with_follow_symlinks(false),
        )?;

        cx.spawn(async move |cx| {
            if let Err(err) = watcher.watch(&themes_dir, notify::RecursiveMode::NonRecursive) {
                match err.kind {
                    notify::ErrorKind::MaxFilesWatch => tracing::error!(
                        "Theme file watch limit reached, theme hot reload is disabled: {err}"
                    ),
                    _ => tracing::error!("Failed to watch themes directory: {err}"),
                }
            }

            while rx.recv().await.is_ok() {
                tracing::info!("Reloading themes...");
                _ = cx.update(Self::reload_themes);
            }
        })
        .detach();

        Ok(())
    }

    #[cfg(not(target_family = "wasm"))]
    fn reload_themes(cx: &mut App) {
        let registry = Self::global_mut(cx);
        match registry.reload() {
            Ok(_) => {
                tracing::info!("Themes reloaded successfully.");
            }
            Err(e) => tracing::error!("Failed to reload themes: {:?}", e),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    /// Reload themes from the `themes_dir`.
    fn reload(&mut self) -> Result<()> {
        let mut themes = vec![];
        self.failed_files.clear();

        if self.themes_dir.exists() {
            for entry in std::fs::read_dir(&self.themes_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("json") {
                    let read = std::fs::read_to_string(&path)
                        .map_err(|e| e.to_string())
                        .and_then(|content| {
                            serde_json::from_str::<ThemeSet>(&content).map_err(|e| e.to_string())
                        });
                    match read {
                        Ok(theme_set) => {
                            themes.extend(theme_set.themes.into_iter().map(|t| (t, path.clone())));
                        }
                        Err(e) => {
                            tracing::error!(
                                "ignored invalid theme file: {}, {}",
                                path.display(),
                                e
                            );
                            self.failed_files.push(ThemeLoadError {
                                path,
                                message: e.into(),
                            });
                        }
                    }
                }
            }
        }

        self.themes.clear();
        self.theme_paths.clear();
        for theme in self.default_themes.values() {
            self.themes
                .insert(theme.name.clone(), Rc::new((**theme).clone()));
        }

        for (theme, path) in themes.iter() {
            if self.themes.contains_key(&theme.name) {
                continue;
            }

            if theme.is_default {
                self.default_themes
                    .insert(theme.mode, Rc::new(theme.clone()));
            }

            self.has_custom_themes = true;
            self.theme_paths.insert(theme.name.clone(), path.clone());
            self.themes
                .insert(theme.name.clone(), Rc::new(theme.clone()));
        }

        Ok(())
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn reload_says_which_file_each_theme_came_from_and_which_did_not_load() {
        let dir = std::env::temp_dir().join(format!("gpui-kit-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("ocean.json");
        std::fs::write(
            &good,
            r#"{"name": "Ocean", "themes": [{"name": "Ocean Dark", "mode": "dark", "colors": {}}]}"#,
        )
        .unwrap();
        let bad = dir.join("broken.json");
        std::fs::write(&bad, "{ not json").unwrap();

        let mut registry = ThemeRegistry::default();
        registry.init_default_themes();
        registry.themes_dir = dir.clone();
        registry.reload().unwrap();

        assert_eq!(registry.theme_path("Ocean Dark"), Some(good.as_path()));
        let default = registry.default_dark_theme().name.clone();
        assert_eq!(registry.theme_path(&default), None);
        assert_eq!(registry.failed_files().len(), 1);
        assert_eq!(registry.failed_files()[0].path, bad);

        std::fs::remove_file(&bad).unwrap();
        registry.reload().unwrap();
        assert!(registry.failed_files().is_empty());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Every color key the default theme declares must reach a field: serde
    /// ignores an unknown key, so a stale spelling silently drops the color
    /// and the palette keeps its fallback instead.
    #[test]
    fn the_default_theme_declares_only_color_keys_the_schema_reads() {
        let raw: serde_json::Value = serde_json::from_str(DEFAULT_THEME).unwrap();
        for theme in raw["themes"].as_array().unwrap() {
            let declared = theme["colors"].as_object().unwrap();
            let config: ThemeConfig = serde_json::from_value(theme.clone()).unwrap();
            let parsed = serde_json::to_value(&config.colors).unwrap();
            let parsed = parsed.as_object().unwrap();

            let mut unknown = declared
                .keys()
                .filter(|key| parsed.get(key.as_str()).is_none_or(|value| value.is_null()))
                .map(String::as_str)
                .collect::<Vec<_>>();
            unknown.sort_unstable();
            assert!(
                unknown.is_empty(),
                "{} declares color keys the schema does not read: {unknown:?}",
                theme["name"]
            );
        }
    }
}
