// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The plan of a search, and a plan that grows while it runs.
//!
//! An `optimize:` node is a search and not an enumeration (SRD-86
//! A12). Its plan is one [`NodeKind::Search`] node, which says what is
//! searched (the phase, the method, the objective, the axes, the
//! budget) and lists no coordinate: the coordinates are chosen as the
//! search runs. Each coordinate the search evaluates then gets nodes of
//! its own under that node, a scope named by the coordinate and the
//! phase under it, as an iteration of a comprehension has. So nothing
//! the plan holds is a coordinate the search may never reach, and no
//! two evaluations share a node.
//!
//! Two readers need what follows from that:
//!
//! - What the plan will run, by phase name, before anything has run
//!   ([`SceneTree::planned_phase_names`]): a search's phase is among
//!   them though the plan holds no phase node for it yet.
//! - A copy of the tree made when the plan was laid, such as a
//!   display's, which does not hold the nodes added since. The
//!   [`lineage`](SceneTree::lineage) of a node is what such a copy
//!   needs to [`graft`](SceneTree::graft) the node in where it belongs.

use super::{NodeKind, SceneNode, SceneNodeId, SceneTree};

impl SceneTree {
    /// Record the phase each evaluation of the search at `id` runs.
    pub fn set_searched_phase(&mut self, id: SceneNodeId, phase: String) {
        if let Some(node) = self.nodes.get_mut(id) {
            node.searched_phase = Some(phase);
        }
    }

