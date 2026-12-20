//! One reply out of two: a background-task update turn's reply folded into
//! the reply whose task it reports on (flag `bgtaskLead`, ops 12-05: the
//! woken turn ran seven commands and posted them as a second message with no
//! words, under a reply whose lead still said «waiting»).
//!
//! The older reply keeps its place and its cards; what changes is that its
//! work log now holds both turns' steps, its lead says where things stand now
//! (the newer turn's words, when it said any), and its stamps — the task card
//! and the result — are the newer ones, the result counting both turns.
//! Its fold is one fold too (ops 12-08 «Merge rows by title»): a row the newer
//! turn wrote again takes the older row's place, new rows go under — never a
//! fold per round, each telling its own stale «merging again».

use crate::render::{brain_done_card, run_card, run_summary, summary_counts, trace_card, BRAIN};
use crate::RunStats;
use std::collections::HashMap;

const LOGS: [&str; 3] = ["mafold/run", BRAIN, "mafold/trace"];
const STAMPS: [&str; 2] = ["mafold/bgtasks", "mafold/result"];
const FOLD: &str = "mafold/fold";
/// Where the merged fold goes back in, while the rest is put together.
const MARK: &str = "\u{0}fold\u{0}";

/// A card at the top level of a reply, with where it stands in the text.
struct Span<'a> {
    name: &'a str,
    attrs: &'a str,
    body: &'a str,
    whole: std::ops::Range<usize>,
}

/// The cards at the top level of `md`, cut the way the client cuts them
/// ([`crate::prose::card_islands`]): a tag inside code is text. A reply whose
/// lead said `` `{% mafold/html surface=true %}` `` was read as an HTML card
/// running to its end (12-08): its lead was cut at the backtick, the rest of
/// it drew as a broken HTML card, and its result went unseen, so the merged
/// reply carried two.
fn spans(md: &str) -> Vec<Span<'_>> {
    crate::prose::card_islands(md)
        .into_iter()
        .map(|c| Span { name: c.name, attrs: c.attrs, body: c.body.map_or("", |b| &md[b]), whole: c.span })
        .collect()
}

/// A reply taken apart: its work log, its lead (the words before the first
/// card that opens a line), the rest as it stands (other cards and the words
/// between them), and its stamps.
struct Parts<'a> {
    log: Option<Span<'a>>,
    lead: String,
    rest: String,
    bgtasks: Option<&'a str>,
    result: Option<Span<'a>>,
}

fn parts(md: &str) -> Parts<'_> {
    let mut log = None;
    let mut bgtasks = None;
    let mut result = None;
    // What's left once the log and the stamps are out, in order.
    let mut kept = String::new();
    let mut at = 0;
    for s in spans(md) {
        let out = if LOGS.contains(&s.name) && log.is_none() {
            true
        } else {
            STAMPS.contains(&s.name)
        };
        if !out {
            continue;
        }
        kept.push_str(&md[at..s.whole.start]);
        at = s.whole.end;
        match s.name {
            "mafold/bgtasks" => bgtasks = Some(&md[s.whole.clone()]),
            "mafold/result" => result = Some(s),
            _ => log = Some(s),
        }
    }
    kept.push_str(&md[at..]);
    // The lead ends where the next card opens a line, as `mafold edit --lead`
    // reads it: a card inside a sentence (a cite) is part of the lead.
    let kept = kept.trim();
    let cut = spans(kept)
        .into_iter()
        .map(|s| s.whole.start)
        .find(|&at| kept[..at].rsplit('\n').next().is_some_and(|line| line.trim().is_empty()))
        .unwrap_or(kept.len());
    Parts { log, lead: kept[..cut].trim().to_string(), rest: kept[cut..].trim().to_string(), bgtasks, result }
}

fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    attrs.split_once(&format!("{key}=\"")).and_then(|(_, r)| r.split_once('"')).map(|(v, _)| v)
}

