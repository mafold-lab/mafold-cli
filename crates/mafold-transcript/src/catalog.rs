//! The card catalog an agent is handed — which published cards it may write
//! in a reply, and what each one is for.
//!
//! ONE builder for both runtimes: the self-hosted daemon's preamble
//! (`mafold-cli`, `mafold_preamble`) and a hosted bot's platform section
//! (`mafold-api`, `brains/platform.rs`). Before this, each listed the registry
//! by NAME only, and the two lists disagreed on what to leave out. A card's
//! manifest has carried an `agent` block since #985 — `{doc, example?, flag?,
//! offer?}`, "the prompt explains each card from its own manifest instead of
//! by hand-written name" — but nothing read it. So on 2026-10-29 @claude, asked
//! for pictures of something, saw `mafold/media` as a bare word next to a
//! paragraph telling it to build HTML for anything visual, and drew a logo grid
//! in `mafold/html`. The card made for the job never reached it as more than
//! its name.
//!
//! The rules live here, and only here:
//!   * transcript machinery ([`crate::render::is_transcript_card`]) is what the
//!     platform writes AROUND a reply — never on offer;
//!   * `agent.offer: false` — a card the host mounts itself (the activity
//!     center's tabs) — never on offer;
//!   * `agent.flag` — on offer only while that flag is on for whoever the turn
//!     answers to. The caller says who that is and asks the server; an agent
//!     told about a card whose service is shut for this reader writes one that
//!     renders empty;
//!   * everything else is on offer, with its `doc` and `example` when the
//!     manifest has them, and its `reply` / `remind` when it shapes the whole
//!     reply rather than one part of it.

use serde_json::Value;

/// One card an agent may write this turn, with what its manifest tells agents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OfferedCard {
    /// Fully qualified `owner/slug` — a bare slug renders as "Unsupported card".
    pub id: String,
    /// `agent.doc`: what the card is and when to reach for it.
    pub doc: Option<String>,
    /// `agent.example`: the card written out, ready to copy.
    pub example: Option<String>,
    /// `agent.reply`: how a whole reply is shaped while this card is on offer
    /// — said at the TOP of the guide, not among the cards. ops 12-05: the
    /// fold card's length rule sat in its notes, deep in the prompt, and a
    /// 34-step turn wrote a 590-letter lead with the rule in hand.
    pub reply: Option<String>,
    /// `agent.remind`: that rule in one line, said again at the end of every
    /// turn's message — the last thing the model reads before it starts.
    pub remind: Option<String>,
    /// `agent.brief`: what the card is for in one line — all a short prompt
    /// carries of it ([`render_briefs`]); `doc` and `example` are then read
    /// on demand. Without one, the first sentence of `doc` stands in.
    pub brief: Option<String>,
}

/// Is `id` on offer to an agent, given its manifest's `agent` block and
/// whether a named flag is on for whoever the turn answers to? `None` = leave
/// it out of the catalog entirely.
pub fn offer(id: &str, agent: Option<&Value>, flag_on: impl Fn(&str) -> bool) -> Option<OfferedCard> {
    if crate::render::is_transcript_card(id) {
        return None;
    }
    let agent = agent.filter(|a| a.is_object());
    let field = |k: &str| agent.and_then(|a| a.get(k));
    if field("offer").and_then(Value::as_bool) == Some(false) {
        return None;
    }
    if let Some(flag) = field("flag").and_then(Value::as_str).filter(|f| !f.is_empty()) {
        if !flag_on(flag) {
            return None;
        }
    }
    let text = |k: &str| {
        field(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string)
    };
    Some(OfferedCard {
        id: id.to_string(),
        doc: text("doc"),
        example: text("example"),
        reply: text("reply"),
        remind: text("remind"),
        brief: text("brief"),
    })
}

