//! Search over rows with wide chars that did not fit: it has to end, and to find what is there.

use std::sync::mpsc;
use std::time::Duration;

use lb_term::Terminal;
use lb_term::search::Search;

/// The matches within the first `lines` lines, or a failed test when the search does not end.
fn find(data: &'static str, lines: i64, pattern: &'static str) -> Vec<(i64, usize)> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut t = Terminal::new(5, 6, 100);
        t.feed(data.as_bytes());
        let mut s = Search::new(pattern, None).unwrap().within(0, lines - 1);
        s.run(&t);
        let _ = tx.send(s.matches().iter().map(|m| m.start).collect());
    });
    rx.recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("the search for {pattern:?} did not end"))
}

/// The last row searched ends with the blank a wide char left when it went to the next row, and
/// something else is in that row by now. The engine ran past the end and round the screen.
#[test]
fn a_search_ends_after_a_row_that_ends_in_a_spacer() {
    let data = "abcd한\x1b[2;1Hxyz\r\nabcd";
    assert_eq!(find(data, 1, "zzz"), []);
    assert_eq!(find(data, 1, "[cd]+"), [(0, 2)]);
    assert_eq!(find(data, 1, "[bd]"), [(0, 1), (0, 3)]);
    // That blank is still one.
    assert_eq!(find("abc 한\x1b[2;1Hxyz\r\nabcd", 1, "  "), [(0, 3)]);
    // The same with the blank moved out of the last column.
    let data = "abcd한\x1b[1;1H\x1b[P\x1b[2;1Hxyz\r\nabcd";
    assert_eq!(find(data, 1, "zzz"), []);
    assert_eq!(find(data, 1, "[cd]+"), [(0, 1)]);
}
