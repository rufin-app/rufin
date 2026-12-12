//! Where a track begins and ends and where the next one starts in it, as Liquidsoap's autocue
//! finds them (<https://www.liquidsoap.info>, GPL-2.0-or-later: `src/libs/autocue.liq`, which
//! its users contributed), with the values it ships. It reads the track's momentary loudness
//! every 100 ms against the loudness of the whole track.

/// How long each momentary loudness reading covers, in microseconds.
const STEP_MICROS: u64 = 100_000;
/// In LU against the track's loudness: where a track begins, where it ends, and under which
/// the next one starts.
const CUE_IN_LEVEL: f64 = -34.0;
const CUE_OUT_LEVEL: f64 = -42.0;
const CROSS_LEVEL: f64 = -7.0;
/// An ending is sustained, one that holds its level, when the first half of what is under the
/// next track's level is within this part of that level, or the second half within this part
/// of the first: the next track then starts later.
const SUSTAINED_DROPOFF: f64 = 0.15;
const SUSTAINED_SLOPE: f64 = 0.20;
/// The shortest stretch that is read from, in readings, and how many are left out at each of
/// its ends.
const SUSTAINED_SHORTEST: isize = 10;
const SUSTAINED_MARGIN: isize = 5;
/// How many times lower a sustained ending may put its levels.
const SUSTAINED_LIMIT: f64 = 2.0;
/// A reading is kept before the beginning as margin, a track whose beginning is cut fades in
/// over this, and a beginning within this of the track's own is not cut.
const CUE_IN_FADE_MICROS: i64 = 200_000;

/// Where a track begins and ends, and where the next one starts in it: at its end when the
/// two do not overlap. Microseconds from the start of the audio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cues {
    pub cue_in_micros: u64,
    pub cue_out_micros: u64,
    pub cross_micros: u64,
}

