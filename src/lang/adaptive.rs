//! Choosing how deep in a document to cut, per document.
//!
//! Three summarizers describe a document as a *containment tree* — Markdown's
//! headings, HTML's elements, CSS's rules — and each has to answer one question
//! before it can report anything: at what depth is the outline useful? A fixed
//! answer is wrong, and wrong in the same way every time: the top of the tree is
//! the file's wrapper, not its contents.
//!
//! * Markdown: 90.2% of real files have exactly one `#`, so "the top level" is a
//!   one-item summary naming the file. See [`crate::lang::markdown`].
//! * HTML: *every* document is `<html>` around `<head>` and `<body>`, so the top
//!   of the tree is one item on 100% of files and `head`+`body` — where `body`
//!   spans every line of content — one level down.
//! * CSS: a sheet is very often one `:root` block plus one `@media` wall, so the
//!   top level is two items and all of the rules live under one of them.
//!
//! ## The model
//!
//! Each candidate depth `L` keeps every node at level `<= L`, which partitions
//! the document into regions. Two numbers describe what a reader pays at that
//! depth:
//!
//! * **largest** — the biggest region. This is what the reader is committed to
//!   if they pick the worst item, so it is the cost of the summary's *failure*
//!   to be fine-grained enough.
//! * **items** — the summary's own length, which they must read before they can
//!   pick anything at all.
//!
//! The depth minimising `largest + ITEM_COST * items` wins: descending is worth
//! it while it is still shrinking regions faster than it grows the list. Ties go
//! to the shallower cut, since a deeper level never has fewer items.
//!
//! A region runs from its node's start to the **next kept node's** start, not to
//! its own end. That is what makes the model work on a tree whose items contain
//! each other: a parent's own span still covers its children at every depth, so
//! measuring it whole would leave `largest` unchanged no matter how far down the
//! cut went, and the model would never descend. The region a reader is committed
//! to, once the children are listed too, is the parent's own heading or opening
//! tag. This is the same rule by which [`crate::search`] attributes match counts
//! to items by position, once.
//!
//! ## What the unit is, and what is not load-bearing
//!
//! [`ITEM_COST`] is one line, and one is the honest unit: an item costs a line to
//! print and saves the reader a line of content they no longer have to read to
//! find what they want. Measured on 7,029 Markdown files, weights from 0.5 to 3
//! agree within a point on every reported statistic, so the unit is not
//! load-bearing — which is why it is a documented constant rather than a tuned
//! parameter.

use std::cmp::Ordering;

/// The cost of one summary item, in lines of document. See the module docs.
pub const ITEM_COST: f64 = 1.0;

/// A cut must offer a choice: fewer than this many items is not an outline.
///
/// Enforcing the floor here rather than after the fact matters. Without it the
/// cost model can prefer a one-item cut on a tie and the caller then has nothing
/// worth printing, even though descending one level would have produced a usable
/// outline.
pub const MIN_CUT_ITEMS: usize = 2;

/// One depth a document could be cut at, with the numbers that decide it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    /// The outline holds every node at `level <= cut.level`.
    pub level: u16,
    /// How many items that outline has.
    pub items: usize,
    /// Lines in the largest region it produces — the cost of picking the worst
    /// item.
    pub largest: usize,
}

impl Cut {
    /// Lines the reader is committed to if they take the bad branch, plus the
    /// lines the summary costs them to read first.
    pub fn cost(self) -> f64 {
        self.largest as f64 + ITEM_COST * self.items as f64
    }
}

/// A node as the cut model sees it: its level and its line extent.
#[derive(Debug, Clone, Copy)]
pub struct Node {
    pub level: u16,
    pub start: usize,
    pub end: usize,
}

impl Node {
    pub fn new(level: u16, start: usize, end: usize) -> Node {
        Node {
            level,
            start,
            end: end.max(start),
        }
    }
}

/// Every depth that could be chosen, shallowest first.
///
/// `nodes` is in document order, which is what makes "the next kept node" the
/// next element of the filtered list.
///
/// A kept node's **accounted region** runs from its own start to whichever comes
/// first: the start of the next kept node, or its own end. That is the region a
/// reader is committed to once the summary lists the nodes below it too — a
/// parent's own heading or opening tag, then the children take over. The clip at
/// the node's own end is what stops an item being charged for the trailing
/// braces and closing tags of whatever encloses it.
pub fn cuts(nodes: &[Node]) -> Vec<Cut> {
    let mut levels: Vec<u16> = nodes.iter().map(|n| n.level).collect();
    levels.sort_unstable();
    levels.dedup();

    levels
        .into_iter()
        .map(|level| {
            let kept: Vec<&Node> = nodes.iter().filter(|n| n.level <= level).collect();
            let largest = kept
                .iter()
                .enumerate()
                .map(|(i, n)| match kept.get(i + 1) {
                    // Lines from this node's start up to, not including, the
                    // next kept node's — or its own end, whichever comes first.
                    Some(next) => next.start.min(n.end + 1).saturating_sub(n.start).max(1),
                    // The last kept node runs to its own end, inclusively.
                    None => (n.end + 1).saturating_sub(n.start).max(1),
                })
                .max()
                .unwrap_or(0);
            Cut {
                level,
                items: kept.len(),
                largest,
            }
        })
        .collect()
}

