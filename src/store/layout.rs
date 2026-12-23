//! Cycle-safe layered Sugiyama DAG layout engine for Beadboard's dependency graph view.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::beads::types::BeadKey;
use crate::store::GraphIndex;

/// Default width of a graph node card in logical pixels at zoom `1.0`.
pub const NODE_W: f32 = 216.0;
/// Default height of a graph node card in logical pixels at zoom `1.0`.
pub const NODE_H: f32 = 74.0;
/// Spacing between adjacent Sugiyama layers in logical pixels at zoom `1.0`.
pub const LAYER_GAP: f32 = 84.0;
/// Spacing between adjacent nodes inside the same layer in logical pixels at zoom `1.0`.
pub const NODE_GAP: f32 = 24.0;
/// Outer padding around the laid-out graph bounds so arrowheads and hover rings are never clipped.
const CANVAS_PAD: f32 = 40.0;

/// Orientation of the layered DAG layout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LayoutDirection {
    /// Upstream blockers on the left, downstream dependents on the right.
    #[default]
    LeftToRight,
    /// Upstream blockers on top, downstream dependents below.
    TopToBottom,
}

/// Subset of visible beads to include in a computed dependency graph layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphScope {
    /// Include all beads present in `visible_keys`.
    #[default]
    All,
    /// Exclude closed beads (and edges touching them).
    OpenOnly,
    /// Include only the undirected connected component containing `root`.
    SelectedSubgraph(BeadKey),
}

/// Semantic edge classification rendered on the dependency graph canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GraphEdgeKind {
    Blocks,
    ParentChild,
    Related,
}

impl GraphEdgeKind {
    fn sort_rank(self) -> u8 {
        match self {
            Self::Blocks => 0,
            Self::ParentChild => 1,
            Self::Related => 2,
        }
    }
}

/// Positioned node rectangle produced by [`compute_dag_layout`].
#[derive(Clone, Debug, PartialEq)]
pub struct LayoutNode {
    pub key: BeadKey,
    pub layer: usize,
    pub order: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Directed (or canonicalized related) edge between two positioned layout nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutEdge {
    pub from: BeadKey,
    pub to: BeadKey,
    pub kind: GraphEdgeKind,
    pub is_cross_project: bool,
}

/// Complete Sugiyama layout result ready for rendering in the GPUI canvas.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DagLayout {
    pub nodes: Vec<LayoutNode>,
    pub edges: Vec<LayoutEdge>,
    pub bounds_width: f32,
    pub bounds_height: f32,
}

/// Compute a deterministic, cycle-safe layered Sugiyama DAG layout for `visible_keys`.
///
/// Steps:
/// 1. Filter and scope nodes (`All`, `OpenOnly`, or undirected BFS `SelectedSubgraph`).
/// 2. Collect `Blocks`, `ParentChild`, and `Related` edges within the active node set.
/// 3. Assign layers via Kahn's topological sort with deterministic greedy feedback-arc breaking
///    so cyclic graphs always terminate without panicking.
/// 4. Reduce crossings with 2 forward/backward barycenter sweeps per layer.
/// 5. Place coordinates cleanly for [`LayoutDirection::LeftToRight`] or [`LayoutDirection::TopToBottom`].
pub fn compute_dag_layout(
    index: &GraphIndex,
    visible_keys: &[BeadKey],
    scope: &GraphScope,
    direction: LayoutDirection,
) -> DagLayout {
    let visible_set: BTreeSet<BeadKey> = visible_keys
        .iter()
        .filter(|k| index.get_bead(k).is_some())
        .cloned()
        .collect();

    let active_nodes = select_scoped_nodes(index, &visible_set, scope);
    if active_nodes.is_empty() {
        return DagLayout::default();
    }

    let edges = collect_edges(index, &active_nodes);
    let layer_map = assign_layers_cycle_safe(&active_nodes, &edges);
    let layers = order_layers_barycenter(&active_nodes, &edges, &layer_map);
    place_nodes(&layers, edges, direction)
}

