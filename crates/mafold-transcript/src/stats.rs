//! Display statistics, never billing inputs. Input counts INCLUDE cache reads
//! and writes; those are subsets, not extra tokens to add to the total.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RunStats {
    pub run_id: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub effort: Option<String>,
    pub started_at_ms: Option<u64>,
    pub captured_at_ms: Option<u64>,
    pub duration_ms: Option<f64>,
    /// Time to first visible text, NOT provider TTFT (some CLIs emit blocks).
    pub first_text_ms: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    /// "reported", "estimated" or "charged". Subscription usage is not a bill.
    pub cost_kind: Option<String>,
    /// A reported context snapshot, NEVER the run's cumulative input count.
    pub context_used_tokens: Option<u64>,
    pub context_limit_tokens: Option<u64>,
    /// "last_request_input" when the engine reports prompt usage, not a live
    /// post-response context size. The UI must name the snapshot accordingly.
    pub context_basis: Option<String>,
    pub model_requests: Option<u64>,
    pub tool_calls: Option<u64>,
    pub tool_errors: Option<u64>,
    pub compactions: Option<u64>,
    /// What this reply charged its owner's wallet, per currency — the
    /// ledger's own figure (`getReplyCost`), not an estimate, for an agent
    /// whose fuel is the wallet (PR 4c, 10-31). Amounts are wallet units of
    /// the currency (a model id), never dollars: that is how the wallet's
    /// history reads, and a dollar figure here would be a second price. Left
    /// out of the body when unset, so every other turn's card reads as before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallet: Option<Vec<WalletCharge>>,
    /// `Some(true)`: some of the reply's calls hadn't settled when the card
    /// was written — `wallet` is what had, and the card says «settling».
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallet_partial: Option<bool>,
}

/// One currency's share of a reply's wallet charge (`getReplyCost` `totals`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WalletCharge {
    /// The wallet currency: a model id (`deepseek-v4-flash`).
    pub currency: String,
    /// Wallet units of `currency` charged.
    pub charged: i64,
}

impl RunStats {
    pub fn merge(&mut self, patch: &Self) {
        macro_rules! fields { ($($field:ident),*) => { $(
            if patch.$field.is_some() { self.$field = patch.$field.clone(); }
        )* }; }
        fields!(
            run_id,
            model,
            provider,
            effort,
            started_at_ms,
            captured_at_ms,
            duration_ms,
            first_text_ms,
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            total_tokens,
            cost_usd,
            cost_kind,
            context_used_tokens,
            context_limit_tokens,
            context_basis,
            model_requests,
            tool_calls,
            tool_errors,
            compactions,
            wallet,
            wallet_partial
        );
    }

    /// One reply that took more than one run of its harness — words that
    /// arrived after its last tool call, answered in the same bubble (the
    /// daemon's `CarryOn`, flag `draftMove`): `patch`, a later run's figures,
    /// as the whole reply's. Counts, time and money add to what the runs
    /// before it came to (`self`); what the newest run says about itself (its
    /// model, its context) is the reply's now; when the reply began and what
    /// it is called stay the first run's.
    pub fn then(&self, patch: &Self) -> Self {
        let mut out = patch.clone();
        macro_rules! add { ($($f:ident),*) => { $(
            if let (Some(a), Some(b)) = (self.$f, patch.$f) { out.$f = Some(a.saturating_add(b)); }
        )* }; }
        add!(
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            total_tokens,
            model_requests,
            tool_calls,
            tool_errors,
            compactions
        );
        if let (Some(a), Some(b)) = (self.duration_ms, patch.duration_ms) {
            out.duration_ms = Some(a + b);
        }
        if let (Some(a), Some(b)) = (self.cost_usd, patch.cost_usd) {
            out.cost_usd = Some(a + b);
        }
        out.run_id = self.run_id.clone().or(out.run_id);
        out.started_at_ms = self.started_at_ms.or(out.started_at_ms);
        out.first_text_ms = self.first_text_ms.or(out.first_text_ms);
        out
    }

    /// Add what ran beside this run on its bill (its subagents): their tokens
    /// and requests. The model and the context stay this run's own.
    pub fn absorb(&mut self, side: &Self) {
        macro_rules! sum { ($($f:ident),*) => { $(
            self.$f = self.$f.zip(side.$f).map(|(a, b)| a.saturating_add(b));
        )* }; }
        sum!(input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, total_tokens);
        self.model_requests = Some(self.model_requests.unwrap_or(0) + side.model_requests.unwrap_or(0));
    }

