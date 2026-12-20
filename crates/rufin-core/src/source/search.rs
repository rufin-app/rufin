use crate::runtime::SelectedLibrary;
use crate::settings::app::SearchScope;
use library::{
    LibraryError, LibraryResult, ReadCancellation, SearchFound, SearchMode, SearchRequest,
    SearchSection, SourceKey,
};

/// What a search found, of which sections, and who found it. A server's results come a page
/// of each kind at a time and stay the set and order it gave; the Catalog's are every match.
#[derive(Clone, Debug, Default)]
pub(crate) struct Searched {
    pub found: SearchFound,
    /// Where the server's next page of each kind (tracks, albums, artists) starts, for a kind
    /// it may hold more of; None when the server found none of the results.
    pub next: Option<[Option<usize>; 3]>,
    /// The sections the search shows, in their order: the ones Search is set to show, or
    /// Tracks when it searched lyrics.
    pub sections: Vec<SearchSection>,
    pub scope: SearchScope,
    /// What plugins found so far, which the Plugins section's keys count.
    pub plugins: Vec<crate::plugins::PluginFound>,
}

/// What `query` finds in the sections and the scope Search is set to: titles, from the
/// selected source's server where it searches live and Search looks there, else from the
/// Catalog; or lyrics, which the Catalog matches. While pages show only what plays here, the
/// Catalog answers alone.
pub(crate) async fn search(
    owner: &super::SourceOwner,
    selected: Option<&SelectedLibrary>,
    mode: SearchMode,
    query: &str,
    cancel: &ReadCancellation,
) -> LibraryResult<Searched> {
    let (scope, sections) = {
        let settings = owner.shared.settings.committed();
        let application = &settings.application;
        (
            application.search_scope,
            application.search_sections.clone(),
        )
    };
    let sections = match mode {
        SearchMode::Lyrics => vec![SearchSection::Tracks],
        SearchMode::Title => sections,
    };
    let mut searched = Searched {
        sections,
        scope,
        ..Searched::default()
    };
    if mode == SearchMode::Title
        && scope == SearchScope::Live
        && let Some(selected) = selected.filter(|selected| !selected.here_only)
    {
        let offsets =
            SearchSection::SERVER.map(|section| searched.sections.contains(&section).then_some(0));
        let page = match offsets.iter().any(Option::is_some) {
            true => server_page(owner, selected, query, offsets, cancel).await?,
            false => None,
        };
        match page {
            Some(Ok(page)) => {
                for (index, section) in SearchSection::SERVER.into_iter().enumerate() {
                    searched.found.keys[section.index()] = page.keys[index].clone();
                }
                searched.next = Some(std::array::from_fn(|index| {
                    (offsets[index].is_some() && page.more[index]).then_some(library::SEARCH_PAGE)
                }));
            }
            // The Catalog answers instead. A server that does not connect shows as unreachable.
            Some(Err(sources::SourceError::Network(error))) => {
                tracing::debug!(%error, "the server did not answer a search");
            }
            Some(Err(error)) => tracing::warn!(%error, "the server could not search"),
            None => {}
        }
    }
    let matched = matched(owner, selected, mode, query, &searched, cancel).await?;
    merge(&mut searched, matched);
    services(owner, mode, query, &mut searched);
    found(owner, mode, query, &mut searched);
    Ok(searched)
}

/// How many of the last queries the music services' answers are kept for.
const SERVICE_SEARCHES: usize = 8;

/// What the music services found for the last queries, newest last: for each query the
/// first page each service answered, by kind (tracks, albums, artists).
pub(crate) type ServiceFound = std::collections::VecDeque<(String, Vec<[Vec<i64>; 3]>)>;

/// Puts what the music services found for `query` after the library's matches, when Search
/// looks at every source: their library is only what the person keeps there, so the rest of
/// them is what their own search finds. Each is asked once and never waited for; Search reads
/// again as one answers.
fn services(owner: &super::SourceOwner, mode: SearchMode, query: &str, searched: &mut Searched) {
    let query = query.trim();
    let offsets =
        SearchSection::SERVER.map(|section| searched.sections.contains(&section).then_some(0));
    if mode != SearchMode::Title
        || searched.scope != SearchScope::Full
        || query.is_empty()
        || offsets.iter().all(Option::is_none)
    {
        return;
    }
    {
        let found = owner.shared.service_found.lock();
        if let Some((_, pages)) = found.iter().find(|(asked, _)| asked == query) {
            for keys in pages {
                for (index, section) in SearchSection::SERVER.into_iter().enumerate() {
                    let shown = &mut searched.found.keys[section.index()];
                    for key in &keys[index] {
                        if !shown.contains(key) {
                            shown.push(*key);
                        }
                    }
                }
            }
            return;
        }
    }
    {
        let mut found = owner.shared.service_found.lock();
        found.push_back((query.to_owned(), Vec::new()));
        if found.len() > SERVICE_SEARCHES {
            found.pop_front();
        }
    }
    let settings = owner.shared.settings.load();
    let services = (settings.sources.configured.iter())
        .filter(|configured| configured.configuration.kind == library::SourceKind::Service.name())
        .filter_map(|configured| owner.cached_client(&configured.configuration.source_id))
        .collect::<Vec<_>>();
    for service in services {
        let (owner, query) = (owner.clone(), query.to_owned());
        owner.shared.runtime.clone().spawn(async move {
            let catalog = &owner.shared.catalog;
            match service.live_search(catalog, &query, offsets, None).await {
                Some(Ok(page)) if page.keys.iter().any(|keys| !keys.is_empty()) => {
                    {
                        let mut found = owner.shared.service_found.lock();
                        let Some((_, pages)) = found.iter_mut().find(|(asked, _)| *asked == query)
                        else {
                            return;
                        };
                        pages.push(page.keys);
                    }
                    owner.notice(super::feed::Notice::Found);
                }
                Some(Err(error)) => tracing::debug!(%error, "a music service did not search"),
                _ => {}
            }
        });
    }
}

