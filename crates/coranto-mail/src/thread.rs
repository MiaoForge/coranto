use std::collections::{BTreeMap, HashMap, HashSet};

use crate::parser::ParsedMessage;

/// A single node inside a reconstructed mailing list conversation forest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadNode {
    pub message_id: String,
    pub parent_id: Option<String>,
    pub children: Vec<String>,
}

/// Deterministic conversation tree forest built from `In-Reply-To` and `References`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadForest {
    pub roots: Vec<String>,
    pub nodes: BTreeMap<String, ThreadNode>,
    /// Undirected connected components of message IDs, ordered deterministically.
    pub components: Vec<Vec<String>>,
}

/// Reconstructs a cycle-free, deterministic thread forest and connected components
/// from parsed messages.
///
/// Edge cases handled:
/// - Duplicate `Message-ID` entries (first seen wins).
/// - Missing root messages or unordered/incomplete `References` chains.
/// - Cyclic `In-Reply-To` / `References` references (detached deterministically
///   so traversal can never loop infinitely).
pub fn build_thread_forest(messages: &[ParsedMessage]) -> ThreadForest {
    let mut by_id: BTreeMap<String, &ParsedMessage> = BTreeMap::new();
    for msg in messages {
        by_id.entry(msg.message_id.clone()).or_insert(msg);
    }

    // Deterministic order for edge resolution and cycle breaking.
    let mut ordered: Vec<&ParsedMessage> = by_id.values().copied().collect();
    ordered.sort_by(|a, b| {
        a.sent_at
            .cmp(&b.sent_at)
            .then_with(|| a.message_id.cmp(&b.message_id))
    });

    let mut parent_of: BTreeMap<String, Option<String>> = BTreeMap::new();
    for msg in &ordered {
        parent_of.insert(msg.message_id.clone(), pick_parent_candidate(msg, &by_id));
    }
    // Break any cycles deterministically in chronological order so the earliest
    // message in a cycle becomes the root.
    for msg in &ordered {
        let Some(candidate) = parent_of.get(&msg.message_id).cloned().flatten() else {
            continue;
        };
        if would_create_cycle(&msg.message_id, &candidate, &parent_of) {
            parent_of.insert(msg.message_id.clone(), None);
        }
    }

    let mut children_of: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut roots = Vec::new();
    for msg in &ordered {
        let id = &msg.message_id;
        match parent_of.get(id).and_then(Option::as_deref) {
            Some(parent) => {
                children_of
                    .entry(parent.to_owned())
                    .or_default()
                    .push(id.clone());
            }
            None => roots.push(id.clone()),
        }
    }

    let sort_by_sent = |ids: &mut Vec<String>| {
        ids.sort_by(|a, b| {
            let ma = by_id.get(a).map(|m| m.sent_at).unwrap_or(0);
            let mb = by_id.get(b).map(|m| m.sent_at).unwrap_or(0);
            ma.cmp(&mb).then_with(|| a.cmp(b))
        });
    };
    sort_by_sent(&mut roots);
    for children in children_of.values_mut() {
        sort_by_sent(children);
    }

    let mut nodes = BTreeMap::new();
    for msg in &ordered {
        let id = msg.message_id.clone();
        let parent_id = parent_of.get(&id).cloned().flatten();
        let children = children_of.remove(&id).unwrap_or_default();
        nodes.insert(
            id.clone(),
            ThreadNode {
                message_id: id,
                parent_id,
                children,
            },
        );
    }

    // Build connected components from each root (guaranteed acyclic).
    let mut components = Vec::new();
    for root in &roots {
        let mut comp = Vec::new();
        let mut stack = vec![root.clone()];
        let mut visited = HashSet::new();
        while let Some(curr) = stack.pop() {
            if !visited.insert(curr.clone()) {
                continue;
            }
            if let Some(node) = nodes.get(&curr) {
                for child in node.children.iter().rev() {
                    stack.push(child.clone());
                }
            }
            comp.push(curr);
        }
        sort_by_sent(&mut comp);
        components.push(comp);
    }

    ThreadForest {
        roots,
        nodes,
        components,
    }
}

fn pick_parent_candidate(
    msg: &ParsedMessage,
    by_id: &BTreeMap<String, &ParsedMessage>,
) -> Option<String> {
    if let Some(ref reply_to) = msg.in_reply_to {
        if reply_to != &msg.message_id && by_id.contains_key(reply_to) {
            return Some(reply_to.clone());
        }
    }
    for ancestor in msg.references.iter().rev() {
        if ancestor != &msg.message_id && by_id.contains_key(ancestor) {
            return Some(ancestor.clone());
        }
    }
    None
}

fn would_create_cycle(
    node_id: &str,
    candidate_parent: &str,
    parent_of: &BTreeMap<String, Option<String>>,
) -> bool {
    let mut seen: HashMap<&str, bool> = HashMap::new();
    let mut cursor = Some(candidate_parent);
    while let Some(curr) = cursor {
        if curr == node_id {
            return true;
        }
        if seen.insert(curr, true).is_some() {
            // Reached a cycle that does not contain `node_id`; do not cut an
            // innocent incoming chain edge like `C -> A` feeding into `A <-> B`.
            return false;
        }
        cursor = parent_of.get(curr).and_then(Option::as_deref);
    }
    false
}
