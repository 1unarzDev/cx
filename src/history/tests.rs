//! The ranking against the two sessions found by hand on 12-19 (their shapes, with
//! synthetic text): an architecture question asked 23 s after an artifact publish, and
//! the session that deployed a preview to a host, each among the decoys that buried
//! them in plain text search: a harness session whose only "orca" is injected skill
//! text, twenty cron runs of one prompt, and sessions that only mention the host.
use super::*;
use serde_json::json;

const DAY_S: i64 = 86_400;
fn now() -> i64 {
    extract::iso_secs("2026-12-19T12:00:00Z").unwrap()
}
fn days_ago(d: f64) -> i64 {
    now() - (d * DAY_S as f64) as i64
}
/// A record as the Claude extractor makes it from these lines (so injected text goes
/// through the same filter as on a real transcript).
fn claude(id: &str, lines: &[serde_json::Value]) -> Record {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let mut r = Record {
        provider: "claude".into(),
        id: id.into(),
        path: format!("/p/{id}.jsonl"),
        ..Default::default()
    };
    extract::lines(
        text.as_bytes(),
        0,
        |l, long| extract::claude_line(&mut r, l, long),
        || false,
    )
    .unwrap();
    r.repo = Some(rank::file_stem(&r.folder));
    r
}
fn ts(t: i64) -> String {
    let d = t.div_euclid(DAY_S);
    let s = t.rem_euclid(DAY_S);
    // Days to y-m-d (Hinnant).
    let z = d + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{day:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        (s % 3600) / 60,
        s % 60
    )
}
fn human(t: i64, cwd: &str, text: &str) -> serde_json::Value {
    json!({"type":"user","origin":{"kind":"human"},"message":{"content":text},"timestamp":ts(t),"cwd":cwd,"entrypoint":"cli"})
}
fn ask(t: i64, id: &str, header: &str, q: &str) -> Vec<serde_json::Value> {
    vec![
        json!({"type":"assistant","timestamp":ts(t),"message":{"content":[{"type":"tool_use","id":id,"name":"AskUserQuestion","input":{"questions":[{"header":header,"question":q,"options":[{"label":"Go"}]}]}}]}}),
        json!({"type":"user","timestamp":ts(t + 30),"message":{"content":[{"tool_use_id":id,"type":"tool_result","content":"ok"}]},"toolUseResult":{"answers":{q:"Go"}}}),
    ]
}
fn publish(t: i64, id: &str, file: &str, description: &str) -> serde_json::Value {
    json!({"type":"assistant","timestamp":ts(t),"message":{"content":[{"type":"tool_use","id":id,"name":"Artifact","input":{"file_path":file,"description":description}}]}})
}
fn bash(t: i64, cmd: &str, description: &str) -> serde_json::Value {
    json!({"type":"assistant","timestamp":ts(t),"message":{"content":[{"type":"tool_use","id":format!("b{t}"),"name":"Bash","input":{"command":cmd,"description":description}}]}})
}
fn title(t: &str) -> serde_json::Value {
    json!({"type":"ai-title","aiTitle":t})
}
/// The skill and CLAUDE.md text Claude injects, full of the query's words.
fn injected(t: i64) -> Vec<serde_json::Value> {
    vec![
        json!({"type":"user","isMeta":true,"timestamp":ts(t),"message":{"content":[{"type":"text","text":"Base directory for this skill: orca architecture next steps question artifact look.example.dev preview"}]}}),
        json!({"type":"attachment","timestamp":ts(t),"attachment":{"type":"skill_listing","content":"orca architecture next steps question artifact look.example.dev preview"}}),
        json!({"type":"api-request-blob","message":{"content":"orca architecture look.example.dev preview"}}),
        json!({"type":"user","timestamp":ts(t),"message":{"content":[{"tool_use_id":"never","type":"tool_result","content":"orca architecture next steps look.example.dev preview"}]}}),
    ]
}

