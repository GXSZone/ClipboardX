//! Deterministic non-empty keyboard focus stack for the floating window shell.
//!
//! Guarantees that keyboard focus never becomes empty or dangles when transient overlays
//! (context menus, modal editors, settings panels) open and close, and prevents duplicate
//! focus entries from trapping repeated `Esc` presses on the same layer.

use cbx_domain::FilterTab;

/// Logical keyboard focus targets inside the floating ClipboardX workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FocusTarget {
    SearchInput,
    #[default]
    ClipList,
    PreviewPane,
    SettingsPanel,
    VaultUnlockInput,
    VaultList,
    ModalEditor,
    ContextPopover,
}

impl FocusTarget {
    /// Complete set of focus targets for exhaustive testing.
    pub const ALL: &'static [Self] = &[
        Self::SearchInput,
        Self::ClipList,
        Self::PreviewPane,
        Self::SettingsPanel,
        Self::VaultUnlockInput,
        Self::VaultList,
        Self::ModalEditor,
        Self::ContextPopover,
    ];
}

/// Deterministic action resolved when the user presses `Esc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscResolution {
    /// Clears the non-empty search query and returns keyboard focus to the panel root.
    ClearSearch,
    /// Pops the top transient focus layer and restores focus to the underlying target.
    RestoredFocus(FocusTarget),
    /// Dismisses or collapses the floating panel into standby.
    DismissPanel,
}

/// Non-empty, duplicate-free keyboard focus stack anchored by a workspace root target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusStack {
    stack: Vec<FocusTarget>,
}

impl Default for FocusStack {
    fn default() -> Self {
        Self::new(FocusTarget::ClipList)
    }
}

impl FocusStack {
    /// Creates a focus stack anchored at `root`.
    pub fn new(root: FocusTarget) -> Self {
        Self { stack: vec![root] }
    }

    /// Resolves the initial root focus target for opening the workspace on `tab`.
    pub const fn root_for_tab(tab: FilterTab, vault_unlocked: bool) -> FocusTarget {
        if matches!(tab, FilterTab::Accounts) && !vault_unlocked {
            FocusTarget::VaultUnlockInput
        } else {
            FocusTarget::ClipList
        }
    }

    /// Returns the active top-of-stack focus target.
    pub fn current(&self) -> FocusTarget {
        self.stack.last().copied().unwrap_or(FocusTarget::ClipList)
    }

    /// Returns the bottom root focus target.
    pub fn root(&self) -> FocusTarget {
        self.stack.first().copied().unwrap_or(FocusTarget::ClipList)
    }

    /// Returns the current stack depth (always `>= 1`).
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Borrows the ordered focus stack slice from bottom root to active top.
    pub fn as_slice(&self) -> &[FocusTarget] {
        &self.stack
    }

    /// Pushes `target` onto the top of the stack, removing any earlier occurrence first so
    /// duplicate pushes never trap repeated `Esc` presses on the same target.
    pub fn push(&mut self, target: FocusTarget) {
        self.stack.retain(|&existing| existing != target);
        self.stack.push(target);
    }

    /// Removes `target` anywhere in the stack, backfilling `ClipList` if the last element
    /// was removed, and returns the resulting active focus target.
    pub fn remove(&mut self, target: FocusTarget) -> FocusTarget {
        self.stack.retain(|&existing| existing != target);
        if self.stack.is_empty() {
            self.stack.push(FocusTarget::ClipList);
        }
        self.current()
    }

    /// Replaces the bottom root focus target while preserving any distinct upper transient layers.
    pub fn replace_root(&mut self, root: FocusTarget) {
        if self.stack.is_empty() {
            self.stack.push(root);
            return;
        }
        self.stack[0] = root;
        let mut idx = 1;
        while idx < self.stack.len() {
            if self.stack[idx] == root {
                self.stack.remove(idx);
            } else {
                idx += 1;
            }
        }
    }

    /// Resets the entire stack to a single workspace root appropriate for `(tab, vault_unlocked)`.
    pub fn reset_for_panel_open(&mut self, tab: FilterTab, vault_unlocked: bool) -> FocusTarget {
        let root = Self::root_for_tab(tab, vault_unlocked);
        self.stack.clear();
        self.stack.push(root);
        root
    }

    /// Resolves an `Esc` key press against the current focus stack and search query state.
    pub fn handle_escape(&mut self, has_search_query: bool) -> EscResolution {
        if self.stack.len() > 1 {
            if self.current() == FocusTarget::SearchInput && has_search_query {
                self.stack.pop();
                return EscResolution::ClearSearch;
            }
            self.stack.pop();
            return EscResolution::RestoredFocus(self.current());
        }
        if matches!(
            self.current(),
            FocusTarget::ClipList | FocusTarget::SearchInput
        ) && has_search_query
        {
            EscResolution::ClearSearch
        } else {
            EscResolution::DismissPanel
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_stack_starts_at_clip_list_root_and_never_empties() {
        let mut stack = FocusStack::default();
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.current(), FocusTarget::ClipList);
        assert_eq!(stack.as_slice(), &[FocusTarget::ClipList]);

        assert_eq!(stack.remove(FocusTarget::ClipList), FocusTarget::ClipList);
        assert_eq!(stack.depth(), 1);
        assert_eq!(stack.current(), FocusTarget::ClipList);
    }

    #[test]
    fn duplicate_push_deduplicates_in_place_so_escape_never_stalls() {
        let mut stack = FocusStack::new(FocusTarget::ClipList);
        stack.push(FocusTarget::SearchInput);
        stack.push(FocusTarget::ModalEditor);
        stack.push(FocusTarget::ContextPopover);
        // Pushing an already-present layer moves it to top instead of duplicating it.
        stack.push(FocusTarget::ModalEditor);

        assert_eq!(
            stack.as_slice(),
            &[
                FocusTarget::ClipList,
                FocusTarget::SearchInput,
                FocusTarget::ContextPopover,
                FocusTarget::ModalEditor,
            ]
        );
        assert_eq!(
            stack.handle_escape(false),
            EscResolution::RestoredFocus(FocusTarget::ContextPopover)
        );
        assert_eq!(
            stack.handle_escape(false),
            EscResolution::RestoredFocus(FocusTarget::SearchInput)
        );
        assert_eq!(stack.handle_escape(true), EscResolution::ClearSearch);
        assert_eq!(stack.current(), FocusTarget::ClipList);
        assert_eq!(stack.handle_escape(false), EscResolution::DismissPanel);
    }

    #[test]
    fn panel_open_and_replace_root_honor_locked_accounts_tab_without_duplicates() {
        let mut stack = FocusStack::default();
        assert_eq!(
            stack.reset_for_panel_open(FilterTab::Accounts, false),
            FocusTarget::VaultUnlockInput
        );
        assert_eq!(stack.as_slice(), &[FocusTarget::VaultUnlockInput]);
        assert_eq!(stack.handle_escape(true), EscResolution::DismissPanel);

        assert_eq!(
            stack.reset_for_panel_open(FilterTab::Accounts, true),
            FocusTarget::ClipList
        );
        stack.push(FocusTarget::VaultUnlockInput);
        stack.push(FocusTarget::ModalEditor);
        stack.replace_root(FocusTarget::VaultUnlockInput);
        assert_eq!(
            stack.as_slice(),
            &[FocusTarget::VaultUnlockInput, FocusTarget::ModalEditor]
        );
    }
}
