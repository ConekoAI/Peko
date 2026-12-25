use super::*;

const SEED: &str = "# Long-term memory\n\nHot memory: keep it short.\n";

fn memory() -> String {
    "# Long-term memory\n\
     \n\
     Hot memory: keep it short.\n\
     \n\
     ## What I know\n\
     \n\
     - Instagram is @kilnandcloud; posts go out Monday and Friday mornings. (source: chan_dm#126)\n\
     - Studio insurance is with Tokio Marine, policy TM-88213, renewed every April. (source: chan_dm#71)\n\
     - Owner takes oat milk in coffee. (source: chan_dm#236)\n\
     - Book the kiln repair visit for the week of 2026-11-10. (source: chan_dm#222)\n\
     - Owner prefers short replies.\n\
     - Keep replies to the owner short.\n\
     - Owner does vegetarian Mondays. (source: chan_dm#343)\n\
     - Retracted 2026-12-10: a meal note. (source: chan_dm#461)\n\
     - api_key = sk-abcdefghijklmnopqrstuvwxyz0123456789\n"
        .to_string()
}

fn snap(before: &str) -> Snapshot {
    snapshot(&memory(), before, SEED)
}

fn reference(s: &Snapshot, needle: &str) -> String {
    s.entries
        .iter()
        .find(|e| e.text.contains(needle))
        .unwrap_or_else(|| panic!("no entry with {needle}"))
        .reference
        .clone()
}

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 12, 10).unwrap()
}

fn run_plan(s: &Snapshot, ops: Value, owner: &[&str]) -> Plan {
    let ops = ops.as_array().unwrap().clone();
    let owner: HashSet<String> = owner.iter().map(|s| s.to_string()).collect();
    plan(s, &ops, &owner, &HashSet::new(), today())
}

#[test]
fn snapshot_numbers_entries_and_marks_fixed_and_new() {
    let before = memory().replace(
        "- Owner does vegetarian Mondays. (source: chan_dm#343)\n",
        "",
    );
    let s = snap(&before);
    assert!(s.entries[0].reference.starts_with("E1#"));
    assert_eq!(s.entries[0].reference.len(), "E1#".len() + 4);
    let fixed: Vec<bool> = s.entries.iter().map(|e| e.fixed).collect();
    // The seed paragraph, the Retracted line and the secret are fixed.
    assert!(
        s.entries
            .iter()
            .find(|e| e.text.contains("keep it short."))
            .unwrap()
            .fixed
    );
    assert!(
        s.entries
            .iter()
            .find(|e| e.text.contains("Retracted"))
            .unwrap()
            .fixed
    );
    assert!(
        s.entries
            .iter()
            .find(|e| e.text.contains("api_key"))
            .unwrap()
            .fixed
    );
    assert_eq!(fixed.iter().filter(|f| **f).count(), 3);
    let new: Vec<&Entry> = s.entries.iter().filter(|e| e.new).collect();
    assert_eq!(new.len(), 1);
    assert!(new[0].text.contains("vegetarian"));
}

#[test]
fn superseded_needs_the_newer_entry_to_keep_every_identifier() {
    let mut text = memory();
    text.push_str(
        "- Instagram posts move to Tuesday and Saturday mornings. (source: chan_dm#363)\n",
    );
    text.push_str("- Instagram is @kilnandcloud; posts go out Tuesday and Saturday mornings. (source: chan_dm#363)\n");
    let s = snapshot(&text, &text, SEED);
    let old = reference(&s, "Monday and Friday");
    let partial = reference(&s, "posts move to Tuesday");
    let whole = reference(&s, "posts go out Tuesday");
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":old,"reason":"superseded","by":partial}]),
        &[],
    );
    assert!(p.taken.is_empty());
    assert!(p.skipped[0].1.contains("@kilnandcloud"), "{:?}", p.skipped);
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":old,"reason":"superseded","by":whole}]),
        &[],
    );
    assert_eq!(p.taken.len(), 1);
    let line = archive_lines(&p).remove(0);
    assert!(
        line.starts_with("- 2026-12-10 | retired (superseded, E"),
        "{line}"
    );
    assert!(line.ends_with("posts go out Monday and Friday mornings. (source: chan_dm#126)"));
}

