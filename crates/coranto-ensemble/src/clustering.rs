use std::collections::BTreeMap;

use coranto_core::EnsembleFindingDto;
use coranto_db::sha256_hex;

use crate::normalize::normalize_line_range;

/// Default spatial proximity threshold (`±3` lines) within a single `(file_path, hunk_index)`.
pub const DEFAULT_PROXIMITY_LINES: u32 = 3;

/// Spatially clustered group of normalized findings anchored to one `(file_path, hunk_index)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FindingCluster {
    pub cluster_id: String,
    pub file_path: String,
    pub hunk_index: u32,
    pub start_line: u32,
    pub end_line: u32,
    pub findings: Vec<EnsembleFindingDto>,
}

/// Returns the minimum line gap between closed intervals `[a_start, a_end]` and `[b_start, b_end]`.
///
/// Overlapping or touching intervals have distance `0`.
pub fn interval_distance(a_start: u32, a_end: u32, b_start: u32, b_end: u32) -> u32 {
    b_start
        .saturating_sub(a_end)
        .max(a_start.saturating_sub(b_end))
}

/// Clusters findings strictly within the same `(file_path, hunk_index)` when their
/// closed line intervals are within `±3` lines (`DEFAULT_PROXIMITY_LINES`).
///
/// Uses transitive connected components (union-find): if A is within 3 lines of B
/// and B is within 3 lines of C in the same `(file_path, hunk_index)`, all three
/// share a single cluster. Findings in different files or different hunks are
/// never merged regardless of line proximity.
pub fn cluster_findings(findings: Vec<EnsembleFindingDto>) -> Vec<FindingCluster> {
    cluster_findings_with_distance(findings, DEFAULT_PROXIMITY_LINES)
}

/// Clusters findings strictly within the same `(file_path, hunk_index)` using an
/// explicit `max_distance` line threshold.
pub fn cluster_findings_with_distance(
    findings: Vec<EnsembleFindingDto>,
    max_distance: u32,
) -> Vec<FindingCluster> {
    let mut groups: BTreeMap<(String, u32), Vec<EnsembleFindingDto>> = BTreeMap::new();
    for mut finding in findings {
        // Normalize defensively so direct public callers passing unsorted/zero end lines
        // still satisfy the `start_line <= end_line` interval invariant.
        let (start_line, end_line) = normalize_line_range(finding.start_line, finding.end_line);
        finding.start_line = start_line;
        finding.end_line = end_line;
        groups
            .entry((finding.file_path.clone(), finding.hunk_index))
            .or_default()
            .push(finding);
    }

    let mut clusters = Vec::new();
    for ((file_path, hunk_index), mut group) in groups {
        // Sorting by `(start_line, end_line, provider, id)` ensures both deterministic
        // output order and an exact O(n log n) connected-components sweep.
        group.sort_by(|a, b| {
            (a.start_line, a.end_line, a.provider.as_str(), a.id.as_str()).cmp(&(
                b.start_line,
                b.end_line,
                b.provider.as_str(),
                b.id.as_str(),
            ))
        });

        let mut uf = UnionFind::new(group.len());
        // Track the index of the interval achieving the maximum `end_line` seen so far;
        // because items are sorted by `start_line`, if item `i` is within `max_distance`
        // of any earlier item `j < i`, it is within `max_distance` of `max_end_idx`.
        let mut max_end_idx = 0usize;
        for i in 1..group.len() {
            let prev = &group[max_end_idx];
            let curr = &group[i];
            if interval_distance(
                prev.start_line,
                prev.end_line,
                curr.start_line,
                curr.end_line,
            ) <= max_distance
            {
                uf.union(max_end_idx, i);
            }
            if curr.end_line > prev.end_line {
                max_end_idx = i;
            }
        }

        let mut components: BTreeMap<usize, Vec<EnsembleFindingDto>> = BTreeMap::new();
        for (idx, finding) in group.into_iter().enumerate() {
            let root = uf.find(idx);
            components.entry(root).or_default().push(finding);
        }

        for mut members in components.into_values() {
            members.sort_by(|a, b| {
                (a.start_line, a.end_line, a.provider.as_str(), a.id.as_str()).cmp(&(
                    b.start_line,
                    b.end_line,
                    b.provider.as_str(),
                    b.id.as_str(),
                ))
            });
            let start_line = members.iter().map(|f| f.start_line).min().unwrap_or(0);
            let end_line = members.iter().map(|f| f.end_line).max().unwrap_or(0);
            let cluster_id =
                compute_cluster_id(&file_path, hunk_index, start_line, end_line, &members);
            clusters.push(FindingCluster {
                cluster_id,
                file_path: file_path.clone(),
                hunk_index,
                start_line,
                end_line,
                findings: members,
            });
        }
    }

    clusters.sort_by(|a, b| {
        (
            a.file_path.as_str(),
            a.hunk_index,
            a.start_line,
            a.end_line,
            a.cluster_id.as_str(),
        )
            .cmp(&(
                b.file_path.as_str(),
                b.hunk_index,
                b.start_line,
                b.end_line,
                b.cluster_id.as_str(),
            ))
    });
    clusters
}

fn compute_cluster_id(
    file_path: &str,
    hunk_index: u32,
    start_line: u32,
    end_line: u32,
    members: &[EnsembleFindingDto],
) -> String {
    let mut seed = String::new();
    push_len_prefixed(&mut seed, file_path);
    seed.push_str(&format!("{hunk_index};{start_line};{end_line};"));
    for member in members {
        push_len_prefixed(&mut seed, &member.provider);
        push_len_prefixed(&mut seed, &member.id);
    }
    format!("cls-{}", &sha256_hex(&seed)[..16])
}

fn push_len_prefixed(buf: &mut String, value: &str) {
    buf.push_str(&value.len().to_string());
    buf.push(':');
    buf.push_str(value);
    buf.push(';');
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
            rank: vec![0; len],
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let grand = self.parent[self.parent[x]];
            self.parent[x] = grand;
            x = grand;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let root_a = self.find(a);
        let root_b = self.find(b);
        if root_a == root_b {
            return;
        }
        match self.rank[root_a].cmp(&self.rank[root_b]) {
            std::cmp::Ordering::Less => self.parent[root_a] = root_b,
            std::cmp::Ordering::Greater => self.parent[root_b] = root_a,
            std::cmp::Ordering::Equal => {
                self.parent[root_b] = root_a;
                self.rank[root_a] = self.rank[root_a].saturating_add(1);
            }
        }
    }
}