/// One work log for both turns' steps, the counts on its lid added up. Two run
/// groups stay a run group; a brain or a trace on either side keeps that box,
/// holding the other side's steps as they were.
fn merged_log(old: Option<&Span>, new: Option<&Span>, md_old: &str, md_new: &str) -> String {
    let (o, n) = match (old, new) {
        (Some(o), Some(n)) => (o, n),
        (Some(o), None) => return md_old[o.whole.clone()].trim().to_string(),
        (None, Some(n)) => return md_new[n.whole.clone()].trim().to_string(),
        (None, None) => return String::new(),
    };
    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    for s in [o, n] {
        for (k, v) in summary_counts(attr(s.attrs, "summary").unwrap_or("")) {
            *counts.entry(k).or_default() += v;
        }
    }
    let summary = run_summary(&counts);
    // A side that isn't the box's own kind goes in whole, as one step.
    let inside = |s: &Span, md: &str, kind: &str| {
        if s.name == kind { s.body.trim_start_matches('\n').to_string() } else { format!("{}\n", md[s.whole.clone()].trim()) }
    };
    let steps = |s: &Span| attr(s.attrs, "steps").and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
    let kind = if o.name == BRAIN || n.name == BRAIN {
        BRAIN
    } else if o.name == "mafold/trace" || n.name == "mafold/trace" {
        "mafold/trace"
    } else {
        "mafold/run"
    };
    let mut body = inside(o, md_old, kind);
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&inside(n, md_new, kind));
    let card = match kind {
        "mafold/run" => run_card(&summary, &body),
        BRAIN => brain_done_card(&summary, steps(o) + steps(n), &body),
        _ => trace_card(&summary, steps(o) + steps(n), &body),
    };
    card.trim().to_string()
}

/// The two turns' result stamps as one: time, tokens and cost added up. A
/// stamp whose numbers can't be read back leaves the newer one as it is.
fn merged_result(old: Option<&Span>, new: Option<&Span>, md_new: &str) -> Option<String> {
    let n = new?;
    let whole = md_new[n.whole.clone()].trim().to_string();
    let Some(o) = old else { return Some(whole) };
    let read = |s: &Span| serde_json::from_str::<RunStats>(s.body.trim()).ok();
    let (Some(a), Some(mut b)) = (read(o), read(n)) else { return Some(whole) };
    let add_f = |x: Option<f64>, y: Option<f64>| match (x, y) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0.0) + y.unwrap_or(0.0)),
    };
    let add_u = |x: Option<u64>, y: Option<u64>| match (x, y) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0) + y.unwrap_or(0)),
    };
    b.duration_ms = add_f(a.duration_ms, b.duration_ms);
    b.cost_usd = add_f(a.cost_usd, b.cost_usd);
    b.input_tokens = add_u(a.input_tokens, b.input_tokens);
    b.output_tokens = add_u(a.output_tokens, b.output_tokens);
    b.cache_read_tokens = add_u(a.cache_read_tokens, b.cache_read_tokens);
    b.cache_write_tokens = add_u(a.cache_write_tokens, b.cache_write_tokens);
    b.total_tokens = add_u(a.total_tokens, b.total_tokens);
    b.started_at_ms = a.started_at_ms.or(b.started_at_ms);
    Some(crate::render::result_with_stats(&b).trim().to_string())
}

/// `md` with its fold cards taken out, each one's attributes and body in
/// order, and `MARK` where the first one stood.
fn take_folds(md: &str) -> (String, Vec<(&str, &str)>) {
    let mut out = String::new();
    let mut folds = Vec::new();
    let mut at = 0;
    for s in spans(md).into_iter().filter(|s| s.name == FOLD) {
        out.push_str(&md[at..s.whole.start]);
        if folds.is_empty() {
            out.push_str(MARK);
        }
        at = s.whole.end;
        folds.push((s.attrs, s.body));
    }
    out.push_str(&md[at..]);
    (out, folds)
}