/// Return `true` if adding a `blocks` edge (`from_blocker` blocks `to_dependent`) would introduce
/// a cycle in `index`.
///
/// Self-loops (`from_blocker == to_dependent`) always return `true`. Traversal uses an explicit
/// `visited` set so pre-existing cycles in the index cannot cause infinite loops.
pub fn would_create_cycle(
    index: &GraphIndex,
    from_blocker: &BeadKey,
    to_dependent: &BeadKey,
) -> bool {
    if from_blocker == to_dependent {
        return true;
    }

    let mut visited: HashSet<&BeadKey> = HashSet::new();
    let mut stack: Vec<&BeadKey> = vec![to_dependent];

    while let Some(current) = stack.pop() {
        if !visited.insert(current) {
            continue;
        }
        if let Some(downstream) = index.blocks_downstream.get(current) {
            for next in downstream {
                if next == from_blocker {
                    return true;
                }
                if !visited.contains(next) {
                    stack.push(next);
                }
            }
        }
    }

    false
}

/// Return `(upstream_blockers, downstream_dependents)` transitively reachable from `focus`
/// along `blocks` edges (excluding `focus` itself).
pub fn highlight_sets(index: &GraphIndex, focus: &BeadKey) -> (HashSet<BeadKey>, HashSet<BeadKey>) {
    let upstream = traverse_keys(focus, |k| {
        index.blocked_by.get(k).map(Vec::as_slice).unwrap_or(&[])
    });
    let downstream = traverse_keys(focus, |k| {
        index
            .blocks_downstream
            .get(k)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    });
    (upstream, downstream)
}

fn traverse_keys<'a>(
    start: &'a BeadKey,
    neighbors: impl Fn(&'a BeadKey) -> &'a [BeadKey],
) -> HashSet<BeadKey> {
    let mut result = HashSet::new();
    let mut stack: Vec<&BeadKey> = neighbors(start).iter().collect();
    while let Some(current) = stack.pop() {
        if current == start || !result.insert(current.clone()) {
            continue;
        }
        for next in neighbors(current) {
            if next != start && !result.contains(next) {
                stack.push(next);
            }
        }
    }
    result
}

fn select_scoped_nodes(
    index: &GraphIndex,
    visible_set: &BTreeSet<BeadKey>,
    scope: &GraphScope,
) -> BTreeSet<BeadKey> {
    match scope {
        GraphScope::All => visible_set.clone(),
        GraphScope::OpenOnly => visible_set
            .iter()
            .filter(|k| !index.get_computed(k).is_some_and(|c| c.is_closed))
            .cloned()
            .collect(),
        GraphScope::SelectedSubgraph(root) => {
            if index.get_bead(root).is_none() {
                return BTreeSet::new();
            }

            let mut component = BTreeSet::new();
            let mut queue = VecDeque::new();
            component.insert(root.clone());
            queue.push_back(root.clone());

            let push_if_allowed =
                |candidate: &BeadKey,
                 component: &mut BTreeSet<BeadKey>,
                 queue: &mut VecDeque<BeadKey>| {
                    if visible_set.contains(candidate) && component.insert(candidate.clone()) {
                        queue.push_back(candidate.clone());
                    }
                };

            while let Some(current) = queue.pop_front() {
                if let Some(blockers) = index.blocked_by.get(&current) {
                    for b in blockers {
                        push_if_allowed(b, &mut component, &mut queue);
                    }
                }
                if let Some(downstream) = index.blocks_downstream.get(&current) {
                    for d in downstream {
                        push_if_allowed(d, &mut component, &mut queue);
                    }
                }
                if let Some(children) = index.parent_to_children.get(&current) {
                    for c in children {
                        push_if_allowed(c, &mut component, &mut queue);
                    }
                }
                if let Some(parent) = index.child_to_parent.get(&current) {
                    push_if_allowed(parent, &mut component, &mut queue);
                }
            }

            component
        }
    }
}