fn corpus() -> Vec<Record> {
    let orca = "/home/u/orca-program";
    let mut v = Vec::new();

    // The architecture session: a handoff start, many questions, then the plan page
    // published and, 23 s later, the question that went with it.
    let t0 = days_ago(3.5);
    let mut l = vec![human(
        t0,
        orca,
        "Read and execute /tmp/orca-assets-handoff-2026-12-16.md",
    )];
    l.extend(injected(t0 + 1));
    for i in 0..12 {
        l.extend(ask(
            t0 + 600 * (i + 1),
            &format!("q{i}"),
            &format!("Round {i}"),
            &format!(
                "Scenes, round {i}: which texture budget for the meshes and the physics backend?"
            ),
        ));
    }
    let pub_at = t0 + 20_000;
    l.push(publish(
        pub_at,
        "a1",
        "/tmp/orca-plan-page/scene-plan.html",
        "ORCA's Phase 0 plan for procedural scenes, adaptive detail, physics backends, batch runs and packaging",
    ));
    l.extend(ask(
        pub_at + 23,
        "qg",
        "Licence risk / Review load / B0 task / Go",
        "Grill 1/4: the architecture rests on serving cooked bundles; read the licence in wave 0 before the next steps?",
    ));
    l.push(title("Orca assets handoff"));
    v.push(claude("arch-target", &l));

    // The preview session: deployed the preview to a host it switched to.
    let t1 = days_ago(2.0);
    v.push(claude(
        "preview-target",
        &[
            human(t1, orca, "compile the coolest hero videos and screenshots of the environments"),
            bash(t1 + 100, "cd /tmp && npx wrangler pages project create orca-preview", "Create Pages project and deploy the preview"),
            bash(t1 + 900, "sed -i 's/orca.example.dev/look.example.dev/' wrangler.jsonc && ./build.sh && npx wrangler deploy", "Rebuild and deploy to look.example.dev"),
            human(t1 + 1000, orca, "also describe the high level idea"),
            title("Megascans environment and robot hero preview"),
        ],
    ));

    // A harness session: "orca" and the host only in injected text and tool results.
    let t2 = days_ago(0.5);
    let mut l = vec![human(t2, "/home/u/harness", "tidy the skill router tests")];
    l.extend(injected(t2 + 1));
    l.push(title("Skill router cleanup"));
    v.push(claude("harness-decoy", &l));

    // A hub session that mentions the host in a question and lists every host.
    let t3 = days_ago(0.01);
    let mut l = vec![
        human(t3, "/home/u/harness-wt/hub", "build the hub page"),
        human(t3 + 50, "/home/u/harness-wt/hub", "what domains do we have"),
        bash(t3 + 60, "curl -s https://api.cloudflare.com/client/v4/zones | jq", "List the zones: example.dev h.example.dev look.example.dev orca.example.dev research.example.dev orca-preview.exampledev.workers.dev"),
    ];
    l.extend(ask(
        t3 + 100,
        "h1",
        "Domain / Sharing",
        "Put the hub at h.example.dev, next to look.example.dev (the orca preview)?",
    ));
    l.push(title("hub"));
    v.push(claude("hub-decoy", &l));

    // A session that asked about the next step in the same repo, no artifact.
    let t4 = days_ago(18.0);
    let mut l = vec![
        human(t4, orca, "do not limit scope based on compute"),
        human(t4 + 10, orca, "keep going"),
    ];
    l.extend(ask(
        t4 + 100,
        "c1",
        "Real corpus / Next step",
        "May the next step use the published architecture data?",
    ));
    v.push(claude("next-step-decoy", &l));

    // Twenty cron runs of one runbook prompt, mentioning everything.
    for i in 0..20 {
        let t = days_ago(0.2 + f64::from(i) * 0.3);
        v.push(claude(
            &format!("cron-{i}"),
            &[
                json!({"type":"user","origin":{"kind":"human"},"message":{"content":format!("Follow /home/u/orca-program-compute/AGENT_RUNBOOK.md: orca architecture next steps, publish the artifact and check look.example.dev preview (run {i})")},"timestamp":ts(t),"cwd":"/home/u/orca-program-compute","entrypoint":"sdk-cli"}),
                bash(t + 60, "curl -s https://look.example.dev/ | head", "Check look.example.dev"),
            ],
        ));
    }
    derive(&mut v);
    v
}
fn search(records: &[Record], q: &str) -> Vec<Hit> {
    search_index(
        records,
        q,
        &Opts {
            limit: 10,
            now: Some(now()),
            ..Default::default()
        },
        "workstation",
    )
}