/// Folds as one, rows keyed by title: a title seen again takes the earlier
/// row's place with its newer words, a new title goes at the end. The last
/// fold's attributes, and its words before the first row (else the last
/// that had some).
fn merge_folds(folds: &[(&str, &str)]) -> String {
    let mut head = String::new();
    let mut rows: Vec<(String, String)> = Vec::new();
    for (_, body) in folds {
        let mut pre = Vec::new();
        let mut row: Option<Vec<&str>> = None;
        let mut put = |lines: Vec<&str>| {
            let title = lines[0].split('|').nth(1).unwrap_or("").trim().to_lowercase();
            let text = lines.join("\n").trim_end().to_string();
            match rows.iter_mut().find(|(t, _)| *t == title) {
                Some(r) => r.1 = text,
                None => rows.push((title, text)),
            }
        };
        for line in body.trim_matches('\n').lines() {
            if line.starts_with("row|") {
                if let Some(r) = row.take() {
                    put(r);
                }
                row = Some(vec![line]);
            } else if let Some(r) = row.as_mut() {
                r.push(line);
            } else {
                pre.push(line);
            }
        }
        if let Some(r) = row {
            put(r);
        }
        let pre = pre.join("\n").trim().to_string();
        if !pre.is_empty() {
            head = pre;
        }
    }
    let attrs = folds.last().map(|(a, _)| *a).unwrap_or("");
    let open = if attrs.is_empty() { format!("{{% {FOLD} %}}") } else { format!("{{% {FOLD} {attrs} %}}") };
    let body: Vec<&str> = std::iter::once(head.as_str()).filter(|h| !h.is_empty()).chain(rows.iter().map(|(_, t)| t.as_str())).collect();
    format!("{open}\n{}\n{{% /{FOLD} %}}", body.join("\n"))
}

