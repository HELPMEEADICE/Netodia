use super::*;

fn sample(position_ms: u64) -> ListenSample {
    ListenSample {
        key: Some(ListenKey { song_id: 42, playback_generation: 1, account_generation: 7 }),
        playing: true,
        position_ms,
        duration_ms: 240_000,
        speed: 1.0,
        decoder_generation: 1,
    }
}

fn tick(tracker: &mut ListenTracker, sample: ListenSample) -> Option<ListenReport> {
    tracker.observe(sample, SAMPLE_INTERVAL)
}

#[test]
fn one_start_after_a_second_of_progress_then_one_finish_on_stop() {
    let mut tracker = ListenTracker::default();
    for position in [0, 0, 500, 999] {
        assert_eq!(tick(&mut tracker, sample(position)), None);
    }
    let key = ListenKey { song_id: 42, playback_generation: 1, account_generation: 7 };
    assert_eq!(
        tick(&mut tracker, sample(1000)),
        Some(ListenReport { key, duration_secs: 240, event: ListenEvent::Started })
    );
    assert_eq!(tick(&mut tracker, sample(1500)), None);
    assert_eq!(tick(&mut tracker, sample(2000)), None);
    let stopped = ListenSample { key: None, playing: false, ..sample(0) };
    assert_eq!(
        tick(&mut tracker, stopped),
        Some(ListenReport {
            key,
            duration_secs: 240,
            event: ListenEvent::Finished { seconds: 2, completed: false },
        })
    );
    assert_eq!(tracker.finish(), None);
}

#[test]
fn pause_buffering_and_seeking_do_not_inflate_time() {
    let mut tracker = ListenTracker::default();
    for position in [0, 500, 1000, 1000, 1000, 120_000, 120_500] {
        let _ = tick(&mut tracker, sample(position));
    }
    for _ in 0..20 {
        assert_eq!(tick(&mut tracker, ListenSample { playing: false, ..sample(120_500) }), None);
    }
    assert_eq!(tick(&mut tracker, sample(120_500)), None);
    assert_eq!(tick(&mut tracker, sample(121_000)), None);
    let _ = tick(&mut tracker, sample(0));
    assert_eq!(
        tracker.finish().map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 2, completed: false })
    );
}

#[test]
fn repeats_and_account_changes_keep_separate_identities() {
    let mut tracker = ListenTracker::default();
    for position in [0, 500, 1000] {
        let _ = tick(&mut tracker, sample(position));
    }
    let repeated = ListenSample {
        key: Some(ListenKey { song_id: 42, playback_generation: 2, account_generation: 7 }),
        ..sample(0)
    };
    let first = tick(&mut tracker, repeated);
    assert_eq!(first.map(|report| report.key.playback_generation), Some(1));
    assert_eq!(
        first.map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 1, completed: false })
    );
    let _ = tick(&mut tracker, ListenSample { position_ms: 500, ..repeated });
    assert_eq!(
        tick(&mut tracker, ListenSample { position_ms: 1000, ..repeated })
            .map(|report| report.event),
        Some(ListenEvent::Started)
    );
    let switched = ListenSample {
        key: Some(ListenKey { song_id: 42, playback_generation: 2, account_generation: 8 }),
        ..sample(1000)
    };
    let old_account = tick(&mut tracker, switched);
    assert_eq!(old_account.map(|report| report.key.account_generation), Some(7));
    assert_eq!(tracker.finish(), None);
}

#[test]
fn resume_offset_and_suspend_are_not_listening_time() {
    let mut tracker = ListenTracker::default();
    let _ = tick(&mut tracker, sample(120_000));
    let _ = tracker.observe(sample(180_000), Duration::from_mins(1));
    let _ = tick(&mut tracker, sample(180_500));
    let _ = tick(&mut tracker, sample(181_000));
    assert_eq!(
        tracker.finish().map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 1, completed: false })
    );
}

#[test]
fn playback_speed_counts_wall_time_and_short_skips_are_ignored() {
    let mut tracker = ListenTracker::default();
    for position in [0, 1000, 2000, 3000, 4000] {
        let _ = tick(&mut tracker, ListenSample { speed: 2.0, ..sample(position) });
    }
    assert_eq!(
        tracker.finish().map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 2, completed: false })
    );
    assert_eq!(tick(&mut tracker, sample(0)), None);
    assert_eq!(tick(&mut tracker, sample(500)), None);
    assert_eq!(tracker.finish(), None);
}

#[test]
fn seek_and_quality_decoder_swaps_preserve_one_listen_without_counting_the_jump() {
    let mut tracker = ListenTracker::default();
    for position in [0, 500, 1000] {
        let _ = tick(&mut tracker, sample(position));
    }
    for position in [1500, 2000, 2500] {
        assert_eq!(
            tick(&mut tracker, ListenSample { decoder_generation: 2, ..sample(position) }),
            None
        );
    }
    assert_eq!(
        tracker.finish().map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 2, completed: false })
    );
}

#[test]
fn skewed_monitor_ticks_at_double_speed_count_wall_time_and_detect_the_end() {
    let mut tracker = ListenTracker::default();
    let mut events = Vec::new();
    for position in [0, 0, 2000, 2000, 4000] {
        let observed = ListenSample { speed: 2.0, duration_ms: 5750, ..sample(position) };
        if let Some(report) = tick(&mut tracker, observed) {
            events.push(report.event);
        }
    }
    assert_eq!(events, [ListenEvent::Started]);
    assert_eq!(
        tracker.finish().map(|report| report.event),
        Some(ListenEvent::Finished { seconds: 2, completed: true })
    );
    assert_eq!(tracker.finish(), None);
}

#[test]
fn switching_songs_uses_the_outgoing_position_and_last_known_duration() {
    let mut tracker = ListenTracker::default();
    let _ = tick(&mut tracker, sample(238_000));
    let _ = tick(&mut tracker, sample(238_500));
    let _ = tick(&mut tracker, ListenSample { duration_ms: 0, ..sample(239_000) });
    let next = ListenSample {
        key: Some(ListenKey { song_id: 43, playback_generation: 2, account_generation: 7 }),
        duration_ms: 0,
        ..sample(0)
    };
    assert_eq!(
        tick(&mut tracker, next),
        Some(ListenReport {
            key: ListenKey { song_id: 42, playback_generation: 1, account_generation: 7 },
            duration_secs: 240,
            event: ListenEvent::Finished { seconds: 1, completed: true },
        })
    );
    let _ = tick(&mut tracker, ListenSample { position_ms: 500, ..next });
    let _ = tick(&mut tracker, ListenSample { position_ms: 1000, ..next });
    assert_eq!(
        tracker.finish().map(|report| (report.duration_secs, report.event)),
        Some((0, ListenEvent::Finished { seconds: 1, completed: false }))
    );
}
