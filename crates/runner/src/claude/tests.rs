use super::*;

#[test]
fn partial_messages_stream_the_main_reply_only() {
    let start = parse(
        r#"{"type":"stream_event","event":{"type":"message_start"},"parent_tool_use_id":null}"#,
    );
    assert_eq!(start, vec![Out::Typing(None)]);
    let delta = parse(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}},"parent_tool_use_id":null}"#,
    );
    assert_eq!(delta, vec![Out::Typing(Some("Hel".into()))]);
    let input = parse(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{"}},"parent_tool_use_id":null}"#,
    );
    assert_eq!(input, Vec::new());
    let sub = parse(
        r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"x"}},"parent_tool_use_id":"t-1"}"#,
    );
    assert!(sub.is_empty(), "a subagent's words are not the reply");
}

#[test]
fn a_result_reports_cost_turns_and_the_session() {
    let line = r#"{"type":"result","subtype":"success","is_error":false,"result":"done","session_id":"s-1","total_cost_usd":0.25,"num_turns":4}"#;
    let out = parse(line);
    assert!(out.contains(&Out::Session("s-1".into())));
    assert!(out.contains(&Out::Usage {
        cost_usd: Some(0.25),
        turns: Some(4),
        tokens: None,
        window: None
    }));
    assert!(matches!(out.last(), Some(Out::Done { ok: true, .. })));
    let summed = parse(
        r#"{"type":"result","subtype":"success","usage":{"input_tokens":10,"cache_read_input_tokens":300000,"output_tokens":5}}"#,
    );
    assert!(
        summed.contains(&Out::Usage {
            cost_usd: None,
            turns: None,
            tokens: None,
            window: None
        }),
        "a turn's summed usage is not its context: {summed:?}"
    );
    let capped = parse(r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#);
    assert!(
        matches!(capped.last(), Some(Out::Done { ok: false, error: Some(e), .. }) if e.contains("turn cap"))
    );
}

#[test]
fn a_result_reports_the_window_of_the_model_that_read_the_most() {
    let out = parse(
        r#"{"type":"result","subtype":"success","modelUsage":{
            "helper":{"inputTokens":900,"cacheReadInputTokens":0,"contextWindow":200000},
            "main":{"inputTokens":2,"cacheReadInputTokens":90000,"cacheCreationInputTokens":5,"contextWindow":1000000}}}"#,
    );
    assert!(
        out.contains(&Out::Usage {
            cost_usd: None,
            turns: None,
            tokens: None,
            window: Some(1_000_000)
        }),
        "{out:?}"
    );
}

#[test]
fn assistant_text_and_tool_calls_become_entries() {
    let line = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"hi"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}"#;
    assert_eq!(
        parse(line),
        vec![
            Out::Entry {
                kind: "assistant",
                text: "hi".into()
            },
            Out::Entry {
                kind: "tool",
                text: "Bash ls".into()
            },
        ]
    );
}

