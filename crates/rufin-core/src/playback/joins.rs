//! How one track joins the next: the plan a player carries out for the pair. Its maker reads
//! the playback settings and what analysis measured of the two tracks' sound, and plays
//! nothing itself.
//!
//! A join fitted to the two tracks is the work of Liquidsoap (<https://www.liquidsoap.info>,
//! GPL-2.0-or-later): the cues its autocue finds for each track, which analysis stores, joined
//! as its `crossfade` joins them. The next track starts where the current one's cues say, and
//! the current one is faded out from there to where it ends.

use playback::{NextTransition, PlaybackSettings, PlaybackTransitionMode};

/// How long what plays fades out under a track someone picked, where tracks crossfade.
const SKIP_FADE_MILLIS: u64 = 1_000;
/// A track is cut to its sound at an end only where that takes at least this much off it.
const SHORTEST_CUT_MILLIS: u64 = 50;
/// How long a track fades in whose beginning its cues cut, as autocue has it.
const CUE_IN_FADE_MILLIS: u64 = 200;

/// Where a track begins and ends in a fitted join, and where the next one starts in it: at
/// its end where the two do not overlap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cues {
    pub(crate) cue_in_millis: u64,
    pub(crate) cue_out_millis: u64,
    pub(crate) cross_millis: u64,
}

/// What analysis measured of a track's sound, in the track's own time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sound {
    pub(crate) length_millis: u64,
    /// Where the first sound starts and the last one ends.
    pub(crate) audible_millis: (u64, u64),
    /// None for a track the decode could not meter.
    pub(crate) cues: Option<Cues>,
}

impl Sound {
    /// What a stored analysis says of a track's sound; None where its decode found none.
    pub(crate) fn measured(copy: &library::AnalysisCopy) -> Option<Self> {
        let decoded = copy.decoded?;
        let length_millis = decoded.length_micros? / 1_000;
        let (start, end) = decoded.audible_micros?;
        // A start that close to the track's own is the track's own: no seek is spent on it.
        let start = Some(start / 1_000)
            .filter(|start| *start >= SHORTEST_CUT_MILLIS)
            .unwrap_or(0);
        let audible_millis = (start, end.div_ceil(1_000).min(length_millis));
        (audible_millis.0 < audible_millis.1).then(|| Self {
            length_millis,
            audible_millis,
            cues: decoded.cues.map(|cues| Cues {
                cue_in_millis: cues.cue_in_micros / 1_000,
                cue_out_millis: (cues.cue_out_micros / 1_000).min(length_millis),
                cross_millis: cues.cross_micros / 1_000,
            }),
        })
    }
}

/// Whether two tracks that follow each other are tracks of one album.
pub(crate) fn same_album(current: &library::TrackMetadata, next: &library::TrackMetadata) -> bool {
    !current.album.is_empty()
        && current.album == next.album
        && current.album_display_artist == next.album_display_artist
}

/// Whether tracks are cut to their sound: the silence a file holds around it is not played.
fn cuts_silence(settings: &PlaybackSettings) -> bool {
    settings.transition_mode == PlaybackTransitionMode::Adaptive
        || settings.skip_silence_between_tracks
}

/// Where a track begins that starts from its beginning and joins nothing: where its cues
/// begin it where joins are fitted to the tracks, at its sound where silence is skipped.
pub(crate) fn start_millis(settings: &PlaybackSettings, sound: Option<&Sound>) -> u64 {
    let fitted = settings.transition_mode == PlaybackTransitionMode::Adaptive;
    sound.filter(|_| cuts_silence(settings)).map_or(0, |sound| {
        (sound.cues.filter(|_| fitted)).map_or(sound.audible_millis.0, |cues| cues.cue_in_millis)
    })
}

/// How long a track fades in that starts from its beginning and joins nothing: briefly where
/// its cues cut its beginning, as autocue has it.
pub(crate) fn start_fade_in_millis(settings: &PlaybackSettings, sound: Option<&Sound>) -> u64 {
    let fitted = settings.transition_mode == PlaybackTransitionMode::Adaptive;
    let cut = (sound.and_then(|sound| sound.cues)).is_some_and(|cues| cues.cue_in_millis > 0);
    if fitted && cut { CUE_IN_FADE_MILLIS } else { 0 }
}

/// How long what plays fades out under a track someone picked, as that track fades in. Where
/// tracks do not crossfade it stops at once.
pub(crate) fn skip_fade_millis(settings: &PlaybackSettings) -> u64 {
    match settings.transition_mode {
        PlaybackTransitionMode::Off => 0,
        PlaybackTransitionMode::Fixed | PlaybackTransitionMode::Adaptive => SKIP_FADE_MILLIS,
    }
}