/// The catalog as prompt text: every card with notes, each followed by its
/// example on lines of its own (a card body must start at the line's first
/// column, so nothing is indented), then the rest by name. Empty for no cards.
pub fn render(cards: &[OfferedCard]) -> String {
    let (noted, named): (Vec<&OfferedCard>, Vec<&OfferedCard>) = cards.iter().partition(|c| c.doc.is_some());
    let mut s = String::new();
    if !noted.is_empty() {
        s.push_str(
            "Cards made for a job — when one fits what you are showing, write THAT card; don't \
             rebuild it in HTML or approximate it in markdown:\n",
        );
        for c in &noted {
            s.push_str(&format!("• {} — {}", c.id, c.doc.as_deref().unwrap_or_default()));
            match c.example.as_deref() {
                Some(ex) => s.push_str(&format!(" Example:\n{ex}\n")),
                None => s.push('\n'),
            }
        }
    }
    if !named.is_empty() {
        s.push_str(if noted.is_empty() { "Cards here" } else { "Also here" });
        s.push_str(" (each takes its own attributes): ");
        s.push_str(&named.iter().map(|c| c.id.as_str()).collect::<Vec<_>>().join(", "));
        s.push('.');
    }
    s.trim_end().to_string()
}

/// The cards that shape a whole reply (`agent.reply`), with their notes and
/// examples in full: every reply leans on them, so a short prompt keeps them
/// whole. Empty when none is on offer.
pub fn render_reply_cards(cards: &[OfferedCard]) -> String {
    let mut s = String::new();
    for c in cards.iter().filter(|c| c.reply.is_some()) {
        let Some(doc) = c.doc.as_deref() else { continue };
        s.push_str(&format!("• {} — {doc}", c.id));
        match c.example.as_deref() {
            Some(ex) => s.push_str(&format!(" Example:\n{ex}\n")),
            None => s.push('\n'),
        }
    }
    s
}

/// Every other card with notes, one line each under `intro` — its
/// [`brief_of`]. Its notes and example are read on demand, which `intro`
/// says how. Empty when no such card is on offer.
pub fn render_briefs(cards: &[OfferedCard], intro: &str) -> String {
    let lines: Vec<String> = cards
        .iter()
        .filter(|c| c.reply.is_none())
        .filter_map(|c| brief_of(c).map(|b| format!("  {} — {b}", c.id)))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    format!("{intro}\n{}\n", lines.join("\n"))
}

/// A card's one line: its `agent.brief`, else the first clause of its doc's
/// first sentence — what the card is, before how to write it. `None` for a
/// card without notes.
pub fn brief_of(c: &OfferedCard) -> Option<String> {
    if let Some(b) = &c.brief {
        return Some(b.clone());
    }
    let doc = c.doc.as_deref()?;
    let sentence = &doc[..doc.find(". ").map_or(doc.len(), |i| i + 1)];
    let clause = [" — ", ": ", "; "]
        .iter()
        .filter_map(|sep| sentence.find(sep))
        .filter(|&i| i >= 15)
        .min()
        .map_or(sentence, |i| &sentence[..i]);
    Some(clause.trim().to_string())
}

/// The `reply` rules of the cards on offer, as the guide's opening section —
/// empty when no card brings one.
pub fn reply_shape(cards: &[OfferedCard]) -> String {
    let rules: Vec<&str> = cards.iter().filter_map(|c| c.reply.as_deref()).collect();
    if rules.is_empty() {
        return String::new();
    }
    format!("HOW YOUR REPLY IS SHAPED — read this again before you write your final reply:\n{}\n\n", rules.join("\n"))
}

/// The `remind` lines of the cards on offer, for the end of a turn's message
/// — `None` when no card brings one.
pub fn reply_reminder(cards: &[OfferedCard]) -> Option<String> {
    let lines: Vec<&str> = cards.iter().filter_map(|c| c.remind.as_deref()).collect();
    (!lines.is_empty()).then(|| format!("\n\n[Before your final reply: {}]", lines.join(" ")))
}

/// What a `mafold/html` page can reach — one sentence for every runtime. The
/// hosted prompt said "there is no network" for a week after #1048 found
/// that false and fixed only the daemon's copy; a model that believes it
/// can't link a picture embeds the picture instead (see [`PICTURES_BY_URL`]).
pub const HTML_NETWORK: &str = "Scripts run in an isolated origin — no access to the app, its \
cookies or storage — but the network is reachable, so a chart library from a CDN or a picture by \
URL loads.";