/// The cues of audio `length_micros` long whose loudness is `lufs`, from its momentary
/// loudness every 100 ms, in LUFS.
pub(super) fn autocue(levels: &[f64], lufs: f64, length_micros: u64) -> Cues {
    let count = levels.len() as isize;
    // Where a reading starts; the one past the last is the end.
    let at = |index: isize| (index.max(0) as u64 * STEP_MICROS).min(length_micros);
    let end = |index: isize| {
        if index + 1 < count {
            at(index + 1)
        } else {
            length_micros
        }
    };

    // The reading before the first one over the level, less a reading of margin. A cut gives
    // way to its fade-in, and what is left of a short one is no cut.
    let first = levels.iter().position(|level| *level > lufs + CUE_IN_LEVEL);
    let cue_in = first.map_or(0, |first| at(first as isize - 1)) as i64 - STEP_MICROS as i64;
    let cue_in = if cue_in > CUE_IN_FADE_MICROS {
        cue_in - CUE_IN_FADE_MICROS
    } else {
        cue_in
    };
    let cue_in_micros = if cue_in > CUE_IN_FADE_MICROS {
        cue_in as u64
    } else {
        0
    };

    // From the end backwards: the track ends after the last reading over the cue level, and
    // the next one starts after the last reading over the cross level before that.
    let (cue_level, cross_level) = (lufs + CUE_OUT_LEVEL, lufs + CROSS_LEVEL);
    let mut found = (None, None);
    for index in (0..count).rev() {
        let level = levels[index as usize];
        if found.0.is_none() {
            if level > cue_level {
                found.0 = Some(index);
            }
        } else if level > cross_level {
            found.1 = Some(index);
            break;
        }
    }
    let (mut cue_out, mut cross) = (found.0.map_or(length_micros, end), found.1.map_or(0, end));

    // A sustained ending: read from the two halves of what lies between, it lowers both
    // levels and the two places are found again.
    if let (Some(stop), Some(start)) = found {
        let (start, stop) = (start + SUSTAINED_MARGIN, stop - SUSTAINED_MARGIN);
        let middle = stop as f64 - (stop - start) as f64 / 2.0;
        // Each reading counts for as much as all those after it together.
        let mean = |indices: &mut dyn Iterator<Item = isize>| {
            indices.fold(0.0, |mean: f64, index| {
                let level = levels[index as usize];
                if mean < 0.0 {
                    (mean + level) / 2.0
                } else {
                    level
                }
            })
        };
        let (mut first, mut second) = (0.0, 0.0);
        if stop - start >= SUSTAINED_SHORTEST {
            second = mean(
                &mut (start..count)
                    .rev()
                    .filter(|index| *index < stop && *index as f64 > middle),
            );
            first = mean(
                &mut (start..count)
                    .rev()
                    .filter(|index| *index > start && (*index as f64) < middle),
            );
        }
        if first < 0.0 {
            let by_slope = second < 0.0 && first / second > 1.0 - SUSTAINED_SLOPE;
            let by_dropoff = first > cross_level * (1.0 + SUSTAINED_DROPOFF);
            if by_slope || by_dropoff {
                let held = if by_slope { second } else { first };
                let lower_cross = (cross_level * SUSTAINED_LIMIT).max(held - 0.5);
                let lower_cue =
                    (cue_level * SUSTAINED_LIMIT).max(cue_level + (lower_cross - cross_level));
                let mut ended = None;
                for index in (0..count).rev() {
                    let level = levels[index as usize];
                    if ended.is_none() && level > lower_cue {
                        ended = Some(index);
                    }
                    if level > lower_cross {
                        cross = at(index);
                        break;
                    }
                }
                cue_out = ended.map_or(length_micros, end);
            }
        }
    }

    Cues {
        cue_in_micros,
        cue_out_micros: cue_out,
        // The two overlap only where more than a reading lies between.
        cross_micros: if cross + STEP_MICROS < cue_out {
            cross
        } else {
            cue_out
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LENGTH: u64 = 200_000_000;
    /// The loudness of the test tracks, and the level they play at.
    const LOUD: f64 = -10.0;
    /// What the meter reads where there is no sound.
    const SILENT: f64 = -120.0;

    /// The cues of a 200 s track whose momentary loudness at each time, in milliseconds,
    /// `level` gives.
    fn cues(level: impl Fn(u64) -> f64) -> Cues {
        let levels = (0..2_000).map(|step| level(step * 100)).collect::<Vec<_>>();
        autocue(&levels, LOUD, LENGTH)
    }

    #[test]
    fn the_next_track_starts_where_a_fade_out_leaves_the_tracks_loudness() {
        // Loud until 190 s, then a fade of 4 dB a second down to silence at 199.5 s.
        let fading = cues(|at| match at {
            0..190_000 => LOUD,
            190_000..199_500 => LOUD - (at - 190_000) as f64 * 0.004,
            _ => SILENT,
        });
        // 7 LU down at 191.75 s, and at the level a track ends at when it is cut to silence.
        assert_eq!(fading.cross_micros, 191_800_000);
        assert_eq!(fading.cue_out_micros, 199_500_000);
        assert_eq!(fading.cue_in_micros, 0);
    }

    #[test]
    fn a_hard_ending_and_tracks_that_run_on_have_no_overlap() {
        let hard = cues(|at| if at < 199_500 { LOUD } else { SILENT });
        assert_eq!(
            (hard.cue_out_micros, hard.cross_micros),
            (199_500_000, 199_500_000)
        );
        let whole = cues(|_| LOUD);
        assert_eq!((whole.cue_out_micros, whole.cross_micros), (LENGTH, LENGTH));
    }

    #[test]
    fn an_ending_that_holds_its_level_lets_the_next_track_start_later() {
        // Ten seconds held 9 LU under the track's loudness, as a last chord rings: under the
        // level the next track starts at, so it would start with the chord.
        let ringing = cues(|at| match at {
            0..189_500 => LOUD,
            189_500..199_500 => LOUD - 9.0,
            _ => SILENT,
        });
        assert!(ringing.cross_micros >= 199_000_000, "{ringing:?}");
    }

    #[test]
    fn a_quiet_start_is_kept_and_one_far_under_the_tracks_loudness_is_cut() {
        // Three seconds 30 LU under the track's loudness are over the level a track begins at.
        let quiet = cues(|at| if at < 3_000 { LOUD - 30.0 } else { LOUD });
        assert_eq!(quiet.cue_in_micros, 0);
        // Three seconds 40 LU under it are not: the track begins a little before it comes up.
        let faint = cues(|at| if at < 3_000 { LOUD - 40.0 } else { LOUD });
        assert_eq!(faint.cue_in_micros, 2_600_000);
        // Half a second of silence is too short to cut.
        let late = cues(|at| if at < 500 { SILENT } else { LOUD });
        assert_eq!(late.cue_in_micros, 0);
    }
}
