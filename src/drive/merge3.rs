//! A text file merged line by line, three ways — the same merge mdocs saves
//! with (`client-shared/merge3.ts`, flag `mdocsEdit`, `.docs/mdocs-edit-v1.md`):
//! the version both sides last agreed on, this computer's, and Space's. A
//! line only one side changed takes that change; where both changed the same
//! lines differently, this side's lines win (the other side's version stays
//! in the file's history). Changes on neighbouring lines both land — a doc's
//! paragraphs are lines, and two writers editing two paragraphs isn't a clash.

/// A text as lines, each with its own line break, so joining them gives the
/// text back byte for byte ("a\r\n" stays one line).
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// Base lines `o..o_end` became the other text's lines `s..s_end`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Hunk {
    o: usize,
    o_end: usize,
    s: usize,
    s_end: usize,
}

/// Past this many lines changed, the middle of two texts is one replacement
/// rather than a search for the fewest changes (the search's memory grows as
/// the square of it).
const MOST_EDITS: usize = 2000;

/// Where `b` differs from `a`: Myers' diff over lines, after the lines both
/// start and end with are set aside. Hunks come in order and never touch.
fn diff_lines(a: &[&str], b: &[&str]) -> Vec<Hunk> {
    let mut head = 0;
    while head < a.len() && head < b.len() && a[head] == b[head] {
        head += 1;
    }
    let mut tail = 0;
    while tail < a.len() - head && tail < b.len() - head && a[a.len() - 1 - tail] == b[b.len() - 1 - tail] {
        tail += 1;
    }
    let (n, m) = (a.len() - head - tail, b.len() - head - tail);
    if n == 0 && m == 0 {
        return vec![];
    }
    let whole = Hunk { o: head, o_end: head + n, s: head, s_end: head + m };
    if n == 0 || m == 0 {
        return vec![whole];
    }
    // Lines as numbers, so the search compares numbers.
    let mut ids: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut id = |l| {
        let next = ids.len();
        *ids.entry(l).or_insert(next)
    };
    let x: Vec<usize> = a[head..head + n].iter().map(|l| id(l)).collect();
    let y: Vec<usize> = b[head..head + m].iter().map(|l| id(l)).collect();
    let Some(runs) = matches(&x, &y) else { return vec![whole] };
    let mut out = Vec::new();
    let (mut ai, mut bi) = (0, 0);
    for (x, y, len) in runs {
        if x > ai || y > bi {
            out.push(Hunk { o: head + ai, o_end: head + x, s: head + bi, s_end: head + y });
        }
        ai = x + len;
        bi = y + len;
    }
    if ai < n || bi < m {
        out.push(Hunk { o: head + ai, o_end: head + n, s: head + bi, s_end: head + m });
    }
    out
}

/// The lines `a` and `b` share, as runs `(x, y, length)` in order (Myers 1986,
/// forward search, then back along the path it found). `None`: more than
/// [`MOST_EDITS`] changes.
fn matches(a: &[usize], b: &[usize]) -> Option<Vec<(usize, usize, usize)>> {
    let (n, m) = (a.len() as i64, b.len() as i64);
    // trace[d][k + d]: the furthest x on diagonal k = x - y after d changes.
    let mut trace: Vec<Vec<i64>> = Vec::new();
    let mut done = None;
    let mut d = 0i64;
    while d <= (n + m).min(MOST_EDITS as i64) && done.is_none() {
        let mut v = vec![0i64; (2 * d + 1) as usize];
        let at = |k: i64| (k + d - 1) as usize;
        let mut k = -d;
        while k <= d {
            let mut x = if d == 0 {
                0
            } else {
                let prev = &trace[(d - 1) as usize];
                if k == -d || (k != d && prev[at(k - 1)] < prev[at(k + 1)]) { prev[at(k + 1)] } else { prev[at(k - 1)] + 1 }
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(k + d) as usize] = x;
            if x >= n && y >= m {
                done = Some(d);
                break;
            }
            k += 2;
        }
        trace.push(v);
        d += 1;
    }
    let done = done?;
    let mut runs = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..=done).rev() {
        let k = x - y;
        // Where this step's run of shared lines starts.
        let (mut sx, mut px, mut py) = (0, 0, 0);
        if d > 0 {
            let prev = &trace[(d - 1) as usize];
            let at = |k: i64| (k + d - 1) as usize;
            let down = k == -d || (k != d && prev[at(k - 1)] < prev[at(k + 1)]);
            let pk = if down { k + 1 } else { k - 1 };
            px = prev[at(pk)];
            py = px - pk;
            sx = if down { px } else { px + 1 };
        }
        if x > sx {
            runs.push((sx as usize, (sx - k) as usize, (x - sx) as usize));
        }
        x = px;
        y = py;
    }
    runs.reverse();
    Some(runs)
}