#[test]
fn the_architecture_question_by_its_artifact_ranks_first() {
    let c = corpus();
    let hits = search(&c, "orca architecture next steps question artifact");
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids[0], "arch-target", "{ids:?}");
    let m = hits[0].moment.as_ref().unwrap();
    assert_eq!(m.kind, "artifact+question");
    assert!(
        m.text.contains("Phase 0 plan") && m.text.contains("Licence risk"),
        "{m:?}"
    );
    assert!(
        !ids.contains(&"harness-decoy"),
        "injected text matched: {ids:?}"
    );
    // The cron runs are one row, behind the sessions a person took part in.
    let cron: Vec<&Hit> = hits.iter().filter(|h| h.id.starts_with("cron-")).collect();
    assert_eq!(cron.len(), 1, "{ids:?}");
    assert_eq!(cron[0].repeats, 20);
    assert!(cron[0].automated);
    let at = |id: &str| ids.iter().position(|i| *i == id).unwrap();
    assert!(at("next-step-decoy") < at(cron[0].id.as_str()), "{ids:?}");
    // Its title comes from Claude's ai-title; the resume is exact.
    assert_eq!(hits[0].title, "Orca assets handoff");
    assert_eq!(
        hits[0].resume,
        "cx claude --resume-id arch-target /home/u/orca-program"
    );
}

#[test]
fn the_session_that_deployed_the_host_ranks_first() {
    let c = corpus();
    let hits = search(&c, "look.example.dev preview");
    let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids[0], "preview-target", "{ids:?}");
    assert_eq!(
        hits[0].moment.as_ref().map(|m| m.text.as_str()),
        Some("Rebuild and deploy to look.example.dev")
    );
    assert!(
        ids.contains(&"hub-decoy"),
        "the mention still shows, lower: {ids:?}"
    );
    assert!(!ids.contains(&"harness-decoy"), "{ids:?}");
    assert_eq!(hits.iter().filter(|h| h.id.starts_with("cron-")).count(), 1);
}

#[test]
fn noise_never_matches_on_its_own() {
    let c = corpus();
    let harness = c.iter().find(|r| r.id == "harness-decoy").unwrap();
    let all = serde_json::to_string(harness).unwrap();
    for w in ["orca", "architecture", "look.example.dev"] {
        assert!(!all.contains(w), "{w} in the harness record");
    }
    let hits = search(&c, "skill router");
    assert_eq!(hits[0].id, "harness-decoy");
}

#[test]
fn filters_and_the_empty_query() {
    let c = corpus();
    let ids = |q: &str| search(&c, q).into_iter().map(|h| h.id).collect::<Vec<_>>();
    assert_eq!(ids("has:artifact"), vec!["arch-target"]);
    let hub = ids("in:hub");
    assert_eq!(hub, vec!["hub-decoy"]);
    // A date: the day the preview was deployed.
    let day = ts(days_ago(2.0));
    let d = &day[5..10];
    assert!(ids(d).contains(&"preview-target".to_string()), "{d}");
    assert!(!ids(d).contains(&"hub-decoy".to_string()));
    // No words: newest first, the cron runs collapsed and after the people's sessions.
    let newest = ids("");
    assert_eq!(newest[0], "hub-decoy", "{newest:?}");
    assert_eq!(newest.iter().filter(|i| i.starts_with("cron-")).count(), 1);
    // --all: every row, the cron runs too.
    let all = search_index(
        &c,
        "",
        &Opts {
            limit: 100,
            all: true,
            now: Some(now()),
            ..Default::default()
        },
        "w",
    );
    assert_eq!(all.len(), c.len());
}

