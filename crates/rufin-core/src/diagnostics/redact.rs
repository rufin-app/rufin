//! Takes secrets, addresses, account names and local paths out of what is logged.

pub(super) fn sanitize_field(name: &str, value: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if ["password", "token", "secret", "authorization", "cookie"]
        .iter()
        .any(|part| lower.contains(part))
    {
        return "<redacted>".to_string();
    }
    if ["user", "username", "login", "email", "account"]
        .iter()
        .any(|name| lower == *name || lower.ends_with(&format!("_{name}")))
    {
        return "<user>".to_string();
    }
    if lower == "path"
        || lower.ends_with("_path")
        || lower == "root"
        || lower.ends_with("_root")
        || lower == "directory"
        || lower.ends_with("_directory")
    {
        return summarize_path(value);
    }
    if lower == "public_url" {
        return summarize_public_url(value);
    }
    if lower == "url" || lower.ends_with("_url") || lower == "uri" || lower.ends_with("_uri") {
        return summarize_url(value);
    }
    sanitize_free_text(value)
}

pub(super) fn summarize_path(value: &str) -> String {
    let value = value
        .trim()
        .trim_matches('"')
        .trim_start_matches("Some(\"")
        .trim_end_matches("\")");
    let Some(name) = value
        .rsplit(['/', '\\'])
        .find(|component| !component.is_empty())
    else {
        return "<local>".to_string();
    };
    format!("<local>/{name}")
}

fn summarize_url(value: &str) -> String {
    let value = value.trim().trim_matches('"');
    let Ok(url) = url::Url::parse(value) else {
        return "<url>".to_string();
    };
    if url.scheme() == "file" {
        return summarize_path(url.path());
    }
    let mut summarized = format!("{}://<server>{}", url.scheme(), url.path());
    let keys = url.query_pairs().map(|(key, _)| key).collect::<Vec<_>>();
    if !keys.is_empty() {
        summarized.push_str("?keys=");
        summarized.push_str(&keys.join(","));
    }
    summarized
}

fn summarize_public_url(value: &str) -> String {
    let value = value.trim().trim_matches('"');
    let Ok(url) = url::Url::parse(value) else {
        return "<url>".to_string();
    };
    let origin = url.origin().ascii_serialization();
    if origin == "null" {
        return summarize_url(value);
    }
    let mut summarized = format!("{origin}{}", url.path());
    let keys = url.query_pairs().map(|(key, _)| key).collect::<Vec<_>>();
    if !keys.is_empty() {
        summarized.push_str("?keys=");
        summarized.push_str(&keys.join(","));
    }
    summarized
}

#[expect(
    clippy::string_slice,
    reason = "URL offsets come from ASCII finds and terminators come from char-aware finds"
)]
pub(super) fn sanitize_free_text(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some((index, _scheme)) = next_url(rest) {
        output.push_str(&rest[..index]);
        let candidate = &rest[index..];
        let end = candidate
            .find(|character: char| {
                character.is_whitespace() || matches!(character, '"' | '\'' | ')' | ']' | '>' | ',')
            })
            .unwrap_or(candidate.len());
        let raw = &candidate[..end];
        output.push_str(&summarize_url(raw));
        rest = &candidate[end..];
    }
    output.push_str(rest);
    redact_local_paths(&redact_embedded_secrets(&output))
}

fn next_url(value: &str) -> Option<(usize, &'static str)> {
    ["https://", "http://", "file://"]
        .into_iter()
        .filter_map(|scheme| value.find(scheme).map(|index| (index, scheme)))
        .min_by_key(|(index, _)| *index)
}

#[expect(
    clippy::string_slice,
    reason = "secret offsets come from ASCII field names and char-aware separators"
)]
fn redact_embedded_secrets(value: &str) -> String {
    const NAMES: [&str; 7] = [
        "authorization",
        "password",
        "api_key",
        "apikey",
        "cookie",
        "secret",
        "token",
    ];

    let lower = value.to_ascii_lowercase();
    let mut ranges = Vec::new();
    for name in NAMES {
        let mut start = 0;
        while let Some(relative) = lower[start..].find(name) {
            let name_start = start + relative;
            let after_name = name_start + name.len();
            let separator = after_name
                + value[after_name..]
                    .len()
                    .saturating_sub(value[after_name..].trim_start().len());
            let Some(separator_char) = value[separator..].chars().next() else {
                break;
            };
            if matches!(separator_char, '=' | ':') {
                let after_separator = separator + separator_char.len_utf8();
                let value_start = after_separator
                    + value[after_separator..]
                        .len()
                        .saturating_sub(value[after_separator..].trim_start().len());
                let (value_start, value_end) =
                    if matches!(value[value_start..].chars().next(), Some('"' | '\'')) {
                        let quote = value[value_start..]
                            .chars()
                            .next()
                            .expect("quoted secret must have an opening quote");
                        let content_start = value_start + quote.len_utf8();
                        let content_end = value[content_start..]
                            .find(quote)
                            .map_or(value.len(), |end| content_start + end);
                        (content_start, content_end)
                    } else {
                        let value_end = value[value_start..]
                            .find(|character: char| {
                                character.is_whitespace()
                                    || matches!(character, '&' | ',' | ';' | ')' | ']' | '}')
                            })
                            .map_or(value.len(), |end| value_start + end);
                        (value_start, value_end)
                    };
                if value_end > value_start {
                    ranges.push((value_start, value_end));
                }
            }
            start = after_name;
        }
    }
    replace_ranges(value, ranges, "<redacted>")
}

