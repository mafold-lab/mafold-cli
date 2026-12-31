use super::*;
use crate::history::codex::Turn;

fn did(name: &str, input: Value, out: Option<String>) -> Step {
    Step::Did { name: name.into(), input, out }
}
fn turn(steps: Vec<Step>) -> Turn {
    Turn { said: "go".into(), steps, took_ms: Some(61_000.0), ..Default::default() }
}
fn lines(n: usize) -> String {
    (0..n).map(|i| format!("line {i}\n")).collect::<String>().trim_end().to_string()
}

#[test]
fn a_short_output_is_on_the_card_and_a_long_one_is_in_the_file() {
    let w = write(&turn(vec![
        did("Bash", json!({ "command": "ls" }), Some("a\nb".into())),
        did("Bash", json!({ "command": "cargo test" }), Some(lines(412))),
        did("apply_patch", json!({ "file_path": "/w/shop/src/a.ts", "unified_diff": format!("@@ -1 +1 @@\n{}", "+x\n".repeat(60)) }), None),
        Step::Say("All green.".into()),
    ]), "/w/shop", &[]);
    assert_eq!(w.outputs.len(), 2);
    assert_eq!(w.outputs[0], lines(412), "all of it, untouched");
    assert_eq!(w.outputs[1].lines().count(), 60);
    let md = w.reply_with(Some("f1.json"));
    assert!(!md.contains('\u{1}'));
    assert!(md.contains(r#"{% mafold/tool whole="f1.json#0" name="Bash" detail="cargo test" %}"#), "{md}");
    assert!(md.contains("line 18\n… (+393 more lines)"), "{md}");
    assert!(!md.contains("line 19"));
    assert!(md.contains(r#"{% mafold/diff whole="f1.json#1" file="src/a.ts" tool="apply_patch" added=60 removed=0 %}"#), "{md}");
    assert!(md.contains(r#"{% mafold/tool name="Bash" detail="ls" %}"#), "a short one points nowhere: {md}");
    assert!(md.contains("All green."));
    assert!(md.contains("mafold/result"), "a finished turn has its tick");
}

#[test]
fn a_run_of_any_length_is_one_message() {
    let long: Vec<Step> = (0..3000).map(|i| did("Bash", json!({ "command": format!("step {i} {}", "x".repeat(300)) }), Some(lines(200)))).collect();
    let w = write(&turn(long.into_iter().chain([Step::Say("Finished.".into())]).collect()), "", &[]);
    assert!(w.reply.len() <= MAX_REPLY, "{}", w.reply.len());
    assert!(w.reply.contains("step 0 ") && w.reply.contains("step 2999 ") && w.reply.contains("more steps"));
    assert!(w.reply.contains("Finished."));
    // 300 of them fit whole, with less of each shown.
    let some: Vec<Step> = (0..300).map(|i| did("Bash", json!({ "command": format!("step {i}") }), Some("y".repeat(3000)))).collect();
    let w = write(&turn(some), "", &[]);
    assert!(w.reply.len() <= MAX_REPLY);
    assert!((0..300).all(|i| w.reply.contains(&format!("\"step {i}\""))));
}

#[test]
fn a_reply_that_talks_too_long_goes_on_in_the_next_message() {
    let mut steps: Vec<Step> = (0..800).flat_map(|i| [Step::Say(format!("part {i}. {}", "words ".repeat(80))), did("Bash", json!({ "command": format!("step {i} {}", "x".repeat(300)) }), Some(lines(200)))]).collect();
    steps.push(Step::Say(format!("{}\n\nThe end.", "a line of it\n".repeat(20_000))));
    let all = pieces(turn(steps));
    let w: Vec<Written> = all.iter().map(|t| write(t, "", &[])).collect();
    assert!(w.len() > 3, "{}", w.len());
    assert!(w.iter().all(|w| w.reply.len() <= 250 * 1024 && !w.reply.is_empty()), "{:?}", w.iter().map(|w| w.reply.len()).collect::<Vec<_>>());
    assert!((0..800).all(|i| w.iter().filter(|w| w.reply.contains(&format!("part {i}. "))).count() == 1), "all it said, once");
    assert_eq!(w.iter().map(|w| w.said.as_str()).collect::<String>(), "go");
    let ticks: Vec<bool> = w.iter().map(|w| w.reply.contains("mafold/result")).collect();
    assert_eq!(ticks.iter().filter(|t| **t).count(), 1);
    assert!(ticks.last().unwrap() & w.last().unwrap().reply.contains("The end."));
    assert_eq!(pieces(turn(vec![Step::Say("short".into())])).len(), 1);
}

#[test]
fn something_pasted_past_what_a_message_holds_is_cut() {
    let w = write(&Turn { said: "é".repeat(200_000), ..Default::default() }, "", &[]);
    assert!(w.said.len() < 210 * 1024 && w.said.ends_with("more lines)"));
}

#[test]
fn a_stopped_turn_has_no_tick() {
    let w = write(&Turn { stopped: true, ..turn(vec![Step::Say("Half".into())]) }, "", &[]);
    assert_eq!(w.reply, "Half");
}

#[test]
fn a_question_is_the_card_it_would_have_been_answered() {
    let q = |answer: Option<&str>| Step::Asked { question: "Which one?".into(), options: vec!["A".into(), "B".into()], answer: answer.map(str::to_string) };
    let md = write(&turn(vec![q(Some("B"))]), "", &[]).reply;
    assert!(md.contains("mafold/ask") && md.contains("answered=\"B\"") && md.contains("o|A|"), "{md}");
    let md = write(&turn(vec![q(None)]), "", &[]).reply;
    assert!(!md.contains("mafold/ask") && md.contains("Which one?\n\n- A\n- B"), "nobody can answer it any more: {md}");
}

#[test]
fn what_codex_writes_for_its_own_app_reads_here() {
    let mut pics = vec![];
    let s = "Done: [a.ts](/w/shop/src/a.ts:12), [`b.ts`](/w/shop/b.ts).\n::git-stage{cwd=\"/w/shop\"}\n\n\n\n![shot](/nowhere/x.png)\n[docs](https://x.dev/a) and {% mafold/ask %}";
    let w = write(&turn(vec![Step::Say(s.into())]), "/w/shop", &[]);
    assert_eq!(prose(s, "/w/shop", &mut pics).lines().next().unwrap(), "Done: `a.ts:12`, `b.ts`.");
    assert!(pics.is_empty(), "a picture that is gone is a name");
    assert!(w.reply.contains("[docs](https://x.dev/a)"));
    assert!(!w.reply.contains("{% mafold/ask"), "words are never a card: {}", w.reply);
    assert!(!w.reply.contains("::git-stage"));
}

#[test]
fn secrets_stay_on_the_computer() {
    let key = "sk-proj-Ab12Cd34Ef56Gh78Ij90";
    let mine = "correct-horse-battery-staple";
    let w = write(&Turn { said: format!("use {key}"), ..turn(vec![
        Step::Say(format!("Saved {mine}.")),
        did("Bash", json!({ "command": format!("curl -H 'Authorization: Bearer abcdef0123456789abcdef' https://bob:hunter22@x.dev") }), Some(format!("{}\nSTRIPE_KEY={key}\nDB_PASSWORD=s3cretpw!", lines(40)))),
        did("apply_patch", json!({ "file_path": ".env", "unified_diff": format!("@@\n+API_KEY={key}\n") }), None),
        Step::Asked { question: format!("Is it {key}?"), options: vec![key.into()], answer: Some(key.into()) },
    ]) }, "", &[mine.to_string()]);
    let all = format!("{}{}{}", w.said, w.reply, w.outputs.concat());
    for s in [key, mine, "abcdef0123456789abcdef", "hunter22", "s3cretpw!"] {
        assert!(!all.contains(s), "{s} in {all}");
    }
}

#[test]
fn code_that_only_talks_about_secrets_stays_code() {
    for s in [
        "const token = await getToken();",
        "maxTokens: 200000",
        "password: string;",
        "let token_count = usage.input_tokens + 12;",
        "commit 9f9a3ff2bce3d1a0c1d2e3f4a5b6c7d8e9f0a1b2",
        "export API_KEY=$OPENAI_API_KEY",
        "mail ada@example.com at 10.0.0.12",
        "https://x.dev/a?page=2&sort=name",
        "s_tokens_are_a_name_here",
    ] {
        assert_eq!(crate::diagnose::mask_secrets(s), s);
    }
}