#[test]
fn a_handoff_chain_is_one_thread() {
    let mut c = corpus();
    let t = days_ago(4.0);
    c.push(claude(
        "writer",
        &[
            human(t, "/home/u/orca-program", "plan the orca assets work"),
            json!({"type":"assistant","timestamp":ts(t + 50),"message":{"content":[{"type":"tool_use","id":"w1","name":"Write","input":{"file_path":"/tmp/orca-assets-handoff-2026-12-16.md","content":"# Orca assets"}}]}}),
            title("Orca assets planning"),
        ],
    ));
    derive(&mut c);
    let hits = search(&c, "orca assets");
    let thread_rows: Vec<&Hit> = hits
        .iter()
        .filter(|h| h.id == "writer" || h.id == "arch-target")
        .collect();
    assert_eq!(thread_rows.len(), 1, "one row for the thread");
    let ids: Vec<&str> = thread_rows[0]
        .thread
        .iter()
        .map(|t| t.id.as_str())
        .collect();
    assert_eq!(ids, vec!["writer", "arch-target"]);
}

#[test]
fn an_index_reads_only_what_was_appended() {
    let dir = tempfile_dir();
    let p = dir.join("s.jsonl");
    let first = format!(
        "{}\n{}\n",
        human(now(), "/w", "first ask here"),
        title("One")
    );
    std::fs::write(&p, &first).unwrap();
    let s = stat("claude", p.clone()).unwrap();
    let mut r = Record::default();
    read_source(&mut r, &s, None).unwrap();
    assert_eq!(r.offset as usize, first.len());
    assert_eq!(r.human_turns, 1);
    // Appended, with a half-written last line.
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&p).unwrap();
    write!(
        f,
        "{}\n{{\"type\":\"ai-ti",
        human(now() + 5, "/w", "second")
    )
    .unwrap();
    drop(f);
    let s = stat("claude", p.clone()).unwrap();
    read_source(&mut r, &s, None).unwrap();
    assert_eq!(r.human_turns, 2);
    assert!(r.offset < s.size, "the partial line waits");
    assert_eq!(r.asks, vec!["second".to_string()]);
    std::fs::remove_dir_all(&dir).unwrap();
}
fn tempfile_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "cx-history-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn summary_digests_hold_signals_only() {
    let c = corpus();
    let r = c.iter().find(|r| r.id == "arch-target").unwrap();
    let d = summary::digest(r);
    assert!(d.contains("Orca assets handoff") && d.contains("Phase 0 plan"));
    assert!(!d.contains("Base directory"));
    assert!(d.len() < 8000, "{}", d.len());
    // Due: a person took part, idle over 30 minutes, no summary yet; never automated.
    let due = summary::due(&c, now());
    assert!(due.iter().any(|r| r.id == "arch-target"));
    assert!(!due.iter().any(|r| r.automated));
}

/// The two memories in other words people use for them (each keeps what was
/// remembered: the question with the page it showed; the preview that went live).
#[test]
fn rewordings_of_the_two_memories_rank_their_session_first() {
    let c = corpus();
    for q in [
        "the session where an agent asked me a question about next steps for orca's architecture and I viewed its web artifact",
        "orca architecture next steps question artifact",
        "agent asked about orca architecture next steps and showed me a web page",
        "where it asked me about orca's architecture while I had its plan page open",
        "it showed me a page about orca's architecture and asked about the next steps",
        "the orca architecture question with the web artifact",
    ] {
        let ids: Vec<String> = search(&c, q).into_iter().map(|h| h.id).collect();
        assert_eq!(ids.first().map(String::as_str), Some("arch-target"), "{q}: {ids:?}");
    }
    for q in [
        "the session that developed the look.example.dev orca preview",
        "look.example.dev orca preview",
        "look.example.dev preview",
        "look.example.dev",
        "the one that put the preview on look.example.dev",
        "deployed the orca preview to look.example.dev",
        // Without the host.
        "orca preview",
        "orca preview deploy",
        "the orca preview we deployed",
    ] {
        let ids: Vec<String> = search(&c, q).into_iter().map(|h| h.id).collect();
        assert_eq!(
            ids.first().map(String::as_str),
            Some("preview-target"),
            "{q}: {ids:?}"
        );
    }
}