/// Choose the outline depth. `None` only when there is nothing to report.
///
/// A cut with at least [`MIN_CUT_ITEMS`] items is strongly preferred — a
/// one-item outline cannot be navigated — and among those the cheapest wins. So
/// a document whose top level is a single wrapper descends instead of giving up:
/// HTML's top level *is* a single wrapper on every file, and a stylesheet is
/// often one `:root` block.
///
/// When *no* depth reaches the floor, the cut with the most items wins. That is
/// the honest answer rather than a failure: a document that really does have one
/// region — a stylesheet whose rules are all `.card`, an HTML fragment that is a
/// single `<section>` — is described correctly by one item naming that region and
/// spanning it. Handing it to the paragraph fallback instead would replace a
/// named region with a handful of unnamed fragments of the same bytes, which is
/// strictly less information. `None` is reserved for "there is no structure at
/// all here", which is the only case where the fallback is the better answer.
pub fn select_cut(nodes: &[Node]) -> Option<Cut> {

    select_from_cuts(&cuts(nodes))
}

/// Choose among cuts a caller has already computed.
///
/// The rule of [`select_cut`], split out so a summarizer that accumulates a
/// level's numbers in a forward pass — rather than materialising a node list and
/// calling [`cuts`] on it — is still selected among by exactly one implementation
/// of it. HTML is that caller: it keeps a histogram and a running maximum per
/// level and never holds a node list at all. Two copies of this rule would be two
/// things to keep in step, and the way they would drift is a silently different
/// cut on the same document.
///
/// `all` must be shallowest-first and cover every level, which is what [`cuts`]
/// returns and what an accumulator has to reproduce.
pub fn select_from_cuts(all: &[Cut]) -> Option<Cut> {
    if all.is_empty() {
        return None;
    }
    let cheap_then_shallow = |a: &Cut, b: &Cut| {
        a.cost()
            .partial_cmp(&b.cost())
            .unwrap_or(Ordering::Equal)
            .then(a.items.cmp(&b.items))
    };
    all.iter()
        .filter(|c| c.items >= MIN_CUT_ITEMS)
        .copied()
        .min_by(cheap_then_shallow)
        .or_else(|| all.iter().copied().max_by_key(|c| c.items))
}

/// Choose the outline depth subject to a two-sided item bound.
///
/// [`select_cut`] minimises cost with no ceiling, which is right for a prose
/// document: a 783-heading Markdown file legitimately wants a 172-item outline.
/// It is wrong for a document whose nodes are the whole file. A YAML `ci.yml` of
/// 157 lines has leaves three levels down, so the unconstrained cost model says
/// descend — and the result is **68 items, a summary longer than the file it
/// describes**. The floor matters for the opposite reason: a 30-line Kubernetes
/// manifest whose two documents wrap everything would otherwise be reported as
/// the two wrappers alone, with none of the `kind`/`metadata`/`spec` inside them.
///
/// So the bounds are a constraint on the search rather than terms in the cost.
/// Among the cuts inside `[min_items, max_items]` the cheapest wins. When none
/// fits, the deepest under `max_items` is taken, because a document that is
/// nothing but keys at one level has no shallower cut to offer and one item
/// naming the file is worse than its key list.
pub fn select_cut_bounded(
    nodes: &[Node],
    min_items: usize,
    max_items: usize,
) -> Option<Cut> {
    select_from_cuts_bounded(&cuts(nodes), min_items, max_items)
}