#[expect(
    clippy::string_slice,
    reason = "path offsets come from ASCII prefixes and char-aware terminators"
)]
fn redact_local_paths(value: &str) -> String {
    let mut prefixes = vec![
        "/var/home/".to_string(),
        "/home/".to_string(),
        "/run/user/".to_string(),
        r"C:\Users\".to_string(),
    ];
    for variable in ["HOME", "USERPROFILE"] {
        if let Some(home) = std::env::var_os(variable).and_then(|home| home.into_string().ok())
            && (home.starts_with('/') || home.as_bytes().get(1) == Some(&b':'))
        {
            prefixes.push(home);
        }
    }

    let mut ranges = Vec::new();
    for prefix in prefixes {
        let mut start = 0;
        while let Some(relative) = value[start..].find(&prefix) {
            let path_start = start + relative;
            let quote = value[..path_start]
                .chars()
                .next_back()
                .filter(|character| matches!(character, '"' | '\''));
            let path_end = value[path_start..]
                .find(|character: char| {
                    quote.map_or(
                        character.is_whitespace()
                            || matches!(character, '"' | '\'' | ')' | ']' | '}' | '>' | ','),
                        |quote| character == quote,
                    )
                })
                .map_or(value.len(), |end| path_start + end);
            if path_end > path_start {
                ranges.push((path_start, path_end));
            }
            start = path_start + prefix.len();
        }
    }

    ranges.sort_unstable();
    ranges.dedup();
    let mut output = String::with_capacity(value.len());
    let mut cursor = 0;
    for (start, end) in ranges {
        if start < cursor {
            continue;
        }
        output.push_str(&value[cursor..start]);
        output.push_str(&summarize_path(&value[start..end]));
        cursor = end;
    }
    output.push_str(&value[cursor..]);
    output
}

#[expect(
    clippy::string_slice,
    reason = "replacement ranges are produced from character-boundary searches above"
)]
fn replace_ranges(value: &str, mut ranges: Vec<(usize, usize)>, replacement: &str) -> String {
    ranges.sort_unstable();
    let mut output = String::with_capacity(value.len());
    let mut cursor = 0;
    for (start, end) in ranges {
        if start < cursor {
            continue;
        }
        output.push_str(&value[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&value[cursor..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privacy_format_keeps_track_ids_and_removes_url_secrets() {
        let text = sanitize_free_text(
            "track_id=navidrome:track:42 https://private.test/rest/stream?id=42&token=secret",
        );

        assert!(text.contains("track_id=navidrome:track:42"));
        assert!(text.contains("https://<server>/rest/stream?keys=id,token"));
        assert!(!text.contains("private.test"));
        assert!(!text.contains("secret"));
    }

    #[test]
    fn malformed_url_fragments_stop_at_a_redacted_value() {
        assert_eq!(
            sanitize_free_text("request failed for https://[invalid"),
            "request failed for <url>"
        );
    }

    #[test]
    fn path_fields_keep_only_the_filename() {
        assert_eq!(
            sanitize_field("source_path", "/home/example/Music/Artist/Track.flac"),
            "<local>/Track.flac"
        );
        assert_eq!(
            sanitize_field("root", "/var/home/example/Music/King Crimson"),
            "<local>/King Crimson"
        );
        assert_eq!(
            sanitize_field("endpoint", "/Users/abc/Views"),
            "/Users/abc/Views"
        );
    }

    #[test]
    fn embedded_paths_and_credentials_are_redacted_without_losing_media_facts() {
        let text = sanitize_free_text(
            "failed \"/var/home/screwy/Music/King Crimson/Red.flac\" token = \"private value\" \
             format=flac bitrate_kbps=320 track_id=local:track:7",
        );

        assert!(text.contains("<local>/Red.flac"));
        assert!(text.contains("token = \"<redacted>\""));
        assert!(text.contains("format=flac bitrate_kbps=320"));
        assert!(text.contains("track_id=local:track:7"));
        assert!(!text.contains("screwy"));
        assert!(!text.contains("private"));
    }
}
