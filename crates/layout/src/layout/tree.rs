use taffy::{
    AvailableSpace, Cache, CacheTree, DetailedGridInfo, DetailedLayoutInfo, Dimension, Display,
    FlexDirection, FlexWrap, Layout, LayoutContainingBlock, LayoutFlexboxContainer,
    LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree, MaybeResolve, NodeId,
    Overflow, RequestedAxis, RoundTree, RunMode, Size, SizingMode, Style, TraversePartialTree,
    TraverseTree,
};

#[derive(Copy, Clone)]
pub(super) enum Content {
    Text(usize),
    Image(Size<f32>),
    Other,
}

struct Node {
    style: Style,
    ratio_in_flex: Option<Box<RatioInFlex>>,
    definite: Size<bool>,
    content: Content,
    children: Vec<NodeId>,
    cache: Cache,
    unrounded: Layout,
    rounded: Layout,
    hoisted: Vec<NodeId>,
    detailed: DetailedLayoutInfo,
}

struct RatioInFlex {
    container: NodeId,
    ratio: f32,
    main_is_width: bool,
    style_without_ratio: Option<Style>,
}

impl RatioInFlex {
    fn new(container: NodeId, container_style: &Style, style: &Style) -> Option<Self> {
        let ratio = style.aspect_ratio.filter(|ratio| *ratio > 0.0)?;
        if container_style.display != Display::Flex || style.position.is_out_of_flow() {
            return None;
        }
        let main_is_width = is_row(container_style.flex_direction);
        let sized = !style.size.width.is_auto() || !style.size.height.is_auto();
        Some(Self {
            container,
            ratio,
            main_is_width,
            style_without_ratio: sized.then(|| Style {
                aspect_ratio: None,
                ..style.clone()
            }),
        })
    }

    fn cross(&self, main: f32) -> f32 {
        if self.main_is_width {
            main / self.ratio
        } else {
            main * self.ratio
        }
    }

    fn main(&self, cross: f32) -> f32 {
        if self.main_is_width {
            cross * self.ratio
        } else {
            cross / self.ratio
        }
    }
}

