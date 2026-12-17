use anvil_client::protocol::api::{ThreadSnapshot, ThreadSummary, TurnRecord, TurnStatus};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::{BranchInfo, active_turns, branch_info, latest_leaf_in_subtree};

/// Mirrors the `makeTurn` fixture in `apps/web/test/dag.test.ts`.
fn make_turn(id: &str, parent_turn_id: Option<&str>) -> TurnRecord {
    TurnRecord {
        id: id.to_owned(),
        thread_id: "thr_1".to_owned(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        client_message_id: format!("msg_{id}"),
        user_text: format!("Prompt {id}"),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-11-29T00:00:00.000Z".to_owned(),
        completed_at: Some("2026-11-29T00:00:01.000Z".to_owned()),
        items: Vec::new(),
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn snapshot(turns: Vec<TurnRecord>, active_path_turn_ids: &[&str]) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: ThreadSummary {
            id: "thr_1".to_owned(),
            user_id: "local".to_owned(),
            project_id: None,
            title: "Test".to_owned(),
            memory_mode: ThreadMemoryMode::Full,
            active_leaf_turn_id: active_path_turn_ids.last().map(|id| (*id).to_owned()),
            created_at: "2026-11-29T00:00:00.000Z".to_owned(),
            updated_at: "2026-11-29T00:00:01.000Z".to_owned(),
        },
        turns,
        active_path_turn_ids: active_path_turn_ids
            .iter()
            .map(|id| (*id).to_owned())
            .collect(),
    }
}

#[test]
fn web_dag_fixture_computes_active_branch_turns_sibling_counts_and_subtree_leaves() {
    let t1 = make_turn("t1", None);
    let t2a = make_turn("t2a", Some("t1"));
    let t2b = make_turn("t2b", Some("t1"));
    let t3a = make_turn("t3a", Some("t2a"));
    let turns = vec![t1, t2a, t2b, t3a];
    let snap = snapshot(turns.clone(), &["t1", "t2b"]);
    let before = snap.clone();

    let active: Vec<&str> = active_turns(Some(&snap))
        .into_iter()
        .map(|turn| turn.id.as_str())
        .collect();
    assert_eq!(active, vec!["t1", "t2b"]);

    assert_eq!(
        branch_info(Some(&snap), &snap.turns[2]),
        BranchInfo {
            index: 1,
            count: 2,
            sibling_turn_ids: vec!["t2a".to_owned(), "t2b".to_owned()],
        }
    );
    assert_eq!(latest_leaf_in_subtree(&snap.turns, "t2a"), "t3a");
    assert_eq!(latest_leaf_in_subtree(&snap.turns, "t2b"), "t2b");
    assert_eq!(snap, before, "helpers must keep the snapshot immutable");
}

#[test]
fn null_selection_gets_empty_turns_and_single_sibling_fallback() {
    let turn = make_turn("solo", None);

    assert!(active_turns(None).is_empty());
    assert_eq!(
        branch_info(None, &turn),
        BranchInfo {
            index: 0,
            count: 1,
            sibling_turn_ids: vec!["solo".to_owned()],
        }
    );
}

#[test]
fn missing_path_ids_are_skipped_while_order_is_preserved() {
    let t1 = make_turn("t1", None);
    let t2 = make_turn("t2", Some("t1"));
    let snap = snapshot(vec![t1, t2], &["t2", "ghost", "t1", "missing"]);

    let active: Vec<&str> = active_turns(Some(&snap))
        .into_iter()
        .map(|turn| turn.id.as_str())
        .collect();
    assert_eq!(active, vec!["t2", "t1"]);
    assert_eq!(
        latest_leaf_in_subtree(&snap.turns, "missing-root"),
        "missing-root"
    );
}

#[test]
fn multiple_roots_share_null_parent_siblings_and_keep_independent_leaves() {
    let r1 = make_turn("r1", None);
    let r2 = make_turn("r2", None);
    let r1_child = make_turn("r1_child", Some("r1"));
    let r2_child = make_turn("r2_child", Some("r2"));
    let turns = vec![r1, r2, r1_child, r2_child];

    assert_eq!(
        branch_info(Some(&snapshot(turns.clone(), &["r1"])), &turns[1]),
        BranchInfo {
            index: 1,
            count: 2,
            sibling_turn_ids: vec!["r1".to_owned(), "r2".to_owned()],
        }
    );
    assert_eq!(latest_leaf_in_subtree(&turns, "r1"), "r1_child");
    assert_eq!(latest_leaf_in_subtree(&turns, "r2"), "r2_child");
}

#[test]
fn three_siblings_report_zero_based_index_and_count() {
    let parent = make_turn("p", None);
    let s1 = make_turn("s1", Some("p"));
    let s2 = make_turn("s2", Some("p"));
    let s3 = make_turn("s3", Some("p"));
    let snap = snapshot(vec![parent, s1, s2, s3], &["p", "s2"]);

    for (turn_index, expected_index) in [(1, 0), (2, 1), (3, 2)] {
        assert_eq!(
            branch_info(Some(&snap), &snap.turns[turn_index]),
            BranchInfo {
                index: expected_index,
                count: 3,
                sibling_turn_ids: vec!["s1".to_owned(), "s2".to_owned(), "s3".to_owned()],
            }
        );
    }
    assert_eq!(
        branch_info(Some(&snap), &make_turn("unlisted", Some("p"))),
        BranchInfo {
            index: 0,
            count: 3,
            sibling_turn_ids: vec!["s1".to_owned(), "s2".to_owned(), "s3".to_owned()],
        }
    );
    assert_eq!(latest_leaf_in_subtree(&snap.turns, "p"), "s3");
}

#[test]
fn nested_descendants_follow_last_child_to_latest_reachable_leaf() {
    let root = make_turn("root", None);
    let a1 = make_turn("a1", Some("root"));
    let a2 = make_turn("a2", Some("root"));
    let a2_b1 = make_turn("a2_b1", Some("a2"));
    let a2_b2 = make_turn("a2_b2", Some("a2"));
    let a2_b2_c1 = make_turn("a2_b2_c1", Some("a2_b2"));
    let a2_b2_c2 = make_turn("a2_b2_c2", Some("a2_b2"));
    let turns = vec![root, a1, a2, a2_b1, a2_b2, a2_b2_c1, a2_b2_c2];

    assert_eq!(
        branch_info(Some(&snapshot(turns.clone(), &["root"])), &turns[2]),
        BranchInfo {
            index: 1,
            count: 2,
            sibling_turn_ids: vec!["a1".to_owned(), "a2".to_owned()],
        }
    );
    assert_eq!(latest_leaf_in_subtree(&turns, "root"), "a2_b2_c2");
    assert_eq!(latest_leaf_in_subtree(&turns, "a2_b1"), "a2_b1");
    assert_eq!(latest_leaf_in_subtree(&turns, "a2_b2_c1"), "a2_b2_c1");
}

#[test]
fn cycle_is_finite_and_deterministic() {
    let a = make_turn("a", Some("b"));
    let b = make_turn("b", Some("a"));
    let self_loop = make_turn("s", Some("s"));
    let turns = vec![a, b, self_loop];

    assert_eq!(latest_leaf_in_subtree(&turns, "a"), "a");
    assert_eq!(latest_leaf_in_subtree(&turns, "b"), "b");
    assert_eq!(latest_leaf_in_subtree(&turns, "s"), "s");
    assert_eq!(latest_leaf_in_subtree(&turns, "a"), "a");

    let snap = snapshot(turns, &["a", "b", "s"]);
    let active: Vec<&str> = active_turns(Some(&snap))
        .into_iter()
        .map(|turn| turn.id.as_str())
        .collect();
    assert_eq!(active, vec!["a", "b", "s"]);
}