#[test]
fn the_context_is_the_last_main_call_input_not_its_output_or_a_subagents() {
    let call = |parent: &str, usage: &str| {
        parse(&format!(
            r#"{{"type":"assistant","parent_tool_use_id":{parent},"message":{{"content":[],"usage":{usage}}}}}"#
        ))
    };
    let usage = r#"{"input_tokens":3,"cache_creation_input_tokens":20,"cache_read_input_tokens":100,"output_tokens":7}"#;
    assert_eq!(
        call("null", usage),
        vec![Out::Usage {
            cost_usd: None,
            turns: None,
            tokens: Some(123),
            window: None
        }]
    );
    assert_eq!(call(r#""toolu_1""#, usage), Vec::new(), "a subagent's own");
    assert_eq!(call("null", "null"), Vec::new(), "no usage, no size");
}

#[test]
fn the_argv_wires_the_prompt_tool_and_hook_and_no_limits() {
    let a = argv(&Start {
        program: "claude",
        exe: "/bin/dc",
        mode: Mode::Manual,
        resume: Some("s-1"),
        model: None,
        review: false,
        overseer: false,
        plugins: &[],
        effort: None,
        servers: None,
        shell_env: None,
    });
    let has = |w: &str| a.iter().any(|x| x == w);
    assert!(has(PROMPT_TOOL) && has("--resume") && has("s-1"));
    assert!(
        !has("--max-turns") && !has("--max-budget-usd"),
        "caps only warn: Claude is never told to stop at one"
    );
    let settings = &a[a.iter().position(|x| x == "--settings").unwrap() + 1];
    assert!(settings.contains("'/bin/dc' run-hook"), "{settings}");
    assert!(
        has("--strict-mcp-config"),
        "a run gets the servers chosen for it, not whatever is configured"
    );
    assert!(
        !has("--include-partial-messages"),
        "a run's log is whole lines"
    );
    assert!(
        !has("--setting-sources"),
        "a run keeps the person's plugins and skills"
    );
    let effort = a.iter().position(|x| x == "--effort").unwrap();
    assert_eq!(a[effort + 1], EFFORT, "{a:?}");
}

#[test]
fn the_overseer_has_only_dispatch_and_its_tools_from_the_start() {
    // The person's own MCP servers filled the context past its limit,
    // and deferred tools a smaller model never loads left the Overseer
    // with none of its own.
    let a = argv(&Start {
        program: "claude",
        exe: "/bin/dc",
        mode: Mode::Manual,
        resume: None,
        model: Some("claude-haiku-4-5"),
        review: false,
        overseer: true,
        plugins: &[],
        effort: None,
        servers: None,
        shell_env: None,
    });
    assert!(a.iter().any(|x| x == "--strict-mcp-config"), "{a:?}");
    assert!(a.iter().any(|x| x == "--include-partial-messages"), "{a:?}");
    let sources = a.iter().position(|x| x == "--setting-sources").unwrap();
    assert_eq!(a[sources + 1], "project,local", "{a:?}");
    let settings: Value =
        serde_json::from_str(&a[a.iter().position(|x| x == "--settings").unwrap() + 1]).unwrap();
    assert_eq!(settings["env"]["ENABLE_TOOL_SEARCH"], "false");
    assert_eq!(settings["env"]["CLAUDE_CODE_DISABLE_BACKGROUND_TASKS"], "1");
}

#[test]
fn the_overseer_is_never_offered_a_shell_an_edit_or_a_search() {
    // Offered, it tried Bash and its person saw each refusal as a failure.
    let start = |overseer| Start {
        program: "claude",
        exe: "/bin/dc",
        mode: Mode::Manual,
        resume: None,
        model: None,
        review: false,
        overseer,
        plugins: &[],
        effort: None,
        servers: None,
        shell_env: None,
    };
    let a = argv(&start(true));
    let at = a.iter().position(|x| x == "--disallowedTools").unwrap();
    let denied: Vec<&str> = a[at + 1].split(',').collect();
    for tool in [
        "Bash",
        "Write",
        "Edit",
        "MultiEdit",
        "NotebookEdit",
        "Glob",
        "Grep",
    ] {
        assert!(denied.contains(&tool), "{tool}: {a:?}");
    }
    assert!(!denied.contains(&"Read"), "it reads project files: {a:?}");
    assert!(
        a[at + 2].starts_with("--"),
        "the list is one argument: {a:?}"
    );
    assert!(
        !argv(&start(false)).iter().any(|x| x == "--disallowedTools"),
        "a run keeps its tools"
    );
}

#[test]
fn the_chosen_servers_come_from_a_file_beside_dispatchs_own() {
    for overseer in [false, true] {
        let a = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Manual,
            resume: None,
            model: None,
            review: false,
            overseer,
            plugins: &[],
            effort: None,
            servers: Some("/core/mcp/t1.json"),
            shell_env: None,
        });
        let at = a.iter().position(|x| x == "--mcp-config").unwrap();
        let dispatch: Value = serde_json::from_str(&a[at + 1]).unwrap();
        assert_eq!(
            dispatch["mcpServers"]
                .as_object()
                .unwrap()
                .keys()
                .collect::<Vec<_>>(),
            ["dispatch"]
        );
        assert_eq!(a[at + 2], "/core/mcp/t1.json", "{a:?}");
        assert!(a.iter().any(|x| x == "--strict-mcp-config"), "{a:?}");
    }
}

#[test]
fn the_overseer_gets_each_projects_skills_as_a_plugin() {
    // It works in its own folder, so repo skills reach it only this way.
    let plugins = ["/o/skills/app".to_owned(), "/o/skills/web".to_owned()];
    let a = argv(&Start {
        program: "claude",
        exe: "/bin/dc",
        mode: Mode::Manual,
        resume: Some("s-1"),
        model: None,
        review: false,
        overseer: true,
        plugins: &plugins,
        effort: None,
        servers: None,
        shell_env: None,
    });
    let dirs: Vec<&str> = a
        .windows(2)
        .filter(|w| w[0] == "--plugin-dir")
        .map(|w| w[1].as_str())
        .collect();
    assert_eq!(dirs, ["/o/skills/app", "/o/skills/web"], "{a:?}");
}

#[test]
fn images_go_before_the_words_as_image_blocks() {
    let plain: Value = serde_json::from_str(&opening("hi")).unwrap();
    assert_eq!(plain["message"]["content"], "hi");
    let shot = Image {
        mime: "image/png".into(),
        base64: "UE5H".into(),
    };
    let with: Value = serde_json::from_str(&opening_with("look", &[shot])).unwrap();
    assert_eq!(
        with["message"]["content"],
        json!([
            { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "UE5H" } },
            { "type": "text", "text": "look" },
        ])
    );
}

#[test]
fn the_security_pass_runs_read_only_on_its_own_model_and_effort() {
    let a = argv(&Start {
        program: "claude",
        exe: "/bin/dispatch-core",
        mode: Mode::BypassPermissions,
        resume: None,
        model: Some("sonnet"),
        effort: Some("high"),
        review: true,
        overseer: false,
        plugins: &[],
        servers: None,
        shell_env: None,
    });
    let after = |flag: &str| a[a.iter().position(|x| x == flag).unwrap() + 1].clone();
    assert_eq!(after("--model"), "sonnet", "{a:?}");
    assert_eq!(after("--effort"), "high", "{a:?}");
    assert_eq!(after("--permission-mode"), "dontAsk", "{a:?}");
}