    /// Each step is one COMPLETED model request. A missing measurement in any
    /// step makes the run total unknown, rather than displaying a partial sum.
    ///
    /// …unless the step says it made none (`model_requests: Some(0)`): it
    /// went on with a request already counted, so it adds nothing. Claude
    /// Code fuel has those: one message asking for two tools, which `claude`
    /// runs one by one, is two steps on one request.
    pub fn add_request(&mut self, step: &Self) {
        if step.model_requests == Some(0) {
            return;
        }
        let first = self.model_requests.unwrap_or(0) == 0;
        macro_rules! sum { ($($f:ident),*) => { $(
            self.$f = if first { step.$f } else {
                self.$f.zip(step.$f).map(|(a, b)| a.saturating_add(b))
            };
        )* }; }
        sum!(
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens,
            total_tokens
        );
        self.model_requests = Some(self.model_requests.unwrap_or(0).saturating_add(1));
        if step.model.is_some() {
            self.model = step.model.clone();
        }
        if step.provider.is_some() {
            self.provider = step.provider.clone();
        }
        if step.effort.is_some() {
            self.effort = step.effort.clone();
        }
        self.context_used_tokens = step.context_used_tokens;
        self.context_limit_tokens = step.context_limit_tokens;
        self.context_basis = step.context_basis.clone();
    }

    /// Codex/OpenAI input already includes cached input.
    pub fn codex(u: &Value) -> Self {
        let mut s = Self {
            input_tokens: u["input_tokens"].as_u64(),
            output_tokens: u["output_tokens"].as_u64(),
            cache_read_tokens: u["cached_input_tokens"]
                .as_u64()
                .or_else(|| u["input_tokens_details"]["cached_tokens"].as_u64()),
            cache_write_tokens: u["cache_write_input_tokens"].as_u64(),
            ..Self::default()
        };
        s.total_tokens = u["total_tokens"].as_u64().or_else(|| s.token_total());
        s
    }