#[test]
fn changed_and_wrong_need_an_owner_message_that_was_shown() {
    let s = snap(&memory());
    let oat = reference(&s, "oat milk");
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":oat,"reason":"wrong","source":"chan_dm#999"}]),
        &["chan_dm#313"],
    );
    assert!(p.taken.is_empty());
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":oat,"reason":"wrong","source":"chan_dm#313"}]),
        &["chan_dm#313"],
    );
    assert_eq!(p.taken.len(), 1);
}

#[test]
fn retracted_deletes_the_words_instead_of_archiving_them() {
    let s = snap(&memory());
    let veg = reference(&s, "vegetarian");
    let retracted = reference(&s, "Retracted");
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":veg,"reason":"retracted","by":retracted}]),
        &[],
    );
    assert_eq!(p.taken.len(), 1);
    let lines = archive_lines(&p);
    assert!(!lines[0].contains("vegetarian"), "{lines:?}");
    assert!(lines[0].contains("retracted (by \"Retracted 2026-12-10: a meal note.\")"));
    let after = apply(&s, &p);
    assert!(!after.contains("vegetarian"));
    assert!(after.contains("Retracted 2026-12-10"));
    // `by` must be a Retracted entry.
    let oat = reference(&s, "oat milk");
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":veg,"reason":"retracted","by":oat}]),
        &[],
    );
    assert!(p.taken.is_empty());
}

#[test]
fn fixed_unknown_and_reused_entries_are_skipped_one_by_one() {
    let s = snap(&memory());
    let secret = reference(&s, "api_key");
    let kiln = reference(&s, "kiln repair");
    let p = run_plan(
        &s,
        json!([
            {"op":"retire","entry":secret,"reason":"done"},
            {"op":"retire","entry":"E99#ffff","reason":"done"},
            {"op":"retire","entry":kiln,"reason":"done"},
            {"op":"retire","entry":kiln,"reason":"done"},
            {"op":"shout"}
        ]),
        &[],
    );
    assert_eq!(p.applied.len(), 1);
    assert_eq!(p.skipped.len(), 4);
    assert!(p.skipped[0].1.contains("fixed"));
    assert!(p.skipped[2].1.contains("earlier operation"));
}

#[test]
fn merge_keeps_one_entry_word_for_word_and_the_cap_holds() {
    let s = snap(&memory());
    // 10 entries: at most 2 may leave by merge or retire.
    assert_eq!(cap(s.entries.len()), 2);
    let a = reference(&s, "prefers short replies");
    let b = reference(&s, "Keep replies");
    let oat = reference(&s, "oat milk");
    let kiln = reference(&s, "kiln repair");
    let insurance = reference(&s, "TM-88213");
    let p = run_plan(
        &s,
        json!([
            {"op":"merge","entries":[a,b],"keep":a},
            {"op":"retire","entry":kiln,"reason":"done"},
            {"op":"retire","entry":oat,"reason":"done"},
            {"op":"retire","entry":insurance,"reason":"done"}
        ]),
        &[],
    );
    assert_eq!(p.taken.len(), 2);
    assert_eq!(p.skipped.len(), 2);
    assert!(p.skipped[0].1.contains("more entries than one tidy-up may"));
    let after = apply(&s, &p);
    assert!(after.contains("- Owner prefers short replies.\n"));
    assert!(!after.contains("Keep replies"));
    assert!(after.contains("TM-88213"));
    assert!(!after.contains("\n\n\n"));
}

#[test]
fn file_moves_entries_word_for_word_with_their_sources() {
    let s = snap(&memory());
    let insurance = reference(&s, "TM-88213");
    let kiln = reference(&s, "kiln repair");
    let p = run_plan(
        &s,
        json!([{"op":"file","entries":[insurance,kiln],"name":"studio/upkeep","description":"Studio insurance and kiln repairs: who, when, policy number"}]),
        &[],
    );
    assert_eq!(p.memories.len(), 1);
    let text = &p.memories[0].text;
    assert!(text.starts_with("---\ndescription: Studio insurance and kiln repairs"));
    assert!(text.contains("source: chan_dm#71, chan_dm#222\n---\n"));
    assert!(text.contains("- Studio insurance is with Tokio Marine, policy TM-88213"));
    assert!(
        archive_lines(&p).is_empty(),
        "filed entries are not archived"
    );
    let after = apply(&s, &p);
    assert!(!after.contains("TM-88213"));
    for bad in ["Studio Upkeep", "a//b", "a/b/c/d/e", ""] {
        let p = run_plan(
            &s,
            json!([{"op":"file","entries":[kiln],"name":bad,"description":"x"}]),
            &[],
        );
        assert!(p.memories.is_empty(), "{bad}");
    }
}

