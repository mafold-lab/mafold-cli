//! One reply out of two: a background-task update turn's reply folded into
//! the reply whose task it reports on (flag `bgtaskLead`, ops 12-05: the
//! woken turn ran seven commands and posted them as a second message with no
//! words, under a reply whose lead still said «waiting»).
//!
//! The older reply keeps its place and its cards; what changes is that its
//! work log now holds both turns' steps, its lead says where things stand now
//! (the newer turn's words, when it said any), and its stamps — the task card
//! and the result — are the newer ones, the result counting both turns.

use crate::render::{brain_done_card, run_card, run_summary, summary_counts, trace_card, BRAIN};
use crate::RunStats;
use std::collections::HashMap;

const LOGS: [&str; 3] = ["mafold/run", BRAIN, "mafold/trace"];
const STAMPS: [&str; 2] = ["mafold/bgtasks", "mafold/result"];

/// A card at the top level of a reply, with where it stands in the text.
struct Span<'a> {
    name: &'a str,
    attrs: &'a str,
    body: &'a str,
    whole: std::ops::Range<usize>,
}

fn spans(md: &str) -> Vec<Span<'_>> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = md[at..].find("{%").map(|i| at + i) {
        let Some(close) = md[i..].find("%}").map(|c| i + c) else { break };
        let tag_end = close + 2;
        let inner = md[i + 2..close].trim();
        at = tag_end;
        if inner.starts_with('/') {
            continue;
        }
        let (name, attrs) = inner.split_once(char::is_whitespace).unwrap_or((inner, ""));
        if name.is_empty() {
            continue;
        }
        if md[..tag_end].ends_with("/%}") {
            out.push(Span { name, attrs: attrs.trim_end_matches('/').trim(), body: "", whole: i..tag_end });
            continue;
        }
        let closer = format!("{{% /{name} %}}");
        let (body, end) = match md[tag_end..].find(&closer) {
            Some(j) => (&md[tag_end..tag_end + j], tag_end + j + closer.len()),
            None => (&md[tag_end..], md.len()),
        };
        at = end;
        out.push(Span { name, attrs: attrs.trim(), body, whole: i..end });
    }
    out
}

/// A reply taken apart: its work log, its lead (the words before its first
/// card), the rest as it stands (other cards and the words between them), and
/// its stamps.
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
    // The lead ends where the next card opens, as `mafold edit --lead` reads it.
    let kept = kept.trim();
    let cut = kept.find("{%").unwrap_or(kept.len());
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

/// `newer` (an update turn's finished reply) folded into `older` (the reply
/// whose task it reports on): one work log with both turns' steps; the newer
/// words as the lead, or the older lead if the newer turn said none; the
/// older reply's other cards and words, then the newer one's; the newer task
/// card (else the older); one result for both.
pub fn fold_reply(older: &str, newer: &str) -> String {
    let o = parts(older);
    let n = parts(newer);
    let lead = if n.lead.is_empty() { &o.lead } else { &n.lead };
    let pieces = [
        merged_log(o.log.as_ref(), n.log.as_ref(), older, newer),
        lead.to_string(),
        o.rest.clone(),
        n.rest.clone(),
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

    /// A result stamp that can't be read back: the newer one as it was.
    #[test]
    fn an_unreadable_result_keeps_the_newer() {
        let out = fold_reply("Hi.\n\n{% mafold/result duration=\"9s\" /%}", "{% mafold/result duration=\"4s\" /%}");
        assert_eq!(out, "Hi.\n\n{% mafold/result duration=\"4s\" /%}");
    }
}
