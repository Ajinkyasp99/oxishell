//! Line and character diffs for the split diff view: which lines changed,
//! which characters inside them, how to align the two sides, which
//! unchanged runs to fold, and how to apply or revert one change.
//!
//! Pure and OS-independent; built on the `similar` crate.

use similar::{capture_diff_slices_deadline, Algorithm, DiffTag};
use std::ops::Range;
use std::time::{Duration, Instant};

/// How to compare.
#[derive(Debug, Clone)]
pub struct Options {
    /// Lines that differ only in leading or trailing whitespace are equal.
    pub ignore_trim_whitespace: bool,
    /// Give up looking for the smallest diff after this long.
    pub deadline: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            ignore_trim_whitespace: false,
            deadline: Duration::from_secs(1),
        }
    }
}

/// One block of changed lines. Line ranges are 0-based; an empty range is a
/// pure insertion or deletion at that line. `inner` holds the changed
/// characters as byte ranges into the block's lines joined with `\n`
/// (original side, modified side); empty for pure insertions and deletions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub orig: Range<u32>,
    pub modi: Range<u32>,
    pub inner: Vec<(Range<usize>, Range<usize>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Diff {
    pub changes: Vec<Change>,
    /// The deadline passed: the diff is correct but may not be minimal.
    pub timed_out: bool,
    pub orig_lines: u32,
    pub modi_lines: u32,
}

/// The lines of `text`, without their `\n` or `\r\n`. A final newline
/// does not start another line.
pub fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// Compare `orig` with `modi` line by line, then character by character
/// inside each changed block.
pub fn diff(orig: &str, modi: &str, opts: &Options) -> Diff {
    let start = Instant::now();
    let deadline = start + opts.deadline;
    let (a, b) = (lines(orig), lines(modi));
    let key = |l: &str| -> String {
        if opts.ignore_trim_whitespace {
            l.trim().to_string()
        } else {
            l.to_string()
        }
    };
    let ka: Vec<String> = a.iter().map(|l| key(l)).collect();
    let kb: Vec<String> = b.iter().map(|l| key(l)).collect();
    let ops = capture_diff_slices_deadline(Algorithm::Patience, &ka, &kb, Some(deadline));
    let mut changes: Vec<Change> = Vec::new();
    let mut open: Option<(Range<usize>, Range<usize>)> = None;
    let mut close = |open: &mut Option<(Range<usize>, Range<usize>)>| {
        if let Some((o, m)) = open.take() {
            let inner = if o.is_empty() || m.is_empty() {
                Vec::new()
            } else {
                char_changes(&a[o.clone()].join("\n"), &b[m.clone()].join("\n"), deadline)
            };
            changes.push(Change {
                orig: o.start as u32..o.end as u32,
                modi: m.start as u32..m.end as u32,
                inner,
            });
        }
    };
    for op in &ops {
        let (tag, o, m) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            close(&mut open);
        } else {
            open = Some(match open.take() {
                Some((po, pm)) => (po.start..o.end, pm.start..m.end),
                None => (o, m),
            });
        }
    }
    close(&mut open);
    Diff {
        changes,
        timed_out: start.elapsed() >= opts.deadline,
        orig_lines: a.len() as u32,
        modi_lines: b.len() as u32,
    }
}

/// Which side of the split view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Orig,
    Modi,
}

/// Empty rows to draw on `side` below line `after_line` (`None`: above the
/// first line) so unchanged lines sit level on both sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    pub side: Side,
    pub after_line: Option<u32>,
    pub lines: u32,
}

/// The fillers that align the two sides.
pub fn align(d: &Diff) -> Vec<Gap> {
    d.changes
        .iter()
        .filter_map(|c| {
            let (lo, lm) = (c.orig.len() as u32, c.modi.len() as u32);
            if lo < lm {
                Some(Gap {
                    side: Side::Orig,
                    after_line: c.orig.end.checked_sub(1),
                    lines: lm - lo,
                })
            } else if lm < lo {
                Some(Gap {
                    side: Side::Modi,
                    after_line: c.modi.end.checked_sub(1),
                    lines: lo - lm,
                })
            } else {
                None
            }
        })
        .collect()
}

/// Unchanged runs of the modified side to fold, keeping `context` lines
/// next to every change, and only where at least `min` lines would hide.
pub fn folds(d: &Diff, context: u32, min: u32) -> Vec<Range<u32>> {
    let mut runs = Vec::new();
    let mut start = 0;
    for c in &d.changes {
        runs.push((start, c.modi.start, start > 0, true));
        start = c.modi.end;
    }
    runs.push((start, d.modi_lines, !d.changes.is_empty(), false));
    runs.into_iter()
        .filter_map(|(s, e, after_change, before_change)| {
            let s = if after_change { s + context } else { s };
            let e = if before_change { e.saturating_sub(context) } else { e };
            (e > s && e - s >= min).then_some(s..e)
        })
        .collect()
}