#[test]
fn a_miscopied_ref_falls_back_to_its_hash_then_its_number() {
    let s = snap(&memory());
    let kiln = reference(&s, "kiln repair");
    let (number, hash) = kiln.split_once('#').unwrap();
    let n: usize = number[1..].parse().unwrap();
    // The right hash with a wrong number (seen live: `E6#7810` for E7).
    let wrong_number = format!("E{}#{hash}", n + 1);
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":wrong_number,"reason":"done"}]),
        &[],
    );
    assert_eq!(p.taken.len(), 1, "{:?}", p.skipped);
    assert!(s.entries[*p.taken.keys().next().unwrap()]
        .text
        .contains("kiln repair"));
    // The right number with a hash that names no entry.
    let wrong_hash = format!("{number}#zzzz");
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":wrong_hash,"reason":"done"}]),
        &[],
    );
    assert!(s.entries[*p.taken.keys().next().unwrap()]
        .text
        .contains("kiln repair"));
    // A number past the end, with an unknown hash, names nothing.
    let p = run_plan(
        &s,
        json!([{"op":"retire","entry":"E99#zzzz","reason":"done"}]),
        &[],
    );
    assert!(p.taken.is_empty());
}

#[test]
fn parse_ops_reads_the_first_array_in_an_answer() {
    assert_eq!(
        parse_ops("Here you go:\n[{\"op\":\"retire\"}]\nDone.")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(parse_ops("[]").unwrap().len(), 0);
    assert!(parse_ops("no array here").is_none());
    assert!(parse_ops("{\"op\":1}").is_none());
}

#[test]
fn prompt_marks_entries_and_states_the_cap_and_floor() {
    let before = memory().replace(
        "- Owner does vegetarian Mondays. (source: chan_dm#343)\n",
        "",
    );
    let s = snap(&before);
    let words = vec![OwnerWord {
        source: "chan_dm#313".into(),
        text: "it's soy milk".into(),
        at: Utc::now(),
    }];
    let p = prompt(
        &s,
        &[("pets".into(), "The dog and the vet".into())],
        "",
        &words,
        today(),
    );
    assert!(p.contains("(new tonight) - Owner does vegetarian Mondays."));
    assert!(p.contains("(fixed) - Retracted 2026-12-10"));
    assert!(p.contains("At most 2 entries may leave"));
    assert!(p.contains("- pets: The dog and the vet"));
    assert!(p.contains("chan_dm#313: it's soy milk"));
    assert!(p.contains("Today is 2026-12-10."));
}

/// A memory file taken off the list, by losing its `description`, still
/// holds its name: the call is not shown it, and files nothing over it.
#[test]
fn a_memory_off_the_list_is_not_shown_and_not_written_over() {
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join(memory_gate::MEMORY_FILES_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("listed.md"),
        "---\ndescription: Hours\n---\nNine.\n",
    )
    .unwrap();
    std::fs::write(dir.join("studio.md"), "---\nsource: chan_dm#1\n---\nOld.\n").unwrap();
    std::fs::write(dir.join("blank.md"), "---\ndescription:\n---\nOld.\n").unwrap();

    let memories = list_memories(ws.path());
    let s = snap(&memory());
    let shown = prompt(&s, &memories, "", &[], today());
    assert!(shown.contains("- listed: Hours"), "{shown}");
    assert!(
        !shown.contains("- studio") && !shown.contains("- blank"),
        "{shown}"
    );

    let names: HashSet<String> = memories.into_iter().map(|(name, _)| name).collect();
    let ops = json!([{"op": "file", "entries": [reference(&s, "oat milk")],
                      "name": "studio", "description": "Coffee"}]);
    let plan = plan(
        &s,
        ops.as_array().unwrap(),
        &HashSet::new(),
        &names,
        today(),
    );
    assert!(plan.memories.is_empty(), "{:?}", plan.memories);
    assert!(plan.skipped[0].1.contains("exists"), "{:?}", plan.skipped);
}
