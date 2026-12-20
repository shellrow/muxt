//! Dock tree traversal, split resizing, and tab lookup.
use gpui::SharedString;
use guic::prelude::{DockAxis, DockLayout, DockNode, DockTabSelection, DockTabs};

pub(super) fn resize_layout_at_path(layout: &mut DockLayout, path: &[bool], ratio: u16) -> bool {
    fn resize(node: &mut DockNode, path: &[bool], ratio: u16) -> bool {
        let DockNode::Split {
            ratio: current,
            first,
            second,
            ..
        } = node
        else {
            return false;
        };
        if path.is_empty() {
            *current = ratio.clamp(10, 990);
            return true;
        }
        if path[0] {
            resize(second, &path[1..], ratio)
        } else {
            resize(first, &path[1..], ratio)
        }
    }

    let mut root = layout.root().clone();
    if !resize(&mut root, path, ratio) {
        return false;
    }
    let focused = layout.focused_stack_id().cloned();
    *layout = DockLayout::new(root);
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(layout.root(), &stack_id)
    {
        let _ = layout.select_tab(&stack_id, &tab_id);
    }
    true
}

fn node_contains_stack(node: &DockNode, stack_id: &str) -> bool {
    match node {
        DockNode::Split { first, second, .. } => {
            node_contains_stack(first, stack_id) || node_contains_stack(second, stack_id)
        }
        DockNode::Tabs(tabs) => tabs.id().as_ref() == stack_id,
    }
}

pub(super) fn edge_stack_id(node: &DockNode, trailing: bool) -> SharedString {
    match node {
        DockNode::Split { first, second, .. } => {
            edge_stack_id(if trailing { second } else { first }, trailing)
        }
        DockNode::Tabs(tabs) => tabs.id().clone(),
    }
}

pub(super) fn directional_stack_neighbor(
    node: &DockNode,
    stack_id: &str,
    target_axis: DockAxis,
    toward_second: bool,
) -> Option<SharedString> {
    let DockNode::Split {
        axis,
        first,
        second,
        ..
    } = node
    else {
        return None;
    };
    if node_contains_stack(first, stack_id) {
        directional_stack_neighbor(first, stack_id, target_axis, toward_second).or_else(|| {
            (*axis == target_axis && toward_second).then(|| edge_stack_id(second, false))
        })
    } else if node_contains_stack(second, stack_id) {
        directional_stack_neighbor(second, stack_id, target_axis, toward_second).or_else(|| {
            (*axis == target_axis && !toward_second).then(|| edge_stack_id(first, true))
        })
    } else {
        None
    }
}

pub(super) fn nearest_split_for_stack(
    node: &DockNode,
    stack_id: &str,
    target_axis: DockAxis,
    path: Vec<bool>,
) -> Option<(Vec<bool>, u16)> {
    let DockNode::Split {
        axis,
        ratio,
        first,
        second,
        ..
    } = node
    else {
        return None;
    };
    let (child, second_child) = if node_contains_stack(first, stack_id) {
        (first.as_ref(), false)
    } else if node_contains_stack(second, stack_id) {
        (second.as_ref(), true)
    } else {
        return None;
    };
    let mut child_path = path.clone();
    child_path.push(second_child);
    nearest_split_for_stack(child, stack_id, target_axis, child_path)
        .or_else(|| (*axis == target_axis).then_some((path, *ratio)))
}

pub(super) fn balance_layout_splits(layout: &mut DockLayout) -> bool {
    fn balance(node: DockNode, changed: &mut bool) -> DockNode {
        match node {
            DockNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                *changed |= ratio != 500;
                DockNode::Split {
                    id,
                    axis,
                    ratio: 500,
                    first: Box::new(balance(*first, changed)),
                    second: Box::new(balance(*second, changed)),
                }
            }
            tabs @ DockNode::Tabs(_) => tabs,
        }
    }

    let mut changed = false;
    let focused = layout.focused_stack_id().cloned();
    let mut balanced = DockLayout::new(balance(layout.root().clone(), &mut changed));
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(balanced.root(), &stack_id)
    {
        let _ = balanced.select_tab(&stack_id, &tab_id);
    }
    if changed {
        *layout = balanced;
    }
    changed
}

