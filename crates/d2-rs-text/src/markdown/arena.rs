// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 ast/ast.go BaseNode child and sibling mutation methods.
use serde::{Deserialize, Serialize, Serializer};
use std::{ops::Deref, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(pub usize);

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct NodeLinks {
    pub parent: Option<NodeId>,
    pub previous: Option<NodeId>,
    pub next: Option<NodeId>,
}

#[derive(Clone, Debug)]
enum LinkStorage {
    Local(NodeLinks),
    Shared {
        other: NodeId,
        links: Arc<NodeLinks>,
    },
}

impl LinkStorage {
    fn links(&self) -> &NodeLinks {
        match self {
            Self::Local(links) => links,
            Self::Shared { links, .. } => links,
        }
    }
}

impl Serialize for LinkStorage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.links().serialize(serializer)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Node<T> {
    pub data: T,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<isize>,
    #[serde(flatten)]
    links: LinkStorage,
    pub first: Option<NodeId>,
    pub last: Option<NodeId>,
    pub child_count: isize,
}

impl<T> Deref for Node<T> {
    type Target = NodeLinks;

    fn deref(&self) -> &NodeLinks {
        self.links.links()
    }
}

/// Stable identities survive detachment and movement between parents.
/// Payloads contain node-specific state; delimiter links are distinct from
/// these AST links. Attribute and owner-document APIs remain separate work.
#[derive(Clone, Debug)]
pub struct Arena<T> {
    nodes: Vec<Node<T>>,
}

impl<T> Default for Arena<T> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

impl<T> Arena<T> {
    pub fn insert(&mut self, data: T) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node {
            data,
            position: None,
            first: None,
            last: None,
            child_count: 0,
            links: LinkStorage::Local(NodeLinks::default()),
        });
        id
    }
    pub fn nodes(&self) -> &[Node<T>] {
        &self.nodes
    }
    pub fn node(&self, id: NodeId) -> &Node<T> {
        &self.nodes[id.0]
    }
    pub fn node_mut(&mut self, id: NodeId) -> &mut Node<T> {
        &mut self.nodes[id.0]
    }
    fn update_links(&mut self, id: NodeId, update: impl FnOnce(&mut NodeLinks)) {
        let other = match &mut self.nodes[id.0].links {
            LinkStorage::Local(links) => return update(links),
            LinkStorage::Shared { other, .. } => *other,
        };
        let [node, peer] = self.nodes.get_disjoint_mut([id.0, other.0]).unwrap();
        // Release the peer's reference while editing. Copy-on-write is needed
        // only if another arena owns a snapshot of these links.
        peer.links = LinkStorage::Local(NodeLinks::default());
        let LinkStorage::Shared { links, .. } = &mut node.links else {
            unreachable!()
        };
        update(Arc::make_mut(links));
        peer.links = LinkStorage::Shared {
            other: id,
            links: Arc::clone(links),
        };
    }
    pub fn ensure_isolated(&mut self, child: NodeId) {
        if let Some(parent) = self.node(child).parent {
            self.remove_child(parent, child);
        }
    }
    pub fn remove_child(&mut self, parent: NodeId, child: NodeId) {
        let links = *self.node(child).links.links();
        if links.parent != Some(parent) {
            return;
        }
        self.node_mut(parent).child_count -= 1;
        if let Some(previous) = links.previous {
            self.update_links(previous, |previous| previous.next = links.next);
        } else {
            self.node_mut(parent).first = links.next;
        }
        if let Some(next) = links.next {
            self.update_links(next, |next| next.previous = links.previous);
        } else {
            self.node_mut(parent).last = links.previous;
        }
        self.update_links(child, |links| *links = NodeLinks::default());
    }
    pub fn remove_children(&mut self, parent: NodeId) {
        let mut child = self.nodes[parent.0].first;
        while let Some(id) = child {
            child = self.node(id).next;
            self.update_links(id, |links| *links = NodeLinks::default());
        }
        let node = self.node_mut(parent);
        node.first = None;
        node.last = None;
        node.child_count = 0;
    }
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        self.ensure_isolated(child);
        let previous = self.node(parent).last;
        if let Some(last) = previous {
            self.update_links(last, |links| links.next = Some(child));
        } else {
            self.node_mut(parent).first = Some(child);
        }
        self.update_links(child, |links| {
            links.parent = Some(parent);
            links.previous = previous;
        });
        let parent = self.node_mut(parent);
        parent.last = Some(child);
        parent.child_count += 1;
    }
    pub fn insert_before(&mut self, parent: NodeId, target: Option<NodeId>, child: NodeId) {
        let Some(target) = target else {
            self.append_child(parent, child);
            return;
        };
        self.ensure_isolated(child);
        let target_links = *self.node(target).links.links();
        if target_links.parent != Some(parent) {
            return;
        }
        if let Some(previous) = target_links.previous {
            self.update_links(previous, |links| links.next = Some(child));
        } else {
            self.node_mut(parent).first = Some(child);
        }
        self.update_links(child, |links| {
            *links = NodeLinks {
                parent: Some(parent),
                previous: target_links.previous,
                next: Some(target),
            };
        });
        self.update_links(target, |links| links.previous = Some(child));
        self.node_mut(parent).child_count += 1;
    }
    pub fn insert_after(&mut self, parent: NodeId, target: NodeId, child: NodeId) {
        self.insert_before(parent, self.node(target).next, child);
    }
    pub fn replace_child(&mut self, parent: NodeId, target: NodeId, child: NodeId) {
        self.insert_before(parent, Some(target), child);
        self.remove_child(parent, target);
    }

    // A delimiter and its embedded text have distinct identities and share links.
    pub(super) fn replace_child_in_place(&mut self, parent: NodeId, target: NodeId, child: NodeId) {
        let links = Arc::new(*self.node(target).links.links());
        if let Some(previous) = links.previous {
            self.update_links(previous, |links| links.next = Some(child));
        } else {
            self.node_mut(parent).first = Some(child);
        }
        if let Some(next) = links.next {
            self.update_links(next, |links| links.previous = Some(child));
        } else {
            self.node_mut(parent).last = Some(child);
        }
        self.node_mut(target).links = LinkStorage::Shared {
            other: child,
            links: Arc::clone(&links),
        };
        self.node_mut(child).links = LinkStorage::Shared {
            other: target,
            links,
        };
    }
}