/// Puts what plugins found for `query` so far into `searched`, when it shows their section.
/// They are asked beside the library and never waited for: Search reads again as one answers.
fn found(owner: &super::SourceOwner, mode: SearchMode, query: &str, searched: &mut Searched) {
    let query = query.trim();
    let shown = mode == SearchMode::Title
        && !query.is_empty()
        && searched.sections.contains(&SearchSection::Plugins);
    searched.plugins = match shown {
        true => owner.shared.plugins.found(query),
        false => Vec::new(),
    };
    searched.found.keys[SearchSection::Plugins.index()] =
        (0..searched.plugins.len() as i64).collect();
}

/// The results of `previous` again: the ones its server found as they stay in the Catalog,
/// and the Catalog's matched anew.
pub(crate) async fn again(
    owner: &super::SourceOwner,
    selected: Option<&SelectedLibrary>,
    mode: SearchMode,
    query: &str,
    previous: &Searched,
    cancel: &ReadCancellation,
) -> LibraryResult<Searched> {
    let mut searched = previous.clone();
    if searched.next.is_some() {
        searched.found = owner.shared.catalog.search_held(&previous.found);
    }
    let matched = matched(owner, selected, mode, query, &searched, cancel).await?;
    merge(&mut searched, matched);
    services(owner, mode, query, &mut searched);
    found(owner, mode, query, &mut searched);
    Ok(searched)
}

/// The sections of `searched` its server did not find.
fn catalog_sections(searched: &Searched) -> Vec<SearchSection> {
    (searched.sections.iter().copied())
        .filter(|section| searched.next.is_none() || !SearchSection::SERVER.contains(section))
        .collect()
}

/// Puts what the Catalog `matched` of the sections the server did not find into `searched`.
fn merge(searched: &mut Searched, matched: SearchFound) {
    let mut matched = matched;
    for section in catalog_sections(searched) {
        searched.found.keys[section.index()] = std::mem::take(&mut matched.keys[section.index()]);
    }
    searched.found.lyrics = matched.lyrics;
}

/// A page of what the server of the selected source finds for `query`: of each kind `offsets`
/// asks for, the results from that offset. None for a source with no server to search.
pub(crate) async fn server_page(
    owner: &super::SourceOwner,
    selected: &SelectedLibrary,
    query: &str,
    offsets: [Option<usize>; 3],
    cancel: &ReadCancellation,
) -> LibraryResult<Option<sources::SourceResult<sources::SearchPage>>> {
    let Some(source) = owner.cached_client(&selected.source_id) else {
        return Ok(None);
    };
    let folder = selected
        .music_folder_key
        .zip(selected.music_folder_object_id.as_deref());
    tokio::select! {
        result = source.live_search(&owner.shared.catalog, query, offsets, folder) => Ok(result),
        () = cancel.cancelled() => Err(LibraryError::ReadCancelled),
    }
}

/// What `query` matches in the Catalog of the sections of `searched` its server did not find:
/// in the selected source and music folder when Search looks live, else in every source, a
/// music folder narrowing its own source's tracks. Titles match only the tracks with a copy
/// on this device of a server that does not answer: a found track plays alone, with nothing
/// to pass on to. Offline, every section finds only what plays here, in every source it
/// searches.
async fn matched(
    owner: &super::SourceOwner,
    selected: Option<&SelectedLibrary>,
    mode: SearchMode,
    query: &str,
    searched: &Searched,
    cancel: &ReadCancellation,
) -> LibraryResult<SearchFound> {
    let catalog = &owner.shared.catalog;
    let folder = selected.and_then(|selected| selected.music_folder_key);
    let source = match searched.scope {
        SearchScope::Live => selected.map(|selected| selected.source_key),
        SearchScope::Full => None,
    };
    // Offline, every source keeps to what plays here. Narrowed by a server that doesn't
    // answer, the selected source does when Search looks only there; searching every source,
    // each server that doesn't answer keeps to its copies, as below.
    let here = crate::view::here(selected)
        && (owner.shared.settings.load().ui.application.offline
            || searched.scope == SearchScope::Live);
    let request = SearchRequest::new(query).in_source(source).here(here);
    if mode == SearchMode::Lyrics {
        return catalog
            .search_tracks_by_lyrics(&request, folder, cancel)
            .await;
    }
    if searched.scope == SearchScope::Live && source.is_none() {
        return Err(LibraryError::InvalidRequest("No source selected".into()));
    }
    let request = request.offline(offline(owner, source));
    catalog
        .search(folder, &request, &catalog_sections(searched), cancel)
        .await
}

/// The sources among `source`, or every source, whose server does not answer and whose files
/// this device does not reach through a folder mapping.
fn offline(owner: &super::SourceOwner, source: Option<SourceKey>) -> Vec<SourceKey> {
    let settings = owner.shared.settings.load();
    (settings.sources.configured.iter())
        .map(|configured| &configured.configuration.source_id)
        .filter(|id| !owner.shared.catalog.mapping_reachable(id.as_str()))
        .filter(|id| {
            owner
                .cached_client(id)
                .is_some_and(|client| client.is_unreachable())
        })
        .filter_map(|id| owner.shared.catalog.source_key(id))
        .filter(|key| source.is_none_or(|source| source == *key))
        .collect()
}
