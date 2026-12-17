use super::*;
use rufin_core::runtime::CacheKind;
use rufin_core::settings::{Settings, SettingsSection};

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new()
        .route("/api/preferences", get(read).post(write))
        .route(
            "/api/integrations/iroh-relay",
            get(iroh_relay).post(set_iroh_relay),
        )
        .route("/api/preferences/storage", get(storage).post(clear))
}

async fn iroh_relay(
    State(products): State<ProductHandles>,
) -> axum::Json<rufin_core::settings::IrohRelay> {
    axum::Json(products.settings.iroh_relay())
}

async fn set_iroh_relay(
    State(products): State<ProductHandles>,
    axum::Json(relay): axum::Json<rufin_core::settings::IrohRelay>,
) -> Result<StatusCode, Error> {
    crate::language::blocking(move || products.settings.set_iroh_relay(relay))
        .await
        .map_err(bad_request)?
        .map_err(bad_request)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The settings the browser's Preferences show, as JSON pointers into the stored settings. The
/// rest stay the host's: its window, tray, controller and secrets.
const SETTINGS: &[&str] = &[
    "/radio/show_suggested",
    "/radio/show_heard",
    "/radio/compact_cards",
    "/release_check_interval_hours",
    "/allow_permanent_delete",
    "/start_queue",
    "/start_restore",
    "/server_queue_saves",
    "/prefer_distinct_track_covers",
    "/use_sort_tags",
    "/folder_albums",
    "/split_featured_artists",
    "/fit_covers",
    "/external_metadata_enabled",
    "/cover_providers",
    "/artist_image_providers",
    "/fanart_api_key",
    "/external_lyrics_enabled",
    "/prefer_server_lyrics",
    "/karaoke_mode",
    "/external_lyrics_providers",
    "/translations",
    "/preferred_translation_language",
    "/show_furigana",
    "/show_romanization",
    "/lyrics_highlight_color",
    "/lyrics_font_family",
    "/lyrics_font_size",
    "/fullscreen_lyrics_font_family",
    "/fullscreen_lyrics_font_size",
    "/lyrics_alignment",
    "/inactive_lyrics_opacity",
    "/inactive_lyrics_scale",
    "/lyrics_line_spacing",
    "/reduce_motion",
    "/home/size",
    "/home/spacing",
    "/layout/default_profile/left_sidebar",
    "/layout/default_profile/right_sidebar",
    "/layout/narrow_enabled",
    "/layout/narrow_threshold",
    "/layout/narrow_profile/left_sidebar",
    "/layout/narrow_profile/right_sidebar",
    "/lyrics_panel_visible",
    "/visualizer_panel_visible",
    "/right_panel/combined",
    "/right_panel/queue_visible",
    "/show_bottom_bar_rating",
    "/grid_favorite_badges",
    "/grid_star_ratings",
    "/seekbar_waveform_enabled",
    "/sidebar/pins_visible",
    "/context_menu/items",
    "/context_menu/rating_visible",
    "/theme_preference",
    "/accent_preference",
    "/discord_presence_enabled",
    "/discord_display_type",
    "/discord_links",
    "/discord_show_paused",
    "/discord_show_as_listening",
    "/external_site_links/enabled",
    "/external_site_links/lastfm",
    "/external_site_links/musicbrainz",
    "/external_site_links/server",
    "/playback/audio_output",
    "/playback/bit_perfect_outputs",
    "/playback/bit_perfect_options",
    "/playback/transition_mode",
    "/playback/crossfade_seconds",
    "/playback/skip_same_album_crossfade",
    "/playback/skip_silence_between_tracks",
    "/playback/playback_rate",
    "/playback/preserve_pitch",
    "/playback/show_video",
    "/playback/video_mode",
    "/playback/video_in_sidebar",
    "/playback/lyrics_on_video",
    "/playback/subtitle_language",
    "/playback/audio_fade_on_status_change",
    "/playback/skip_unplayable_tracks",
    "/playback/loudness_normalization",
    "/playback/loudness_normalization_scope",
    "/playback/ebu_r128_target_lufs",
    "/analysis_form",
    "/playback/volume_scale",
    "/volume_step",
    "/playback/stream_quality",
    "/playback/stream_cache_enabled",
    "/playback/stream_cache_gigabytes",
    "/playback/stream_cache_skips_local",
    "/auto_dj_refill_threshold",
    "/auto_dj_refill_count",
    "/server_recommendation_share",
    "/auto_dj_similar_artists",
    "/auto_dj_same_artist",
    "/auto_dj_skip_low_rated",
    "/auto_dj_steady_tempo",
    "/clear_queue_includes_current",
    "/fullscreen_lyrics_visible",
    "/fullscreen_lyrics_under_cover",
    "/fullscreen_pane",
    "/fullscreen_visualizer_visible",
    "/fullscreen_dynamic_background",
    "/fullscreen_background_image",
    "/fullscreen_background_blur",
    "/fullscreen_pane_boxes",
    "/fullscreen_pane_box_opacity",
    "/fullscreen_auto_hide",
    "/fullscreen_hide_lyrics_controls",
    "/fullscreen_auto_hide_seconds",
    "/video_click_toggles_playback",
    "/show_downloaded_badges",
    "/download_artwork_automatically",
    "/download_lyrics_automatically",
    "/copy_lyrics_to_downloads",
    "/private_mode",
    "/cast_proxy_enabled",
    "/cast_network_interface",
    "/type_to_search_enabled",
    "/input/track_activation",
    "/input/track_middle_click",
];

/// The sections whose Reset the browser's Preferences show.
const SECTIONS: &[SettingsSection] = &[
    SettingsSection::FullscreenLayout,
    SettingsSection::LyricsDisplay,
    SettingsSection::SidebarItems,
    SettingsSection::HomeBlocks,
    SettingsSection::ItemMenus,
    SettingsSection::CoverProviders,
    SettingsSection::ArtistImageProviders,
    SettingsSection::LyricsProviders,
    SettingsSection::AutoDj,
    SettingsSection::Behavior,
    SettingsSection::LibraryReading,
    SettingsSection::ShortcutsPlayback,
    SettingsSection::ShortcutsQueueAndSelection,
    SettingsSection::ShortcutsNavigation,
    SettingsSection::ShortcutsPlaylists,
    SettingsSection::ShortcutsView,
    SettingsSection::ShortcutsApp,
];

async fn values(products: &ProductHandles) -> Result<Value, Error> {
    let quick_mix = completion(products.source.quick_mix_editor()).await?;
    let settings = products.settings.load();
    let stored = serde_json::to_value(&*settings).map_err(internal)?;
    let stored_defaults = serde_json::to_value(Settings::default()).map_err(internal)?;
    let mut values = serde_json::Map::new();
    let mut defaults = serde_json::Map::new();
    for path in SETTINGS {
        if let Some(value) = stored.pointer(path) {
            values.insert((*path).to_owned(), value.clone());
        }
        if let Some(value) = stored_defaults.pointer(path) {
            defaults.insert((*path).to_owned(), value.clone());
        }
    }
    // The server share shows what it reads as, and resets to the sources' default.
    values.insert(
        "/server_recommendation_share".to_owned(),
        json!(settings.server_recommendation_share()),
    );
    defaults.insert(
        "/server_recommendation_share".to_owned(),
        json!(settings.default_server_recommendation_share()),
    );
    let sections = SECTIONS
        .iter()
        .map(|section| {
            let name = json!(section).as_str().unwrap_or_default().to_owned();
            (name, json!(settings.section_is_default(*section)))
        })
        .collect::<serde_json::Map<_, _>>();
    let routes = settings
        .sidebar
        .route_items
        .iter()
        .map(|entry| {
            let route = rufin_core::route::sidebar_route_descriptor(entry.item);
            let subtitle = if entry.item == rufin_core::settings::SidebarRouteItem::Moods {
                localization::tr("Files need Mood/BPM tags written on them. Not supported for Jellyfin")
            } else {
                String::new()
            };
            json!({"item": entry.item, "title": localization::tr(route.title), "subtitle": subtitle, "icon": route.icon_name, "visible": entry.visible})
        })
        .collect::<Vec<_>>();
    let (themes, theme_errors) = themes(&settings);
    let page_size = settings.page_size();
    let queue_size = settings
        .library_list(rufin_core::settings::LibraryListKey::Queue)
        .display
        .size;
    let queue_size = json!({
        "scale": rufin_core::settings::layout::display_scale(queue_size),
        "text": rufin_core::settings::layout::display_text_scale(queue_size),
    });
    let stream_quality = super::source::quality_view(settings.playback.stream_quality);
    // The languages a translation can be in, as GTK's lyrics settings list them, and the one
    // they show for the stored language.
    let translation_languages = localization::language_options()
        .into_iter()
        .filter(|option| option.id != localization::default_language_preference())
        .collect::<Vec<_>>();
    let translation_language = translation_languages
        .get(localization::language_option_index(
            &translation_languages,
            &settings.lyrics.preferences.preferred_translation_language,
        ) as usize)
        .map(|option| option.id.clone());
    let lyrics = json!({
        "translation_languages": translation_languages.iter().map(|option| json!({"id": option.id, "title": option.title})).collect::<Vec<_>>(),
        "translation_language": translation_language,
        "default_font_size": rufin_core::lyrics::DEFAULT_LYRICS_FONT_SIZE,
        // What the size, other lines' size and spacing controls range over, as they show them.
        "font_sizes": [*rufin_core::lyrics::LYRICS_FONT_SIZES.start(), *rufin_core::lyrics::LYRICS_FONT_SIZES.end()],
        "inactive_scales": [rufin_core::lyrics::INACTIVE_LYRICS_SCALES.start() * 100.0, rufin_core::lyrics::INACTIVE_LYRICS_SCALES.end() * 100.0],
        "line_spacings": [*rufin_core::lyrics::LYRICS_LINE_SPACINGS.start(), *rufin_core::lyrics::LYRICS_LINE_SPACINGS.end()],
    });
    let sources = products.source.list_sources();
    let playback_rows = rufin_core::settings::playback_rows(settings.playback.clone());
    let transition = rufin_core::settings::transition_texts(settings.playback.transition_mode);
    drop(settings);
    let blocks = products
        .settings
        .home_block_rows()
        .into_iter()
        .map(|row| json!({"block": row.block, "title": localization::tr(&row.title), "visible": row.visible, "can_toggle": row.can_toggle, "has_options": row.has_options, "items": row.items, "rows": row.rows}))
        .collect::<Vec<_>>();
    let lyrics_providers = rufin_core::settings::ExternalLyricsProvider::all()
        .into_iter()
        .map(|provider| provider_json(json!(provider.key()), localization::tr(provider.title())))
        .collect::<Vec<_>>();
    let providers = json!({
        "/cover_providers": rufin_core::settings::CoverProvider::all().into_iter().map(|provider| provider_json(json!(provider), String::new())).collect::<Vec<_>>(),
        "/artist_image_providers": rufin_core::settings::ArtistImageProvider::all().into_iter().map(|provider| provider_json(json!(provider), String::new())).collect::<Vec<_>>(),
        "/external_lyrics_providers": lyrics_providers,
    });
    // What the playback sliders range over and mark under them, as GTK's scales.
    let ranges = json!({
        "/playback/crossfade_seconds": {"min": playback::MIN_CROSSFADE_SECONDS, "max": playback::MAX_CROSSFADE_SECONDS, "marks": playback::CROSSFADE_MARKS},
        "/playback/playback_rate": {"min": playback::MIN_PLAYBACK_RATE, "max": playback::MAX_PLAYBACK_RATE, "marks": playback::PLAYBACK_RATE_MARKS},
        "/playback/ebu_r128_target_lufs": {"min": playback::MIN_EBU_R128_TARGET_LUFS, "max": playback::MAX_EBU_R128_TARGET_LUFS, "marks": playback::EBU_R128_TARGET_MARKS},
        "/server_recommendation_share": {"min": 0, "max": 100, "marks": rufin_core::settings::app::SERVER_RECOMMENDATION_SHARE_MARKS},
    });
    let server_recommendations_shown =
        rufin_core::runtime::source::shows_server_recommendations(sources.sources);
    let quick_mix = json!({
        "choices": quick_mix.choices.into_iter().map(quick_mix_choice).collect::<Vec<_>>(),
        "playlists": quick_mix.playlists.into_iter().map(quick_mix_choice).collect::<Vec<_>>(),
    });
    Ok(
        json!({"values": values, "defaults": defaults, "sections": sections, "iroh_relay": products.settings.iroh_relay(), "stream_quality": stream_quality, "routes": routes, "home_blocks": blocks, "quick_mix": quick_mix, "providers": providers, "themes": themes, "theme_preview": rufin_core::themes::preview(), "pane_styles": rufin_core::settings::PaneStyle::ALL.map(|style| json!({"style": style, "title": localization::tr(style.title())})), "theme_errors": theme_errors, "server_recommendations_shown": server_recommendations_shown, "playback_rows": playback_rows, "transition": transition, "analysis": rufin_core::settings::analysis_texts(), "ranges": ranges, "page_size": page_size, "queue_size": queue_size, "lyrics": lyrics}),
    )
}

/// A Quick mix editor choice, named by the field an edit gives back: `entry` its place,
/// `template` a template's untranslated name, `playlist` a smart playlist's object id.
fn quick_mix_choice(choice: rufin_core::settings::quick_mix::QuickMixChoice) -> Value {
    use rufin_core::settings::quick_mix::QuickMixChoiceKind;
    let mut value = json!({"title": choice.title, "icon": choice.icon, "added": choice.added});
    match choice.kind {
        QuickMixChoiceKind::Entry { index } => value["entry"] = json!(index),
        QuickMixChoiceKind::Template { name } => value["template"] = json!(name),
        QuickMixChoiceKind::Playlist { object_id } => value["playlist"] = json!(object_id),
    }
    value
}

/// A provider of an ordered list by its stored key, with its name and what it finds, as GTK's
/// Integrations rows show them.
fn provider_json(key: Value, title: String) -> Value {
    let (name, subtitle) = match key.as_str().unwrap_or_default() {
        "musicbrainz" => ("MusicBrainz", String::new()),
        "fanart" => ("fanart.tv", String::new()),
        "commons" => ("Wikimedia Commons", String::new()),
        "lrclib" | "simpmusic" => ("", localization::tr("Synced and plain lyrics")),
        "netease" => ("", localization::tr("Synced lyrics, some word by word")),
        "genius" => ("", localization::tr("Plain lyrics")),
        _ => ("", String::new()),
    };
    let title = if title.is_empty() {
        name.to_owned()
    } else {
        title
    };
    json!({"key": key, "title": title, "subtitle": subtitle})
}

/// Every theme GTK's Theme page shows, System first: the colors its preview's shapes take
/// and the accents it offers. Custom themes are read from the folder each time, so new files show up.
fn themes(settings: &rufin_core::settings::Settings) -> (Vec<Value>, Vec<String>) {
    use rufin_core::settings::{AccentPreference, ThemePreference};
    use rufin_core::themes::PreviewColor;
    let appearance = &settings.appearance;
    let directory = rufin_core::paths::roots().config_dir().join("themes");
    let mut themes = rufin_core::themes::builtins();
    let (custom, errors) = rufin_core::themes::custom(&directory);
    themes.extend(custom);
    let standard_accents = AccentPreference::ALL
        .iter()
        .map(|accent| json!({"name": accent, "title": localization::tr(&format!("{accent:?}")), "color": accent.color().unwrap_or("#3584e4")}))
        .collect::<Vec<_>>();
    let preview = |theme: &rufin_core::themes::Theme| {
        let colors = theme.colors(
            &themes,
            appearance.theme_accents.get(&theme.id).map(String::as_str),
        );
        let color = |color: PreviewColor| colors.get(color.name()).cloned().unwrap_or_default();
        let chosen = theme.accent(appearance.theme_accents.get(&theme.id).map(String::as_str));
        let standard = appearance.accent_preference.color();
        json!({
            "window": color(PreviewColor::Window), "sidebar": color(PreviewColor::Sidebar),
            "view": color(PreviewColor::View), "card": color(PreviewColor::Card),
            "text": color(PreviewColor::Text),
            "accent": chosen.map(|accent| accent.color.as_str()).or(standard),
            "accent_text": chosen.map(|accent| accent.foreground.as_str()).or(standard.map(|_| "#ffffff")),
        })
    };
    // A tile's pane styles: its theme's, or Light's and Dark's for System, which follows them.
    let panes = |theme: &rufin_core::themes::Theme, title: Option<String>| json!({"theme": theme.id, "title": title, "style": appearance.theme_panes.get(&theme.id).copied().unwrap_or_default()});
    let mut tiles = vec![json!({
        "preference": ThemePreference::System,
        "name": localization::tr("System"),
        "light": preview(&themes[0]), "dark": preview(&themes[1]),
        "accents": standard_accents, "accent": appearance.accent_preference,
        "panes": [panes(&themes[0], Some(localization::tr("Raised panes in Light"))), panes(&themes[1], Some(localization::tr("Raised panes in Dark")))],
    })];
    for (index, theme) in themes.iter().enumerate() {
        let preference = match index {
            0 => ThemePreference::Light,
            1 => ThemePreference::Dark,
            _ => ThemePreference::Named(theme.id.clone()),
        };
        let (accents, accent) = if index < 2 {
            (
                standard_accents.clone(),
                json!(appearance.accent_preference),
            )
        } else if theme.accents.len() > 1 {
            let accents = theme.accents.iter().map(|accent| json!({"name": accent.name, "title": accent.name, "color": accent.color})).collect();
            (
                accents,
                json!(
                    theme
                        .accent(appearance.theme_accents.get(&theme.id).map(String::as_str))
                        .map(|accent| &accent.name)
                ),
            )
        } else {
            (Vec::new(), Value::Null)
        };
        let name = match index {
            0 => localization::tr("Light"),
            1 => localization::tr("Dark"),
            _ => theme.name.clone(),
        };
        tiles.push(json!({"preference": preference, "id": theme.id, "name": name, "preview": preview(theme), "accents": accents, "accent": accent, "panes": [panes(theme, None)]}));
    }
    (tiles, errors)
}

async fn read(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    Ok(json_response(StatusCode::OK, values(&products).await?))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Edit {
    /// One of `SETTINGS`, replaced with `value`.
    Set { path: String, value: Value },
    /// A section's settings put back to their defaults.
    Reset { section: SettingsSection },
    /// Home and every list given one Size.
    PageSize {
        size: rufin_core::settings::layout::DisplaySize,
    },
    /// A sidebar entry shown or hidden, moved by `delta`, or dropped before or after `target`.
    Route {
        item: rufin_core::settings::SidebarRouteItem,
        visible: Option<bool>,
        #[serde(default)]
        delta: isize,
        target: Option<rufin_core::settings::SidebarRouteItem>,
        #[serde(default)]
        after: bool,
    },
    /// A theme from the Theme page, with the accent its tile picked when it has its own.
    Theme {
        theme: rufin_core::settings::ThemePreference,
        accent: Option<String>,
    },
    /// A theme's pane style, by theme ID; the theme stays as chosen.
    ThemePanes {
        theme: String,
        style: rufin_core::settings::PaneStyle,
    },
    HomeBlock {
        block: library::HomeBlockKind,
        visible: Option<bool>,
        #[serde(default)]
        delta: i32,
        target: Option<library::HomeBlockKind>,
        #[serde(default)]
        after: bool,
        /// How many items it lists.
        items: Option<u8>,
        /// The rows its columns stack; 0 leaves that to what it holds.
        rows: Option<u8>,
    },
    /// A Quick mix choice: the entry `entry` removed, or dropped before or after the entry
    /// `target`; the template `template` or the smart playlist `playlist` appended.
    QuickMix {
        entry: Option<u32>,
        target: Option<u32>,
        #[serde(default)]
        after: bool,
        template: Option<String>,
        playlist: Option<String>,
    },
}

async fn write(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let edit: Edit = body(request).await?;
    let settings = products.settings.clone();
    let artwork = products.artwork.clone();
    let source = products.source.clone();
    let playback = Arc::clone(&products.playback);
    crate::language::blocking(move || match edit {
        Edit::Set { path, value } => {
            if !SETTINGS.contains(&path.as_str()) {
                return Err(bad_request(format!("{path} is not a preference")));
            }
            // No source says where its server is on this network, as GTK tells.
            if path == "/playback/stream_cache_skips_local"
                && value == json!(true)
                && let Some(refusal) = playback.stream_cache_local_refusal()
            {
                return Err(bad_request(refusal));
            }
            // Covers and artist images still missing are asked for again, as GTK does.
            let retry_artwork = match path.as_str() {
                "/external_metadata_enabled" => value == json!(true),
                "/cover_providers" | "/artist_image_providers" | "/fanart_api_key" => true,
                _ => false,
            };
            settings
                .update_preferences(|ui| {
                    if path == "/playback/volume_scale" {
                        let scale = serde_json::from_value(value).map_err(|e| e.to_string())?;
                        ui.playback.set_volume_scale_preserving_gain(scale);
                        return Ok(());
                    }
                    let mut stored = serde_json::to_value(&*ui).map_err(|e| e.to_string())?;
                    *stored.pointer_mut(&path).ok_or("unknown preference")? = value;
                    *ui = serde_json::from_value(stored).map_err(|e| e.to_string())?;
                    Ok(())
                })
                .map_err(bad_request)?;
            if retry_artwork && let Err(error) = artwork.retry_external() {
                tracing::warn!(%error, path, "failed to retry external artwork");
            }
            Ok(())
        }
        Edit::PageSize { size } => settings
            .set_page_size(size)
            .map(|_| ())
            .map_err(bad_request),
        Edit::Reset { section } => {
            settings
                .reset_settings_section(section)
                .map_err(bad_request)?;
            // Covers and artist images still missing are asked for again, as after a Set.
            if matches!(
                section,
                SettingsSection::CoverProviders | SettingsSection::ArtistImageProviders
            ) && let Err(error) = artwork.retry_external()
            {
                tracing::warn!(%error, ?section, "failed to retry external artwork");
            }
            Ok(())
        }
        Edit::Route {
            item,
            visible,
            delta,
            target,
            after,
        } => {
            if let Some(visible) = visible {
                settings
                    .set_route_visible(item, visible)
                    .map_err(bad_request)?;
            }
            if delta != 0 {
                settings.move_route(item, delta).map_err(bad_request)?;
            }
            if let Some(target) = target {
                settings
                    .update_preferences(|ui| {
                        ui.sidebar.reorder_route(item, target, after);
                        Ok(())
                    })
                    .map_err(bad_request)?;
            }
            Ok(())
        }
        Edit::Theme { theme, accent } => settings
            .update_preferences(|ui| {
                if let (rufin_core::settings::ThemePreference::Named(id), Some(accent)) =
                    (&theme, accent)
                {
                    ui.appearance.theme_accents.insert(id.clone(), accent);
                }
                ui.appearance.theme_preference = theme;
                Ok(())
            })
            .map_err(bad_request),
        Edit::ThemePanes { theme, style } => settings
            .update_preferences(|ui| {
                if style == rufin_core::settings::PaneStyle::All {
                    ui.appearance.theme_panes.remove(&theme);
                } else {
                    ui.appearance.theme_panes.insert(theme, style);
                }
                Ok(())
            })
            .map_err(bad_request),
        Edit::HomeBlock {
            block,
            visible,
            delta,
            target,
            after,
            items,
            rows,
        } => {
            if let Some(items) = items {
                settings
                    .set_home_block_items(block, items)
                    .map_err(bad_request)?;
            }
            if let Some(rows) = rows {
                settings
                    .set_home_block_rows(block, Some(rows).filter(|rows| *rows > 0))
                    .map_err(bad_request)?;
            }
            if let Some(visible) = visible {
                settings
                    .set_home_block_visible(block, visible)
                    .map_err(bad_request)?;
            }
            if delta != 0 {
                settings
                    .move_home_block(block, delta)
                    .map_err(bad_request)?;
            }
            if let Some(target) = target {
                settings
                    .reorder_home_block(block, target, after)
                    .map_err(bad_request)?;
            }
            Ok(())
        }
        Edit::QuickMix {
            entry,
            target,
            after,
            template,
            playlist,
        } => {
            match (entry, target, template, playlist) {
                (Some(entry), Some(target), ..) => settings
                    .reorder_quick_mix(entry, target, after)
                    .map_err(bad_request)?,
                (Some(entry), None, ..) => settings.remove_quick_mix(entry).map_err(bad_request)?,
                (None, _, Some(template), _) => settings
                    .add_quick_mix_template(template)
                    .map_err(bad_request)?,
                (None, _, None, Some(playlist)) => source
                    .add_quick_mix_playlist(playlist)
                    .recv_blocking()
                    .map_err(internal)?
                    .map_err(bad_request)?,
                (None, _, None, None) => {
                    return Err(bad_request("entry, template or playlist is required"));
                }
            };
            Ok(())
        }
    })
    .await
    .map_err(internal)??;
    Ok(json_response(StatusCode::OK, values(&products).await?))
}

const CACHES: [(&str, CacheKind); 8] = [
    ("loudness", CacheKind::Loudness),
    ("fingerprints", CacheKind::Fingerprints),
    ("metadata_lookups", CacheKind::MetadataLookups),
    ("artwork", CacheKind::Artwork),
    ("lyrics", CacheKind::Lyrics),
    ("japanese_dictionary", CacheKind::JapaneseDictionary),
    ("stream_cache", CacheKind::StreamCache),
    ("video_previews", CacheKind::VideoPreviews),
];

async fn summary(products: &ProductHandles, clear: Option<CacheKind>) -> Value {
    let summary = products.storage_summary(clear).await;
    json!({
        "total_bytes": summary.total_bytes,
        "errors": summary.errors,
        "caches": summary.caches.iter().filter_map(|cache| {
            let name = CACHES.iter().find(|(_, kind)| *kind == cache.kind)?.0;
            Some(json!({"kind": name, "entries": cache.usage.as_ref().map(|u| u.entries), "bytes": cache.usage.as_ref().map(|u| u.bytes)}))
        }).collect::<Vec<_>>(),
    })
}

async fn storage(State(products): State<ProductHandles>) -> Result<Response<Body>, Error> {
    Ok(json_response(
        StatusCode::OK,
        summary(&products, None).await,
    ))
}

async fn clear(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    #[derive(Deserialize)]
    struct Input {
        kind: String,
    }
    let input: Input = body(request).await?;
    let kind = CACHES
        .iter()
        .find(|(name, _)| *name == input.kind)
        .ok_or_else(|| bad_request("Unknown cache"))?
        .1;
    Ok(json_response(
        StatusCode::OK,
        summary(&products, Some(kind)).await,
    ))
}