    /// The name of each phase the plan will run, in plan order: a
    /// phase node's own, and for a search the phase it evaluates.
    ///
    /// A search is named once, however many of its coordinates have
    /// been evaluated: the phase nodes under a search are its
    /// evaluations, and are not named again.
    pub fn planned_phase_names(&self) -> Vec<&str> {
        self.dfs()
            .filter_map(|node| match node.kind {
                NodeKind::Search => node.searched_phase.as_deref(),
                NodeKind::Phase if !self.is_under_search(node.id) => Some(node.name.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Whether a search node is among the ancestors of `id`.
    fn is_under_search(&self, id: SceneNodeId) -> bool {
        let mut cursor = self.nodes.get(id).and_then(|node| node.parent);
        while let Some(parent) = cursor {
            let Some(node) = self.nodes.get(parent) else {
                return false;
            };
            if node.kind == NodeKind::Search {
                return true;
            }
            cursor = node.parent;
        }
        false
    }

    /// The node at `id` and its ancestors below the root, outermost
    /// first. Each is a copy that names no children: what another copy
    /// of the tree needs to place the node, and no more.
    ///
    /// Empty where `id` is the root or names no node.
    pub fn lineage(&self, id: SceneNodeId) -> Vec<SceneNode> {
        let mut chain = Vec::new();
        let mut cursor = Some(id);
        while let Some(at) = cursor {
            let Some(node) = self.nodes.get(at) else {
                return Vec::new();
            };
            if node.kind == NodeKind::Root {
                break;
            }
            let mut copy = node.clone();
            copy.children.clear();
            chain.push(copy);
            cursor = node.parent;
        }
        chain.reverse();
        chain
    }

    /// Place the last node of `lineage` in this tree, under the
    /// ancestors the lineage names, and return its id here.
    ///
    /// Each node of the lineage is found under its parent by kind and
    /// name, as [`Self::push`] finds one, and is made where it is not
    /// there: pending, with the lineage's description of it. A node
    /// this tree already holds is left as it is, so the lifecycle this
    /// tree has recorded for it stands. The ids of this tree are its
    /// own and need not be the lineage's.
    ///
    /// `None` for an empty lineage.
    pub fn graft(&mut self, lineage: &[SceneNode]) -> Option<SceneNodeId> {
        let mut parent = self.root();
        for node in lineage {
            let held = self.nodes[parent].children.iter().copied().find(|&child| {
                self.nodes[child].kind == node.kind && self.nodes[child].name == node.name
            });
            parent = match held {
                Some(id) => id,
                None => {
                    let id = self.push(parent, node.kind, node.name.clone(), node.labels.clone());
                    let made = &mut self.nodes[id];
                    made.op_names = node.op_names.clone();
                    made.own_names = node.own_names.clone();
                    made.yaml_path = node.yaml_path.clone();
                    made.searched_phase = node.searched_phase.clone();
                    made.active = node.active;
                    id
                }
            };
        }
        (!lineage.is_empty()).then_some(parent)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NodeKind, PhaseStatus, SceneTree};

    /// A plan with a plain phase and a search over the phase `probe`.
    fn plan() -> (SceneTree, usize) {
        let mut tree = SceneTree::new();
        tree.push(tree.root(), NodeKind::Phase, "setup", "");
        let search = tree.push(tree.root(), NodeKind::Search, "search · sweep", "");
        tree.set_searched_phase(search, "probe".to_string());
        (tree, search)
    }

    #[test]
    fn a_search_is_a_header_and_not_a_phase() {
        let (tree, search) = plan();
        assert!(NodeKind::Search.is_header());
        assert!(NodeKind::Scope.is_header());
        assert!(!NodeKind::Phase.is_header());
        assert!(!NodeKind::Root.is_header());
        // The plan holds no phase for the search: no coordinate is
        // known before it runs.
        assert_eq!(tree.total_phases(), 1);
        assert_eq!(tree.nodes[search].seq, None);
    }

    #[test]
    fn the_plan_names_a_searchs_phase_once() {
        let (mut tree, search) = plan();
        assert_eq!(tree.planned_phase_names(), ["setup", "probe"]);

        // Two coordinates evaluated: each has a scope and a phase of
        // its own, and the search's phase is still named once.
        for coordinate in ["x=1", "x=2"] {
            let evaluation = tree.push(search, NodeKind::Scope, coordinate, "");
            tree.push(evaluation, NodeKind::Phase, "probe", coordinate);
        }
        assert_eq!(tree.total_phases(), 3);
        assert_eq!(tree.planned_phase_names(), ["setup", "probe"]);
    }

    #[test]
    fn a_node_added_after_a_copy_was_made_is_grafted_where_it_belongs() {
        let (mut tree, search) = plan();
        let mut copy = tree.clone();

        // The copy diverges: it holds a node of its own, so its ids
        // are no longer the tree's.
        copy.push(copy.root(), NodeKind::Phase, "its_own", "");

        let evaluation = tree.push(search, NodeKind::Scope, "x=1", "");
        let phase = tree.push(evaluation, NodeKind::Phase, "probe", "x=1");
        tree.set_phase_op_names(phase, vec!["one".to_string()]);
        tree.set_phase_running_at(phase, 1);

        let lineage = tree.lineage(phase);
        let names: Vec<&str> = lineage.iter().map(|node| node.name.as_str()).collect();
        assert_eq!(names, ["search · sweep", "x=1", "probe"]);
        assert!(lineage.iter().all(|node| node.children.is_empty()));

        let grafted = copy.graft(&lineage).expect("the phase's id in the copy");
        assert_ne!(grafted, phase, "the copy's ids are its own");
        let node = &copy.nodes[grafted];
        assert_eq!((node.kind, node.name.as_str()), (NodeKind::Phase, "probe"));
        assert_eq!(node.labels, "x=1");
        assert_eq!(node.op_names, ["one"]);
        // Made pending: the copy's lifecycle is its own to record.
        assert_eq!(node.status, PhaseStatus::Pending);
        // Under the scope, under the search the copy already held.
        let scope = node.parent.expect("the evaluation's scope");
        assert_eq!(copy.nodes[scope].name, "x=1");
        assert_eq!(copy.nodes[scope].parent, Some(search));

        // Grafted again, it is the same node.
        assert_eq!(copy.graft(&lineage), Some(grafted));
        assert_eq!(copy.total_phases(), 3);
    }

    #[test]
    fn the_root_and_an_unknown_node_have_no_lineage() {
        let (mut tree, _) = plan();
        assert!(tree.lineage(tree.root()).is_empty());
        assert!(tree.lineage(999).is_empty());
        assert_eq!(tree.graft(&[]), None);
    }
}