/// The plan for the join of two tracks that follow each other. `same_album` says they are
/// tracks of one album: nothing is cut between those. A side analysis has not measured is
/// None.
pub(crate) fn join(
    settings: &PlaybackSettings,
    same_album: bool,
    outgoing: Option<&Sound>,
    incoming: Option<&Sound>,
) -> NextTransition {
    let longest = u64::from(settings.crossfade_seconds) * 1_000;
    let cut = |plan: NextTransition| {
        if cuts_silence(settings) && !same_album {
            cut_to_sound(plan, outgoing, incoming)
        } else {
            plan
        }
    };
    match settings.transition_mode {
        PlaybackTransitionMode::Off => cut(NextTransition::GAPLESS),
        PlaybackTransitionMode::Fixed | PlaybackTransitionMode::Adaptive
            if same_album && settings.skip_same_album_crossfade =>
        {
            NextTransition::GAPLESS
        }
        PlaybackTransitionMode::Fixed => cut(NextTransition::crossfade(longest)),
        // A pair with a side that is not measured joins as a fixed crossfade does.
        PlaybackTransitionMode::Adaptive => fitted(longest, same_album, outgoing, incoming)
            .unwrap_or_else(|| cut(NextTransition::crossfade(longest))),
    }
}

/// `plan` with each side cut to its sound, where that side is measured.
fn cut_to_sound(
    plan: NextTransition,
    outgoing: Option<&Sound>,
    incoming: Option<&Sound>,
) -> NextTransition {
    NextTransition {
        out_end_millis: outgoing
            .filter(|sound| sound.audible_millis.1 + SHORTEST_CUT_MILLIS <= sound.length_millis)
            .map(|sound| sound.audible_millis.1),
        in_start_millis: incoming.map_or(0, |sound| sound.audible_millis.0),
        ..plan
    }
}