/// 2026-10-29: told html had no network, @claude fetched six pictures on a
/// computer, base64-encoded them and retyped all 35 KB into a `mafold/html`
/// card — 34,345 output tokens, eleven of the turn's twelve and a half
/// minutes, the card spinning until its closing tag arrived.
pub const PICTURES_BY_URL: &str = "Put a picture in by its URL. Never write its bytes into a reply \
(base64, a data: URI): every character is an output token, so a few small pictures take minutes \
to write while the card waits for its closing tag.";

/// 2026-11-26 (tplog): tygg drew a before/after as two 150px phone frames side
/// by side, centred — 330px with borders and gap. A phone bubble gives an html
/// card about 290px (row − 72 − bubble padding), so the "before" frame lost its
/// left edge, where a centred overflow can't be scrolled back to. On a computer
/// it fit, and that is where the agent's own screenshots are taken.
pub const HTML_WIDTH: &str = "The page is as wide as the bubble: about 290px on a phone, wider on a \
computer. Lay it out to fit 290px: pieces side by side wrap or shrink (flex-wrap, %, min()), never \
fixed widths that add up past it, and `box-sizing:border-box` keeps padding inside the sizes you set.";

/// For a runtime whose prompt tells the model to reach for `mafold/html`
/// constantly: the one exception, said once and only when it applies.
pub fn noted_cards_beat_html(cards: &[OfferedCard]) -> Option<&'static str> {
    cards.iter().any(|c| c.doc.is_some()).then_some(
        "The exception: a card listed with notes above that is made for exactly what you are \
         showing — write that card, as its notes say, rather than building the same thing in HTML.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_card_that_shapes_the_reply_says_so_first_and_last() {
        let fold = offer(
            "mafold/fold",
            Some(&json!({ "flag": "foldReplies", "doc": "Folded rows.", "reply": "Lead: 1–2 sentences.", "remind": "lead in 1–2 sentences." })),
            |_| true,
        )
        .unwrap();
        assert_eq!(fold.reply.as_deref(), Some("Lead: 1–2 sentences."));
        let menu = vec![fold, offer("mafold/ask", Some(&json!({ "doc": "Questions." })), |_| true).unwrap()];
        assert!(reply_shape(&menu).starts_with("HOW YOUR REPLY IS SHAPED"));
        assert!(reply_shape(&menu).contains("Lead: 1–2 sentences.\n\n"));
        assert_eq!(reply_reminder(&menu).as_deref(), Some("\n\n[Before your final reply: lead in 1–2 sentences.]"));
        // Flag off ⇒ the card is not on offer ⇒ neither rule is said.
        let off: Vec<OfferedCard> =
            offer("mafold/fold", Some(&json!({ "flag": "foldReplies", "doc": "d", "reply": "r", "remind": "m" })), |_| false).into_iter().collect();
        assert_eq!(reply_shape(&off), "");
        assert_eq!(reply_reminder(&off), None);
    }

    fn media() -> Value {
        json!({
            "flag": "inlineMedia",
            "doc": "Rows of pictures from web pages.",
            "example": "{% mafold/media %}\nrow|T|D\nsrc|https://a.b\n{% /mafold/media %}"
        })
    }

    #[test]
    fn a_flagged_card_is_offered_with_its_notes_only_while_the_flag_is_on() {
        let on = offer("mafold/media", Some(&media()), |f| f == "inlineMedia").unwrap();
        assert_eq!(on.doc.as_deref(), Some("Rows of pictures from web pages."));
        assert!(on.example.as_deref().unwrap().starts_with("{% mafold/media %}\nrow|"));
        assert_eq!(offer("mafold/media", Some(&media()), |_| false), None);
    }

    #[test]
    fn host_mounted_and_transcript_cards_are_never_offered() {
        let host = json!({"offer": false, "doc": "The activity center's tab."});
        assert_eq!(offer("mafold/receipts", Some(&host), |_| true), None);
        for t in ["mafold/run", "mafold/tool", "mafold/result", "mafold/generating"] {
            assert_eq!(offer(t, None, |_| true), None, "{t}");
        }
    }

    #[test]
    fn a_card_without_an_agent_block_is_offered_by_name() {
        let c = offer("mafold/kline", None, |_| false).unwrap();
        assert_eq!((c.doc, c.example), (None, None));
        // A blank doc is no doc; a malformed block is no block.
        let blank = offer("x/y", Some(&json!({"doc": "  "})), |_| false).unwrap();
        assert_eq!(blank.doc, None);
        assert!(offer("x/y", Some(&json!("not an object")), |_| false).is_some());
    }

    #[test]
    fn noted_cards_lead_with_their_examples_unindented_and_the_rest_follow_by_name() {
        let cards = vec![
            offer("mafold/ask", None, |_| true).unwrap(),
            offer("mafold/media", Some(&media()), |_| true).unwrap(),
            offer("mafold/kline", None, |_| true).unwrap(),
        ];
        let s = render(&cards);
        let media_at = s.find("• mafold/media — Rows of pictures").expect(&s);
        let also_at = s.find("Also here (each takes its own attributes): mafold/ask, mafold/kline.").expect(&s);
        assert!(media_at < also_at, "{s}");
        assert!(s.contains("Example:\n{% mafold/media %}\nrow|T|D\n"), "{s}");
        assert!(s.contains("don't rebuild it in HTML"), "{s}");
        assert!(noted_cards_beat_html(&cards).is_some());
    }

    /// A short prompt keeps a card that shapes the reply whole and says the
    /// rest in a line each: the brief where the card has one, else the first
    /// sentence of its notes; a card without notes isn't named at all.
    #[test]
    fn a_short_catalog_keeps_the_reply_card_whole_and_the_rest_to_a_line() {
        let fold = offer(
            "mafold/fold",
            Some(&json!({"doc": "Folded rows. Body: row|t|s.", "example": "{% mafold/fold %}\nrow|A|b\n{% /mafold/fold %}", "reply": "Lead first."})),
            |_| true,
        )
        .unwrap();
        let briefed = offer("mafold/media", Some(&json!({"doc": "Rows of pictures. Long notes.", "brief": "pictures from pages you read"})), |_| true).unwrap();
        assert_eq!(briefed.brief.as_deref(), Some("pictures from pages you read"));
        let unbriefed = offer("mafold/cite", Some(&json!({"doc": "A source pill. Put it after the sentence."})), |_| true).unwrap();
        let named = offer("mafold/kline", None, |_| true).unwrap();
        let menu = vec![fold, briefed, unbriefed, named];

        let whole = render_reply_cards(&menu);
        assert_eq!(whole, "• mafold/fold — Folded rows. Body: row|t|s. Example:\n{% mafold/fold %}\nrow|A|b\n{% /mafold/fold %}\n");
        let lines = render_briefs(&menu, "Made for a job:");
        assert_eq!(lines, "Made for a job:\n  mafold/media — pictures from pages you read\n  mafold/cite — A source pill.\n");
        assert!(!lines.contains("mafold/kline") && !lines.contains("mafold/fold"), "{lines}");
        assert_eq!(brief_of(&menu[3]), None);
        let long = offer("mafold/agent-brain", Some(&json!({"doc": "Your own brain card: where you run. More."})), |_| true).unwrap();
        assert_eq!(brief_of(&long).as_deref(), Some("Your own brain card"));
        let short = offer("x/y", Some(&json!({"doc": "A game: two seats."})), |_| true).unwrap();
        assert_eq!(brief_of(&short).as_deref(), Some("A game: two seats."), "a clause under 15 characters says too little");
        assert_eq!(render_briefs(&menu[3..], "x"), "");
        assert_eq!(render_reply_cards(&menu[1..]), "");
    }

    #[test]
    fn without_notes_the_catalog_is_just_names() {
        let cards = vec![offer("mafold/ask", None, |_| true).unwrap()];
        assert_eq!(render(&cards), "Cards here (each takes its own attributes): mafold/ask.");
        assert_eq!(noted_cards_beat_html(&cards), None);
        assert_eq!(render(&[]), "");
    }
}