fn by_axis<T>(size: Size<T>, main_is_width: bool) -> (T, T) {
    if main_is_width {
        (size.width, size.height)
    } else {
        (size.height, size.width)
    }
}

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
        let ratio_in_flex = parent.and_then(|container| {
            RatioInFlex::new(container, &self.node(container).style, &style).map(Box::new)
        });
        self.nodes.push(Node {
            style,
            ratio_in_flex,
            definite: Size {
                width: false,
                height: false,
            },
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

    fn compute_box(&mut self, id: NodeId, mut inputs: LayoutInput) -> LayoutOutput {
        let node = self.node(id);
        let in_one_line = !node.children.is_empty()
            && node.style.display == Display::Flex
            && node.style.flex_wrap == FlexWrap::NoWrap;
        if in_one_line && is_row(node.style.flex_direction) {
            if let Some(width) = self.fit_content_width(id, inputs) {
                inputs.known_dimensions.width = Some(width);
                inputs.known_dimensions_are_definite.width = true;
            }
        } else if in_one_line && inputs.known_dimensions.height.is_none() {
            inputs.available_space.height = AvailableSpace::MaxContent;
        }
        taffy::compute_cached_layout(self, id, inputs, |tree, id, inputs| {
            tree.node_mut(id).definite = definite_sides(&tree.node(id).style, inputs);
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

    fn fit_content_width(&mut self, id: NodeId, inputs: LayoutInput) -> Option<f32> {
        let style = &self.node(id).style;
        let space = inputs.available_space.width.into_option()?;
        let set = inputs.sizing_mode == SizingMode::InherentSize
            && (is_set(style.size.width, inputs.parent_size.width)
                || style.aspect_ratio.is_some()
                    && is_set(style.size.height, inputs.parent_size.height));
        if inputs.known_dimensions.width.is_some() || set {
            return None;
        }
        let mut width = |space: AvailableSpace| {
            let mut inputs = inputs;
            inputs.run_mode = RunMode::ComputeSize;
            inputs.axis = RequestedAxis::Horizontal;
            inputs.available_space.width = space;
            self.compute_box(id, inputs).size.width
        };
        let most = width(AvailableSpace::MaxContent);
        Some(if most <= space {
            most
        } else {
            most.min(width(AvailableSpace::MinContent).max(space))
        })
    }

    fn size_by_ratio(&mut self, id: NodeId, inputs: LayoutInput) -> Option<LayoutOutput> {
        let node = self.node(id);
        let item = node.ratio_in_flex.as_deref()?;
        let (known_main, known_cross) = by_axis(inputs.known_dimensions, item.main_is_width);
        let (available_main, _) = by_axis(inputs.available_space, item.main_is_width);
        let asks_for_width = match inputs.axis {
            RequestedAxis::Horizontal => true,
            RequestedAxis::Vertical => false,
            RequestedAxis::Both => return None,
        };
        let asks_for_main = asks_for_width == item.main_is_width;
        let size = match (known_main, known_cross) {
            (Some(main), None) if !asks_for_main => item.cross(main),
            (None, Some(cross)) if asks_for_main && self.cross_is_definite(node, item, inputs) => {
                item.main(cross)
            }
            _ => return None,
        };
        let (_, min_cross) = by_axis(node.style.min_size, item.main_is_width);
        let content = if node.style.overflow.x == Overflow::Hidden
            || !asks_for_main && !min_cross.is_auto()
            || asks_for_main && available_main != AvailableSpace::MinContent
            || matches!(node.content, Content::Image(_))
        {
            0.0
        } else if asks_for_width {
            let mut inputs = inputs;
            inputs.available_space.width = AvailableSpace::MinContent;
            self.compute_box(id, inputs).size.width
        } else {
            self.compute_box(id, inputs).size.height
        };
        let size = size.max(content);
        Some(LayoutOutput::from_outer_size(Size {
            width: if asks_for_width { size } else { 0.0 },
            height: if asks_for_width { 0.0 } else { size },
        }))
    }

    fn cross_is_definite(&self, node: &Node, item: &RatioInFlex, inputs: LayoutInput) -> bool {
        let container = self.node(item.container);
        let (_, container_cross) = by_axis(inputs.parent_size, item.main_is_width);
        let (_, container_definite) = by_axis(container.definite, item.main_is_width);
        let (_, cross) = by_axis(node.style.size, item.main_is_width);
        let set = is_set(cross, container_cross);
        set || container.style.flex_wrap == FlexWrap::NoWrap && container_definite
    }
}

fn is_row(direction: FlexDirection) -> bool {
    matches!(direction, FlexDirection::Row | FlexDirection::RowReverse)
}

fn is_set(size: Dimension, parent: Option<f32>) -> bool {
    size.maybe_resolve(parent, |_, _| 0.0).is_some()
}

fn definite_sides(style: &Style, inputs: LayoutInput) -> Size<bool> {
    let side = |known: Option<f32>, definite: bool, size: Dimension, parent: Option<f32>| {
        if known.is_some() {
            definite
        } else {
            inputs.sizing_mode == SizingMode::InherentSize && is_set(size, parent)
        }
    };
    Size {
        width: side(
            inputs.known_dimensions.width,
            inputs.known_dimensions_are_definite.width,
            style.size.width,
            inputs.parent_size.width,
        ),
        height: side(
            inputs.known_dimensions.height,
            inputs.known_dimensions_are_definite.height,
            style.size.height,
            inputs.parent_size.height,
        ),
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
        match inputs.run_mode {
            RunMode::PerformHiddenLayout => taffy::compute_hidden_layout(self, id),
            RunMode::PerformLayout => self.compute_box(id, inputs),
            RunMode::ComputeSize => self
                .size_by_ratio(id, inputs)
                .unwrap_or_else(|| self.compute_box(id, inputs)),
        }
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
        let node = self.node(id);
        node.ratio_in_flex
            .as_deref()
            .and_then(|item| item.style_without_ratio.as_ref())
            .unwrap_or(&node.style)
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
