//! Controls for the browser: the host's keys, read for the browser's platform, so the
//! controller answers the same keys as the app it controls.

use super::*;
use rufin_core::settings::shortcuts::{
    DigitKeys, DigitRow, KEY_ALIASES, KeyCombo, KeyPlatform, MOVES_FOCUS, SYMBOLS, ShortcutAction,
};

pub(super) fn routes() -> Router<ProductHandles> {
    Router::new().route("/api/shortcuts", get(read).post(write))
}

#[derive(Deserialize)]
struct Platform {
    #[serde(default)]
    mac: bool,
}

fn platform(mac: bool) -> KeyPlatform {
    if mac {
        KeyPlatform::Mac
    } else {
        KeyPlatform::Other
    }
}

fn view(products: &ProductHandles, mac: bool) -> Value {
    let platform = platform(mac);
    let settings = &products.settings;
    let page = settings.shortcut_page(platform);
    let joined = |caps: &[String]| {
        let caps: Vec<String> = caps.iter().map(|cap| localization::tr(cap)).collect();
        caps.join(if mac { "" } else { "+" })
    };
    let rows = page
        .rows
        .iter()
        .map(|row| {
            json!({
                "action": row.action,
                "group": row.group,
                "place": row.place,
                "title": localization::tr(&row.title),
                // What a press must be: its modifiers as this platform reads them.
                "modifiers": row.key.as_ref().map(|key| key.modifiers_on(platform)),
                "key": row.key.as_ref().map(|key| key.key.clone()),
                "caps": row.caps.iter().map(|cap| localization::tr(cap)).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    let groups = page
        .groups
        .iter()
        .map(|group| json!({"group": group.group, "title": localization::tr(&group.title), "section": group.section}))
        .collect::<Vec<_>>();
    let digits = page
        .digits
        .iter()
        .map(|row| {
            let choices = row
                .choices
                .iter()
                .map(|choice| {
                    let title = if choice.caps.is_empty() { localization::tr("Off") } else { joined(&choice.caps) };
                    json!({"keys": choice.keys, "title": title})
                })
                .collect::<Vec<_>>();
            json!({"row": row.row, "title": localization::tr(&row.title), "keys": row.keys, "modifiers": row.modifiers, "choices": choices})
        })
        .collect::<Vec<_>>();
    json!({
        "track_activation": page.track_activation,
        "track_middle_click": page.track_middle_click,
        "type_to_search": settings.load().type_to_search_enabled,
        "rows": rows,
        "groups": groups,
        "digits": digits,
        "symbols": SYMBOLS.iter().map(|(symbol, name, shifted)| json!([symbol.to_string(), name, shifted])).collect::<Vec<_>>(),
        "aliases": KEY_ALIASES,
        "moves_focus": MOVES_FOCUS,
    })
}

async fn read(
    State(products): State<ProductHandles>,
    Query(target): Query<Platform>,
) -> Result<Response<Body>, Error> {
    Ok(json_response(StatusCode::OK, view(&products, target.mac)))
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Edit {
    /// The pressed key for `action`, as the browser named it; none removes the key.
    Set {
        action: ShortcutAction,
        modifiers: Option<u8>,
        key: Option<String>,
        #[serde(default)]
        mac: bool,
    },
    /// The modifiers a digit row takes.
    Digits {
        row: DigitRow,
        keys: DigitKeys,
        #[serde(default)]
        mac: bool,
    },
}

async fn write(
    State(products): State<ProductHandles>,
    request: Request<Body>,
) -> Result<Response<Body>, Error> {
    let edit: Edit = body(request).await?;
    let worker = products.clone();
    let result = crate::language::blocking(move || {
        let settings = &worker.settings;
        match edit {
            Edit::Set {
                action,
                modifiers,
                key,
                mac,
            } => {
                let combo = match key {
                    Some(key) => Some(
                        KeyCombo::from_press(modifiers.unwrap_or(0), &key)
                            .map_err(|refusal| bad_request(format!("{refusal:?}")))?,
                    ),
                    None => None,
                };
                let platform = platform(mac);
                // What had the key, as the feedback names it.
                let moved = combo.clone().and_then(|combo| {
                    let holder =
                        settings.shortcut_holder(action, combo.clone(), platform, false)?;
                    let caps: Vec<String> = combo
                        .caps(platform)
                        .iter()
                        .map(|cap| localization::tr(cap))
                        .collect();
                    Some(localization::tr_with(
                        "{key} moved here from “{action}”",
                        &[
                            ("key", &caps.join(if mac { "" } else { "+" })),
                            ("action", &localization::tr(&holder)),
                        ],
                    ))
                });
                settings
                    .set_shortcut(action, combo, platform, false)
                    .map_err(bad_request)?;
                Ok::<_, Error>((mac, json!({ "moved": moved })))
            }
            Edit::Digits { row, keys, mac } => {
                settings
                    .set_digit_keys(row, keys, platform(mac))
                    .map_err(bad_request)?;
                Ok((mac, Value::Null))
            }
        }
    })
    .await
    .map_err(internal)?;
    let (mac, edit) = result?;
    let mut answer = view(&products, mac);
    answer["edit"] = edit;
    Ok(json_response(StatusCode::OK, answer))
}