pub(super) fn normalize_legacy_split_ratios(layout: DockLayout) -> DockLayout {
    fn normalize(node: DockNode) -> DockNode {
        match node {
            DockNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => DockNode::Split {
                axis,
                ratio: if id.is_empty() && matches!(ratio, 320 | 680) {
                    500
                } else {
                    ratio
                },
                id,
                first: Box::new(normalize(*first)),
                second: Box::new(normalize(*second)),
            },
            tabs @ DockNode::Tabs(_) => tabs,
        }
    }

    let focused = layout.focused_stack_id().cloned();
    let mut normalized = DockLayout::new(normalize(layout.root().clone()));
    if let Some(stack_id) = focused
        && let Some(tab_id) = active_tab_id(normalized.root(), &stack_id)
    {
        let _ = normalized.select_tab(&stack_id, &tab_id);
    }
    normalized
}

pub(super) fn stack_contains_tab(node: &DockNode, stack_id: &str, tab_id: &str) -> bool {
    match node {
        DockNode::Split { first, second, .. } => {
            stack_contains_tab(first, stack_id, tab_id)
                || stack_contains_tab(second, stack_id, tab_id)
        }
        DockNode::Tabs(tabs) => {
            tabs.id().as_ref() == stack_id
                && tabs.tabs().iter().any(|tab| tab.id().as_ref() == tab_id)
        }
    }
}

pub(super) fn active_tab_id(node: &DockNode, stack_id: &str) -> Option<SharedString> {
    match node {
        DockNode::Split { first, second, .. } => {
            active_tab_id(first, stack_id).or_else(|| active_tab_id(second, stack_id))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => {
            tabs.active().map(|tab| tab.id().clone())
        }
        DockNode::Tabs(_) => None,
    }
}

pub(super) fn find_tab_stack(node: &DockNode, tab_id: &str) -> Option<SharedString> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_tab_stack(first, tab_id).or_else(|| find_tab_stack(second, tab_id))
        }
        DockNode::Tabs(tabs) if tabs.tabs().iter().any(|tab| tab.id().as_ref() == tab_id) => {
            Some(tabs.id().clone())
        }
        DockNode::Tabs(_) => None,
    }
}

pub(super) fn find_stack_tab_indices(
    node: &DockNode,
    stack_id: &str,
    first_tab: &str,
    second_tab: &str,
) -> Option<(usize, usize)> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_stack_tab_indices(first, stack_id, first_tab, second_tab)
                .or_else(|| find_stack_tab_indices(second, stack_id, first_tab, second_tab))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => {
            let first = tabs
                .tabs()
                .iter()
                .position(|tab| tab.id().as_ref() == first_tab)?;
            let second = tabs
                .tabs()
                .iter()
                .position(|tab| tab.id().as_ref() == second_tab)?;
            Some((first, second))
        }
        DockNode::Tabs(_) => None,
    }
}

pub(super) fn find_stack<'a>(node: &'a DockNode, stack_id: &str) -> Option<&'a DockTabs> {
    match node {
        DockNode::Split { first, second, .. } => {
            find_stack(first, stack_id).or_else(|| find_stack(second, stack_id))
        }
        DockNode::Tabs(tabs) if tabs.id().as_ref() == stack_id => Some(tabs),
        DockNode::Tabs(_) => None,
    }
}

pub(super) fn other_unpinned_tab_selections(
    tabs: &DockTabs,
    active_pane_id: &str,
) -> Vec<DockTabSelection> {
    tabs.tabs()
        .iter()
        .filter(|tab| tab.id().as_ref() != active_pane_id && !tab.is_pinned())
        .map(|tab| DockTabSelection::new(tabs.id().clone(), tab.id().clone()))
        .collect()
}

pub(super) fn unpinned_tab_selections_right(
    tabs: &DockTabs,
    active_pane_id: &str,
) -> Vec<DockTabSelection> {
    let active_index = tabs
        .tabs()
        .iter()
        .position(|tab| tab.id().as_ref() == active_pane_id)
        .unwrap_or(tabs.tabs().len());
    tabs.tabs()
        .iter()
        .skip(active_index.saturating_add(1))
        .filter(|tab| !tab.is_pinned())
        .map(|tab| DockTabSelection::new(tabs.id().clone(), tab.id().clone()))
        .collect()
}