/// The original line level with `modi_line` of the modified side, for a
/// line outside any change.
pub fn orig_line(d: &Diff, modi_line: u32) -> u32 {
    let delta = d
        .changes
        .iter()
        .rev()
        .find(|c| c.modi.end <= modi_line)
        .map_or(0, |c| c.orig.end as i64 - c.modi.end as i64);
    (modi_line as i64 + delta).max(0) as u32
}

/// `base` with change `index` taken from `modi`. A change that does not fit
/// the texts (the diff is stale) leaves `base` as it is.
pub fn apply_change(base: &str, modi: &str, d: &Diff, index: usize) -> String {
    let Some(c) = d.changes.get(index) else { return base.to_string() };
    let from = lines(modi);
    match (from.get(range(&c.modi)), lines(base).get(range(&c.orig))) {
        (Some(with), Some(_)) => splice(base, c.orig.clone(), with),
        _ => base.to_string(),
    }
}

/// `modi` with change `index` put back to how it is in `base`. A change that
/// does not fit the texts leaves `modi` as it is.
pub fn revert_change(base: &str, modi: &str, d: &Diff, index: usize) -> String {
    let Some(c) = d.changes.get(index) else { return modi.to_string() };
    let from = lines(base);
    match (from.get(range(&c.orig)), lines(modi).get(range(&c.modi))) {
        (Some(with), Some(_)) => splice(modi, c.modi.clone(), with),
        _ => modi.to_string(),
    }
}

fn range(r: &Range<u32>) -> Range<usize> {
    r.start as usize..r.end as usize
}

/// `text` with lines `at` replaced by `with`, keeping its line ending
/// style and whether it ends in a newline.
fn splice(text: &str, at: Range<u32>, with: &[&str]) -> String {
    let eol = match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    };
    let mut out = lines(text);
    out.splice(range(&at), with.iter().copied());
    let mut s = out.join(eol);
    if !out.is_empty() && (text.ends_with('\n') || text.is_empty()) {
        s.push_str(eol);
    }
    s
}

/// Split into words (letters, digits, `_`), runs of whitespace and single
/// other characters, as byte ranges.
fn tokens(s: &str) -> Vec<Range<usize>> {
    #[derive(PartialEq)]
    enum K {
        Word,
        Space,
        Other,
    }
    let kind = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            K::Word
        } else if c.is_whitespace() {
            K::Space
        } else {
            K::Other
        }
    };
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut last: Option<K> = None;
    for (i, c) in s.char_indices() {
        let k = kind(c);
        match out.last_mut() {
            Some(r) if k != K::Other && last.as_ref() == Some(&k) => r.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
        last = Some(k);
    }
    out
}