fn collect_edges(index: &GraphIndex, active: &BTreeSet<BeadKey>) -> Vec<LayoutEdge> {
    let mut blocks_seen: HashSet<(BeadKey, BeadKey)> = HashSet::new();
    let mut parent_seen: HashSet<(BeadKey, BeadKey)> = HashSet::new();
    let mut related_seen: HashSet<(BeadKey, BeadKey)> = HashSet::new();
    let mut edges = Vec::new();

    for key in active {
        if let Some(downstream) = index.blocks_downstream.get(key) {
            for target in downstream {
                if target != key
                    && active.contains(target)
                    && blocks_seen.insert((key.clone(), target.clone()))
                {
                    edges.push(LayoutEdge {
                        from: key.clone(),
                        to: target.clone(),
                        kind: GraphEdgeKind::Blocks,
                        is_cross_project: key.project_id != target.project_id,
                    });
                }
            }
        }
        // Defensive symmetry check in case blocked_by contains an unmirrored entry.
        if let Some(blockers) = index.blocked_by.get(key) {
            for blocker in blockers {
                if blocker != key
                    && active.contains(blocker)
                    && blocks_seen.insert((blocker.clone(), key.clone()))
                {
                    edges.push(LayoutEdge {
                        from: blocker.clone(),
                        to: key.clone(),
                        kind: GraphEdgeKind::Blocks,
                        is_cross_project: blocker.project_id != key.project_id,
                    });
                }
            }
        }

        if let Some(children) = index.parent_to_children.get(key) {
            for child in children {
                if child != key
                    && active.contains(child)
                    && parent_seen.insert((key.clone(), child.clone()))
                {
                    edges.push(LayoutEdge {
                        from: key.clone(),
                        to: child.clone(),
                        kind: GraphEdgeKind::ParentChild,
                        is_cross_project: key.project_id != child.project_id,
                    });
                }
            }
        }
        if let Some(parent) = index.child_to_parent.get(key)
            && parent != key
            && active.contains(parent)
            && parent_seen.insert((parent.clone(), key.clone()))
        {
            edges.push(LayoutEdge {
                from: parent.clone(),
                to: key.clone(),
                kind: GraphEdgeKind::ParentChild,
                is_cross_project: parent.project_id != key.project_id,
            });
        }

        if let Some(related_list) = index.related.get(key) {
            for (target, _kind) in related_list {
                if target == key || !active.contains(target) {
                    continue;
                }
                let canonical = if key <= target {
                    (key.clone(), target.clone())
                } else {
                    (target.clone(), key.clone())
                };
                if related_seen.insert(canonical) {
                    edges.push(LayoutEdge {
                        from: key.clone(),
                        to: target.clone(),
                        kind: GraphEdgeKind::Related,
                        is_cross_project: key.project_id != target.project_id,
                    });
                }
            }
        }
    }

    edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.sort_rank().cmp(&b.kind.sort_rank()))
    });
    edges
}

fn is_layering_edge(edge: &LayoutEdge) -> bool {
    matches!(
        edge.kind,
        GraphEdgeKind::Blocks | GraphEdgeKind::ParentChild
    )
}

/// Assign contiguous non-negative layer indices using Kahn's algorithm with deterministic
/// greedy feedback-arc cycle breaking.
fn assign_layers_cycle_safe(
    active: &BTreeSet<BeadKey>,
    edges: &[LayoutEdge],
) -> HashMap<BeadKey, usize> {
    let mut out_adj: HashMap<BeadKey, BTreeSet<BeadKey>> = active
        .iter()
        .map(|k| (k.clone(), BTreeSet::new()))
        .collect();
    let mut in_deg: HashMap<BeadKey, usize> = active.iter().map(|k| (k.clone(), 0)).collect();

    for edge in edges.iter().filter(|e| is_layering_edge(e)) {
        if edge.from == edge.to {
            continue;
        }
        if let Some(succs) = out_adj.get_mut(&edge.from)
            && succs.insert(edge.to.clone())
            && let Some(deg) = in_deg.get_mut(&edge.to)
        {
            *deg += 1;
        }
    }

    let mut remaining: BTreeSet<BeadKey> = active.clone();
    let mut layer: HashMap<BeadKey, usize> = active.iter().map(|k| (k.clone(), 0)).collect();

    while !remaining.is_empty() {
        let Some(next) = remaining
            .iter()
            .find(|k| in_deg.get(*k).copied().unwrap_or(0) == 0)
            .cloned()
            .or_else(|| {
                // Break cycles deterministically by preferring nodes with fewest remaining
                // incoming edges and most remaining outgoing edges.
                remaining
                    .iter()
                    .min_by_key(|k| {
                        let inc = in_deg.get(*k).copied().unwrap_or(0);
                        let out = out_adj
                            .get(*k)
                            .map(|s| s.iter().filter(|v| remaining.contains(*v)).count())
                            .unwrap_or(0);
                        (inc, Reverse(out), *k)
                    })
                    .cloned()
            })
        else {
            break;
        };

        remaining.remove(&next);
        let next_layer = layer.get(&next).copied().unwrap_or(0);

        if let Some(succs) = out_adj.get(&next) {
            for succ in succs {
                if remaining.contains(succ) {
                    if let Some(succ_layer) = layer.get_mut(succ) {
                        *succ_layer = (*succ_layer).max(next_layer + 1);
                    }
                    if let Some(deg) = in_deg.get_mut(succ) {
                        *deg = deg.saturating_sub(1);
                    }
                }
            }
        }
    }

    // Compact layers to contiguous 0..num_layers in case cycle breaking skipped an index.
    let distinct_layers: BTreeSet<usize> = layer.values().copied().collect();
    let remap: HashMap<usize, usize> = distinct_layers
        .into_iter()
        .enumerate()
        .map(|(dense, sparse)| (sparse, dense))
        .collect();
    for val in layer.values_mut() {
        *val = remap.get(val).copied().unwrap_or(0);
    }

    layer
}

