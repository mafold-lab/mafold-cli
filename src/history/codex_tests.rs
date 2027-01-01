use super::*;

/// A folder of its own under the temp dir, gone when the test is.
pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("mafold-history-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("sessions/2026/12/30")).unwrap();
        Dir(p)
    }
    /// A chat's file, `id` one character repeated into the shape of a uuid.
    pub fn chat(&self, id: char, lines: &[Value]) -> PathBuf {
        let p = self.0.join(format!("sessions/2026/12/30/rollout-2026-12-30T10-00-00-{}.jsonl", uuid(id)));
        std::fs::write(&p, lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
        p
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
pub fn uuid(c: char) -> String {
    let r = |n| c.to_string().repeat(n);
    format!("{}-{}-{}-{}-{}", r(8), r(4), r(4), r(4), r(12))
}
/// Lines a second apart.
pub fn stamped(lines: Vec<(&str, Value)>) -> Vec<Value> {
    let at = |i: usize| format!("2026-12-30T10:{:02}:{:02}.000Z", i / 60, i % 60);
    lines.into_iter().enumerate().map(|(i, (t, p))| json!({ "timestamp": at(i), "type": t, "payload": p })).collect()
}
pub fn meta(source: Value) -> (&'static str, Value) {
    ("session_meta", json!({ "id": "x", "cwd": "/w/bike-shop", "originator": "codex_cli_rs", "source": source }))
}
fn item(v: Value) -> (&'static str, Value) {
    ("event_msg", json!({ "type": "item_completed", "item": v }))
}
pub fn user(t: &str) -> (&'static str, Value) {
    item(json!({ "type": "UserMessage", "content": [{ "type": "text", "text": t }] }))
}
pub fn agent(t: &str) -> (&'static str, Value) {
    item(json!({ "type": "AgentMessage", "content": [{ "type": "Text", "text": t }] }))
}
pub fn started() -> (&'static str, Value) {
    ("event_msg", json!({ "type": "task_started" }))
}
pub fn complete(ms: u64) -> (&'static str, Value) {
    ("event_msg", json!({ "type": "task_complete", "duration_ms": ms }))
}
const LATER: u64 = 4_000_000_000;

fn bash(command: &str, out: &str) -> Step {
    Step::Did { name: "Bash".into(), input: json!({ "command": command }), out: Some(out.into()) }
}

#[test]
fn a_chat_of_now_is_read_turn_by_turn_and_nothing_twice() {
    let d = Dir::new("now");
    let p = d.chat('a', &stamped(vec![
        meta(json!("vscode")),
        started(),
        // The same words in the older shapes, before and after the item.
        ("response_item", json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "<environment_context>cwd</environment_context>" }] })),
        ("response_item", json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "Fix the coupon" }] })),
        user("Fix the coupon"),
        ("event_msg", json!({ "type": "user_message", "message": "Fix the coupon" })),
        agent("Looking."),
        ("event_msg", json!({ "type": "agent_message", "message": "Looking." })),
        ("response_item", json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": "Looking." }] })),
        ("response_item", json!({ "type": "function_call", "name": "exec_command", "arguments": "{\"cmd\":\"pnpm test\"}", "call_id": "c1" })),
        ("response_item", json!({ "type": "function_call_output", "call_id": "c1", "output": "Output:\n2 failed" })),
        item(json!({ "type": "CommandExecution", "command": ["/bin/zsh", "-lc", "pnpm test"], "aggregated_output": "2 failed\n", "exit_code": 1 })),
        item(json!({ "type": "FileChange", "changes": { "/w/bike-shop/a.ts": { "type": "update", "unified_diff": "@@ -1 +1 @@\n-a\n+b\n" } } })),
        item(json!({ "type": "WebSearch", "query": "stripe idempotency ..." })),
        item(json!({ "type": "Reasoning", "summary_text": [] })),
        agent("Done."),
        complete(4200),
        started(),
        user("and the tests?"),
        agent("Half"),
        ("event_msg", json!({ "type": "turn_aborted", "reason": "interrupted" })),
    ]));
    let t = read(&p, LATER).unwrap();
    assert_eq!(t.len(), 2);
    assert_eq!(t[0].said, "Fix the coupon");
    assert_eq!(t[0].steps, [
        Step::Say("Looking.".into()),
        bash("pnpm test", "2 failed\n(exit 1)"),
        Step::Did { name: "apply_patch".into(), input: json!({ "file_path": "/w/bike-shop/a.ts", "unified_diff": "@@ -1 +1 @@\n-a\n+b\n" }), out: None },
        Step::Did { name: "WebSearch".into(), input: json!({ "query": "stripe idempotency" }), out: None },
        Step::Say("Done.".into()),
    ]);
    assert_eq!((t[0].took_ms, t[0].stopped, t[0].n), (Some(4200.0), false, 0));
    assert_eq!((t[1].said.as_str(), t[1].stopped, t[1].n), ("and the tests?", true, 1));
}

