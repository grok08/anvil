//! Pure branch helpers for saved thread snapshots.
//!
//! Mirrors `apps/web/src/state/dag.ts` and preserves server ordering:
//! active turns follow `activePathTurnIds`, while siblings and children
//! follow the order of `turns`. Helpers borrow the immutable snapshot and
//! never mutate it. Missing turn IDs are skipped and parent cycles are
//! visited at most once so lookups always terminate deterministically.

use std::collections::{HashMap, HashSet};

use crate::protocol::api::{ThreadSnapshot, TurnRecord};

/// Sibling position information for one turn.
///
/// `index` is zero-based and `count` is at least one. `sibling_turn_ids`
/// lists every turn with the same parent, in snapshot order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    pub index: usize,
    pub count: usize,
    pub sibling_turn_ids: Vec<String>,
}

/// Resolves `snapshot.activePathTurnIds` to turns in server order.
///
/// Returns an empty vector for a null snapshot (`None`). IDs missing from
/// `snapshot.turns` are skipped; duplicate IDs resolve deterministically with
/// the last matching turn in snapshot order, matching the web `Map` lookup.
pub fn active_turns(snapshot: Option<&ThreadSnapshot>) -> Vec<&TurnRecord> {
    let Some(snapshot) = snapshot else {
        return Vec::new();
    };
    let by_id: HashMap<&str, &TurnRecord> = snapshot
        .turns
        .iter()
        .map(|turn| (turn.id.as_str(), turn))
        .collect();
    snapshot
        .active_path_turn_ids
        .iter()
        .filter_map(|id| by_id.get(id.as_str()).copied())
        .collect()
}

/// Computes the zero-based sibling position and count for `turn`.
///
/// A null snapshot (`None`) reports one sibling containing only `turn.id`,
/// matching the web helper. When the snapshot is present, siblings are all
/// turns with the same `parentTurnId` (including the shared `None` parent for
/// multiple roots) in snapshot order. A turn absent from the snapshot has
/// index `0` and a count of at least `1`.
pub fn branch_info(snapshot: Option<&ThreadSnapshot>, turn: &TurnRecord) -> BranchInfo {
    let Some(snapshot) = snapshot else {
        return BranchInfo {
            index: 0,
            count: 1,
            sibling_turn_ids: vec![turn.id.clone()],
        };
    };
    let siblings: Vec<String> = snapshot
        .turns
        .iter()
        .filter(|candidate| candidate.parent_turn_id == turn.parent_turn_id)
        .map(|candidate| candidate.id.clone())
        .collect();
    let index = siblings.iter().position(|id| id == &turn.id).unwrap_or(0);
    let count = siblings.len().max(1);
    BranchInfo {
        index,
        count,
        sibling_turn_ids: siblings,
    }
}

/// Follows the last child in snapshot order until a leaf is reached.
///
/// Starting from `root_turn_id`, repeatedly selects the last turn whose
/// `parentTurnId` is the current ID. Missing root IDs return themselves, and a
/// parent cycle stops at the first already-visited ID so traversal is finite.
pub fn latest_leaf_in_subtree(turns: &[TurnRecord], root_turn_id: &str) -> String {
    let mut children_by_parent: HashMap<&str, Vec<&TurnRecord>> = HashMap::new();
    for turn in turns {
        if let Some(parent) = turn.parent_turn_id.as_deref()
            && !parent.is_empty()
        {
            children_by_parent.entry(parent).or_default().push(turn);
        }
    }

    let mut current = root_turn_id;
    let mut visited: HashSet<&str> = HashSet::new();
    while visited.insert(current) {
        let Some(children) = children_by_parent.get(current) else {
            break;
        };
        let Some(last) = children.last() else {
            break;
        };
        current = &last.id;
    }
    current.to_owned()
}