/// The join fitted to how the outgoing track ends and the incoming one begins; None unless
/// the cues of both are known.
fn fitted(
    longest: u64,
    same_album: bool,
    outgoing: Option<&Sound>,
    incoming: Option<&Sound>,
) -> Option<NextTransition> {
    let (outgoing, incoming) = (outgoing?, incoming?);
    let (ending, beginning) = (outgoing.cues?, incoming.cues?);
    let longest = longest.min(incoming.length_millis / 2);
    // Tracks of one album are played as their files hold them: neither is cut, and the next
    // one starts later where the overlap is longer than it may be. Any other track ends
    // earlier for that, as autocue has it.
    let (overlap, out_end, in_start) = if same_album {
        let whole = outgoing.length_millis - ending.cross_millis.min(ending.cue_out_millis);
        (whole.min(longest), None, 0)
    } else {
        let overlap = (ending.cue_out_millis - ending.cross_millis).min(longest);
        let end = ending.cross_millis + overlap;
        (
            overlap,
            Some(end).filter(|end| end + SHORTEST_CUT_MILLIS <= outgoing.length_millis),
            beginning.cue_in_millis,
        )
    };
    Some(NextTransition {
        overlap_millis: overlap,
        fade_out_millis: overlap,
        fade_in_millis: if in_start > 0 { CUE_IN_FADE_MILLIS } else { 0 },
        out_end_millis: out_end,
        in_start_millis: in_start,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENGTH: u64 = 200_000;

    fn adaptive(seconds: u8) -> PlaybackSettings {
        PlaybackSettings {
            transition_mode: PlaybackTransitionMode::Adaptive,
            crossfade_seconds: seconds,
            ..PlaybackSettings::default()
        }
    }

    /// A 200 s track with sound from 0.5 s to 199.5 s that begins at `cue_in`, ends at
    /// `cue_out`, and lets the next one start at `cross`.
    fn track(cue_in: u64, cue_out: u64, cross: u64) -> Sound {
        Sound {
            length_millis: LENGTH,
            audible_millis: (500, 199_500),
            cues: Some(Cues {
                cue_in_millis: cue_in,
                cue_out_millis: cue_out,
                cross_millis: cross,
            }),
        }
    }

    /// A track that ends hard at 199.8 s and is not cut at its start.
    fn loud() -> Sound {
        track(0, 199_800, 199_800)
    }

    #[test]
    fn the_next_track_starts_where_the_cues_say_and_the_current_one_fades_out() {
        // The next track may start 7.5 s before this one ends at 199.5 s.
        let fading = track(0, 199_500, 192_000);
        let plan = join(&adaptive(12), false, Some(&fading), Some(&loud()));
        assert_eq!(
            plan,
            NextTransition {
                overlap_millis: 7_500,
                fade_out_millis: 7_500,
                fade_in_millis: 0,
                out_end_millis: Some(199_500),
                in_start_millis: 0,
            }
        );
        // The seconds set are the longest overlap: a longer one ends the track earlier.
        let capped = join(&adaptive(3), false, Some(&fading), Some(&loud()));
        assert_eq!(
            (capped.overlap_millis, capped.fade_out_millis),
            (3_000, 3_000)
        );
        assert_eq!(capped.out_end_millis, Some(195_000));
    }

    #[test]
    fn a_hard_ending_gets_no_overlap_and_no_fade() {
        let plan = join(&adaptive(10), false, Some(&loud()), Some(&loud()));
        assert_eq!(
            plan,
            NextTransition {
                out_end_millis: Some(199_800),
                ..NextTransition::GAPLESS
            }
        );
    }

    #[test]
    fn a_track_cut_at_its_start_fades_in_briefly() {
        let late = track(2_600, 199_800, 199_800);
        let plan = join(&adaptive(12), false, Some(&loud()), Some(&late));
        assert_eq!((plan.in_start_millis, plan.fade_in_millis), (2_600, 200));
        // Started by itself it begins there too, with the same fade.
        assert_eq!(start_millis(&adaptive(12), Some(&late)), 2_600);
        assert_eq!(start_fade_in_millis(&adaptive(12), Some(&late)), 200);
        assert_eq!(start_fade_in_millis(&adaptive(12), Some(&loud())), 0);
    }

    #[test]
    fn two_tracks_that_run_straight_into_each_other_join_gaplessly() {
        let whole = track(0, LENGTH, LENGTH);
        let plan = join(&adaptive(10), false, Some(&whole), Some(&whole));
        assert_eq!(plan, NextTransition::GAPLESS);
    }

    #[test]
    fn a_side_without_cues_joins_as_a_fixed_crossfade() {
        let plan = join(&adaptive(7), false, None, Some(&loud()));
        assert_eq!(
            plan,
            NextTransition {
                in_start_millis: 500,
                ..NextTransition::crossfade(7_000)
            }
        );
        // So does a side the decode could not meter; its sound still bounds it.
        let unmetered = Sound {
            cues: None,
            ..loud()
        };
        let plan = join(&adaptive(7), false, Some(&unmetered), Some(&loud()));
        assert_eq!(
            plan,
            NextTransition {
                out_end_millis: Some(199_500),
                in_start_millis: 500,
                ..NextTransition::crossfade(7_000)
            }
        );
    }

    #[test]
    fn a_same_album_pair_is_never_cut_to_its_sound() {
        let skip_silence = |mode| PlaybackSettings {
            transition_mode: mode,
            skip_silence_between_tracks: true,
            crossfade_seconds: 5,
            ..PlaybackSettings::default()
        };
        let (outgoing, incoming) = (loud(), track(2_600, 199_800, 199_800));
        let sides = (Some(&outgoing), Some(&incoming));
        let off = skip_silence(PlaybackTransitionMode::Off);
        assert_eq!(join(&off, true, sides.0, sides.1), NextTransition::GAPLESS);
        assert_eq!(
            join(&off, false, sides.0, sides.1),
            NextTransition {
                out_end_millis: Some(199_500),
                in_start_millis: 500,
                ..NextTransition::GAPLESS
            }
        );
        let fixed = skip_silence(PlaybackTransitionMode::Fixed);
        assert_eq!(
            join(&fixed, true, sides.0, sides.1),
            NextTransition::crossfade(5_000)
        );
        // Played as their files hold them where crossfades are not skipped in albums: the
        // next track starts whole, over what follows the place the cues give in the file.
        let unskipped = PlaybackSettings {
            skip_same_album_crossfade: false,
            ..adaptive(10)
        };
        let plan = join(&unskipped, true, sides.0, sides.1);
        assert_eq!((plan.out_end_millis, plan.in_start_millis), (None, 0));
        assert_eq!((plan.overlap_millis, plan.fade_in_millis), (200, 0));
    }

    #[test]
    fn silence_is_played_unless_asked_otherwise() {
        let (outgoing, incoming) = (loud(), loud());
        for mode in [PlaybackTransitionMode::Off, PlaybackTransitionMode::Fixed] {
            let settings = PlaybackSettings {
                transition_mode: mode,
                ..PlaybackSettings::default()
            };
            let plan = join(&settings, false, Some(&outgoing), Some(&incoming));
            assert_eq!((plan.out_end_millis, plan.in_start_millis), (None, 0));
            assert_eq!(start_millis(&settings, Some(&incoming)), 0);
        }
        // Cut to its sound where silence is skipped; where joins are fitted, the cues decide.
        let skipping = PlaybackSettings {
            transition_mode: PlaybackTransitionMode::Fixed,
            skip_silence_between_tracks: true,
            ..PlaybackSettings::default()
        };
        assert_eq!(start_millis(&skipping, Some(&incoming)), 500);
        assert_eq!(start_millis(&adaptive(5), Some(&incoming)), 0);
    }
}