/// What a merge came to.
#[derive(Debug, PartialEq)]
pub(crate) struct Merged {
    /// The merge, this side's lines kept where both sides changed them.
    pub text: String,
    /// How many places both sides changed differently.
    pub clashes: usize,
}

/// One side's lines at the place base lines `lo..hi` are: its hunks there
/// with the unchanged lines around them, or the base's if it has none.
fn side<'t>(group: &[(Hunk, bool)], of_mine: bool, s: &[&'t str], o: &[&'t str], lo: usize, hi: usize) -> Vec<&'t str> {
    let mut hs = group.iter().filter(|(_, m)| *m == of_mine).map(|(h, _)| h);
    match (hs.next(), hs.next_back()) {
        (Some(f), l) => {
            let l = l.unwrap_or(f);
            s[f.s - (f.o - lo)..l.s_end + (hi - l.o_end)].to_vec()
        }
        _ => o[lo..hi].to_vec(),
    }
}

/// `base` changed into `mine` here and into `theirs` elsewhere: both changes
/// in one text. Lines both sides inserted at one place keep both, this side's
/// first; lines both sides changed differently keep this side's (`clashes`).
pub(crate) fn merge3(base: &str, mine: &str, theirs: &str) -> Merged {
    if mine == theirs || base == theirs {
        return Merged { text: mine.to_string(), clashes: 0 };
    }
    if base == mine {
        return Merged { text: theirs.to_string(), clashes: 0 };
    }
    // A last line without its line break would read as changed when the other
    // side adds a line after it: each side's text gets one, and the merge ends
    // the way the sides say (both the same, else whichever side changed it).
    let ends = |s: &str| s.is_empty() || s.ends_with('\n');
    let full = |s: &str| if ends(s) { s.to_string() } else { format!("{s}\n") };
    let (base_text, mine_text, theirs_text) = (full(base), full(mine), full(theirs));
    let (o, a, b) = (lines(&base_text), lines(&mine_text), lines(&theirs_text));
    let end = if ends(mine) == ends(theirs) {
        ends(mine)
    } else if ends(base) == ends(mine) {
        ends(theirs)
    } else {
        ends(mine)
    };
    let mut hunks: Vec<(Hunk, bool)> =
        diff_lines(&o, &a).into_iter().map(|h| (h, true)).chain(diff_lines(&o, &b).into_iter().map(|h| (h, false))).collect();
    hunks.sort_by_key(|(h, _)| (h.o, h.o_end));
    let (mut out_a, mut out_b): (Vec<&str>, Vec<&str>) = (vec![], vec![]);
    let mut clashes = 0;
    let mut at = 0;
    let mut i = 0;
    while i < hunks.len() {
        // One place: hunks whose base lines overlap, or lines both sides
        // inserted at one point. Lines inserted where the other side's change
        // starts or ends go before or after it.
        let lo = hunks[i].0.o;
        let mut hi = hunks[i].0.o_end;
        let mut group = vec![hunks[i]];
        i += 1;
        while i < hunks.len() {
            let h = hunks[i].0;
            if !(h.o < hi || (lo == hi && h.o == hi && h.o_end == h.o)) {
                break;
            }
            hi = hi.max(h.o_end);
            group.push(hunks[i]);
            i += 1;
        }
        out_a.extend_from_slice(&o[at..lo]);
        out_b.extend_from_slice(&o[at..lo]);
        let has = |of_mine: bool| group.iter().any(|(_, m)| *m == of_mine);
        let (la, lb) = (side(&group, true, &a, &o, lo, hi), side(&group, false, &b, &o, lo, hi));
        if !has(false) || la == lb {
            out_a.extend_from_slice(&la);
            out_b.extend_from_slice(&la);
        } else if !has(true) {
            out_a.extend_from_slice(&lb);
            out_b.extend_from_slice(&lb);
        } else if lo == hi {
            // Both only added lines here: keep both.
            out_a.extend(la.iter().chain(lb.iter()));
            out_b.extend(la.iter().chain(lb.iter()));
        } else {
            clashes += 1;
            out_a.extend_from_slice(&la);
            out_b.extend_from_slice(&lb);
        }
        at = hi;
    }
    out_a.extend_from_slice(&o[at..]);
    let mut text = out_a.concat();
    if !end && text.ends_with('\n') {
        text.pop();
    }
    Merged { text, clashes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(ls: &[&str]) -> String {
        ls.iter().map(|l| format!("{l}\n")).collect()
    }

    /// The same numbers every run, so a failing case can be found again.
    struct Rand(u64);
    impl Rand {
        fn below(&mut self, n: usize) -> usize {
            self.0 = (self.0.wrapping_mul(1103515245).wrapping_add(12345)) % 2147483648;
            (self.0 % n as u64) as usize
        }
    }

    #[test]
    fn lines_keep_every_line_break() {
        for s in ["", "a", "a\n", "a\nb", "a\r\nb\r\n", "\n\n", "中文\n🌱\n"] {
            assert_eq!(lines(s).concat(), s);
        }
        assert_eq!(lines("a\nb"), ["a\n", "b"]);
    }

    #[test]
    fn a_diff_finds_the_lines_that_changed_and_nothing_else() {
        let a = ["a", "b", "c", "d", "e"];
        let h = |o, o_end, s, s_end| Hunk { o, o_end, s, s_end };
        assert_eq!(diff_lines(&a, &["a", "B", "c", "d", "e"]), [h(1, 2, 1, 2)]);
        assert_eq!(diff_lines(&a, &["a", "b", "x", "c", "d", "e"]), [h(2, 2, 2, 3)]);
        assert_eq!(diff_lines(&a, &["a", "c", "d", "e"]), [h(1, 2, 1, 1)]);
        assert_eq!(diff_lines(&a, &a), []);
    }

    #[test]
    fn a_diff_rebuilds_the_other_text_from_any_pair() {
        let mut r = Rand(7);
        for _ in 0..300 {
            let a: Vec<&str> = (0..r.below(30)).map(|_| ["a", "b", "c", "d", "e", "f"][r.below(6)]).collect();
            let b: Vec<&str> = (0..r.below(30)).map(|_| ["a", "b", "c", "d", "e", "f", "g"][r.below(7)]).collect();
            let mut out: Vec<&str> = vec![];
            let mut at = 0;
            for h in diff_lines(&a, &b) {
                out.extend_from_slice(&a[at..h.o]);
                out.extend_from_slice(&b[h.s..h.s_end]);
                at = h.o_end;
            }
            out.extend_from_slice(&a[at..]);
            assert_eq!(out, b);
        }
    }

    #[test]
    fn a_diff_gives_up_past_2000_changes_and_replaces_the_middle() {
        let a: Vec<String> = std::iter::once("x".to_string()).chain((0..3000).map(|i| format!("a{i}"))).chain(["y".to_string()]).collect();
        let b: Vec<String> = std::iter::once("x".to_string()).chain((0..3000).map(|i| format!("b{i}"))).chain(["y".to_string()]).collect();
        let (a, b): (Vec<&str>, Vec<&str>) = (a.iter().map(|s| s.as_str()).collect(), b.iter().map(|s| s.as_str()).collect());
        assert_eq!(diff_lines(&a, &b), [Hunk { o: 1, o_end: 3001, s: 1, s_end: 3001 }]);
    }

    fn base() -> String {
        doc(&["# Plan", "", "First paragraph.", "", "Second paragraph.", "", "Third paragraph."])
    }
    fn merged(text: &str, clashes: usize) -> Merged {
        Merged { text: text.to_string(), clashes }
    }

    #[test]
    fn the_one_side_that_changed_is_taken() {
        let mine = base().replace("First", "1st");
        assert_eq!(merge3(&base(), &mine, &base()), merged(&mine, 0));
        assert_eq!(merge3(&base(), &base(), &mine), merged(&mine, 0));
    }

    #[test]
    fn changes_to_different_paragraphs_both_land() {
        let mine = base().replace("First paragraph.", "First paragraph, edited by ops.");
        let theirs = base()
            .replace("Third paragraph.", "Third paragraph, edited by Claude Code.")
            .replace("# Plan\n", "# Plan\n\nA line Claude Code added.\n");
        let want = doc(&[
            "# Plan",
            "",
            "A line Claude Code added.",
            "",
            "First paragraph, edited by ops.",
            "",
            "Second paragraph.",
            "",
            "Third paragraph, edited by Claude Code.",
        ]);
        assert_eq!(merge3(&base(), &mine, &theirs), merged(&want, 0));
    }

    #[test]
    fn changes_to_neighbouring_lines_both_land() {
        let list = doc(&["- one", "- two", "- three"]);
        let m = merge3(&list, &list.replace("one", "ONE"), &list.replace("two", "TWO"));
        assert_eq!(m, merged(&doc(&["- ONE", "- TWO", "- three"]), 0));
    }

    #[test]
    fn a_line_inserted_after_a_changed_one_goes_after_it() {
        let list = doc(&["a", "b", "c"]);
        assert_eq!(merge3(&list, &doc(&["a", "B", "c"]), &doc(&["a", "b", "x", "c"])).text, doc(&["a", "B", "x", "c"]));
        assert_eq!(merge3(&list, &doc(&["a", "b", "x", "c"]), &doc(&["a", "B", "c"])).text, doc(&["a", "B", "x", "c"]));
    }

    #[test]
    fn the_same_change_on_both_sides_counts_once() {
        let same = base().replace("Second", "2nd");
        assert_eq!(merge3(&base(), &same, &same), merged(&same, 0));
        let mine = same.replace("Third", "3rd");
        assert_eq!(merge3(&base(), &mine, &same), merged(&mine, 0));
    }

    #[test]
    fn where_both_changed_one_line_this_sides_wins() {
        let mine = base().replace("Second paragraph.", "Second, as ops wrote it.");
        let theirs = base().replace("Second paragraph.", "Second, as Claude Code wrote it.").replace("Third", "3rd");
        assert_eq!(merge3(&base(), &mine, &theirs), merged(&mine.replace("Third", "3rd"), 1));
    }

    #[test]
    fn lines_both_added_at_one_place_are_both_kept_this_sides_first() {
        let mine = format!("{}\nops's new paragraph.\n", base());
        let theirs = format!("{}\nClaude Code's new paragraph.\n", base());
        let want = format!("{}\nops's new paragraph.\n\nClaude Code's new paragraph.\n", base());
        assert_eq!(merge3(&base(), &mine, &theirs), merged(&want, 0));
    }

    #[test]
    fn a_last_line_without_its_line_break_is_the_line_it_is() {
        let b = "a\nb\nc";
        // Theirs adds a line after the last one; mine edits that last line.
        assert_eq!(merge3(b, "a\nb\nC", "a\nb\nc\nd"), merged("a\nb\nC\nd", 0));
        // One side ends the file with a line break: it stays.
        assert_eq!(merge3(b, "A\nb\nc", "a\nb\nc\n").text, "A\nb\nc\n");
        assert_eq!(merge3("a\n", "a\nb", "A\n").text, "A\nb");
    }

    #[test]
    fn crlf_lines_stay_as_they_are() {
        let b = "one\r\ntwo\r\nthree\r\n";
        assert_eq!(merge3(b, &b.replace("one", "ONE"), &b.replace("three", "THREE")).text, "ONE\r\ntwo\r\nTHREE\r\n");
    }

    #[test]
    fn into_and_out_of_an_empty_file() {
        assert_eq!(merge3("", "mine\n", "").text, "mine\n");
        assert_eq!(merge3("", "", "theirs\n").text, "theirs\n");
        assert_eq!(merge3("", "mine\n", "theirs\n").text, "mine\ntheirs\n");
        // Mine emptied it, theirs added a line after the last: their line stays.
        assert_eq!(merge3("x\n", "", "x\ny\n"), merged("y\n", 0));
    }

    #[test]
    fn any_two_edits_that_keep_apart_both_land() {
        let mut r = Rand(11);
        for _ in 0..300 {
            let n = 4 + r.below(20);
            let b: Vec<String> = (0..n).map(|i| format!("line {}\n", i % 5)).collect();
            // Mine changes a line of the first part, theirs one of the second
            // (as two lines), with an untouched line between them.
            let cut = 1 + r.below(n - 3);
            let m1 = r.below(cut);
            let t1 = cut + 1 + r.below(n - cut - 1);
            let s = |v: &[String]| v.concat();
            let mine = [s(&b[..m1]), "mine\n".into(), s(&b[m1 + 1..])].concat();
            let theirs = [s(&b[..t1]), "theirs a\ntheirs b\n".into(), s(&b[t1 + 1..])].concat();
            let want = [s(&b[..m1]), "mine\n".into(), s(&b[m1 + 1..t1]), "theirs a\ntheirs b\n".into(), s(&b[t1 + 1..])].concat();
            assert_eq!(merge3(&s(&b), &mine, &theirs), merged(&want, 0), "n {n} m1 {m1} t1 {t1}");
        }
    }
}