/// [`select_cut_bounded`] among cuts a caller has already computed.
///
/// Split out for the same reason [`select_from_cuts`] is: a summarizer that
/// accumulates its level numbers in a forward pass should be selected among by
/// one implementation of the rule, not a second copy of it.
pub fn select_from_cuts_bounded(
    all: &[Cut],
    min_items: usize,
    max_items: usize,
) -> Option<Cut> {
    if all.is_empty() {
        return None;
    }
    let ceiling = max_items.max(min_items);
    all.iter()
        .filter(|c| c.items >= min_items && c.items <= ceiling)
        .copied()
        .min_by(|a, b| a.cost().partial_cmp(&b.cost()).unwrap_or(Ordering::Equal))
        .or_else(|| {
            all.iter()
                .filter(|c| c.items <= ceiling)
                .max_by_key(|c| c.items)
                .copied()
        })
        .or_else(|| all.iter().copied().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_measure_regions_to_the_next_kept_node() {
        // A wrapper at line 1 holding two children at lines 5 and 9, ending at
        // line 12.
        let nodes = [
            Node::new(0, 1, 12),
            Node::new(1, 5, 5),
            Node::new(1, 9, 9),
        ];
        let cs = cuts(&nodes);
        assert_eq!(
            cs[0],
            Cut {
                level: 0,
                items: 1,
                largest: 12
            },
            "the lone wrapper accounts for its whole extent, both ends included"
        );
        assert_eq!(cs[1].level, 1);
        assert_eq!(cs[1].items, 3);
        assert_eq!(
            cs[1].largest, 4,
            "the wrapper accounts for lines 1-4; each child for its own line"
        );
    }

    #[test]
    fn a_parent_is_never_charged_for_what_its_children_cover() {
        // The property the model depends on: descending must never make the
        // worst region larger, or the cost model could rank a deep cut above the
        // shallow one it improves on.
        let nodes = [
            Node::new(0, 1, 40),
            Node::new(1, 2, 20),
            Node::new(1, 21, 39),
            Node::new(2, 22, 23),
        ];
        let cs = cuts(&nodes);
        for pair in cs.windows(2) {
            assert!(
                pair[1].largest <= pair[0].largest,
                "descending from level {} to {} grew the worst region: {:?}",
                pair[0].level,
                pair[1].level,
                cs
            );
        }
    }

    #[test]
    fn a_region_is_at_least_one_line() {
        // Two nodes starting on the same line: neither region may be zero, or a
        // dense document would look free to descend into.
        let nodes = [Node::new(0, 3, 10), Node::new(1, 3, 3)];
        let cs = cuts(&nodes);
        assert!(cs.iter().all(|c| c.largest >= 1), "{cs:?}");
    }

    #[test]
    fn nothing_to_report_is_none() {
        assert!(select_cut(&[]).is_none());
    }

    /// A document that genuinely has one region gets that region, not the
    /// paragraph fallback: one named item spanning the whole file is more
    /// information than several unnamed fragments of it.
    #[test]
    fn a_document_with_one_region_reports_it() {
        let cut = select_cut(&[Node::new(0, 1, 100)]).expect("one region is still an answer");
        assert_eq!(cut.level, 0);
        assert_eq!(cut.items, 1);
    }

    /// When no depth offers a choice, the deepest one still wins: a wrapper with
    /// two children is better described by the three than by itself alone.
    #[test]
    fn without_a_choice_the_most_items_wins() {
        let nodes = [Node::new(0, 1, 40), Node::new(1, 5, 20)];
        let cut = select_cut(&nodes).expect("there is structure here");
        assert_eq!(cut.items, 2);
    }

    /// The floor is a reason to descend, not a reason to give up: a document
    /// whose only shallow node is a wrapper gets the level below it.
    #[test]
    fn a_lone_wrapper_descends_rather_than_failing() {
        let nodes = [
            Node::new(0, 1, 60),
            Node::new(1, 2, 2),
            Node::new(1, 20, 20),
            Node::new(1, 40, 40),
        ];
        let cut = select_cut(&nodes).expect("descending offers a choice");
        assert_eq!(cut.level, 1);
        assert_eq!(cut.items, 4, "the wrapper is kept and its three children join it");
    }

    #[test]
    fn descending_pays_only_while_regions_shrink_faster_than_items_grow() {
        // Level 0: one node of 100 lines. Level 1: 50 nodes of 2 lines each.
        // 100 + 1 = 101 against 2 + 50 = 52, so it descends.
        let mut nodes = vec![Node::new(0, 1, 100)];
        for i in 0..50 {
            let start = 2 + i * 2;
            nodes.push(Node::new(1, start, start + 1));
        }
        let cut = select_cut(&nodes).unwrap();
        assert_eq!(cut.level, 1);

        // The mirror: 4 nodes of 25 lines each, against 40 of 1 line.
        // Level 0: largest 25, items 4 -> 29. Level 1: largest 1, items 40 -> 41.
        let mut flat = Vec::new();
        for i in 0..4 {
            let start = 1 + i * 25;
            flat.push(Node::new(0, start, start + 24));
        }
        for i in 0..40 {
            flat.push(Node::new(1, 1 + i, 1 + i));
        }
        let cut = select_cut(&flat).unwrap();
        assert_eq!(cut.level, 0, "40 items to save 24 lines is not worth it");
    }
}
