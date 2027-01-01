use taffy::{
    AvailableSpace, Cache, CacheTree, DetailedGridInfo, DetailedLayoutInfo, Display, Layout,
    LayoutContainingBlock, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, NodeId, RoundTree, RunMode, Size, Style, TraversePartialTree, TraverseTree,
};

#[derive(Copy, Clone)]
pub(super) enum Content {
    /// The text node with this index among the shaped texts.
    Text(usize),
    Image(Size<f32>),
    /// No size of its own: a container, a shape, an empty node.
    Other,
}

struct Node {
    style: Style,
    content: Content,
    children: Vec<NodeId>,
    cache: Cache,
    unrounded: Layout,
    rounded: Layout,
    hoisted: Vec<NodeId>,
    detailed: DetailedLayoutInfo,
}

/// The boxes of one layout, numbered in the order they are added. `measure` sizes a content
/// box by what it holds.
pub(super) struct Tree<M> {
    nodes: Vec<Node>,
    measure: M,
}

impl<M> Tree<M> {
    pub(super) const fn new(measure: M) -> Self {
        Self {
            nodes: Vec::new(),
            measure,
        }
    }

    pub(super) fn add(&mut self, parent: Option<NodeId>, style: Style, content: Content) -> NodeId {
        let id = NodeId::from(self.nodes.len());
        self.nodes.push(Node {
            style,
            content,
            children: Vec::new(),
            cache: Cache::new(),
            unrounded: Layout::new(),
            rounded: Layout::new(),
            hoisted: Vec::new(),
            detailed: DetailedLayoutInfo::None,
        });
        if let Some(parent) = parent {
            self.node_mut(parent).children.push(id);
        }
        id
    }

    pub(super) fn rounded(&self, index: usize) -> &Layout {
        &self.nodes[index].rounded
    }

    pub(super) fn unrounded(&self, index: usize) -> &Layout {
        &self.nodes[index].unrounded
    }

    fn node(&self, id: NodeId) -> &Node {
        &self.nodes[usize::from(id)]
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[usize::from(id)]
    }
}

impl<M> Tree<M>
where
    M: Fn(Content, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
{
    pub(super) fn lay_out(&mut self, root: NodeId, space: Size<f32>) {
        taffy::compute_root_layout(self, root, space.map(AvailableSpace::Definite));
        taffy::round_layout(self, root);
    }
}

impl<M> TraversePartialTree for Tree<M> {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    fn child_ids(&self, id: NodeId) -> Self::ChildIter<'_> {
        self.node(id).children.iter().copied()
    }

    fn child_count(&self, id: NodeId) -> usize {
        self.node(id).children.len()
    }

    fn get_child_id(&self, id: NodeId, index: usize) -> NodeId {
        self.node(id).children[index]
    }
}

impl<M> TraverseTree for Tree<M> {}

impl<M> LayoutPartialTree for Tree<M>
where
    M: Fn(Content, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
{
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.node_mut(id).unrounded = *layout;
    }

    fn compute_child_layout(&mut self, id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return taffy::compute_hidden_layout(self, id);
        }
        taffy::compute_cached_layout(self, id, inputs, |tree, id, inputs| {
            let node = tree.node(id);
            let mut output = if node.children.is_empty() {
                taffy::compute_leaf_layout(
                    inputs,
                    &node.style,
                    |_, _| 0.0,
                    |known, available| (tree.measure)(node.content, known, available),
                )
            } else if node.style.display == Display::Grid {
                taffy::compute_grid_layout(tree, id, inputs)
            } else {
                taffy::compute_flexbox_layout(tree, id, inputs)
            };
            if inputs.run_mode == RunMode::PerformLayout {
                taffy::compute_oof_layout(tree, id, &mut output);
            }
            output
        })
    }
}

impl<M> LayoutContainingBlock for Tree<M>
where
    M: Fn(Content, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
{
    type OofItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_oof_item_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn clear_hoisted_children(&mut self, id: NodeId) {
        self.node_mut(id).hoisted.clear();
    }

    fn add_hoisted_children(&mut self, id: NodeId, hoisted: &[NodeId]) {
        self.node_mut(id).hoisted.extend_from_slice(hoisted);
    }

    fn get_detailed_layout_info(&self, id: NodeId) -> &DetailedLayoutInfo {
        &self.node(id).detailed
    }
}

impl<M> CacheTree for Tree<M> {
    fn cache_get(&mut self, id: NodeId, inputs: &LayoutInput) -> Option<LayoutOutput> {
        self.node_mut(id).cache.get(inputs)
    }

    fn cache_store(&mut self, id: NodeId, inputs: &LayoutInput, output: LayoutOutput) {
        self.node_mut(id).cache.store(inputs, output);
    }

    fn cache_clear(&mut self, id: NodeId) {
        self.node_mut(id).cache.clear();
    }
}

impl<M> LayoutFlexboxContainer for Tree<M>
where
    M: Fn(Content, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
{
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }
}

impl<M> LayoutGridContainer for Tree<M>
where
    M: Fn(Content, Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
{
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        &self.node(id).style
    }

    fn set_detailed_grid_info(&mut self, id: NodeId, info: DetailedGridInfo) {
        self.node_mut(id).detailed = DetailedLayoutInfo::Grid(Box::new(info));
    }
}

impl<M> RoundTree for Tree<M> {
    fn get_unrounded_layout(&self, id: NodeId) -> Layout {
        self.node(id).unrounded
    }

    fn set_final_layout(&mut self, id: NodeId, layout: &Layout) {
        self.node_mut(id).rounded = *layout;
    }

    fn is_out_of_flow(&self, id: NodeId) -> bool {
        self.node(id).style.position.is_out_of_flow()
    }

    fn hoisted_child_count(&self, id: NodeId) -> usize {
        self.node(id).hoisted.len()
    }

    fn get_hoisted_child_id(&self, id: NodeId, index: usize) -> NodeId {
        self.node(id).hoisted[index]
    }
}