/// `newer` (an update turn's finished reply) folded into `older` (the reply
/// whose task it reports on): one work log with both turns' steps; the newer
/// words as the lead, or the older lead if the newer turn said none; the
/// older reply's other cards and words, then the newer one's; one fold with
/// both turns' rows by title, where the newer fold stood (else the older);
/// the newer task card (else the older); one result for both.
pub fn fold_reply(older: &str, newer: &str) -> String {
    let o = parts(older);
    let n = parts(newer);
    let lead = if n.lead.is_empty() { &o.lead } else { &n.lead };
    let (o_rest, o_folds) = take_folds(&o.rest);
    let (n_rest, n_folds) = take_folds(&n.rest);
    let fold = (!o_folds.is_empty() || !n_folds.is_empty()).then(|| merge_folds(&[o_folds.as_slice(), n_folds.as_slice()].concat()));
    let place = |rest: String, here: bool| {
        let rest = rest.replacen(MARK, if here { fold.as_deref().unwrap_or("") } else { "" }, 1);
        let mut rest = rest.trim().to_string();
        while rest.contains("\n\n\n") {
            rest = rest.replace("\n\n\n", "\n\n");
        }
        rest
    };
    let pieces = [
        merged_log(o.log.as_ref(), n.log.as_ref(), older, newer),
        lead.to_string(),
        place(o_rest, n_folds.is_empty()),
        place(n_rest, true),
        n.bgtasks.or(o.bgtasks).unwrap_or("").trim().to_string(),
        merged_result(o.result.as_ref(), n.result.as_ref(), newer)
            .or_else(|| o.result.as_ref().map(|r| older[r.whole.clone()].trim().to_string()))
            .unwrap_or_default(),
    ];
    pieces.iter().filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(dur: f64, cost: f64, tokens: u64) -> String {
        crate::render::result_with_stats(&RunStats { duration_ms: Some(dur), cost_usd: Some(cost), total_tokens: Some(tokens), ..Default::default() })
            .trim()
            .to_string()
    }

    /// The 12-05 12:57 → 12:58 pair: three commands and a «waiting» lead,
    /// then seven commands and no words. One reply: ten commands, the old
    /// lead (nothing newer said), the newer task card, the time added up.
    #[test]
    fn a_wordless_update_joins_its_reply() {
        let older = format!(
            "{{% mafold/run summary=\"Ran 3 shell commands\" %}}\n{{% mafold/bash cmd=\"a\" /%}}\n{{% /mafold/run %}}\n\n\
             OK. #2111 is still waiting on its checks.\n\n{{% mafold/bgtasks n=2 %}}\nold\n{{% /mafold/bgtasks %}}\n\n{}",
            result(24_900.0, 3.26, 724_400)
        );
        let newer = format!(
            "{{% mafold/run summary=\"Ran 7 shell commands\" %}}\n{{% mafold/bash cmd=\"b\" /%}}\n{{% /mafold/run %}}\n\n\
             {{% mafold/bgtasks n=2 %}}\nnew\n{{% /mafold/bgtasks %}}\n\n{}",
            result(47_700.0, 3.63, 1_500_000)
        );
        let out = fold_reply(&older, &newer);
        assert!(out.starts_with("{% mafold/run summary=\"Ran 10 shell commands\" %}\n{% mafold/bash cmd=\"a\" /%}\n{% mafold/bash cmd=\"b\" /%}\n{% /mafold/run %}"), "{out}");
        assert!(out.contains("{% /mafold/run %}\n\nOK. #2111 is still waiting on its checks.\n\n{% mafold/bgtasks n=2 %}\nnew"), "{out}");
        assert!(!out.contains("\nold\n"), "the newer task card wins: {out}");
        assert!(out.contains("duration=\"1m 13s\"") && out.contains("cost=\"$6.89\""), "{out}");
        assert_eq!(out.matches("{% mafold/run ").count(), 1);
        assert_eq!(out.matches("{% mafold/result").count(), 1);
    }

    /// Words from the update turn become the lead; the older reply's other
    /// cards and words stay where they were, the newer ones after them.
    #[test]
    fn the_newer_words_are_the_lead_and_every_card_stays() {
        let older = "{% mafold/brain summary=\"Read 1 file, ran 2 shell commands\" steps=\"3\" %}\nthought\n{% /mafold/brain %}\n\n\
                     Waiting on CI.\n\n{% mafold/html %}\n<b>demo</b>\n{% /mafold/html %}\n\nI'd go with B.\n\n{% mafold/ask answered=\"B\" %}\nq|x|0|y\n{% /mafold/ask %}";
        let newer = "{% mafold/run summary=\"Ran 1 shell command\" %}\n{% mafold/bash cmd=\"c\" /%}\n{% /mafold/run %}\n\n#2111 held: main red, rerunning.\n\n{% mafold/fold %}\nrow|a|b\n{% /mafold/fold %}";
        let out = fold_reply(older, newer);
        assert!(out.starts_with("{% mafold/brain summary=\"Read 1 file, ran 3 shell commands\" steps=\"4\" %}\nthought\n{% mafold/run summary=\"Ran 1 shell command\" %}"), "{out}");
        assert!(out.contains("{% /mafold/brain %}\n\n#2111 held: main red, rerunning.\n\n{% mafold/html %}"), "{out}");
        assert!(!out.contains("Waiting on CI"), "{out}");
        assert!(out.contains("I'd go with B.\n\n{% mafold/ask answered=\"B\" %}") && out.ends_with("{% /mafold/fold %}"), "{out}");
    }

    /// The 12-07 #2161/#2162 reply (cf7f5d5b): three rounds, three folds, the
    /// first still saying «merging again» under a lead that said merged. Now
    /// one fold: a title written again takes its old row's place, new titles
    /// go under, and another round adds no second card.
    #[test]
    fn folds_merge_rows_by_title() {
        let older = "Merging #2161.\n\n{% mafold/fold %}\nrow|#2161 status|conflict fixed, merging again\n- rebased on main\nrow|Tests|passing\n{% /mafold/fold %}\n\n\
                     {% mafold/fold %}\nrow|Why #2162 failed|new data kind not listed\n{% /mafold/fold %}";
        let newer = "#2162 is merged.\n\n{% mafold/fold %}\nrow|#2161 Status|merged a7b2356b6\nrow|Merge|2cb5f9ec4\n{% /mafold/fold %}";
        let out = fold_reply(older, newer);
        assert_eq!(
            out,
            "#2162 is merged.\n\n{% mafold/fold %}\nrow|#2161 Status|merged a7b2356b6\nrow|Tests|passing\nrow|Why #2162 failed|new data kind not listed\nrow|Merge|2cb5f9ec4\n{% /mafold/fold %}"
        );
        let again = fold_reply(&out, "Live.\n\n{% mafold/fold %}\nrow|Merge|2cb5f9ec4, shipped\n{% /mafold/fold %}");
        assert_eq!(again.matches("{% mafold/fold").count(), 1, "{again}");
        assert!(again.contains("row|Why #2162 failed|new data kind not listed\nrow|Merge|2cb5f9ec4, shipped\n{% /mafold/fold %}"), "{again}");
    }

    /// A newer turn with no fold leaves the older fold where it stood, the
    /// cards around it untouched.
    #[test]
    fn a_fold_stays_put_when_the_newer_turn_has_none() {
        let older = "Waiting.\n\n{% mafold/fold %}\nrow|a|b\n{% /mafold/fold %}\n\n{% mafold/ask answered=\"B\" %}\nq|x|0|y\n{% /mafold/ask %}";
        let newer = "Done.\n\n{% mafold/html %}\n<b>x</b>\n{% /mafold/html %}";
        assert_eq!(
            fold_reply(older, newer),
            "Done.\n\n{% mafold/fold %}\nrow|a|b\n{% /mafold/fold %}\n\n{% mafold/ask answered=\"B\" %}\nq|x|0|y\n{% /mafold/ask %}\n\n{% mafold/html %}\n<b>x</b>\n{% /mafold/html %}"
        );
    }

    /// The 12-08 reply (3d986b5e): its lead quoted a tag in backticks. It
    /// stays the lead's, the cards after it are still seen, and the two
    /// turns' results are one.
    #[test]
    fn a_tag_in_code_is_part_of_the_lead() {
        let older = format!(
            "{{% mafold/brain summary=\"Ran 11 shell commands\" steps=\"11\" %}}\nlog\n{{% /mafold/brain %}}\n\n\
             Done: writing `{{% mafold/html surface=true %}}` removes it.\n\n\
             {{% mafold/fold %}}\nrow|Changes|api\n- sent as `{{% mafold/html sid=\"s\" surface=true %}}`\n{{% /mafold/fold %}}\n\
             {{% mafold/bgtasks n=1 %}}\nt|1|done|x\n{{% /mafold/bgtasks %}}\n\n{}",
            result(48_700.0, 0.51, 1_300_000)
        );
        let newer = format!(
            "{{% mafold/brain summary=\"Ran 1 shell command\" steps=\"1\" %}}\nlog\n{{% /mafold/brain %}}\n\nPR #2174 is ready.\n\n{}",
            result(5_700.0, 0.59, 267_200)
        );
        let out = fold_reply(&older, &newer);
        assert!(out.contains("{% /mafold/brain %}\n\nPR #2174 is ready.\n\n{% mafold/fold %}"), "{out}");
        assert!(!out.contains("removes it"), "the whole old lead goes: {out}");
        assert!(out.contains("- sent as `{% mafold/html sid=\"s\" surface=true %}`"), "{out}");
        assert_eq!(out.matches("{% mafold/result").count(), 1, "{out}");
        assert!(out.contains("cost=\"$1.10\""), "{out}");
        assert_eq!(out.matches("{% mafold/bgtasks").count(), 1, "{out}");
    }

    /// A cite at the end of the lead's sentence goes with the lead.
    #[test]
    fn a_cite_in_the_lead_goes_with_it() {
        let older = "Fuse builds pulsed-power machines. {% mafold/cite src=\"https://fuse.energy\" /%}\n\n{% mafold/fold %}\nrow|a|b\n{% /mafold/fold %}";
        assert_eq!(fold_reply(older, "Checked again."), "Checked again.\n\n{% mafold/fold %}\nrow|a|b\n{% /mafold/fold %}");
    }

    /// A result stamp that can't be read back: the newer one as it was.
    #[test]
    fn an_unreadable_result_keeps_the_newer() {
        let out = fold_reply("Hi.\n\n{% mafold/result duration=\"9s\" /%}", "{% mafold/result duration=\"4s\" /%}");
        assert_eq!(out, "Hi.\n\n{% mafold/result duration=\"4s\" /%}");
    }
}