/// An automated run inside a handoff thread already shown: its group never points past
/// the rows (the empty query and common words panicked), and its repeats never land
/// on an unrelated row.
#[test]
fn automated_repeats_in_a_shown_thread_never_panic_or_count_on_another_row() {
    let t = days_ago(1.0);
    let mut c = vec![claude(
        "writer",
        &[
            human(t, "/home/u/ops", "set up the nightly runbook"),
            json!({"type":"assistant","timestamp":ts(t + 50),"message":{"content":[{"type":"tool_use","id":"w1","name":"Write","input":{"file_path":"/tmp/nightly-handoff.md","content":"# Nightly"}}]}}),
            title("Nightly runbook"),
        ],
    )];
    for i in 0..6 {
        let ti = days_ago(0.9 - 0.1 * f64::from(i));
        c.push(claude(
            &format!("cron-{i}"),
            &[json!({"type":"user","origin":{"kind":"human"},"message":{"content":format!("Read and execute /tmp/nightly-handoff.md (run {i})")},"timestamp":ts(ti),"cwd":"/home/u/ops","entrypoint":"sdk-cli"})],
        ));
    }
    c.push(claude(
        "other",
        &[
            human(days_ago(5.0), "/home/u/site", "fix the nightly footer"),
            title("Footer"),
        ],
    ));
    derive(&mut c);
    assert!(c.iter().filter(|r| r.automated).count() >= 6);
    for limit in [1, 2, 3, 10] {
        for q in ["", "nightly", "runbook"] {
            let o = Opts {
                limit,
                now: Some(now()),
                ..Default::default()
            };
            let hits = search_index(&c, q, &o, "w");
            assert!(hits.len() <= limit);
            for h in hits.iter().filter(|h| !h.automated) {
                assert_eq!(h.repeats, 1, "{q:?} limit {limit}: {}", h.id);
            }
        }
    }
}

/// A common word that is also some folder's name (`data`) is not a project you named:
/// sessions elsewhere keep their score.
#[test]
fn a_common_word_that_names_a_scratch_folder_does_not_halve_everyone_else() {
    let mut base = vec![claude(
        "target",
        &[
            human(
                days_ago(2.0),
                "/home/u/dock",
                "build the sonar pipeline and keep its data",
            ),
            title("Sonar sensor pipeline"),
        ],
    )];
    for i in 0..4 {
        base.push(claude(
            &format!("mention-{i}"),
            &[
                human(
                    days_ago(3.0 + f64::from(i)),
                    &format!("/home/u/p{i}"),
                    "move the data files",
                ),
                title(&format!("Cleanup {i}")),
            ],
        ));
    }
    let score = |mut c: Vec<Record>| {
        derive(&mut c);
        search(&c, "sonar pipeline data")
            .into_iter()
            .find(|h| h.id == "target")
            .unwrap()
            .score
    };
    let alone = score(base.clone());
    let mut with = base;
    for i in 0..3 {
        with.push(claude(
            &format!("scratch-{i}"),
            &[
                human(days_ago(1.0), "/home/u/data", "scratch notes"),
                title("Scratch"),
            ],
        ));
    }
    let with_scratch = with.clone();
    let s = score(with);
    assert!(s > 0.8 * alone, "{s} against {alone}");
    // A real project word still says where to look; `data` here does not.
    let words = |c: &[Record]| {
        let listed: Vec<&Record> = c.iter().collect();
        let docs: Vec<rank::Doc> = listed.iter().map(|r| rank::doc(r)).collect();
        rank::project_words(&listed, &rank::stats(&docs.iter().collect::<Vec<_>>()))
    };
    assert!(words(&corpus()).contains("orca"));
    assert!(!words(&with_scratch).contains("data"));
}