#[test]
fn a_chat_whose_commands_are_only_calls_keeps_them_with_what_they_printed() {
    let d = Dir::new("calls");
    let call = |name: &str, args: &str, id: &str| ("response_item", json!({ "type": "function_call", "name": name, "arguments": args, "call_id": id }));
    let out = |id: &str, o: Value| ("response_item", json!({ "type": "function_call_output", "call_id": id, "output": o }));
    let p = d.chat('b', &stamped(vec![
        meta(json!("cli")),
        started(),
        user("look"),
        call("exec_command", r#"{"cmd":"ls"}"#, "1"),
        out("1", json!("Chunk ID: 1\nProcess exited with code 2\nOutput:\na\nb\n")),
        call("shell", r#"{"command":["bash","-lc","git status"]}"#, "2"),
        out("2", json!("{\"output\":\"clean\",\"metadata\":{\"exit_code\":0}}")),
        call("write_stdin", r#"{"session_id":1}"#, "3"),
        ("response_item", json!({ "type": "custom_tool_call", "name": "exec", "input": "const r = await tools.exec_command({cmd:\"echo \\\"hi\\\"\\nls\"}); text(r.output)", "call_id": "4" })),
        ("response_item", json!({ "type": "custom_tool_call_output", "call_id": "4", "output": [{ "type": "input_text", "text": "hi" }] })),
        ("response_item", json!({ "type": "custom_tool_call", "name": "apply_patch", "input": "*** Begin Patch\n*** Update File: a.rs\n@@\n-x\n+y\n*** Add File: b.rs\n+z\n*** End Patch", "call_id": "5" })),
        agent("ok"),
        complete(1),
    ]));
    let t = read(&p, LATER).unwrap();
    assert_eq!(t[0].steps, [
        bash("ls", "a\nb\n(exit 2)"),
        bash("git status", "clean"),
        bash("echo \"hi\"\nls", "hi"),
        Step::Did { name: "apply_patch".into(), input: json!({ "file_path": "a.rs", "unified_diff": "@@\n-x\n+y\n" }), out: None },
        Step::Did { name: "apply_patch".into(), input: json!({ "file_path": "b.rs", "unified_diff": "+z\n" }), out: None },
        Step::Say("ok".into()),
    ]);
}

#[test]
fn the_oldest_chats_have_no_turn_marks_and_still_split() {
    let d = Dir::new("old");
    let say = |k: &str, t: &str| ("event_msg", json!({ "type": k, "message": t }));
    let p = d.chat('c', &stamped(vec![
        ("session_meta", json!({ "id": "x", "cwd": "/w/old" })),
        say("user_message", "rename the loader"),
        say("agent_message", "Renamed."),
        say("user_message", "and its tests"),
        say("agent_message", "Those too."),
    ]));
    let t = read(&p, LATER).unwrap();
    let words: Vec<_> = t.iter().map(|t| (t.said.as_str(), &t.steps[..], t.stopped)).collect();
    assert_eq!(words, [("rename the loader", &[Step::Say("Renamed.".into())][..], false), ("and its tests", &[Step::Say("Those too.".into())][..], false)]);
}

#[test]
fn what_claude_code_said_as_the_person_is_not_theirs() {
    let d = Dir::new("from-claude");
    let say = |k: &str, t: &str| ("event_msg", json!({ "type": k, "message": t }));
    let p = d.chat('h', &stamped(vec![
        ("session_meta", json!({ "id": "x", "cwd": "/w/old" })),
        say("user_message", "<local-command-caveat>The messages below were made by commands.</local-command-caveat>"),
        say("user_message", "<command-name>/model</command-name>\n<command-message>model</command-message>\n<command-args>opus</command-args>"),
        say("user_message", "<local-command-stdout>Set model to opus</local-command-stdout>"),
        say("user_message", "<system-reminder>\nbe brief\n</system-reminder>\nrun the build"),
        say("agent_message", "It's running."),
        say("user_message", "<task-notification>\n<task-id>b1</task-id>\n</task-notification>\nRead the output file."),
        say("agent_message", "It passed."),
        say("user_message", "<bash-input>git status</bash-input>"),
        say("user_message", "<bash-stdout>clean</bash-stdout><bash-stderr></bash-stderr>"),
        say("user_message", "why does <task-notification> show up?"),
        say("user_message", "why does <task-notification> show up? See [Image #1]"),
        say("user_message", "[Image: source: /tmp/a.png]"),
        say("agent_message", "Because"),
        say("user_message", "[Request interrupted by user for tool use]"),
    ]));
    let t = read(&p, LATER).unwrap();
    let words: Vec<_> = t.iter().map(|t| (t.said.as_str(), t.steps.len())).collect();
    assert_eq!(words, [("/model opus", 0), ("run the build", 2), ("!git status", 0), ("why does <task-notification> show up? See [Image #1]", 1)]);
    assert_eq!(t.iter().map(|t| t.stopped).collect::<Vec<_>>(), [false, false, false, true]);
    assert_eq!(list(&d.0)[0].title, "/model opus");
}

#[test]
fn a_question_carries_its_answer_and_a_word_in_the_middle_stays_there() {
    let d = Dir::new("ask");
    let p = d.chat('d', &stamped(vec![
        meta(json!("vscode")),
        started(),
        user("# Files mentioned\na.ts\n\n## My request for Codex:\nship it &amp; tell me"),
        item(json!({ "type": "AgentMessage", "content": [], "questions": [{ "title": "Which one?", "options": ["A", "B"] }] })),
        user("<send_user_message_question_reply>[{&quot;question&quot;:&quot;Which one?&quot;,&quot;answer&quot;:&quot;B&quot;}]</send_user_message_question_reply>"),
        agent("B then."),
        user("faster"),
        agent("Done."),
        complete(1),
    ]));
    let t = read(&p, LATER).unwrap();
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].said, "ship it & tell me");
    assert_eq!(t[0].steps, [
        Step::Asked { question: "Which one?".into(), options: vec!["A".into(), "B".into()], answer: Some("B".into()) },
        Step::Say("B then.".into()),
        Step::Steer("faster".into()),
        Step::Say("Done.".into()),
    ]);
}

#[test]
fn a_turn_still_being_written_waits() {
    let d = Dir::new("live");
    let p = d.chat('e', &stamped(vec![meta(json!("cli")), started(), user("one"), agent("1"), complete(1), started(), user("two"), agent("working")]));
    let now = modified(&p) as u64;
    assert_eq!(read(&p, now + 5).unwrap().len(), 1, "Codex is at it right now");
    let later = read(&p, now + LIVE_SECS + 5).unwrap();
    assert_eq!((later.len(), later[1].stopped), (2, true), "it was killed there");
}

#[test]
fn only_a_persons_own_chats_are_listed_newest_first_under_their_last_name() {
    let d = Dir::new("list");
    d.chat('1', &stamped(vec![meta(json!("cli")), user("first words of it")]));
    d.chat('2', &stamped(vec![meta(json!("exec")), user("a script's run")]));
    d.chat('3', &stamped(vec![meta(json!({ "subagent": "review" })), user("a subagent's")]));
    d.chat('4', &stamped(vec![meta(json!("vscode")), user("why does checkout charge twice?")]));
    d.chat('5', &stamped(vec![meta(json!("cli"))]));
    std::fs::write(d.0.join("session_index.jsonl"), format!(
        "{}\n{}\n{}\n",
        json!({ "id": uuid('1'), "thread_name": "", "updated_at": "2026-12-01T00:00:00Z" }),
        json!({ "id": uuid('4'), "thread_name": "Coupon", "updated_at": "2026-12-02T00:00:00Z" }),
        json!({ "id": uuid('4'), "thread_name": "Checkout double charge", "updated_at": "2026-12-03T00:00:00Z" }),
    )).unwrap();
    let l = list(&d.0);
    let names: Vec<_> = l.iter().map(|c| (c.title.as_str(), c.group.as_ref().unwrap().name.clone())).collect();
    assert_eq!(names, [("Checkout double charge", "bike-shop".to_string()), ("first words of it", "bike-shop".to_string())]);
    assert!(any(&d.0));
    assert!(!any(&Dir::new("none").0));
}

#[test]
fn a_compressed_chat_reads_the_same() {
    // `session_meta` and one `user_message`, by `zstd -19`.
    use base64::Engine as _;
    let z = base64::engine::general_purpose::STANDARD.decode(include_str!("small.jsonl.zst.b64").trim()).unwrap();
    let d = Dir::new("zst");
    let p = d.0.join(format!("sessions/2026/12/30/rollout-2026-12-30T10-00-00-{}.jsonl.zst", uuid('f')));
    std::fs::write(&p, z).unwrap();
    assert_eq!(list(&d.0)[0].title, "compressed hello");
    assert_eq!(read(&p, LATER).unwrap()[0].said, "compressed hello");
}
