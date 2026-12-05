//! Explicit keyboard focus stack whose base layer is permanently `FocusLayer::PanelHost`.

/// Ordered keyboard focus layers inside the floating shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusLayer {
    /// Permanent bottom layer handling list navigation, Enter paste, and shortcuts.
    PanelHost,
    /// Search box input layer.
    SearchInput,
    /// Inline alias/text editor or confirmation modal input.
    InlineEditor,
    /// Context menu, group picker, or popover overlay.
    OverlayMenu,
    /// Account vault master-password unlock prompt.
    VaultUnlock,
    /// Settings hotkey recording capture layer.
    SettingsHotkeyCapture,
}

/// Result of pressing `Escape` against the current focus stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EscapeOutcome {
    /// Popped a transient focus layer and returned focus to the layer beneath it.
    PoppedLayer {
        popped: FocusLayer,
        new_top: FocusLayer,
    },
    /// Already at the root `PanelHost` layer; caller should hide or collapse the panel.
    CollapsePanel,
}

/// Non-empty keyboard focus stack guaranteeing `PanelHost` is always at index 0.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusStack {
    layers: Vec<FocusLayer>,
}

impl Default for FocusStack {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusStack {
    pub fn new() -> Self {
        Self {
            layers: vec![FocusLayer::PanelHost],
        }
    }

    /// Returns the single authoritative layer that currently owns keyboard focus.
    pub fn top(&self) -> FocusLayer {
        self.layers.last().copied().unwrap_or(FocusLayer::PanelHost)
    }

    pub fn depth(&self) -> usize {
        self.layers.len()
    }

    pub fn contains(&self, layer: FocusLayer) -> bool {
        self.layers.contains(&layer)
    }

    /// Pushes `layer` onto the stack (deduplicating if already present by promoting it to top).
    pub fn push(&mut self, layer: FocusLayer) -> FocusLayer {
        if layer == FocusLayer::PanelHost {
            return self.top();
        }
        self.layers.retain(|&l| l != layer);
        self.layers.push(layer);
        self.top()
    }

    /// Removes a specific non-root layer wherever it sits in the stack.
    pub fn remove(&mut self, layer: FocusLayer) -> FocusLayer {
        if layer != FocusLayer::PanelHost {
            self.layers.retain(|&l| l != layer);
        }
        if self.layers.is_empty() {
            self.layers.push(FocusLayer::PanelHost);
        }
        self.top()
    }

    /// Pops the top non-root layer; returns `None` if already at `PanelHost`.
    pub fn pop(&mut self) -> Option<FocusLayer> {
        if self.layers.len() <= 1 {
            return None;
        }
        self.layers.pop()
    }

    /// Resets the stack strictly to `[PanelHost]` (called whenever the panel hides or collapses).
    pub fn reset_to_root(&mut self) -> FocusLayer {
        self.layers.truncate(1);
        if self.layers.is_empty() {
            self.layers.push(FocusLayer::PanelHost);
        } else {
            self.layers[0] = FocusLayer::PanelHost;
        }
        FocusLayer::PanelHost
    }

    /// Drops transient search focus when the user clicks blank chrome or a list item.
    pub fn on_click_non_input_area(&mut self) -> FocusLayer {
        self.remove(FocusLayer::SearchInput)
    }

    /// Unwinds the topmost layer on `Escape`, or instructs the shell to collapse at root.
    pub fn on_escape(&mut self) -> EscapeOutcome {
        if let Some(popped) = self.pop() {
            EscapeOutcome::PoppedLayer {
                popped,
                new_top: self.top(),
            }
        } else {
            EscapeOutcome::CollapsePanel
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_base_is_always_panel_host_and_escape_unwinds_deterministically() {
        let mut stack = FocusStack::new();
        assert_eq!(stack.top(), FocusLayer::PanelHost);
        assert_eq!(stack.on_escape(), EscapeOutcome::CollapsePanel);

        stack.push(FocusLayer::SearchInput);
        stack.push(FocusLayer::OverlayMenu);
        assert_eq!(stack.top(), FocusLayer::OverlayMenu);

        assert_eq!(
            stack.on_escape(),
            EscapeOutcome::PoppedLayer {
                popped: FocusLayer::OverlayMenu,
                new_top: FocusLayer::SearchInput,
            }
        );
        assert_eq!(
            stack.on_escape(),
            EscapeOutcome::PoppedLayer {
                popped: FocusLayer::SearchInput,
                new_top: FocusLayer::PanelHost,
            }
        );
        assert_eq!(stack.on_escape(), EscapeOutcome::CollapsePanel);
    }

    #[test]
    fn clicking_blank_area_drops_search_focus_and_reset_clears_all_transient_layers() {
        let mut stack = FocusStack::new();
        stack.push(FocusLayer::SearchInput);
        assert_eq!(stack.on_click_non_input_area(), FocusLayer::PanelHost);
        assert!(!stack.contains(FocusLayer::SearchInput));

        stack.push(FocusLayer::SearchInput);
        stack.push(FocusLayer::InlineEditor);
        assert_eq!(stack.reset_to_root(), FocusLayer::PanelHost);
        assert_eq!(stack.depth(), 1);
    }
}