#[test]
fn a_transcript_counts_as_indexed_once_read_even_empty_unreadable_or_still_written() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile_dir();
    let read = |name: &str, text: &str, mode: u32| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        let s = stat("claude", p).unwrap();
        let mut r = Record::default();
        let first = refresh(&mut r, &s, None);
        // Indexed, and the next pass has nothing to read (no rewrite of the index).
        (first, is_current(&r, &s), refresh(&mut r, &s, None))
    };
    assert!(is_current(
        &Record::default(),
        &stat("claude", {
            let p = dir.join("empty.jsonl");
            std::fs::write(&p, "").unwrap();
            p
        })
        .unwrap()
    ));
    let whole = format!("{}\n", human(now(), "/w", "first"));
    assert_eq!(read("whole.jsonl", &whole, 0o600), (true, true, false));
    let tail = format!("{whole}{{\"type\":\"ai-ti");
    assert_eq!(read("tail.jsonl", &tail, 0o600), (true, true, false));
    // (root reads any file: the unreadable case holds for a normal user only)
    if unsafe { libc::geteuid() } != 0 {
        assert_eq!(read("locked.jsonl", &whole, 0o000), (true, true, false));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn titles_and_ids_never_come_out_blank_or_panic() {
    let r = claude(
        "q-only",
        &[
            json!({"type":"user","message":{"content":"<command-name>/clear</command-name><command-args></command-args>"},"timestamp":ts(now()),"cwd":"/home/u/dock"}),
        ],
    );
    assert_eq!(r.title(), "untitled · dock");
    let mut r = Record::default();
    r.questions.push(Question {
        header: "Next step".into(),
        ..Default::default()
    });
    assert_eq!(r.title(), "Next step");
    // A rollout name with multi-byte characters near the end.
    let id = id_from_path(
        "codex",
        Path::new("/s/rollout-2026-12-19T12-41-11-ééééééééééééééééééé.jsonl"),
    );
    assert!(!id.is_empty());
    let id = id_from_path(
        "codex",
        Path::new("/s/rollout-2026-12-19T12-41-11-019b3c1e-5f2a-7c40-9d1e-3a4b5c6d7e8f.jsonl"),
    );
    assert_eq!(id, "019b3c1e-5f2a-7c40-9d1e-3a4b5c6d7e8f");
}

#[test]
fn another_devices_rows_are_cleaned_and_unknown_agents_dropped() {
    let c = corpus();
    let mut h = search(&c, "look.example.dev preview").remove(0);
    h.title = "evil\u{1b}[2J title".into();
    h.branch = Some("main\u{202e}x".into());
    h.moment.as_mut().unwrap().kind = "action\u{7}".into();
    assert!(sanitize_hit(&mut h));
    assert_eq!(h.title, "evil [2J title");
    assert_eq!(h.branch.as_deref(), Some("mainx"));
    assert_eq!(h.moment.as_ref().unwrap().kind, "action");
    let (resume, _) = remote_resume(&h, "laptop");
    assert_eq!(
        resume,
        "cx claude --resume-id preview-target -d laptop /home/u/orca-program"
    );
    h.provider = "x; rm -rf ~".into();
    assert!(!sanitize_hit(&mut h), "only an agent cx knows");
    let mut h = search(&c, "look.example.dev preview").remove(0);
    h.folder = "/home/u/odd\nfolder".into();
    assert!(sanitize_hit(&mut h));
    assert_eq!(
        remote_resume(&h, "laptop").0,
        "folder unknown: resume it from its folder"
    );
}

#[test]
fn a_panicking_search_is_an_error_never_a_dead_worker() {
    let e = quietly(|| -> usize { panic!("index out of bounds") }).unwrap_err();
    assert_eq!(e.to_string(), "history search failed");
    assert_eq!(quietly(|| 7).unwrap(), 7);
}
