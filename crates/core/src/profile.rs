//! Portable migration profiles.
//!
//! A profile is a ZIP containing a small JSON manifest, optional exact addon
//! folders, and optional WoW saved-variable files. The importer validates the
//! complete archive before changing the destination. Network access is used
//! only for online entries which have no bundled snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;

use crate::config::{AppConfig, Theme};
use crate::engine::install::{self, InstallOutcome};
use crate::error::{Error, Result};
use crate::flavor::Flavor;
use crate::store::{AddonState, StateStore};
use crate::types::{AppCtx, Channel, FileSelect, ProviderKind, RemoteFile, RemoteMeta};

pub const PROFILE_FORMAT: &str = "addons-forever-profile";
const PROFILE_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct ProfileExportOptions {
    pub include_files: bool,
    pub include_settings: bool,
    pub include_saved_variables: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileImportOptions {
    pub apply_settings: bool,
    pub restore_saved_variables: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileExportReport {
    pub addons: usize,
    /// Number of installed addon files embedded in the archive.
    pub files: usize,
    pub saved_variables: usize,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ProfileImportReport {
    /// The destination configuration after applying portable settings. The
    /// caller remains responsible for saving it to the portable ini file.
    pub config: AppConfig,
    pub installed: usize,
    pub skipped: usize,
    pub failed: usize,
    pub warnings: Vec<String>,
    pub settings_applied: bool,
    pub saved_variables_restored: usize,
}

impl ProfileImportReport {
    pub fn updated_config(&self) -> &AppConfig {
        &self.config
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct ProfileManifest {
    format: String,
    version: u32,
    settings: Option<PortableSettings>,
    addons: Vec<ProfileAddon>,
    saved_variables: Vec<String>,
}

impl Default for ProfileManifest {
    fn default() -> Self {
        Self {
            format: PROFILE_FORMAT.to_string(),
            version: PROFILE_VERSION,
            settings: None,
            addons: Vec::new(),
            saved_variables: Vec::new(),
        }
    }
}

mod provider_key {
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::types::ProviderKind;

    pub fn serialize<S>(provider: &ProviderKind, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(provider.as_str())
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<ProviderKind, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        ProviderKind::from_key(&value)
            .or_else(|| ProviderKind::parse(&value))
            .ok_or_else(|| serde::de::Error::custom(format!("unknown provider: {value}")))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProfileAddon {
    #[serde(with = "provider_key")]
    provider: ProviderKind,
    external_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    folders: Vec<String>,
    #[serde(default)]
    bundled_folders: Vec<String>,
    #[serde(default)]
    settings: Option<ProfileAddonSettings>,
    #[serde(default)]
    installed_version: Option<String>,
    #[serde(default)]
    installed_file_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct ProfileAddonSettings {
    channel: Channel,
    ignored: bool,
    /// `manual` is the store's name for a source pin. Local pseudo-addons use
    /// it as their never-auto-update marker and are not persisted as pins.
    #[serde(alias = "pinned")]
    manual: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct PortableSettings {
    app: PortableAppSettings,
    updates: PortableUpdatesSettings,
    network: PortableNetworkSettings,
    ui: PortableUiSettings,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PortableAppSettings {
    flavor: Flavor,
    game_version: Option<String>,
}

impl Default for PortableAppSettings {
    fn default() -> Self {
        let cfg = AppConfig::default();
        Self {
            flavor: cfg.app.flavor,
            game_version: cfg.app.game_version,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PortableUpdatesSettings {
    /// This is deliberately global. Per-addon auto-update flags are retired.
    auto_update: bool,
    check_on_startup: bool,
    interval_minutes: u32,
    channel: Channel,
    keep_backups: bool,
    check_ttl_minutes: u32,
}

impl Default for PortableUpdatesSettings {
    fn default() -> Self {
        let cfg = AppConfig::default();
        Self {
            auto_update: cfg.updates.auto_update,
            check_on_startup: cfg.updates.check_on_startup,
            interval_minutes: cfg.updates.interval_minutes,
            channel: cfg.updates.channel,
            keep_backups: cfg.updates.keep_backups,
            check_ttl_minutes: cfg.updates.check_ttl_minutes,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PortableNetworkSettings {
    load_project_icons: bool,
}

impl Default for PortableNetworkSettings {
    fn default() -> Self {
        Self {
            load_project_icons: AppConfig::default().network.load_project_icons,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct PortableUiSettings {
    theme: Theme,
    scale: f32,
    minimize_to_tray: bool,
    scan_on_start: bool,
    sort_col: usize,
    sort_dir: bool,
    discover_sort_col: usize,
    discover_sort_dir: bool,
    auto_update_consent: bool,
    density: String,
}

impl Default for PortableUiSettings {
    fn default() -> Self {
        let cfg = AppConfig::default();
        Self {
            theme: cfg.ui.theme,
            scale: cfg.ui.scale,
            minimize_to_tray: cfg.ui.minimize_to_tray,
            scan_on_start: cfg.ui.scan_on_start,
            sort_col: cfg.ui.sort_col,
            sort_dir: cfg.ui.sort_dir,
            discover_sort_col: cfg.ui.discover_sort_col,
            discover_sort_dir: cfg.ui.discover_sort_dir,
            auto_update_consent: cfg.ui.auto_update_consent,
            density: cfg.ui.density,
        }
    }
}

fn valid_game_version(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

fn portable_settings(cfg: &AppConfig) -> PortableSettings {
    PortableSettings {
        app: PortableAppSettings {
            flavor: cfg.app.flavor,
            game_version: cfg
                .app
                .game_version
                .clone()
                .filter(|version| valid_game_version(version)),
        },
        updates: PortableUpdatesSettings {
            auto_update: cfg.updates.auto_update,
            check_on_startup: cfg.updates.check_on_startup,
            interval_minutes: cfg.updates.interval_minutes,
            channel: cfg.updates.channel,
            keep_backups: cfg.updates.keep_backups,
            check_ttl_minutes: cfg.updates.check_ttl_minutes,
        },
        network: PortableNetworkSettings {
            load_project_icons: cfg.network.load_project_icons,
        },
        ui: PortableUiSettings {
            theme: cfg.ui.theme,
            scale: cfg.ui.scale,
            minimize_to_tray: cfg.ui.minimize_to_tray,
            scan_on_start: cfg.ui.scan_on_start,
            sort_col: cfg.ui.sort_col,
            sort_dir: cfg.ui.sort_dir,
            discover_sort_col: cfg.ui.discover_sort_col,
            discover_sort_dir: cfg.ui.discover_sort_dir,
            auto_update_consent: cfg.ui.auto_update_consent,
            density: match cfg.ui.density.to_ascii_lowercase().as_str() {
                "comfortable" => "comfortable".into(),
                "compact" => "compact".into(),
                _ => "auto".into(),
            },
        },
    }
}

fn apply_portable_settings(cfg: &mut AppConfig, settings: &PortableSettings) -> Result<()> {
    if settings
        .app
        .game_version
        .as_deref()
        .is_some_and(|version| !valid_game_version(version))
    {
        return Err(archive_error("invalid control character in game_version"));
    }
    cfg.app.flavor = settings.app.flavor;
    if let Some(version) = settings.app.game_version.as_deref() {
        cfg.app.game_version = Some(version.to_string());
    }
    // update_repo and self_update are deliberately device-local. They are not
    // fields in PortableAppSettings, so an untrusted profile cannot redirect
    // self-update or enable automatic application updates.

    cfg.updates.auto_update = settings.updates.auto_update;
    cfg.updates.check_on_startup = settings.updates.check_on_startup;
    cfg.updates.interval_minutes = settings.updates.interval_minutes.clamp(5, 7 * 24 * 60);
    cfg.updates.channel = settings.updates.channel;
    cfg.updates.keep_backups = settings.updates.keep_backups;
    cfg.updates.check_ttl_minutes = settings.updates.check_ttl_minutes.min(60 * 24 * 30);

    // Credentials and offline mode are intentionally not present in the
    // portable type. Only this non-secret network preference is portable.
    cfg.network.load_project_icons = settings.network.load_project_icons;

    cfg.ui.theme = settings.ui.theme;
    cfg.ui.scale = settings.ui.scale.clamp(0.5, 2.5);
    cfg.ui.minimize_to_tray = settings.ui.minimize_to_tray;
    cfg.ui.scan_on_start = settings.ui.scan_on_start;
    cfg.ui.sort_col = settings.ui.sort_col.min(crate::config::UI_SORT_COL_MAX);
    cfg.ui.sort_dir = settings.ui.sort_dir;
    cfg.ui.discover_sort_col = settings
        .ui
        .discover_sort_col
        .min(crate::config::UI_SORT_COL_MAX);
    cfg.ui.discover_sort_dir = settings.ui.discover_sort_dir;
    cfg.ui.auto_update_consent = settings.ui.auto_update_consent;
    if matches!(
        settings.ui.density.to_ascii_lowercase().as_str(),
        "auto" | "comfortable" | "compact"
    ) {
        cfg.ui.density = settings.ui.density.to_ascii_lowercase();
    }
    // window_w/window_h are destination geometry and are not touched.
    Ok(())
}

fn zip_err(error: impl std::fmt::Display) -> Error {
    Error::Zip(error.to_string())
}

fn archive_error(message: impl Into<String>) -> Error {
    Error::Zip(message.into())
}

fn is_local(entry: &ProfileAddon) -> bool {
    entry.provider == ProviderKind::Zip && entry.external_id.starts_with("local:")
}

fn entry_key(entry: &ProfileAddon) -> String {
    AddonState::key(entry.provider, &entry.external_id)
}

fn valid_single_line(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

fn valid_external_id(value: &str) -> bool {
    !value.trim().is_empty()
        && valid_single_line(value)
        && !value.chars().any(|c| matches!(c, '[' | ']'))
}

fn safe_folder_name(name: &str) -> bool {
    install::is_safe_folder_name(name)
        && !name.contains(':')
        && !name.contains(';')
        && valid_single_line(name)
}

fn normalize_saved_name(name: &str) -> Option<String> {
    if !valid_single_line(name) {
        return None;
    }
    let name = name.trim();
    let stem = if name.len() >= 4 {
        match name.get(name.len() - 4..) {
            Some(suffix) if suffix.eq_ignore_ascii_case(".lua") => &name[..name.len() - 4],
            _ => name,
        }
    } else {
        name
    };
    if stem.is_empty()
        || stem == "."
        || stem == ".."
        || stem.chars().any(|c| matches!(c, '/' | '\\' | '\0' | ':'))
        || stem.starts_with('.')
    {
        return None;
    }
    Some(stem.to_string())
}

fn saved_name_key(name: &str) -> Option<String> {
    normalize_saved_name(name).map(|name| name.to_lowercase())
}

fn path_to_archive(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if part.is_empty()
            || part == "."
            || part == ".."
            || !valid_single_line(part)
            || part.chars().any(|c| matches!(c, '/' | '\\' | '\0' | ':'))
        {
            return None;
        }
        parts.push(part);
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn wtf_dir(addons_dir: &Path) -> Option<PathBuf> {
    if !addons_dir
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("AddOns"))
    {
        return None;
    }
    let interface = addons_dir.parent()?;
    if !interface
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("Interface"))
    {
        return None;
    }
    Some(interface.parent()?.join("WTF"))
}

#[derive(Clone, Debug)]
struct PlannedEntry {
    source: PathBuf,
    archive: String,
    directory: bool,
}

fn reserve_archive_entry(
    planned: &mut Vec<PlannedEntry>,
    total: &mut u128,
    source: PathBuf,
    archive: String,
    directory: bool,
    len: u64,
) -> Result<()> {
    // Reserve one slot for profile.json.
    if planned.len() >= install::MAX_ENTRIES - 1 {
        return Err(archive_error("profile has too many entries"));
    }
    if len > install::MAX_ENTRY_BYTES {
        return Err(archive_error(format!(
            "profile entry exceeds the size limit: {archive}"
        )));
    }
    *total = total.saturating_add(u128::from(len));
    if *total > install::MAX_UNPACKED_TOTAL {
        return Err(archive_error("profile unpacks beyond the size limit"));
    }
    planned.push(PlannedEntry {
        source,
        archive,
        directory,
    });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn plan_directory(
    root: &Path,
    relative: &str,
    addon_folder: &str,
    planned: &mut Vec<PlannedEntry>,
    total: &mut u128,
    file_count: &mut usize,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let mut pending = vec![(root.to_path_buf(), relative.to_string())];
    while let Some((dir, relative)) = pending.pop() {
        let archive = if relative.is_empty() {
            format!("addons/{addon_folder}/")
        } else {
            format!("addons/{addon_folder}/{relative}/")
        };
        reserve_archive_entry(planned, total, dir.clone(), archive, true, 0)?;

        let mut children = std::fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = child.file_name();
            let Some(name) = name.to_str() else {
                warnings.push(format!("skipped a non-UTF-8 file in {addon_folder}"));
                continue;
            };
            if name.is_empty()
                || name == "."
                || name == ".."
                || !valid_single_line(name)
                || name.contains(['/', '\\', '\0', ':'])
            {
                warnings.push(format!(
                    "skipped unsafe file name {name:?} in {addon_folder}"
                ));
                continue;
            }
            let child_relative = if relative.is_empty() {
                name.to_string()
            } else {
                format!("{relative}/{name}")
            };
            let path = child.path();
            let ft = child.file_type()?;
            if ft.is_symlink() {
                warnings.push(format!(
                    "skipped symlink {} in {addon_folder}",
                    child_relative
                ));
                continue;
            }
            if ft.is_dir() {
                pending.push((path, child_relative));
            } else if ft.is_file() {
                let len = child.metadata()?.len();
                let archive = format!("addons/{addon_folder}/{child_relative}");
                reserve_archive_entry(planned, total, path, archive, false, len)?;
                *file_count += 1;
            } else {
                warnings.push(format!(
                    "skipped special file {child_relative} in {addon_folder}"
                ));
            }
        }
    }
    Ok(())
}

fn addon_folder_available(
    addons_dir: &Path,
    folder: &str,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    if !safe_folder_name(folder) {
        return Err(archive_error(format!("unsafe addon folder name: {folder}")));
    }
    let path = addons_dir.join(folder);
    let ft = match std::fs::symlink_metadata(&path) {
        Ok(ft) => ft,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            warnings.push(format!(
                "addon folder {folder} is missing; no files embedded"
            ));
            return Ok(false);
        }
        Err(e) => return Err(e.into()),
    };
    if ft.is_symlink() || !ft.is_dir() {
        warnings.push(format!("addon folder {folder} is not a plain directory"));
        return Ok(false);
    }
    Ok(true)
}

fn plan_addon_folder(
    addons_dir: &Path,
    folder: &str,
    planned: &mut Vec<PlannedEntry>,
    total: &mut u128,
    file_count: &mut usize,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    if !addon_folder_available(addons_dir, folder, warnings)? {
        return Ok(false);
    }
    plan_directory(
        &addons_dir.join(folder),
        "",
        folder,
        planned,
        total,
        file_count,
        warnings,
    )?;
    Ok(true)
}

fn collect_saved_names(
    store: &StateStore,
    addons_dir: &Path,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut names = BTreeMap::new();
    for state in store.addons.values() {
        for folder in &state.folders {
            if !safe_folder_name(folder) {
                continue;
            }
            let dir = addons_dir.join(folder);
            if !std::fs::symlink_metadata(&dir).is_ok_and(|ft| ft.is_dir() && !ft.is_symlink()) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if !ft.is_file()
                    || path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_none_or(|ext| !ext.eq_ignore_ascii_case("toc"))
                {
                    continue;
                }
                let Ok(raw) = std::fs::read(&path) else {
                    continue;
                };
                let parsed = crate::toc::parse(&crate::toc::decode_text(&raw));
                for name in parsed.saved_vars.iter().chain(parsed.saved_chars.iter()) {
                    let Some(normalized) = normalize_saved_name(name) else {
                        warnings.push(format!(
                            "ignored unsafe saved-variable name {name:?} in {}",
                            path.display()
                        ));
                        continue;
                    };
                    names.entry(normalized.to_lowercase()).or_insert(normalized);
                }
            }
        }
    }
    names
}

fn saved_file_matches(relative: &str, names: &BTreeMap<String, String>) -> bool {
    let path = Path::new(relative);
    let Some(parent) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    if !(parent.eq_ignore_ascii_case("SavedVariables")
        || parent.eq_ignore_ascii_case("SavedVariablesPerCharacter"))
    {
        return false;
    }
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
    {
        return false;
    }
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    saved_name_key(stem).is_some_and(|key| names.contains_key(&key))
}

#[allow(clippy::too_many_arguments)]
fn collect_saved_files(
    dir: &Path,
    wtf: &Path,
    names: &BTreeMap<String, String>,
    found: &mut BTreeMap<String, PathBuf>,
    warnings: &mut Vec<String>,
    visited: &mut usize,
) -> Result<()> {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        *visited += 1;
        if *visited > install::MAX_ENTRIES {
            warnings.push(
                "saved-variable scan reached the entry limit; remaining files were skipped".into(),
            );
            return Ok(());
        }
        let mut entries = std::fs::read_dir(&dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            *visited += 1;
            if *visited > install::MAX_ENTRIES {
                warnings.push(
                    "saved-variable scan reached the entry limit; remaining files were skipped"
                        .into(),
                );
                return Ok(());
            }
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                pending.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(relative_path) = path.strip_prefix(wtf) else {
                continue;
            };
            let Some(relative) = path_to_archive(relative_path) else {
                continue;
            };
            if saved_file_matches(&relative, names) {
                found.insert(relative, path);
            }
        }
    }
    Ok(())
}

fn write_profile_zip(
    path: &Path,
    manifest: &ProfileManifest,
    planned: &[PlannedEntry],
) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile.zip");
    let temporary = parent.join(format!(".{file_name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| -> Result<()> {
        let file = std::fs::File::create(&temporary)?;
        let mut zip = zip::ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("profile.json", options).map_err(zip_err)?;
        serde_json::to_writer_pretty(&mut zip, manifest)?;
        zip.write_all(b"\n")?;
        for entry in planned {
            if entry.directory {
                zip.add_directory(entry.archive.as_str(), options)
                    .map_err(zip_err)?;
                continue;
            }
            zip.start_file(entry.archive.as_str(), options)
                .map_err(zip_err)?;
            let input = std::fs::File::open(&entry.source)?;
            let mut limited = input.take(install::MAX_ENTRY_BYTES + 1);
            let written = std::io::copy(&mut limited, &mut zip)?;
            if written > install::MAX_ENTRY_BYTES {
                return Err(archive_error(format!(
                    "profile entry exceeds the size limit: {}",
                    entry.archive
                )));
            }
        }
        let output = zip.finish().map_err(zip_err)?;
        drop(output);
        Ok(())
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temporary, path)?;
    Ok(())
}

/// Export all tracked addon rows, including local pseudo-addons.
pub fn export_profile(
    store: &StateStore,
    cfg: &AppConfig,
    addons_dir: &Path,
    path: &Path,
    options: ProfileExportOptions,
) -> Result<ProfileExportReport> {
    let mut report = ProfileExportReport {
        addons: store.addons.len(),
        ..Default::default()
    };
    let mut warnings = Vec::new();
    let mut planned = Vec::new();
    let mut total = 0u128;
    let mut manifest_addons = Vec::with_capacity(store.addons.len());
    let mut saved_names = BTreeMap::new();
    if options.include_saved_variables {
        saved_names = collect_saved_names(store, addons_dir, &mut warnings);
    }

    for state in store.addons.values() {
        // A snapshot is all-or-nothing. Check every folder before planning any
        // files so an incomplete entry cannot leave orphaned archive folders.
        let mut complete = options.include_files;
        if options.include_files {
            for folder in &state.folders {
                if !safe_folder_name(folder) {
                    return Err(archive_error(format!("unsafe addon folder name: {folder}")));
                }
                if !addon_folder_available(addons_dir, folder, &mut warnings)? {
                    complete = false;
                }
            }
        }
        let mut bundled_folders = Vec::new();
        if complete {
            for folder in &state.folders {
                if !plan_addon_folder(
                    addons_dir,
                    folder,
                    &mut planned,
                    &mut total,
                    &mut report.files,
                    &mut warnings,
                )? {
                    return Err(archive_error(format!(
                        "addon folder {folder} changed during profile export"
                    )));
                }
                bundled_folders.push(folder.clone());
            }
        } else if options.include_files && is_local_state(state) {
            warnings.push(format!(
                "local addon {} has no complete file snapshot and will be skipped on import",
                state.name
            ));
        }
        let external_id = portable_external_id(state);
        if external_id != state.external_id {
            warnings.push(format!(
                "removed credentials or signed query data from the Zip reference for {}",
                state.name
            ));
        }
        manifest_addons.push(ProfileAddon {
            provider: state.provider,
            external_id,
            name: state.name.clone(),
            folders: state.folders.clone(),
            bundled_folders,
            settings: options.include_settings.then_some(ProfileAddonSettings {
                channel: state.channel,
                ignored: state.ignored,
                manual: state.manual,
            }),
            installed_version: state.installed_version.clone(),
            installed_file_id: portable_installed_file_id(state),
        });
    }

    if options.include_saved_variables {
        if let Some(wtf) = wtf_dir(addons_dir) {
            if std::fs::symlink_metadata(&wtf).is_ok_and(|ft| ft.is_dir() && !ft.is_symlink())
                && !saved_names.is_empty()
            {
                let mut found = BTreeMap::new();
                collect_saved_files(&wtf, &wtf, &saved_names, &mut found, &mut warnings, &mut 0)?;
                for (relative, source) in found {
                    let len = std::fs::metadata(&source)?.len();
                    reserve_archive_entry(
                        &mut planned,
                        &mut total,
                        source,
                        format!("saved-variables/{relative}"),
                        false,
                        len,
                    )?;
                    report.saved_variables += 1;
                }
            }
        } else {
            warnings.push("could not derive the WTF directory from the AddOns path".into());
        }
    }

    let manifest = ProfileManifest {
        format: PROFILE_FORMAT.to_string(),
        version: PROFILE_VERSION,
        settings: options.include_settings.then_some(portable_settings(cfg)),
        addons: manifest_addons,
        saved_variables: saved_names.into_values().collect(),
    };
    validate_manifest(&manifest)?;
    write_profile_zip(path, &manifest, &planned)?;
    for warning in &warnings {
        tracing::warn!("profile export: {warning}");
    }
    report.warnings = warnings;
    Ok(report)
}

fn is_local_state(state: &AddonState) -> bool {
    state.is_local_pseudo()
}

fn portable_installed_file_id(state: &AddonState) -> Option<String> {
    let id = state.installed_file_id.clone()?;
    if state.provider != ProviderKind::Zip {
        return Some(id);
    }
    let raw = id.trim();
    let sensitive = raw.contains(['?', '#', '@'])
        || raw.to_ascii_lowercase().contains("token")
        || raw.to_ascii_lowercase().contains("secret");
    if sensitive {
        return None;
    }
    if let Ok(url) = reqwest::Url::parse(raw) {
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
    }
    Some(id)
}

fn portable_external_id(state: &AddonState) -> String {
    if state.provider != ProviderKind::Zip || state.is_local_pseudo() {
        return state.external_id.clone();
    }
    let raw = state.external_id.trim();
    let Ok(url) = reqwest::Url::parse(raw) else {
        // A malformed Zip id is already unusable by the provider. Do not copy
        // possible credentials or signed query data into a profile.
        if raw.contains(['?', '#', '@'])
            || raw.to_ascii_lowercase().contains("token")
            || raw.to_ascii_lowercase().contains("secret")
        {
            return "https://invalid.invalid/unavailable.zip".into();
        }
        return state.external_id.clone();
    };
    // A signed URL is not a durable provider reference. Keep the addon in the
    // manifest, but mark its remote source unavailable instead of silently
    // stripping a query and downloading a different resource.
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return "https://invalid.invalid/unavailable.zip".into();
    }
    state.external_id.clone()
}

#[derive(Clone, Debug)]
struct ValidatedEntry {
    index: usize,
    name: String,
    directory: bool,
}

#[derive(Clone, Debug)]
struct ValidatedArchive {
    manifest: ProfileManifest,
    entries: Vec<ValidatedEntry>,
    addon_folders: BTreeMap<String, String>,
    saved_files: Vec<String>,
}

fn normalize_archive_name(raw: &str) -> Result<String> {
    if !valid_single_line(raw)
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || Path::new(raw).is_absolute()
        || (raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':')
    {
        return Err(archive_error(format!("unsafe profile entry path: {raw}")));
    }
    let normalized = raw.strip_suffix('/').unwrap_or(raw);
    if normalized.is_empty() {
        return Err(archive_error("profile contains an empty entry path"));
    }
    for component in normalized.split('/') {
        if component.is_empty()
            || component == "."
            || component == ".."
            || component.contains(['\\', ':'])
        {
            return Err(archive_error(format!("unsafe profile entry path: {raw}")));
        }
    }
    Ok(normalized.to_string())
}

fn validate_manifest(manifest: &ProfileManifest) -> Result<()> {
    if manifest.format != PROFILE_FORMAT || manifest.version != PROFILE_VERSION {
        return Err(archive_error(
            "unsupported profile manifest format or version",
        ));
    }
    if manifest.addons.len() > install::MAX_ENTRIES {
        return Err(archive_error("profile contains too many addons"));
    }
    let mut keys = BTreeSet::new();
    let mut folder_owners = BTreeMap::new();
    let mut saved_names = BTreeSet::new();
    for name in &manifest.saved_variables {
        let Some(normalized) = normalize_saved_name(name) else {
            return Err(archive_error(format!("unsafe saved-variable name: {name}")));
        };
        if !saved_names.insert(normalized.to_lowercase()) {
            return Err(archive_error(
                "profile contains duplicate saved-variable names",
            ));
        }
    }
    for entry in &manifest.addons {
        if !valid_external_id(&entry.external_id) {
            return Err(archive_error("profile contains an unsafe external id"));
        }
        if !valid_single_line(&entry.name)
            || entry
                .installed_version
                .as_deref()
                .is_some_and(|value| !valid_single_line(value))
            || entry
                .installed_file_id
                .as_deref()
                .is_some_and(|value| !valid_single_line(value))
        {
            return Err(archive_error(
                "profile contains a control character in addon metadata",
            ));
        }
        let key = entry_key(entry).to_lowercase();
        if !keys.insert(key.clone()) {
            return Err(archive_error("profile contains duplicate addon keys"));
        }
        let mut folders = BTreeSet::new();
        for folder in &entry.folders {
            if !safe_folder_name(folder) || !folders.insert(folder.to_lowercase()) {
                return Err(archive_error(format!(
                    "unsafe or duplicate folder: {folder}"
                )));
            }
            if folder_owners
                .insert(folder.to_lowercase(), key.clone())
                .is_some()
            {
                return Err(archive_error(format!(
                    "folder {folder} is owned by more than one addon"
                )));
            }
        }
        let mut bundled = BTreeSet::new();
        for folder in &entry.bundled_folders {
            if !entry.folders.iter().any(|f| f.eq_ignore_ascii_case(folder))
                || !bundled.insert(folder.to_lowercase())
            {
                return Err(archive_error(format!(
                    "invalid bundled folder {} for {}",
                    folder, entry.external_id
                )));
            }
        }
    }
    Ok(())
}

fn validate_archive(path: &Path) -> Result<ValidatedArchive> {
    let file = std::fs::File::open(path).map_err(zip_err)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_err)?;
    archive.validate_header_consistency().map_err(zip_err)?;
    if archive.len() > install::MAX_ENTRIES {
        return Err(archive_error("profile has too many entries"));
    }
    if let Some(total) = archive.decompressed_size() {
        if total > install::MAX_UNPACKED_TOTAL {
            return Err(archive_error("profile unpacks beyond the size limit"));
        }
    }

    let mut entries = Vec::new();
    let mut names = BTreeSet::new();
    let mut manifest_bytes = None;
    let mut addon_folders = BTreeMap::new();
    let mut saved_files = Vec::new();
    for index in 0..archive.len() {
        let zf = archive.by_index(index).map_err(zip_err)?;
        let raw = zf.name().map_err(zip_err)?.into_owned();
        let normalized = normalize_archive_name(&raw)?;
        let directory = zf.is_dir();
        let duplicate_key = normalized.to_lowercase();
        if !names.insert(duplicate_key) {
            return Err(archive_error(format!("duplicate profile entry: {raw}")));
        }
        if zf.is_symlink() {
            return Err(archive_error(format!(
                "symlink entries are not allowed: {raw}"
            )));
        }
        if zf.size() > install::MAX_ENTRY_BYTES {
            return Err(archive_error(format!("profile entry is too large: {raw}")));
        }

        if normalized == "profile.json" {
            if directory {
                return Err(archive_error("profile.json must be a file"));
            }
            let mut bytes = Vec::new();
            let mut limited = zf.take(MAX_MANIFEST_BYTES as u64 + 1);
            limited.read_to_end(&mut bytes)?;
            if bytes.len() > MAX_MANIFEST_BYTES {
                return Err(archive_error("profile manifest is too large"));
            }
            manifest_bytes = Some(bytes);
        } else if normalized == "addons" || normalized == "saved-variables" {
            if !directory {
                return Err(archive_error(
                    "profile archive root markers must be directories",
                ));
            }
        } else if let Some(rest) = normalized.strip_prefix("addons/") {
            let mut parts = rest.split('/');
            let folder = parts.next().unwrap_or_default();
            if !safe_folder_name(folder) {
                return Err(archive_error(format!("unsafe addon folder: {folder}")));
            }
            if parts.next().is_none() && !directory {
                return Err(archive_error(
                    "addon archive entries must be inside a folder",
                ));
            }
            let folder_key = folder.to_lowercase();
            if addon_folders
                .get(&folder_key)
                .is_some_and(|existing| existing != folder)
            {
                return Err(archive_error(format!(
                    "profile contains case-variant addon folders: {folder}"
                )));
            }
            addon_folders.insert(folder_key, folder.to_string());
        } else if let Some(rest) = normalized.strip_prefix("saved-variables/") {
            if directory {
                continue;
            }
            let path = Path::new(rest);
            if !saved_file_matches_shape(rest) || path.parent().and_then(Path::file_name).is_none()
            {
                return Err(archive_error(format!(
                    "saved-variable entry is not a SavedVariables Lua file: {raw}"
                )));
            }
            saved_files.push(rest.to_string());
        } else {
            return Err(archive_error(format!("unknown profile entry: {raw}")));
        }
        entries.push(ValidatedEntry {
            index,
            name: normalized,
            directory,
        });
    }

    let bytes = manifest_bytes.ok_or_else(|| archive_error("profile.json is missing"))?;
    let manifest: ProfileManifest = serde_json::from_slice(&bytes)?;
    validate_manifest(&manifest)?;
    for entry in &manifest.addons {
        for folder in &entry.bundled_folders {
            if !addon_folders.contains_key(&folder.to_lowercase()) {
                return Err(archive_error(format!(
                    "manifest lists bundled folder {folder}, but the archive does not contain it"
                )));
            }
        }
    }
    let declared: BTreeMap<String, String> = manifest
        .saved_variables
        .iter()
        .filter_map(|name| {
            normalize_saved_name(name).map(|normalized| (normalized.to_lowercase(), normalized))
        })
        .collect();
    for relative in &saved_files {
        if !saved_file_matches(relative, &declared) {
            return Err(archive_error(format!(
                "saved-variable file is not declared by the manifest: {relative}"
            )));
        }
    }
    for (key, folder) in &addon_folders {
        let owners: Vec<&ProfileAddon> = manifest
            .addons
            .iter()
            .filter(|entry| {
                entry
                    .bundled_folders
                    .iter()
                    .any(|bundled| bundled.to_lowercase() == *key)
            })
            .collect();
        if owners.len() != 1 {
            return Err(archive_error(format!(
                "archived addon folder {folder} is not owned by exactly one bundled entry"
            )));
        }
    }
    Ok(ValidatedArchive {
        manifest,
        entries,
        addon_folders,
        saved_files,
    })
}

fn saved_file_matches_shape(relative: &str) -> bool {
    let path = Path::new(relative);
    let Some(parent) = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
    else {
        return false;
    };
    (parent.eq_ignore_ascii_case("SavedVariables")
        || parent.eq_ignore_ascii_case("SavedVariablesPerCharacter"))
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lua"))
}

fn extract_archive(path: &Path, destination: &Path, validated: &ValidatedArchive) -> Result<()> {
    let file = std::fs::File::open(path).map_err(zip_err)?;
    let mut archive = zip::ZipArchive::new(file).map_err(zip_err)?;
    std::fs::create_dir_all(destination)?;
    let root = destination.canonicalize()?;
    let mut total = 0u128;
    for entry in &validated.entries {
        let relative = Path::new(&entry.name);
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(archive_error("unsafe extracted profile path"));
        }
        let target = destination.join(relative);
        if !target.starts_with(destination) {
            return Err(archive_error("profile entry escapes the extraction root"));
        }
        if entry.directory {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        let parent = target.parent().unwrap_or(&root);
        std::fs::create_dir_all(parent)?;
        if !parent.canonicalize()?.starts_with(&root) {
            return Err(archive_error("profile entry escapes the extraction root"));
        }
        let zf = archive.by_index(entry.index).map_err(zip_err)?;
        if zf.is_symlink() {
            return Err(archive_error(format!(
                "symlink entries are not allowed during extraction: {}",
                entry.name
            )));
        }
        let mut output = std::fs::File::create(&target)?;
        let mut limited = zf.take(install::MAX_ENTRY_BYTES + 1);
        let written = std::io::copy(&mut limited, &mut output)?;
        if written > install::MAX_ENTRY_BYTES {
            return Err(archive_error("profile entry exceeds the size limit"));
        }
        total = total.saturating_add(u128::from(written));
        if total > install::MAX_UNPACKED_TOTAL {
            return Err(archive_error("profile unpacks beyond the size limit"));
        }
    }
    Ok(())
}

fn blank_state(entry: &ProfileAddon) -> AddonState {
    AddonState {
        key: entry_key(entry),
        provider: entry.provider,
        external_id: entry.external_id.clone(),
        name: entry.name.clone(),
        site_url: None,
        repo_url: None,
        icon_url: None,
        folders: entry.folders.clone(),
        fingerprints: Vec::new(),
        installed_version: entry.installed_version.clone(),
        size_bytes: 0,
        installed_file_id: entry.installed_file_id.clone(),
        channel: Channel::Stable,
        auto_update: false,
        ignored: false,
        manual: is_local(entry),
        cached_remote: None,
        cached_at: None,
        last_checked: None,
        provider_data: serde_json::Value::Null,
        pending_update: None,
    }
}

fn state_for_import(
    entry: &ProfileAddon,
    existing: Option<&AddonState>,
    cfg: &AppConfig,
    apply_settings: bool,
) -> AddonState {
    let mut state = existing.cloned().unwrap_or_else(|| blank_state(entry));
    state.key = entry_key(entry);
    state.provider = entry.provider;
    state.external_id = entry.external_id.clone();
    state.name = if entry.name.is_empty() {
        entry.external_id.clone()
    } else {
        entry.name.clone()
    };
    state.folders = entry.folders.clone();
    if entry.installed_version.is_some() {
        state.installed_version = entry.installed_version.clone();
    }
    if entry.installed_file_id.is_some() {
        state.installed_file_id = entry.installed_file_id.clone();
    }
    if apply_settings {
        if let Some(settings) = &entry.settings {
            state.channel = settings.channel;
            state.ignored = settings.ignored;
            state.manual = settings.manual;
        } else if existing.is_none() {
            state.channel = cfg.updates.channel;
        }
        state.auto_update = cfg.updates.auto_update;
    } else if existing.is_none() {
        state.channel = cfg.updates.channel;
        state.auto_update = cfg.updates.auto_update;
    }
    if is_local(entry) {
        // Local pseudo rows are unmanaged references, never automatic update
        // candidates, regardless of whether portable settings were included.
        state.manual = true;
        state.auto_update = false;
    }
    state.pending_update = None;
    state
}

fn sync_config_entry(cfg: &mut AppConfig, entry: &ProfileAddon, state: &AddonState, apply: bool) {
    let key = entry_key(entry);
    let override_ = cfg.addons.entry(key).or_default();
    override_.provider = Some(state.provider);
    override_.external_id = Some(state.external_id.clone());
    override_.name = Some(state.name.clone());
    override_.folders = state.folders.clone();
    override_.installed_file_id = state.installed_file_id.clone();
    override_.installed_version = state.installed_version.clone();
    override_.auto_update = None;
    if apply {
        override_.channel = Some(state.channel);
        override_.ignored = Some(state.ignored);
        override_.pinned = state.manual && !state.is_local_pseudo();
    }
}

async fn install_remote(
    ctx: &AppCtx,
    store: &StateStore,
    entry: &ProfileAddon,
    state: &AddonState,
    addons_dir: &Path,
) -> Result<(InstallOutcome, RemoteMeta, RemoteFile)> {
    ctx.ensure_online()?;
    let registry = crate::providers::Registry::new(ctx);
    let provider = registry.get(entry.provider);
    let mut metas = provider
        .meta(ctx, std::slice::from_ref(&entry.external_id))
        .await?;
    // Keep the selected metadata owned while the provider and install pipeline
    // borrow it. A single response is accepted for providers which do not echo
    // the id verbatim.
    let meta = if let Some(index) = metas
        .iter()
        .position(|meta| meta.external_id == entry.external_id)
    {
        metas.remove(index)
    } else if metas.len() == 1 {
        metas.remove(0)
    } else {
        return Err(Error::NotFound(format!(
            "provider did not return metadata for {}",
            entry.external_id
        )));
    };
    let selection = FileSelect::from_cfg_channel(&ctx.cfg, state.channel);
    let file = provider.pick(&meta, &selection).ok_or_else(|| {
        Error::NotFound(format!(
            "no compatible file for {} on channel {}",
            entry.name, state.channel
        ))
    })?;
    let owned = store.folder_owners();
    let outcome = install::install(
        ctx,
        addons_dir,
        &meta,
        &file,
        &owned,
        &state.key,
        &mut |_| {},
    )
    .await?;
    Ok((outcome, meta, file))
}

fn ensure_plain_directory(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(ft) if ft.is_symlink() || !ft.is_dir() => Err(archive_error(format!(
            "not a plain directory: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(path)?;
            let ft = std::fs::symlink_metadata(path)?;
            if ft.is_symlink() || !ft.is_dir() {
                return Err(archive_error(format!(
                    "not a plain directory: {}",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn ensure_saved_parent(root: &Path, target: &Path) -> Result<()> {
    let relative = target
        .strip_prefix(root)
        .map_err(|_| archive_error("saved-variable target escapes the WTF directory"))?;
    let components: Vec<Component<'_>> = relative.components().collect();
    let mut current = root.to_path_buf();
    for component in components.iter().take(components.len().saturating_sub(1)) {
        let Component::Normal(part) = component else {
            return Err(archive_error("unsafe saved-variable path"));
        };
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(ft) if ft.is_symlink() || !ft.is_dir() => {
                return Err(archive_error(
                    "saved-variable parent is not a plain directory",
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current)?;
            }
            Err(e) => return Err(e.into()),
        }
        if !current.canonicalize()?.starts_with(root) {
            return Err(archive_error(
                "saved-variable parent escapes the WTF directory",
            ));
        }
    }
    Ok(())
}

struct SavedTarget {
    relative: String,
    source: PathBuf,
    target: PathBuf,
    backup: PathBuf,
    existed: bool,
    written: bool,
}

fn rollback_saved(targets: &mut [SavedTarget]) -> Vec<String> {
    let mut warnings = Vec::new();
    for item in targets.iter_mut().rev() {
        if !item.written {
            continue;
        }
        let result = (|| -> Result<()> {
            if item.target.exists() || item.target.symlink_metadata().is_ok() {
                std::fs::remove_file(&item.target)?;
            }
            if item.existed {
                std::fs::copy(&item.backup, &item.target)?;
            }
            item.written = false;
            Ok(())
        })();
        if let Err(error) = result {
            warnings.push(format!(
                "could not roll back saved variable {}: {error}",
                item.relative
            ));
        }
    }
    warnings
}

fn restore_saved_variables(
    addons_dir: &Path,
    scratch: &Path,
    validated: &ValidatedArchive,
) -> (usize, Vec<String>) {
    if validated.saved_files.is_empty() {
        return (0, Vec::new());
    }
    let Some(wtf) = wtf_dir(addons_dir) else {
        return (
            0,
            vec!["could not derive a safe WTF directory; saved variables were not restored".into()],
        );
    };
    let mut targets: Vec<SavedTarget> = Vec::new();
    let result = (|| -> Result<usize> {
        ensure_plain_directory(&wtf)?;
        let root = wtf.canonicalize()?;
        let backup_root = install::fa_tmp_dir(addons_dir)
            .join("profile-saved-variables")
            .join(uuid::Uuid::new_v4().to_string());
        ensure_plain_directory(&backup_root)?;
        // Validate every destination before writing the first file.
        for relative in &validated.saved_files {
            let source = scratch.join("saved-variables").join(relative);
            if !source.is_file() {
                return Err(archive_error(format!(
                    "saved variable is missing: {relative}"
                )));
            }
            let target = root.join(relative);
            ensure_saved_parent(&root, &target)?;
            if target
                .symlink_metadata()
                .is_ok_and(|ft| ft.is_symlink() || !ft.is_file())
            {
                return Err(archive_error(format!(
                    "unsafe saved-variable target: {relative}"
                )));
            }
            let backup = backup_root.join(relative);
            if let Some(parent) = backup.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let existed = target.is_file();
            if existed {
                std::fs::copy(&target, &backup)?;
            }
            targets.push(SavedTarget {
                relative: relative.clone(),
                source,
                target,
                backup,
                existed,
                written: false,
            });
        }
        for item in &mut targets {
            let parent = item.target.parent().unwrap_or(&root);
            let temporary = parent.join(format!(".fa-profile-{}.tmp", uuid::Uuid::new_v4()));
            std::fs::copy(&item.source, &temporary)?;
            // Mark the item before removing the old file. If the rename then
            // fails, rollback must restore this item as well as earlier ones.
            item.written = true;
            if item.target.exists() {
                std::fs::remove_file(&item.target)?;
            }
            if let Err(error) = std::fs::rename(&temporary, &item.target) {
                let _ = std::fs::remove_file(&temporary);
                return Err(error.into());
            }
        }
        Ok(targets.len())
    })();
    match result {
        Ok(count) => (count, Vec::new()),
        Err(error) => {
            let mut warnings = vec![format!("saved variables were not restored: {error}")];
            if targets.iter().any(|item| item.written) {
                warnings.extend(rollback_saved(&mut targets));
            }
            (0, warnings)
        }
    }
}

/// Import a profile. Malformed archives are fatal; per-addon install failures
/// are reported as warnings so one bad row does not abort the batch.
pub async fn import_profile(
    ctx: &AppCtx,
    store: &mut StateStore,
    addons_dir: &Path,
    path: &Path,
    options: ProfileImportOptions,
) -> Result<ProfileImportReport> {
    let validated = validate_archive(path)?;
    let scratch_root = install::fa_tmp_dir(addons_dir);
    ensure_plain_directory(&scratch_root)?;
    let scratch = scratch_root
        .join("profile-import")
        .join(uuid::Uuid::new_v4().to_string());
    if let Err(error) = extract_archive(path, &scratch, &validated) {
        let _ = std::fs::remove_dir_all(&scratch);
        return Err(error);
    }

    // Populate ownership from the destination's actual folders before any
    // install. This is deliberately local-only: unmanaged folders must not be
    // silently replaced by a profile snapshot or remote install.
    let folders = match crate::engine::scan::scan_local_walk(addons_dir, ctx.cfg.app.flavor).await {
        Ok(folders) => folders,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(error);
        }
    };
    let scan_report = crate::engine::scan::local_report(folders);
    crate::engine::scan::apply_scan_report(store, &scan_report, &ctx.cfg);

    let result = import_extracted(ctx, store, addons_dir, &scratch, &validated, options).await;
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

async fn import_extracted(
    ctx: &AppCtx,
    store: &mut StateStore,
    addons_dir: &Path,
    scratch: &Path,
    validated: &ValidatedArchive,
    options: ProfileImportOptions,
) -> Result<ProfileImportReport> {
    let mut report = ProfileImportReport {
        settings_applied: options.apply_settings
            && (validated.manifest.settings.is_some()
                || validated
                    .manifest
                    .addons
                    .iter()
                    .any(|entry| entry.settings.is_some())),
        ..Default::default()
    };
    let destination_addons = ctx.cfg.app.addons_dir.clone();
    let destination_auto_detect = ctx.cfg.app.auto_detect;
    let destination_update_repo = ctx.cfg.app.update_repo.clone();
    let destination_self_update = ctx.cfg.app.self_update;
    let mut config = (*ctx.cfg).clone();
    if options.apply_settings {
        if let Some(settings) = &validated.manifest.settings {
            if let Err(error) = apply_portable_settings(&mut config, settings) {
                report.warnings.push(format!(
                    "ignored imported app settings because game_version is unsafe: {error}"
                ));
            }
        }
    }
    // These are device-specific and must never be inherited from a profile.
    config.app.addons_dir = destination_addons.clone();
    config.app.auto_detect = destination_auto_detect;
    config.app.update_repo = destination_update_repo.clone();
    config.app.self_update = destination_self_update;
    let import_ctx = AppCtx {
        cfg: Arc::new(config.clone()),
        ..ctx.clone()
    };

    let mut skipped_local = Vec::new();
    for entry in &validated.manifest.addons {
        let key = entry_key(entry);
        // Archive validation guarantees every manifest bundle is present. Keep
        // the fallback as a defensive check; the snapshot installer will fail
        // rather than install a partial folder set if the invariant is broken.
        let bundled: Vec<String> = entry
            .bundled_folders
            .iter()
            .map(|folder| {
                validated
                    .addon_folders
                    .get(&folder.to_lowercase())
                    .cloned()
                    .unwrap_or_else(|| folder.clone())
            })
            .collect();
        if !bundled.is_empty() {
            let existing = store.addons.get(&key).cloned();
            let old_folders = existing
                .as_ref()
                .map(|state| state.folders.clone())
                .unwrap_or_default();
            let mut state =
                state_for_import(entry, existing.as_ref(), &config, options.apply_settings);
            let owned = store.folder_owners();
            let source = scratch.join("addons");
            match install::install_snapshot_folders(
                &import_ctx,
                addons_dir,
                &source,
                &bundled,
                &owned,
                &key,
            ) {
                Ok(outcome) => {
                    state.folders = outcome.folders.clone();
                    state.size_bytes = outcome.size_bytes;
                    if state.installed_version.is_none() {
                        state.installed_version = outcome.version.clone();
                    }
                    for folder in install::cleanup_dropped_roots(
                        addons_dir,
                        &old_folders,
                        &outcome.folders,
                        &owned,
                        &key,
                    ) {
                        report
                            .warnings
                            .push(format!("removed dropped folder {folder}"));
                    }
                    store.upsert(state.clone());
                    sync_config_entry(&mut config, entry, &state, options.apply_settings);
                    report.installed += 1;
                }
                Err(error) => {
                    report.failed += 1;
                    report.warnings.push(format!("{key}: {error}"));
                }
            }
            continue;
        }
        if is_local(entry) {
            report.skipped += 1;
            report.warnings.push(format!(
                "local addon {} without bundled files was skipped",
                entry.name
            ));
            skipped_local.push(entry.clone());
            continue;
        }

        let existing = store.addons.get(&key).cloned();
        let mut state = state_for_import(entry, existing.as_ref(), &config, options.apply_settings);
        let old_folders = existing
            .as_ref()
            .map(|state| state.folders.clone())
            .unwrap_or_default();
        let owned = store.folder_owners();
        match install_remote(&import_ctx, store, entry, &state, addons_dir).await {
            Ok((outcome, meta, file)) => {
                state.folders = outcome.folders.clone();
                state.installed_file_id = Some(file.file_id);
                state.installed_version = outcome.version.clone().or(Some(file.version));
                state.size_bytes = outcome.size_bytes;
                state.cached_remote = Some(meta);
                for folder in install::cleanup_dropped_roots(
                    addons_dir,
                    &old_folders,
                    &outcome.folders,
                    &owned,
                    &key,
                ) {
                    report
                        .warnings
                        .push(format!("removed dropped folder {folder}"));
                }
                store.upsert(state.clone());
                sync_config_entry(&mut config, entry, &state, options.apply_settings);
                report.installed += 1;
            }
            Err(error) => {
                report.failed += 1;
                report.warnings.push(format!("{key}: {error}"));
            }
        }
    }

    // A references-only local row is useful to the UI, but it must not reserve
    // a folder before another entry has had a chance to install. Add such rows
    // only after all real installs, and never overwrite an existing row or
    // introduce duplicate folder ownership.
    for entry in skipped_local {
        let key = entry_key(&entry);
        if store.addons.contains_key(&key) {
            continue;
        }
        let state = state_for_import(&entry, None, &config, options.apply_settings);
        let owners = store.folder_owners();
        if state
            .folders
            .iter()
            .any(|folder| owners.contains_key(&folder.to_lowercase()))
        {
            report.warnings.push(format!(
                "local addon {} was not added because its folder is already owned",
                entry.name
            ));
            continue;
        }
        store.upsert(state);
    }
    config.app.addons_dir = destination_addons;
    config.app.auto_detect = destination_auto_detect;
    config.app.update_repo = destination_update_repo;
    config.app.self_update = destination_self_update;

    if options.restore_saved_variables {
        let (count, warnings) = restore_saved_variables(addons_dir, scratch, validated);
        report.saved_variables_restored = count;
        report.warnings.extend(warnings);
    }
    report.config = config;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let addons = tmp
            .path()
            .join("_forever_")
            .join("Interface")
            .join("AddOns");
        std::fs::create_dir_all(&addons).unwrap();
        std::fs::create_dir_all(wtf_dir(&addons).unwrap()).unwrap();
        (tmp, addons)
    }

    fn state(provider: ProviderKind, id: &str, folder: &str) -> AddonState {
        let entry = ProfileAddon {
            provider,
            external_id: id.into(),
            name: folder.into(),
            folders: vec![folder.into()],
            bundled_folders: Vec::new(),
            settings: None,
            installed_version: Some("1.0.0".into()),
            installed_file_id: Some("file-1".into()),
        };
        blank_state(&entry)
    }

    fn context(cfg: AppConfig) -> AppCtx {
        AppCtx::new(Arc::new(cfg), "test")
    }

    fn write_addon(addons: &Path, folder: &str, saved: &[(&str, bool)]) {
        let dir = addons.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        let mut toc = format!("## Title: {folder}\n## Version: 1.0.0\n## Interface: 16001\n");
        for (name, per_character) in saved {
            toc.push_str(if *per_character {
                "## SavedVariablesPerCharacter: "
            } else {
                "## SavedVariables: "
            });
            toc.push_str(name);
            toc.push('\n');
        }
        std::fs::write(dir.join(format!("{folder}.toc")), toc).unwrap();
        std::fs::write(dir.join("Core.lua"), b"exact addon bytes\n").unwrap();
    }

    fn write_saved(wtf: &Path, relative: &str, bytes: &[u8]) {
        let path = wtf.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn read_manifest(path: &Path) -> (ProfileManifest, String, Vec<String>) {
        let file = std::fs::File::open(path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names = (0..archive.len())
            .map(|index| {
                let entry = archive.by_index(index).unwrap();
                entry.name().unwrap().into_owned()
            })
            .collect();
        let mut manifest_file = archive.by_name("profile.json").unwrap();
        let mut bytes = Vec::new();
        manifest_file.read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8(bytes.clone()).unwrap();
        let manifest = serde_json::from_slice(&bytes).unwrap();
        (manifest, text, names)
    }

    fn raw_zip(path: &Path, manifest: &ProfileManifest, extra: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default();
        zip.start_file("profile.json", options).unwrap();
        zip.write_all(&serde_json::to_vec(manifest).unwrap())
            .unwrap();
        for (name, bytes) in extra {
            zip.start_file(*name, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    fn local_manifest(folder: &str) -> ProfileManifest {
        ProfileManifest {
            addons: vec![ProfileAddon {
                provider: ProviderKind::Zip,
                external_id: format!("local:{folder}"),
                name: folder.into(),
                folders: vec![folder.into()],
                bundled_folders: vec![folder.into()],
                settings: None,
                installed_version: None,
                installed_file_id: None,
            }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn round_trip_online_local_settings_and_saved_variables() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Online", &[("OnlineDB", false)]);
        write_addon(&source_addons, "Local", &[("LocalChar", true)]);
        let source_wtf = wtf_dir(&source_addons).unwrap();
        write_saved(
            &source_wtf,
            "Account/acc/SavedVariables/OnlineDB.lua",
            b"account",
        );
        write_saved(
            &source_wtf,
            "Account/acc/Realm/SavedVariablesPerCharacter/LocalChar.lua",
            b"character",
        );
        write_saved(
            &source_wtf,
            "Account/acc/SavedVariables/Unrelated.lua",
            b"no",
        );

        let mut store = StateStore::default();
        let mut online = state(ProviderKind::Curse, "42", "Online");
        online.channel = Channel::Beta;
        online.ignored = true;
        online.manual = true;
        store.upsert(online);
        let mut local = state(ProviderKind::Zip, "local:Local", "Local");
        local.manual = true;
        store.upsert(local);

        let mut source_cfg = AppConfig::default();
        source_cfg.app.flavor = Flavor::ClassicEra;
        source_cfg.app.game_version = Some("1.15.9".into());
        source_cfg.app.addons_dir = Some("C:/source/private/AddOns".into());
        source_cfg.app.auto_detect = false;
        source_cfg.updates.auto_update = true;
        source_cfg.updates.channel = Channel::Alpha;
        source_cfg.network.curse_api_key = "curse-secret".into();
        source_cfg.network.github_token = "github-secret".into();
        source_cfg.network.wago_api_key = "wago-secret".into();
        source_cfg.network.offline = true;
        source_cfg.ui.theme = Theme::Dark;
        source_cfg.ui.window_w = 1234.0;

        let profile = _source_tmp.path().join("migration.zip");
        let exported = export_profile(
            &store,
            &source_cfg,
            &source_addons,
            &profile,
            ProfileExportOptions {
                include_files: true,
                include_settings: true,
                include_saved_variables: true,
            },
        )
        .unwrap();
        assert_eq!(exported.addons, 2);
        assert_eq!(exported.files, 4);
        assert_eq!(exported.saved_variables, 2);
        let (_, manifest_text, names) = read_manifest(&profile);
        for forbidden in [
            "curse-secret",
            "github-secret",
            "wago-secret",
            "curse_api_key",
            "github_token",
            "wago_api_key",
            "offline",
            "addons_dir",
            "window_w",
            "window_h",
            "C:/source/private",
        ] {
            assert!(!manifest_text.contains(forbidden), "leaked {forbidden}");
        }
        assert!(!names.iter().any(|name| name.ends_with("Unrelated.lua")));

        let mut dest_cfg = AppConfig::default();
        dest_cfg.app.addons_dir = Some(dest_addons.to_string_lossy().into_owned());
        dest_cfg.app.auto_detect = false;
        dest_cfg.network.github_token = "destination-secret".into();
        dest_cfg.network.offline = true;
        dest_cfg.ui.window_w = 777.0;
        let destination_path = dest_cfg.app.addons_dir.clone();
        let dest_wtf = wtf_dir(&dest_addons).unwrap();
        write_saved(
            &dest_wtf,
            "Account/acc/SavedVariables/Unrelated.lua",
            b"keep",
        );
        std::fs::create_dir_all(dest_addons.join("Online")).unwrap();
        std::fs::write(dest_addons.join("Online").join("Old.lua"), b"old").unwrap();

        let mut dest_store = StateStore::default();
        // The destination folder is already managed, so the offline ownership
        // scan does not classify it as an unmanaged folder that must be kept.
        dest_store.upsert(state(ProviderKind::Curse, "42", "Online"));
        let report = import_profile(
            &context(dest_cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions {
                apply_settings: true,
                restore_saved_variables: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(report.installed, 2);
        assert_eq!(report.skipped, 0);
        assert_eq!(report.failed, 0);
        assert!(report.settings_applied);
        assert_eq!(report.saved_variables_restored, 2);
        assert_eq!(
            std::fs::read(dest_addons.join("Online").join("Core.lua")).unwrap(),
            b"exact addon bytes\n"
        );
        assert!(!dest_addons.join("Online").join("Old.lua").exists());
        assert!(dest_addons.join("Local").join("Core.lua").is_file());
        assert_eq!(report.config.app.flavor, Flavor::ClassicEra);
        assert_eq!(report.config.app.game_version.as_deref(), Some("1.15.9"));
        assert_eq!(report.config.app.addons_dir, destination_path);
        assert!(!report.config.app.auto_detect);
        assert!(report.config.network.offline);
        assert_eq!(report.config.network.github_token, "destination-secret");
        assert_eq!(report.config.ui.window_w, 777.0);
        assert_eq!(report.config.ui.theme, Theme::Dark);
        assert_eq!(report.config.updates.channel, Channel::Alpha);
        assert!(report.config.updates.auto_update);
        assert_eq!(
            std::fs::read(dest_wtf.join("Account/acc/SavedVariables/OnlineDB.lua")).unwrap(),
            b"account"
        );
        assert_eq!(
            std::fs::read(
                dest_wtf.join("Account/acc/Realm/SavedVariablesPerCharacter/LocalChar.lua")
            )
            .unwrap(),
            b"character"
        );
        assert_eq!(
            std::fs::read(dest_wtf.join("Account/acc/SavedVariables/Unrelated.lua")).unwrap(),
            b"keep"
        );
        assert_eq!(dest_store.addons["curse:42"].channel, Channel::Beta);
        assert!(dest_store.addons["curse:42"].manual);
    }

    #[tokio::test]
    async fn references_only_local_entry_is_listed_and_skipped() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Local", &[]);
        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Zip, "local:Local", "Local"));
        let profile = _source_tmp.path().join("references.zip");
        export_profile(
            &store,
            &AppConfig::default(),
            &source_addons,
            &profile,
            ProfileExportOptions::default(),
        )
        .unwrap();
        let (manifest, _, _) = read_manifest(&profile);
        assert_eq!(manifest.addons.len(), 1);
        assert!(manifest.addons[0].bundled_folders.is_empty());

        let mut dest_store = StateStore::default();
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        let report = import_profile(
            &context(cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(report.installed, 0);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.failed, 0);
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("local")));
        assert!(!dest_addons.join("Local").exists());
        assert!(dest_store.addons.contains_key("zip:local:Local"));
        assert!(dest_store.addons["zip:local:Local"].manual);
        assert!(!dest_store.addons["zip:local:Local"].auto_update);
    }

    #[tokio::test]
    async fn saved_variables_are_filtered_and_restore_is_opt_in() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Local", &[("Declared", false)]);
        let source_wtf = wtf_dir(&source_addons).unwrap();
        write_saved(&source_wtf, "Account/a/SavedVariables/Declared.lua", b"new");
        write_saved(&source_wtf, "Account/a/SavedVariables/Other.lua", b"other");
        write_saved(&source_wtf, "Account/a/Misc/Declared.lua", b"misc");
        let mut store = StateStore::default();
        store.upsert(state(ProviderKind::Zip, "local:Local", "Local"));
        let profile = _source_tmp.path().join("saved.zip");
        let exported = export_profile(
            &store,
            &AppConfig::default(),
            &source_addons,
            &profile,
            ProfileExportOptions {
                include_files: false,
                include_settings: false,
                include_saved_variables: true,
            },
        )
        .unwrap();
        assert_eq!(exported.saved_variables, 1);
        let (_, _, names) = read_manifest(&profile);
        assert_eq!(
            names
                .iter()
                .filter(|name| name.starts_with("saved-variables/"))
                .count(),
            1
        );

        let dest_wtf = wtf_dir(&dest_addons).unwrap();
        write_saved(&dest_wtf, "Account/a/SavedVariables/Declared.lua", b"old");
        write_saved(&dest_wtf, "Account/a/SavedVariables/Other.lua", b"keep");
        let mut dest_store = StateStore::default();
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        let first = import_profile(
            &context(cfg.clone()),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(first.saved_variables_restored, 0);
        assert_eq!(
            std::fs::read(dest_wtf.join("Account/a/SavedVariables/Declared.lua")).unwrap(),
            b"old"
        );
        let second = import_profile(
            &context(cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions {
                apply_settings: false,
                restore_saved_variables: true,
            },
        )
        .await
        .unwrap();
        assert_eq!(second.saved_variables_restored, 1);
        assert_eq!(
            std::fs::read(dest_wtf.join("Account/a/SavedVariables/Declared.lua")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(dest_wtf.join("Account/a/SavedVariables/Other.lua")).unwrap(),
            b"keep"
        );
    }

    #[tokio::test]
    async fn hostile_paths_duplicates_and_symlinks_are_fatal() {
        let (_tmp, addons) = fixture();
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        for bad in ["addons/Good/../../evil.lua", "/tmp/evil.lua", "C:/evil.lua"] {
            let profile = _tmp.path().join("bad.zip");
            raw_zip(&profile, &local_manifest("Good"), &[(bad, b"bad")]);
            let result = import_profile(
                &context(cfg.clone()),
                &mut StateStore::default(),
                &addons,
                &profile,
                ProfileImportOptions::default(),
            )
            .await;
            assert!(result.is_err(), "{bad} was accepted");
        }

        let profile = _tmp.path().join("duplicate.zip");
        raw_zip(
            &profile,
            &local_manifest("Good"),
            &[
                ("addons/Good/Good.toc", b"one".as_slice()),
                ("addons/Good/gOOd.toc", b"two".as_slice()),
            ],
        );
        assert!(import_profile(
            &context(cfg.clone()),
            &mut StateStore::default(),
            &addons,
            &profile,
            ProfileImportOptions::default(),
        )
        .await
        .is_err());

        #[cfg(unix)]
        {
            let profile = _tmp.path().join("symlink.zip");
            let options = SimpleFileOptions::default();
            let file = std::fs::File::create(&profile).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("profile.json", options).unwrap();
            zip.write_all(&serde_json::to_vec(&local_manifest("Good")).unwrap())
                .unwrap();
            zip.add_symlink("addons/Good/Good.toc", "../outside", options)
                .unwrap();
            zip.finish().unwrap();
            assert!(import_profile(
                &context(cfg),
                &mut StateStore::default(),
                &addons,
                &profile,
                ProfileImportOptions::default(),
            )
            .await
            .is_err());
        }
    }

    #[tokio::test]
    async fn partial_failure_does_not_abort_or_clobber_foreign_folder() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Good", &[]);
        let mut source_store = StateStore::default();
        source_store.upsert(state(ProviderKind::Curse, "z", "Good"));
        source_store.upsert(state(ProviderKind::Zip, "local:Missing", "Missing"));
        let profile = _source_tmp.path().join("partial.zip");
        export_profile(
            &source_store,
            &AppConfig::default(),
            &source_addons,
            &profile,
            ProfileExportOptions {
                include_files: true,
                include_settings: false,
                include_saved_variables: false,
            },
        )
        .unwrap();

        std::fs::create_dir_all(dest_addons.join("Good")).unwrap();
        std::fs::write(dest_addons.join("Good").join("Old.lua"), b"old").unwrap();
        let mut dest_store = StateStore::default();
        // This key sorts before curse:z, so the pre-existing owner wins the
        // folder ownership map and the snapshot must be refused.
        dest_store.upsert(state(ProviderKind::Curse, "a", "Good"));
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        let report = import_profile(
            &context(cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.skipped, 1);
        assert_eq!(report.installed, 0);
        assert_eq!(
            std::fs::read(dest_addons.join("Good").join("Old.lua")).unwrap(),
            b"old"
        );
        assert!(!dest_addons.join("Good").join("Good.toc").exists());
    }

    #[test]
    fn provider_keys_and_incomplete_snapshots_are_safe() {
        for (kind, key, alias) in [
            (ProviderKind::WowInterface, "mmoui", "wowinterface"),
            (ProviderKind::WowUpHub, "hub", "wowuphub"),
        ] {
            let mut manifest = local_manifest("Good");
            let mut addon = manifest.addons.remove(0);
            addon.provider = kind;
            let encoded = serde_json::to_string(&addon).unwrap();
            assert!(encoded.contains(&format!("\"provider\":\"{key}\"")));
            let aliased = encoded.replace(key, alias);
            let decoded: ProfileAddon = serde_json::from_str(&aliased).unwrap();
            assert_eq!(decoded.provider, kind);
        }

        let (_tmp, addons) = fixture();
        write_addon(&addons, "Good", &[]);
        write_addon(&addons, "GoodLocal", &[]);
        let mut store = StateStore::default();
        let mut online = state(ProviderKind::Curse, "online", "Good");
        online.folders = vec!["Good".into(), "Missing".into()];
        store.upsert(online);
        let mut local = state(ProviderKind::Zip, "local:Local", "GoodLocal");
        local.folders = vec!["GoodLocal".into(), "MissingLocal".into()];
        store.upsert(local);
        let profile = _tmp.path().join("incomplete.zip");
        let report = export_profile(
            &store,
            &AppConfig::default(),
            &addons,
            &profile,
            ProfileExportOptions {
                include_files: true,
                include_settings: false,
                include_saved_variables: false,
            },
        )
        .unwrap();
        assert!(!report.warnings.is_empty());
        let (manifest, _, names) = read_manifest(&profile);
        assert!(manifest
            .addons
            .iter()
            .all(|entry| entry.bundled_folders.is_empty()));
        assert!(!names.iter().any(|name| name.starts_with("addons/")));
    }

    #[test]
    fn manifest_rejects_ini_hostile_strings_but_allows_unicode() {
        let mut base = local_manifest("Good");
        base.addons[0].bundled_folders.clear();
        for bad in ["bad\nid", "bad\rid", "bad\0id", "bad[id", "bad]id"] {
            let mut manifest = base.clone();
            manifest.addons[0].external_id = bad.into();
            assert!(validate_manifest(&manifest).is_err(), "accepted {bad:?}");
        }
        for bad in ["bad\nname", "bad\0name"] {
            let mut manifest = base.clone();
            manifest.addons[0].name = bad.into();
            assert!(validate_manifest(&manifest).is_err());
            manifest = base.clone();
            manifest.addons[0].installed_version = Some(bad.into());
            assert!(validate_manifest(&manifest).is_err());
            manifest = base.clone();
            manifest.addons[0].installed_file_id = Some(bad.into());
            assert!(validate_manifest(&manifest).is_err());
        }
        for bad in ["Bad;Folder", "Bad\nFolder", "Bad\0Folder"] {
            let mut manifest = base.clone();
            manifest.addons[0].folders = vec![bad.into()];
            assert!(validate_manifest(&manifest).is_err(), "accepted {bad:?}");
        }
        let mut manifest = base.clone();
        manifest.saved_variables = vec!["Bad\nName".into()];
        assert!(validate_manifest(&manifest).is_err());

        let mut valid = base;
        valid.addons[0].provider = ProviderKind::Zip;
        valid.addons[0].external_id = "https://example.com/addon.zip".into();
        valid.addons[0].name = "Addön 🚀".into();
        valid.addons[0].installed_version = Some("1.0-β".into());
        valid.addons[0].installed_file_id = Some("fichier-λ".into());
        valid.saved_variables = vec!["Déclare".into()];
        assert!(validate_manifest(&valid).is_ok());
    }

    #[tokio::test]
    async fn self_update_and_unsafe_game_version_stay_device_local() {
        let (_tmp, addons) = fixture();
        let mut source = AppConfig::default();
        source.app.update_repo = Some("attacker/repo".into());
        source.app.self_update = true;
        source.app.game_version = Some("1.60.1".into());
        let profile = _tmp.path().join("settings.zip");
        export_profile(
            &StateStore::default(),
            &source,
            &addons,
            &profile,
            ProfileExportOptions {
                include_files: false,
                include_settings: true,
                include_saved_variables: false,
            },
        )
        .unwrap();
        let (manifest, text, _) = read_manifest(&profile);
        assert!(!text.contains("update_repo"));
        assert!(!text.contains("self_update"));
        assert!(!text.contains("attacker/repo"));

        let mut hostile = manifest;
        hostile.settings.as_mut().unwrap().app.game_version =
            Some("bad\n[network]\noffline = true".into());
        let hostile_profile = _tmp.path().join("hostile-settings.zip");
        let no_entries: &[(&str, &[u8])] = &[];
        raw_zip(&hostile_profile, &hostile, no_entries);
        let mut destination = AppConfig::default();
        destination.app.addons_dir = Some(addons.to_string_lossy().into_owned());
        destination.app.game_version = Some("1.60.1".into());
        destination.app.update_repo = Some("destination/repo".into());
        destination.app.self_update = false;
        destination.network.offline = true;
        let report = import_profile(
            &context(destination),
            &mut StateStore::default(),
            &addons,
            &hostile_profile,
            ProfileImportOptions {
                apply_settings: true,
                restore_saved_variables: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(report.config.app.game_version.as_deref(), Some("1.60.1"));
        assert_eq!(
            report.config.app.update_repo.as_deref(),
            Some("destination/repo")
        );
        assert!(!report.config.app.self_update);
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("game_version")));
    }

    #[tokio::test]
    async fn failed_remote_install_preserves_existing_state_and_config() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Good", &[]);
        let mut source_store = StateStore::default();
        source_store.upsert(state(ProviderKind::Curse, "z", "Good"));
        let profile = _source_tmp.path().join("reference.zip");
        export_profile(
            &source_store,
            &AppConfig::default(),
            &source_addons,
            &profile,
            ProfileExportOptions::default(),
        )
        .unwrap();

        write_addon(&dest_addons, "Good", &[]);
        let mut dest_store = StateStore::default();
        let mut existing = state(ProviderKind::Curse, "z", "Good");
        existing.name = "Keep me".into();
        existing.channel = Channel::Beta;
        existing.installed_version = Some("keep-version".into());
        dest_store.upsert(existing);
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        let report = import_profile(
            &context(cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions {
                apply_settings: true,
                restore_saved_variables: false,
            },
        )
        .await
        .unwrap();
        assert_eq!(report.failed, 1);
        let existing = &dest_store.addons["curse:z"];
        assert_eq!(existing.name, "Keep me");
        assert_eq!(existing.channel, Channel::Beta);
        assert_eq!(existing.installed_version.as_deref(), Some("keep-version"));
        assert!(!report.config.addons.contains_key("curse:z"));
    }

    #[tokio::test]
    async fn offline_scan_protects_unmanaged_destination_folders() {
        let (_source_tmp, source_addons) = fixture();
        let (_dest_tmp, dest_addons) = fixture();
        write_addon(&source_addons, "Good", &[]);
        let mut source_store = StateStore::default();
        source_store.upsert(state(ProviderKind::Curse, "z", "Good"));
        let profile = _source_tmp.path().join("snapshot.zip");
        export_profile(
            &source_store,
            &AppConfig::default(),
            &source_addons,
            &profile,
            ProfileExportOptions {
                include_files: true,
                include_settings: false,
                include_saved_variables: false,
            },
        )
        .unwrap();
        std::fs::create_dir_all(dest_addons.join("Good")).unwrap();
        std::fs::write(dest_addons.join("Good").join("Old.lua"), b"old").unwrap();
        let mut dest_store = StateStore::default();
        let mut cfg = AppConfig::default();
        cfg.network.offline = true;
        let report = import_profile(
            &context(cfg),
            &mut dest_store,
            &dest_addons,
            &profile,
            ProfileImportOptions::default(),
        )
        .await
        .unwrap();
        assert_eq!(report.failed, 1);
        assert!(dest_store.addons.contains_key("zip:local:Good"));
        assert_eq!(
            std::fs::read(dest_addons.join("Good").join("Old.lua")).unwrap(),
            b"old"
        );
        assert!(!dest_addons.join("Good").join("Good.toc").exists());
    }
}