/// Changed words between two blocks, as byte ranges. Insertions and
/// deletions slide right past a repeated token (so `f).x()` reads as
/// `.x()` added, not `).x(`); changes split by at most two unchanged
/// characters merge.
fn char_changes(a: &str, b: &str, deadline: Instant) -> Vec<(Range<usize>, Range<usize>)> {
    let (ta, tb) = (tokens(a), tokens(b));
    let wa: Vec<&str> = ta.iter().map(|r| &a[r.clone()]).collect();
    let wb: Vec<&str> = tb.iter().map(|r| &b[r.clone()]).collect();
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &wa, &wb, Some(deadline));
    // Token-index ranges of each non-equal op.
    let mut spans: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for op in &ops {
        let (tag, mut o, mut m) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            continue;
        }
        if o.is_empty() {
            while m.end < wb.len() && wb[m.start] == wb[m.end] && o.end < wa.len() && wa[o.end] == wb[m.end] {
                m = m.start + 1..m.end + 1;
                o = o.start + 1..o.end + 1;
            }
        } else if m.is_empty() {
            while o.end < wa.len() && wa[o.start] == wa[o.end] && m.end < wb.len() && wb[m.end] == wa[o.end] {
                o = o.start + 1..o.end + 1;
                m = m.start + 1..m.end + 1;
            }
        }
        spans.push((o, m));
    }
    // Token ranges to byte ranges (an empty token range sits before token i).
    let bytes = |t: &[Range<usize>], r: &Range<usize>, len: usize| {
        let at = |i: usize| t.get(i).map_or(len, |x| x.start);
        if r.is_empty() {
            at(r.start)..at(r.start)
        } else {
            t[r.start].start..t[r.end - 1].end
        }
    };
    let mut out: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for (o, m) in spans {
        let (bo, bm) = (bytes(&ta, &o, a.len()), bytes(&tb, &m, b.len()));
        if let Some((po, pm)) = out.last_mut() {
            if bo.start.saturating_sub(po.end) <= 2 && bm.start.saturating_sub(pm.end) <= 2 {
                po.end = bo.end.max(po.end);
                pm.end = bm.end.max(pm.end);
                continue;
            }
        }
        out.push((bo, bm));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_texts_have_no_changes() {
        assert!(diff("a\nb\n", "a\nb\n", &Options::default()).changes.is_empty());
    }

    #[test]
    fn insert_delete_and_replace_ranges() {
        let d = diff("a\nb\nc\n", "a\nx\nc\nd\n", &Options::default());
        assert_eq!(d.changes.len(), 2);
        assert_eq!((d.changes[0].orig.clone(), d.changes[0].modi.clone()), (1..2, 1..2));
        assert_eq!((d.changes[1].orig.clone(), d.changes[1].modi.clone()), (3..3, 3..4));
    }

    #[test]
    fn char_changes_cover_only_the_edited_words() {
        let d = diff(
            "let it = out.split(f);\n",
            "let it = out.split(f).peekable();\n",
            &Options::default(),
        );
        let (o, m) = &d.changes[0].inner[0];
        assert!(o.is_empty());
        assert_eq!(&"let it = out.split(f).peekable();"[m.clone()], ".peekable()");
    }

    #[test]
    fn nearby_char_changes_merge_and_snap_to_words() {
        // "Status" -> "Result<Status>": one insert before, one after; never a split inside "Status".
        let d = diff("-> Status {\n", "-> Result<Status> {\n", &Options::default());
        let m: Vec<_> = d.changes[0].inner.iter().map(|(_, m)| &"-> Result<Status> {"[m.clone()]).collect();
        assert_eq!(m, ["Result<", ">"]);
    }

    #[test]
    fn crlf_and_missing_final_newline_are_not_whole_file_changes() {
        let d = diff("a\r\nb\r\nc", "a\r\nB\r\nc\r\n", &Options::default());
        assert_eq!(d.changes.len(), 1);
        assert_eq!(d.changes[0].orig, 1..2);
    }

    #[test]
    fn ignore_trim_whitespace_hides_indent_only_changes() {
        let o = Options {
            ignore_trim_whitespace: true,
            ..Options::default()
        };
        assert!(diff("  a\n", "a  \n", &o).changes.is_empty());
    }

    #[test]
    fn deadline_reports_timed_out() {
        let a: String = (0..40_000).map(|i| format!("{}\n", i * 7 % 1013)).collect();
        let b: String = (0..40_000).map(|i| format!("{}\n", i * 11 % 1009)).collect();
        let d = diff(
            &a,
            &b,
            &Options {
                deadline: std::time::Duration::from_millis(1),
                ..Options::default()
            },
        );
        assert!(d.timed_out);
    }

    #[test]
    fn alignment_makes_both_sides_the_same_height() {
        for (a, b) in [
            ("a\nb\nc\n", "a\nx\ny\nz\nc\n"),
            ("a\nb\nc\nd\n", "a\nd\n"),
            ("", "x\n"),
            ("x\n", ""),
        ] {
            let d = diff(a, b, &Options::default());
            let gaps = align(&d);
            let sum = |s: Side| gaps.iter().filter(|g| g.side == s).map(|g| g.lines).sum::<u32>();
            assert_eq!(d.orig_lines + sum(Side::Orig), d.modi_lines + sum(Side::Modi), "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn folds_keep_three_lines_of_context_and_skip_short_runs() {
        let a: String = (0..40).map(|i| format!("{i}\n")).collect();
        let b = a.replace("20\n", "twenty\n");
        let d = diff(&a, &b, &Options::default());
        assert_eq!(folds(&d, 3, 3), vec![0..17, 24..40]);
        assert!(folds(&diff("a\nb\n", "a\nc\n", &Options::default()), 3, 3).is_empty());
    }

    #[test]
    fn orig_line_follows_the_offset_of_earlier_changes() {
        let d = diff("a\nb\nc\n", "a\nx\ny\nb\nc\n", &Options::default());
        assert_eq!(orig_line(&d, 0), 0);
        assert_eq!(orig_line(&d, 3), 1);
        assert_eq!(orig_line(&d, 4), 2);
    }

    #[test]
    fn apply_and_revert_one_change_only() {
        let base = "a\nb\nc\nd\n";
        let modi = "a\nB\nc\nD\n";
        let d = diff(base, modi, &Options::default());
        assert_eq!(apply_change(base, modi, &d, 0), "a\nB\nc\nd\n");
        assert_eq!(revert_change(base, modi, &d, 1), "a\nB\nc\nd\n");
    }

    #[test]
    fn apply_and_revert_keep_line_endings() {
        let base = "a\r\nb\r\nc\r\n";
        let modi = "a\r\nB\r\nc\r\nnew";
        let d = diff(base, modi, &Options::default());
        assert_eq!(d.changes.len(), 2);
        assert_eq!(revert_change(base, modi, &d, 0), "a\r\nb\r\nc\r\nnew");
        assert_eq!(apply_change(base, modi, &d, 1), "a\r\nb\r\nc\r\nnew\r\n");
    }

    #[test]
    fn a_stale_diff_never_panics() {
        let d = diff("a\nb\nc\nd\n", "a\nB\nc\nD\n", &Options::default());
        // The texts changed since `d` was computed: ranges no longer fit.
        assert_eq!(apply_change("a\n", "x\n", &d, 1), "a\n");
        assert_eq!(revert_change("a\n", "x\n", &d, 1), "x\n");
        assert_eq!(apply_change("a\n", "x\n", &d, 9), "a\n", "no such change");
    }
}