#[test]
fn a_pattern_that_matches_no_file_never_stops_an_agents_command() {
    let a = argv(&Start {
        program: "claude",
        exe: "/bin/dc",
        mode: Mode::Auto,
        resume: None,
        model: None,
        review: false,
        overseer: false,
        plugins: &[],
        effort: None,
        servers: None,
        shell_env: Some("/core/mcp/t1.sh"),
    });
    let settings = &a[a.iter().position(|x| x == "--settings").unwrap() + 1];
    let settings: Value = serde_json::from_str(settings).unwrap();
    assert_eq!(settings["env"]["CLAUDE_ENV_FILE"], "/core/mcp/t1.sh");
    assert!(SHELL_ENV.contains("ZSH_VERSION") && SHELL_ENV.contains("no_nomatch"));
}

#[test]
fn an_allowed_call_goes_on_with_the_input_put_in_its_place_and_a_denied_one_never() {
    let real = json!({ "file_path": "/real" });
    let out = hook_answer(Some((true, "ok")), Some(&real), None).unwrap();
    assert_eq!(out["hookSpecificOutput"]["updatedInput"], real);
    let out = hook_answer(Some((false, "no")), Some(&real), None).unwrap();
    assert!(out["hookSpecificOutput"]["updatedInput"].is_null());
    assert_eq!(prompt_answer(true, "", Some(&real))["updatedInput"], real);
}

#[test]
fn a_runs_agent_keeps_no_memory_of_its_own() {
    // Saving one is a write outside the worktree, at the end of its work.
    for review in [false, true] {
        let a = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Auto,
            resume: None,
            model: None,
            review,
            overseer: false,
            plugins: &[],
            effort: None,
            servers: None,
            shell_env: None,
        });
        let settings = &a[a.iter().position(|x| x == "--settings").unwrap() + 1];
        let settings: Value = serde_json::from_str(settings).unwrap();
        assert_eq!(settings["autoMemoryEnabled"], false);
        // It wins over the setting, so a person's own `0` is overridden too.
        assert_eq!(settings["env"]["CLAUDE_CODE_DISABLE_AUTO_MEMORY"], "1");
    }
}

#[test]
fn a_compaction_and_one_that_failed_are_told_apart_from_one_not_needed() {
    let done = r#"{"type":"system","subtype":"compact_boundary","session_id":"s","compact_metadata":{"trigger":"auto","pre_tokens":58064}}"#;
    let compacted = Out::Compacted {
        thread: None,
        turn: None,
    };
    assert_eq!(parse(done), vec![compacted]);
    let status = |error: &str| {
        parse(
            &json!({ "type": "system", "subtype": "status", "status": null,
            "compact_result": "failed", "compact_error": error })
            .to_string(),
        )
    };
    assert_eq!(
        status("API Error: 500"),
        vec![Out::CompactFailed("API Error: 500".into())]
    );
    for fine in ["skipped: nothing to compact", "too_few_groups", "aborted"] {
        assert_eq!(status(fine), vec![], "{fine}: the session goes on");
    }
    let working = r#"{"type":"system","subtype":"status","status":"compacting"}"#;
    assert_eq!(parse(working), vec![]);
}

#[test]
fn a_session_that_is_gone_says_so() {
    let out = parse(
        r#"{"type":"result","subtype":"error_during_execution","is_error":true,"errors":["No conversation found with session ID: 0"]}"#,
    );
    assert!(
        matches!(out.last(), Some(Out::Done { ok: false, error: Some(e), .. })
            if e == "No conversation found with session ID: 0"),
        "{out:?}"
    );
}

#[test]
fn only_an_overseer_is_told_what_dispatch_keeps_after_a_compaction() {
    let hooks = |overseer: bool| {
        let argv = argv(&Start {
            program: "claude",
            exe: "/bin/dc",
            mode: Mode::Manual,
            resume: None,
            model: None,
            effort: None,
            review: false,
            overseer,
            plugins: &[],
            servers: None,
            shell_env: None,
        });
        let at = argv.iter().position(|a| a == "--settings").unwrap();
        serde_json::from_str::<Value>(&argv[at + 1]).unwrap()["hooks"].clone()
    };
    let told = hooks(true);
    assert!(told["PreToolUse"].is_array(), "the policy's hook stays");
    assert_eq!(
        told["PreCompact"][0]["hooks"][0]["command"],
        "'/bin/dc' overseer-hook compacting"
    );
    let start = &told["SessionStart"][0];
    assert_eq!(start["matcher"], "compact", "never on a resume");
    assert_eq!(start["hooks"].as_array().unwrap().len(), STATE_PARTS);
    assert_eq!(
        start["hooks"][1]["command"],
        "'/bin/dc' overseer-hook compacted 2"
    );
    assert!(hooks(false).get("SessionStart").is_none(), "not a run");
}
