//! The SSE `atlas` event: what changed between two snapshots. Cards and
//! links come by id, added or changed whole, and removed by id; the other
//! parts come whole when any of them changed.

use serde::Serialize;

use super::model::{Atlas, Directory, Drift, Group, History, Link, Live, Node};

#[derive(Debug, Serialize)]
pub struct Delta<'a> {
    generated_at: i64,
    nodes: Vec<&'a Node>,
    links: Vec<&'a Link>,
    removed_nodes: Vec<&'a str>,
    removed_links: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rest: Option<Rest<'a>>,
}

/// Everything but cards and links, as in the snapshot.
#[derive(Debug, Serialize)]
struct Rest<'a> {
    convergence: u32,
    live: &'a [Live],
    groups: &'a [Group],
    drift: &'a [Drift],
    directory: &'a Directory,
    history: &'a [History],
}

impl Delta<'_> {
    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
            && self.links.is_empty()
            && self.removed_nodes.is_empty()
            && self.removed_links.is_empty()
            && self.rest.is_none()
    }
}

/// What `next` changes from `previous`.
#[must_use]
pub fn between<'a>(previous: &'a Atlas, next: &'a Atlas) -> Delta<'a> {
    let nodes = next
        .nodes()
        .iter()
        .filter(|node| !previous.nodes().contains(node))
        .collect();
    let removed_nodes = previous
        .nodes()
        .iter()
        .filter(|old| !next.nodes().iter().any(|node| node.id() == old.id()))
        .map(Node::id)
        .collect();
    let links = next
        .links()
        .iter()
        .filter(|link| !previous.links().contains(link))
        .collect();
    let removed_links = previous
        .links()
        .iter()
        .filter(|old| !next.links().iter().any(|link| link.id() == old.id()))
        .map(Link::id)
        .collect();
    let rest = (!previous.same_rest(next)).then(|| Rest {
        convergence: next.convergence(),
        live: next.live(),
        groups: next.groups(),
        drift: next.drift(),
        directory: next.directory(),
        history: next.history(),
    });
    Delta {
        generated_at: next.generated_at(),
        nodes,
        links,
        removed_nodes,
        removed_links,
        rest,
    }
}