/// Group nodes by layer and run 2 forward/backward barycenter sweeps to reduce edge crossings.
fn order_layers_barycenter(
    active: &BTreeSet<BeadKey>,
    edges: &[LayoutEdge],
    layer_map: &HashMap<BeadKey, usize>,
) -> Vec<Vec<BeadKey>> {
    let max_layer = layer_map.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<BeadKey>> = vec![Vec::new(); max_layer + 1];

    for key in active {
        let l = layer_map.get(key).copied().unwrap_or(0);
        layers[l].push(key.clone());
    }
    for col in &mut layers {
        col.sort();
    }

    if layers.len() <= 1 {
        return layers;
    }

    let mut preds: HashMap<BeadKey, Vec<BeadKey>> = HashMap::new();
    let mut succs: HashMap<BeadKey, Vec<BeadKey>> = HashMap::new();
    for edge in edges.iter().filter(|e| is_layering_edge(e)) {
        let from_l = layer_map.get(&edge.from).copied().unwrap_or(0);
        let to_l = layer_map.get(&edge.to).copied().unwrap_or(0);
        if from_l == to_l {
            continue;
        }
        if from_l < to_l {
            preds
                .entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
            succs
                .entry(edge.from.clone())
                .or_default()
                .push(edge.to.clone());
        } else {
            // Back-edge from cycle breaking: keep ordering influence symmetric across layers.
            preds
                .entry(edge.from.clone())
                .or_default()
                .push(edge.to.clone());
            succs
                .entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
        }
    }

    let build_positions = |layers: &[Vec<BeadKey>]| -> HashMap<BeadKey, usize> {
        let mut pos = HashMap::with_capacity(active.len());
        for col in layers {
            for (idx, key) in col.iter().enumerate() {
                pos.insert(key.clone(), idx);
            }
        }
        pos
    };

    for _sweep in 0..2 {
        // Forward sweep: order each layer by the mean index of predecessors in earlier layers.
        for l in 1..layers.len() {
            let positions = build_positions(&layers);
            let mut scored: Vec<(f32, usize, BeadKey)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, key)| {
                    let score = barycenter_score(
                        preds.get(key).map(Vec::as_slice).unwrap_or(&[]),
                        &positions,
                        cur_idx as f32,
                    );
                    (score, cur_idx, key.clone())
                })
                .collect();
            scored.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            layers[l] = scored.into_iter().map(|(_, _, k)| k).collect();
        }

        // Backward sweep: order each layer by the mean index of successors in later layers.
        for l in (0..layers.len() - 1).rev() {
            let positions = build_positions(&layers);
            let mut scored: Vec<(f32, usize, BeadKey)> = layers[l]
                .iter()
                .enumerate()
                .map(|(cur_idx, key)| {
                    let score = barycenter_score(
                        succs.get(key).map(Vec::as_slice).unwrap_or(&[]),
                        &positions,
                        cur_idx as f32,
                    );
                    (score, cur_idx, key.clone())
                })
                .collect();
            scored.sort_by(|a, b| {
                a.0.total_cmp(&b.0)
                    .then_with(|| a.1.cmp(&b.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            layers[l] = scored.into_iter().map(|(_, _, k)| k).collect();
        }
    }

    layers
}

fn barycenter_score(
    neighbors: &[BeadKey],
    positions: &HashMap<BeadKey, usize>,
    fallback: f32,
) -> f32 {
    if neighbors.is_empty() {
        return fallback;
    }
    let mut sum = 0.0f32;
    let mut count = 0usize;
    for n in neighbors {
        if let Some(&pos) = positions.get(n) {
            sum += pos as f32;
            count += 1;
        }
    }
    if count == 0 {
        fallback
    } else {
        sum / count as f32
    }
}

fn place_nodes(
    layers: &[Vec<BeadKey>],
    edges: Vec<LayoutEdge>,
    direction: LayoutDirection,
) -> DagLayout {
    let num_layers = layers.len();
    let max_in_layer = layers.iter().map(Vec::len).max().unwrap_or(0);
    if num_layers == 0 || max_in_layer == 0 {
        return DagLayout::default();
    }

    let mut nodes = Vec::with_capacity(layers.iter().map(Vec::len).sum());

    let (bounds_width, bounds_height) = match direction {
        LayoutDirection::LeftToRight => {
            let max_col_h =
                max_in_layer as f32 * NODE_H + (max_in_layer.saturating_sub(1)) as f32 * NODE_GAP;
            let total_w =
                num_layers as f32 * NODE_W + (num_layers.saturating_sub(1)) as f32 * LAYER_GAP;

            for (layer_idx, col) in layers.iter().enumerate() {
                let col_h =
                    col.len() as f32 * NODE_H + (col.len().saturating_sub(1)) as f32 * NODE_GAP;
                let start_y = CANVAS_PAD + (max_col_h - col_h) * 0.5;
                let x = CANVAS_PAD + layer_idx as f32 * (NODE_W + LAYER_GAP);

                for (order_idx, key) in col.iter().enumerate() {
                    let y = start_y + order_idx as f32 * (NODE_H + NODE_GAP);
                    nodes.push(LayoutNode {
                        key: key.clone(),
                        layer: layer_idx,
                        order: order_idx,
                        x,
                        y,
                        width: NODE_W,
                        height: NODE_H,
                    });
                }
            }

            (total_w + CANVAS_PAD * 2.0, max_col_h + CANVAS_PAD * 2.0)
        }
        LayoutDirection::TopToBottom => {
            let max_row_w =
                max_in_layer as f32 * NODE_W + (max_in_layer.saturating_sub(1)) as f32 * NODE_GAP;
            let total_h =
                num_layers as f32 * NODE_H + (num_layers.saturating_sub(1)) as f32 * LAYER_GAP;

            for (layer_idx, row) in layers.iter().enumerate() {
                let row_w =
                    row.len() as f32 * NODE_W + (row.len().saturating_sub(1)) as f32 * NODE_GAP;
                let start_x = CANVAS_PAD + (max_row_w - row_w) * 0.5;
                let y = CANVAS_PAD + layer_idx as f32 * (NODE_H + LAYER_GAP);

                for (order_idx, key) in row.iter().enumerate() {
                    let x = start_x + order_idx as f32 * (NODE_W + NODE_GAP);
                    nodes.push(LayoutNode {
                        key: key.clone(),
                        layer: layer_idx,
                        order: order_idx,
                        x,
                        y,
                        width: NODE_W,
                        height: NODE_H,
                    });
                }
            }

            (max_row_w + CANVAS_PAD * 2.0, total_h + CANVAS_PAD * 2.0)
        }
    };

    DagLayout {
        nodes,
        edges,
        bounds_width,
        bounds_height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beads::types::{Bead, RawDep};

    fn k(project: &str, id: &str) -> BeadKey {
        BeadKey::new(project, id)
    }

    fn bead(id: &str, status: &str) -> Bead {
        Bead {
            id: id.to_owned(),
            title: id.to_owned(),
            status: status.to_owned(),
            updated_at: "2026-01-01T00:00:00Z".to_owned(),
            ..Default::default()
        }
    }

    fn dep_blocks(blocker_id: &str) -> RawDep {
        RawDep {
            issue_id: None,
            depends_on_id: blocker_id.to_owned(),
            dep_type: "blocks".to_owned(),
            title: None,
            status: None,
            priority: None,
        }
    }

    fn build_index(entries: Vec<(&str, Bead)>) -> GraphIndex {
        let mut map = HashMap::new();
        for (project, b) in entries {
            map.insert(BeadKey::new(project, &b.id), b);
        }
        GraphIndex::build(map, HashMap::new())
    }

    fn node_by_id<'a>(layout: &'a DagLayout, id: &str) -> &'a LayoutNode {
        layout
            .nodes
            .iter()
            .find(|n| n.key.id == id)
            .unwrap_or_else(|| panic!("missing node {id}"))
    }

    #[test]
    fn diamond_dag_layers_deterministically_lr_and_tb() {
        let a = bead("A", "open");
        let mut b = bead("B", "open");
        b.dependencies.push(dep_blocks("A"));
        let mut c = bead("C", "open");
        c.dependencies.push(dep_blocks("A"));
        let mut d = bead("D", "open");
        d.dependencies.push(dep_blocks("B"));
        d.dependencies.push(dep_blocks("C"));

        let index = build_index(vec![("p", a), ("p", b), ("p", c), ("p", d)]);
        let visible = vec![k("p", "A"), k("p", "B"), k("p", "C"), k("p", "D")];

        let lr = compute_dag_layout(
            &index,
            &visible,
            &GraphScope::All,
            LayoutDirection::LeftToRight,
        );
        assert_eq!(lr.nodes.len(), 4);
        assert_eq!(lr.edges.len(), 4);
        assert_eq!(node_by_id(&lr, "A").layer, 0);
        assert_eq!(node_by_id(&lr, "B").layer, 1);
        assert_eq!(node_by_id(&lr, "C").layer, 1);
        assert_eq!(node_by_id(&lr, "D").layer, 2);

        // LR coordinates advance left-to-right across layers.
        assert!(node_by_id(&lr, "A").x < node_by_id(&lr, "B").x);
        assert!(node_by_id(&lr, "B").x < node_by_id(&lr, "D").x);
        assert_eq!(node_by_id(&lr, "B").x, node_by_id(&lr, "C").x);
        assert_ne!(node_by_id(&lr, "B").y, node_by_id(&lr, "C").y);
        assert!(lr.bounds_width > NODE_W * 3.0);
        assert!(lr.bounds_height > NODE_H * 2.0);

        // Repeat call produces identical result.
        let lr_again = compute_dag_layout(
            &index,
            &visible,
            &GraphScope::All,
            LayoutDirection::LeftToRight,
        );
        assert_eq!(lr, lr_again);

        // TB coordinates advance top-to-bottom across layers.
        let tb = compute_dag_layout(
            &index,
            &visible,
            &GraphScope::All,
            LayoutDirection::TopToBottom,
        );
        assert!(node_by_id(&tb, "A").y < node_by_id(&tb, "B").y);
        assert!(node_by_id(&tb, "B").y < node_by_id(&tb, "D").y);
        assert_eq!(node_by_id(&tb, "B").y, node_by_id(&tb, "C").y);
        assert_ne!(node_by_id(&tb, "B").x, node_by_id(&tb, "C").x);
    }

    #[test]
    fn cycle_safe_layout_handles_three_node_cycle_without_panic() {
        let mut a = bead("A", "open");
        a.dependencies.push(dep_blocks("C"));
        let mut b = bead("B", "open");
        b.dependencies.push(dep_blocks("A"));
        let mut c = bead("C", "open");
        c.dependencies.push(dep_blocks("B"));

        let index = build_index(vec![("p", a), ("p", b), ("p", c)]);
        let visible = vec![k("p", "A"), k("p", "B"), k("p", "C")];

        let layout = compute_dag_layout(
            &index,
            &visible,
            &GraphScope::All,
            LayoutDirection::LeftToRight,
        );
        assert_eq!(layout.nodes.len(), 3);
        assert_eq!(layout.edges.len(), 3);
        assert!(layout.bounds_width.is_finite() && layout.bounds_width > 0.0);
        assert!(layout.bounds_height.is_finite() && layout.bounds_height > 0.0);
        assert_eq!(node_by_id(&layout, "A").layer, 0);
        assert_eq!(node_by_id(&layout, "B").layer, 1);
        assert_eq!(node_by_id(&layout, "C").layer, 2);
    }

    #[test]
    fn disconnected_components_open_only_and_selected_subgraph() {
        // Component 1: epic -> child (closed) and child -> task (open)
        let mut epic = bead("E1", "open");
        epic.issue_type = Some("epic".to_owned());
        let mut c1 = bead("C1", "closed");
        c1.parent = Some("E1".to_owned());
        let mut t1 = bead("T1", "open");
        t1.dependencies.push(dep_blocks("C1"));

        // Component 2 (cross-project edge X1 -> Y1)
        let x1 = bead("X1", "open");
        let mut y1 = bead("Y1", "open");
        y1.dependencies.push(dep_blocks("X1"));

        let index = build_index(vec![
            ("p1", epic),
            ("p1", c1),
            ("p1", t1),
            ("p1", x1),
            ("p2", y1),
        ]);
        let all_visible = vec![
            k("p1", "E1"),
            k("p1", "C1"),
            k("p1", "T1"),
            k("p1", "X1"),
            k("p2", "Y1"),
        ];

        // SelectedSubgraph(E1) pulls in C1 (parent-child) and T1 (blocks), excluding X1 & Y1.
        let sub = compute_dag_layout(
            &index,
            &all_visible,
            &GraphScope::SelectedSubgraph(k("p1", "E1")),
            LayoutDirection::LeftToRight,
        );
        let sub_ids: BTreeSet<&str> = sub.nodes.iter().map(|n| n.key.id.as_str()).collect();
        assert_eq!(sub_ids, BTreeSet::from(["E1", "C1", "T1"]));
        assert!(sub.edges.iter().all(|e| !e.is_cross_project));

        // SelectedSubgraph(Y1) pulls in cross-project X1 and marks edge cross-project.
        let sub_cross = compute_dag_layout(
            &index,
            &all_visible,
            &GraphScope::SelectedSubgraph(k("p2", "Y1")),
            LayoutDirection::LeftToRight,
        );
        let cross_ids: BTreeSet<&str> = sub_cross.nodes.iter().map(|n| n.key.id.as_str()).collect();
        assert_eq!(cross_ids, BTreeSet::from(["X1", "Y1"]));
        assert_eq!(sub_cross.edges.len(), 1);
        assert!(sub_cross.edges[0].is_cross_project);

        // OpenOnly drops C1 and any edge incident to it.
        let open = compute_dag_layout(
            &index,
            &all_visible,
            &GraphScope::OpenOnly,
            LayoutDirection::LeftToRight,
        );
        let open_ids: BTreeSet<&str> = open.nodes.iter().map(|n| n.key.id.as_str()).collect();
        assert_eq!(open_ids, BTreeSet::from(["E1", "T1", "X1", "Y1"]));
        assert!(
            open.edges
                .iter()
                .all(|e| e.from.id != "C1" && e.to.id != "C1")
        );
    }

    #[test]
    fn would_create_cycle_detects_self_direct_and_transitive_cycles() {
        let a = bead("A", "open");
        let mut b = bead("B", "open");
        b.dependencies.push(dep_blocks("A"));
        let mut c = bead("C", "open");
        c.dependencies.push(dep_blocks("B"));
        let d = bead("D", "open");

        let index = build_index(vec![("p", a), ("p", b), ("p", c), ("p", d)]);

        // Self-loop.
        assert!(would_create_cycle(&index, &k("p", "A"), &k("p", "A")));
        // Direct cycle: B already depends on A, so B -> A would cycle.
        assert!(would_create_cycle(&index, &k("p", "B"), &k("p", "A")));
        // Transitive cycle: A -> B -> C exists, so C -> A would cycle.
        assert!(would_create_cycle(&index, &k("p", "C"), &k("p", "A")));
        // Valid forward / new edges.
        assert!(!would_create_cycle(&index, &k("p", "A"), &k("p", "C")));
        assert!(!would_create_cycle(&index, &k("p", "C"), &k("p", "D")));
        assert!(!would_create_cycle(&index, &k("p", "D"), &k("p", "A")));
    }

    #[test]
    fn highlight_sets_separate_upstream_blockers_and_downstream_dependents() {
        let root = bead("R", "open");
        let mut mid = bead("M", "open");
        mid.dependencies.push(dep_blocks("R"));
        let mut focus = bead("F", "open");
        focus.dependencies.push(dep_blocks("M"));
        let mut d1 = bead("D1", "open");
        d1.dependencies.push(dep_blocks("F"));
        let mut d2 = bead("D2", "open");
        d2.dependencies.push(dep_blocks("D1"));
        let unrelated = bead("U", "open");

        let index = build_index(vec![
            ("p", root),
            ("p", mid),
            ("p", focus),
            ("p", d1),
            ("p", d2),
            ("p", unrelated),
        ]);

        let (upstream, downstream) = highlight_sets(&index, &k("p", "F"));
        assert_eq!(upstream, HashSet::from([k("p", "R"), k("p", "M")]));
        assert_eq!(downstream, HashSet::from([k("p", "D1"), k("p", "D2")]));
        assert!(!upstream.contains(&k("p", "F")));
        assert!(!downstream.contains(&k("p", "F")));
        assert!(!upstream.contains(&k("p", "U")));
        assert!(!downstream.contains(&k("p", "U")));
    }
}
