//! Time windows at their bounds: which one an event falls into, and when it is too late.

use sparq_rsp::{WindowSpec, WindowedStream};

/// The closed windows, with the timestamps in them.
fn closed(stream: &mut WindowedStream<u64>, flush: bool) -> Vec<(u64, u64, Vec<u64>)> {
    let windows = if flush {
        stream.flush()
    } else {
        stream.take_closed()
    };
    let content = |w: sparq_rsp::Window<u64>| w.triples.iter().map(|item| item.ts).collect();
    windows
        .into_iter()
        .map(|w| (w.start, w.end, content(w)))
        .collect()
}

fn stream(spec: WindowSpec, timestamps: &[u64]) -> WindowedStream<u64> {
    let mut stream = WindowedStream::empty(spec);
    for &ts in timestamps {
        stream.push(ts, ts);
    }
    stream
}

#[test]
fn lateness_counts_from_the_origin() {
    // [4, 14), [14, 24), [24, 34)
    let mut events = stream(WindowSpec::time(10, 10).with_t0(4), &[14, 23, 24]);
    assert_eq!(closed(&mut events, false), [(14, 24, vec![14, 23])]);
    events.push(23, 23);
    assert_eq!(events.late_dropped(), 1);
    events.push(33, 33);
    assert_eq!(closed(&mut events, true), [(24, 34, vec![24, 33])]);
    assert_eq!(events.late_dropped(), 1);
}

#[test]
fn a_gap_between_windows_counts_from_the_origin() {
    // [4, 7), [9, 12), [14, 17)
    let spec = WindowSpec::time(3, 5).with_t0(4);
    let mut events = stream(spec, &[4, 6, 7, 8, 9, 11, 12, 13, 14]);
    let expected = [(4, 7, vec![4, 6]), (9, 12, vec![9, 11]), (14, 17, vec![14])];
    assert_eq!(closed(&mut events, true), expected);
    assert_eq!(events.late_dropped(), 0);
}

/// Telling the time first is the same as an event at that time, which only skips windows that
/// are over.
#[test]
fn the_first_time_that_is_told_fixes_the_first_window() {
    for (now, expected) in [
        // `STEP` 5, so that every time is in two windows. The delay is 2.
        (3, vec![(4, 14, vec![]), (9, 19, vec![])]),
        (15, vec![(4, 14, vec![]), (9, 19, vec![])]),
        (16, vec![(9, 19, vec![])]),
        (20, vec![(9, 19, vec![])]),
        (21, vec![]),
        (26, vec![]),
    ] {
        let spec = WindowSpec::time(10, 5).with_t0(4).with_max_delay(2);
        let mut told: WindowedStream<u64> = WindowedStream::empty(spec);
        told.advance(now);
        assert_eq!(closed(&mut told, false), [], "{now}");
        told.advance(21);
        assert_eq!(closed(&mut told, false), expected, "{now}");

        let mut pushed = stream(spec, &[now]);
        assert_eq!(closed(&mut pushed, false), [], "{now}");
        pushed.advance(21);
        let starts = |windows: &[(u64, u64, Vec<u64>)]| -> Vec<u64> {
            windows.iter().map(|(start, _, _)| *start).collect()
        };
        assert_eq!(
            starts(&closed(&mut pushed, false)),
            starts(&expected),
            "{now}"
        );
    }
}

/// Time does not go back.
#[test]
fn an_earlier_time_changes_nothing() {
    let mut events = stream(WindowSpec::time(10, 10), &[5, 9]);
    events.advance(3);
    events.push(2, 2);
    assert_eq!(closed(&mut events, false), []);
    events.advance(10);
    assert_eq!(closed(&mut events, false), [(0, 10, vec![2, 5, 9])]);
    events.advance(4);
    events.push(4, 4);
    assert_eq!(events.late_dropped(), 1);
}

/// Windows that would end after the last timestamp close at the flush only.
#[test]
fn windows_at_the_end_of_time() {
    let last = u64::MAX; // ends in 5
    let start = last - 5;
    let mut events = stream(WindowSpec::time(10, 10), &[start - 1, start, last]);
    assert_eq!(
        closed(&mut events, false),
        [(start - 10, start, vec![start - 1])]
    );
    events.push(start + 1, start + 1);
    assert_eq!(
        closed(&mut events, true),
        [(start, last, vec![start, start + 1, last])]
    );
    assert_eq!(events.late_dropped(), 0);

    // Every window that has started
    let mut events = stream(WindowSpec::time(10, 5), &[last]);
    let expected = [(start, last, vec![last]), (last, last, vec![last])];
    assert_eq!(closed(&mut events, true), expected);

    let mut events = stream(WindowSpec::time(1, 1), &[last]);
    assert_eq!(closed(&mut events, true), [(last, last, vec![last])]);
    assert_eq!(closed(&mut events, true), []);
    // There is no window after that one.
    events.push(last, last);
    events.push(3, 3);
    assert_eq!(closed(&mut events, true), []);
    assert_eq!(events.late_dropped(), 2);

    let whole = WindowSpec::time(last, last).with_t0(7);
    let mut events = stream(whole, &[6, 7, last]);
    assert_eq!(closed(&mut events, false), []);
    assert_eq!(closed(&mut events, true), [(7, last, vec![7, last])]);
}