    pub fn openai(u: &Value) -> Self {
        let mut s = Self {
            input_tokens: u["prompt_tokens"].as_u64(),
            output_tokens: u["completion_tokens"].as_u64(),
            cache_read_tokens: u["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .or_else(|| u["prompt_cache_hit_tokens"].as_u64()),
            // mafold-router and OpenRouter say it beside the reads.
            cache_write_tokens: u["prompt_tokens_details"]["cache_write_tokens"]
                .as_u64()
                .or_else(|| u["cache_creation_input_tokens"].as_u64()),
            ..Self::default()
        };
        s.total_tokens = u["total_tokens"].as_u64().or_else(|| s.token_total());
        s.context_used_tokens = s.input_tokens;
        s.context_basis = s.input_tokens.map(|_| "last_request_input".into());
        s
    }

    /// Anthropic input excludes cache counters. Normalize once at the edge.
    pub fn anthropic(u: &Value) -> Self {
        let read = u["cache_read_input_tokens"].as_u64();
        let write = u["cache_creation_input_tokens"].as_u64();
        let mut s = Self {
            input_tokens: u["input_tokens"].as_u64().map(|n| {
                n.saturating_add(read.unwrap_or(0))
                    .saturating_add(write.unwrap_or(0))
            }),
            output_tokens: u["output_tokens"].as_u64(),
            cache_read_tokens: read,
            cache_write_tokens: write,
            ..Self::default()
        };
        s.total_tokens = s.token_total();
        s
    }

    fn token_total(&self) -> Option<u64> {
        self.input_tokens
            .zip(self.output_tokens)
            .map(|(a, b)| a.saturating_add(b))
    }

    /// JSON body, with Markdoc delimiters escaped INSIDE JSON strings. Never
    /// run the prose truncator on structured data: that produces invalid JSON.
    pub fn card_body(&self) -> String {
        serde_json::to_string(self)
            .unwrap_or_else(|_| "{}".into())
            .replace("{%", "\\u007b%")
            .replace("%}", "%\\u007d")
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn cache_is_not_double_counted() {
        let c = RunStats::codex(
            &json!({"input_tokens":100,"cached_input_tokens":80,"output_tokens":20}),
        );
        assert_eq!(c.total_tokens, Some(120));
        assert_eq!(c.cache_read_tokens, Some(80));
        let a = RunStats::anthropic(
            &json!({"input_tokens":10,"cache_read_input_tokens":80,"cache_creation_input_tokens":10,"output_tokens":20}),
        );
        assert_eq!(a.input_tokens, Some(100));
        assert_eq!(a.total_tokens, Some(120));
    }
    /// mafold-router's usage frame: the cache writes ride beside the reads.
    #[test]
    fn the_routers_cache_writes_are_read() {
        let r = RunStats::openai(&json!({"prompt_tokens":42,"completion_tokens":30,
            "prompt_tokens_details":{"cached_tokens":4000,"cache_write_tokens":275}}));
        assert_eq!((r.cache_read_tokens, r.cache_write_tokens), (Some(4000), Some(275)));
        let anthropic_named = RunStats::openai(&json!({"prompt_tokens":1,"completion_tokens":1,"cache_creation_input_tokens":9}));
        assert_eq!(anthropic_named.cache_write_tokens, Some(9));
    }
    #[test]
    fn unknown_is_not_zero_and_partial_requests_are_not_totals() {
        let zero = RunStats::openai(&json!({"prompt_tokens":0,"completion_tokens":0}));
        assert_eq!(zero.total_tokens, Some(0));
        assert_eq!(RunStats::openai(&json!({})).total_tokens, None);
        let mut total = RunStats::default();
        total.add_request(&zero);
        total.add_request(&RunStats::default());
        assert_eq!(total.total_tokens, None);
        assert_eq!(total.model_requests, Some(2));
        assert_eq!(total.context_used_tokens, None);
    }
    #[test]
    fn snapshots_replace_and_json_cannot_inject_cards() {
        let s = RunStats {
            model: Some("x\" {% /mafold/result %} 😀".into()),
            input_tokens: Some(12),
            ..Default::default()
        };
        let mut merged = RunStats::default();
        merged.merge(&s);
        merged.merge(&s);
        assert_eq!(merged.input_tokens, Some(12));
        let body = merged.card_body();
        assert!(!body.contains("{%"));
        assert_eq!(serde_json::from_str::<RunStats>(&body).unwrap(), merged);
    }
    /// The wallet total is a snapshot like the rest: a later patch replaces
    /// it whole (the poll's last answer is the figure), an unrelated patch
    /// leaves it alone, and it survives the card body round trip.
    #[test]
    fn the_wallet_total_merges_as_a_snapshot() {
        let charge = |n| Some(vec![WalletCharge { currency: "deepseek-v4-flash".into(), charged: n }]);
        let mut s = RunStats::default();
        s.merge(&RunStats { wallet: charge(10), wallet_partial: Some(true), ..Default::default() });
        s.merge(&RunStats { wallet: charge(25), ..Default::default() });
        s.merge(&RunStats { input_tokens: Some(3), ..Default::default() });
        assert_eq!(s.wallet, charge(25));
        assert_eq!(s.wallet_partial, Some(true), "only an explicit patch changes it");
        assert_eq!(serde_json::from_str::<RunStats>(&s.card_body()).unwrap(), s);
        assert!(!RunStats::default().card_body().contains("wallet"), "unset = not written");
    }

    /// A step that made no request of its own adds nothing: not a request,
    /// not an unknown that would blank the total, not its empty context.
    #[test]
    fn a_step_on_a_request_already_counted_adds_nothing() {
        let request = RunStats::anthropic(&json!({"input_tokens":10,"output_tokens":9}));
        let mut total = RunStats::default();
        total.add_request(&RunStats { context_used_tokens: Some(10), ..request.clone() });
        total.add_request(&RunStats { model_requests: Some(0), ..Default::default() });
        total.add_request(&RunStats { context_used_tokens: Some(30), ..RunStats::anthropic(&json!({"input_tokens":30,"output_tokens":5})) });
        assert_eq!(total.model_requests, Some(2));
        assert_eq!((total.input_tokens, total.output_tokens, total.total_tokens), (Some(40), Some(14), Some(54)));
        let mut after = RunStats::default();
        after.add_request(&RunStats { context_used_tokens: Some(10), ..request });
        after.add_request(&RunStats { model_requests: Some(0), ..Default::default() });
        assert_eq!(after.context_used_tokens, Some(10));
    }

    /// A reply answered in two runs carries one set of figures: the second
    /// run's add to the first's, its model is the reply's, and the reply
    /// began when the first run did.
    #[test]
    fn a_later_run_adds_to_the_reply_it_continues() {
        let first = RunStats {
            run_id: Some("r1".into()),
            started_at_ms: Some(1_000),
            duration_ms: Some(8_000.0),
            input_tokens: Some(100),
            output_tokens: Some(20),
            total_tokens: Some(120),
            cost_usd: Some(0.25),
            model_requests: Some(3),
            model: Some("opus".into()),
            context_used_tokens: Some(90),
            ..Default::default()
        };
        let second = RunStats {
            run_id: Some("r2".into()),
            started_at_ms: Some(9_500),
            duration_ms: Some(2_000.0),
            input_tokens: Some(40),
            output_tokens: Some(5),
            total_tokens: Some(45),
            cost_usd: Some(0.05),
            model_requests: Some(1),
            model: Some("sonnet".into()),
            context_used_tokens: Some(130),
            ..Default::default()
        };
        let both = first.then(&second);
        assert_eq!((both.input_tokens, both.output_tokens, both.total_tokens), (Some(140), Some(25), Some(165)));
        assert_eq!((both.model_requests, both.duration_ms), (Some(4), Some(10_000.0)));
        assert!((both.cost_usd.unwrap() - 0.30).abs() < 1e-9);
        assert_eq!((both.model.as_deref(), both.context_used_tokens), (Some("sonnet"), Some(130)));
        assert_eq!((both.run_id.as_deref(), both.started_at_ms), (Some("r1"), Some(1_000)));
        // A patch that says nothing of a count leaves it to the reply's
        // running figure (a merge keeps what it doesn't name).
        let quiet = first.then(&RunStats { model: Some("sonnet".into()), ..Default::default() });
        assert_eq!((quiet.input_tokens, quiet.cost_usd), (None, None));
    }

    #[test]
    fn request_aggregation_keeps_the_resolved_reasoning_effort() {
        let mut total = RunStats::default();
        total.add_request(&RunStats {
            effort: Some("high".into()),
            ..Default::default()
        });
        assert_eq!(total.effort.as_deref(), Some("high"));
    }
}
