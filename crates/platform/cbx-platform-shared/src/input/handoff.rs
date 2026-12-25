//! Ordered keystroke hand-off from a low-level keyboard hook to a panel that is about to own
//! native text input (OS focus plus an attached IME).
//!
//! The hook thread holds every key from the first one that needs the system input method until
//! the panel is ready, then re-injects the held keys in their original order. Keys typed while
//! the re-injected batch is still travelling through the input queue are held too, so the panel
//! receives one gap-free, in-order stream. The gate is pure; the platform layer owns the hook,
//! the injection and the readiness signal.

/// A key event held by the gate, exactly as the hook observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldKey {
    pub vk: u32,
    pub scan: u32,
    pub extended: bool,
    pub key_up: bool,
}

/// Open/conversion state of a system input method context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImeTextState {
    /// The input method is switched on.
    pub open: bool,
    /// The input method composes native text (Chinese, kana, hangul) rather than Latin letters.
    pub native: bool,
}

impl ImeTextState {
    /// Whether letters typed in this state are composed by the input method.
    pub const fn composes_letters(self) -> bool {
        self.open && self.native
    }
}

/// Whether a text key typed into the external app's context needs the system input method,
/// given its keyboard layout language and, when readable, its input method state. An unreadable
/// state on a CJK layout is treated as composing so letters are never typed past an IME.
pub const fn requires_native_text_input(cjk_layout: bool, ime: Option<ImeTextState>) -> bool {
    if !cjk_layout {
        return false;
    }
    match ime {
        Some(state) => state.composes_letters(),
        None => true,
    }
}

/// Whether the panel's own input context is ready to compose the held keys. `wanted` is the
/// external app's state captured when the hand-off began; `None` means any attached context.
pub const fn panel_text_input_ready(
    wanted: Option<ImeTextState>,
    panel: Option<ImeTextState>,
) -> bool {
    match (wanted, panel) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(want), Some(have)) => {
            want.open == have.open && (!want.open || want.native == have.native)
        }
    }
}

/// Upper bound of held keys; beyond it further keys are passed through untouched.
pub const HANDOFF_QUEUE_CAP: usize = 256;

/// Observable gate phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffPhase {
    /// Not interfering: keys follow their normal path.
    Open,
    /// Holding keys until the panel is ready.
    Holding,
    /// `pending` re-injected keys have not passed the hook yet.
    Draining { pending: usize },
}

/// What the hook does with a real (not re-injected) key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldVerdict {
    /// The key belongs to the normal path.
    Pass,
    /// The gate holds the key; the hook must swallow it.
    Hold,
}

/// Progress after one re-injected key passed the hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrainProgress {
    /// More re-injected keys are still in flight.
    InFlight,
    /// The batch arrived but keys typed meanwhile are held: re-inject them next.
    DrainAgain,
    /// Every held key has been delivered; the gate is open again.
    Settled,
    /// The gate was not draining; the key is not ours to count.
    Ignored,
}

/// Pure ordered hand-off gate.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeystrokeHandoffGate {
    phase: GateState,
    queue: Vec<HeldKey>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum GateState {
    #[default]
    Open,
    Holding,
    Draining(usize),
}

impl KeystrokeHandoffGate {
    pub const fn new() -> Self {
        Self {
            phase: GateState::Open,
            queue: Vec::new(),
        }
    }

    pub const fn phase(&self) -> HandoffPhase {
        match self.phase {
            GateState::Open => HandoffPhase::Open,
            GateState::Holding => HandoffPhase::Holding,
            GateState::Draining(pending) => HandoffPhase::Draining { pending },
        }
    }

    /// Whether the gate currently decides the fate of real keys.
    pub const fn is_engaged(&self) -> bool {
        !matches!(self.phase, GateState::Open)
    }

    /// Starts holding with `first`, the key that asked for native text input. A gate that is
    /// already engaged keeps its order and simply holds `first` behind the queued keys.
    pub fn begin(&mut self, first: HeldKey) {
        if matches!(self.phase, GateState::Open) {
            self.phase = GateState::Holding;
        }
        self.push(first);
    }

    /// Routes a real key observed by the hook.
    pub fn on_real_key(&mut self, key: HeldKey) -> HeldVerdict {
        if !self.is_engaged() || self.queue.len() >= HANDOFF_QUEUE_CAP {
            return HeldVerdict::Pass;
        }
        self.queue.push(key);
        HeldVerdict::Hold
    }

    /// Takes the batch to re-inject once the panel is ready. Returns `None` when not holding;
    /// an empty hold opens the gate.
    pub fn take_batch(&mut self) -> Option<Vec<HeldKey>> {
        if !matches!(self.phase, GateState::Holding) {
            return None;
        }
        if self.queue.is_empty() {
            self.phase = GateState::Open;
            return None;
        }
        let batch = std::mem::take(&mut self.queue);
        self.phase = GateState::Draining(batch.len());
        Some(batch)
    }

    /// Records that the injector delivered only `sent` of the last batch: the rest never enters
    /// the input queue and no longer needs to be waited for.
    pub fn on_batch_injected(&mut self, sent: usize) {
        if let GateState::Draining(pending) = self.phase {
            let pending = pending.min(sent);
            self.phase = if pending == 0 {
                if self.queue.is_empty() {
                    GateState::Open
                } else {
                    GateState::Holding
                }
            } else {
                GateState::Draining(pending)
            };
        }
    }

    /// Counts one re-injected key passing the hook.
    pub fn on_replayed_key(&mut self) -> DrainProgress {
        let GateState::Draining(pending) = self.phase else {
            return DrainProgress::Ignored;
        };
        let left = pending.saturating_sub(1);
        if left > 0 {
            self.phase = GateState::Draining(left);
            return DrainProgress::InFlight;
        }
        if self.queue.is_empty() {
            self.phase = GateState::Open;
            DrainProgress::Settled
        } else {
            self.phase = GateState::Holding;
            DrainProgress::DrainAgain
        }
    }

    /// Gives the held keys back in order (the panel could not take focus) and opens the gate.
    /// Keys already re-injected are not returned: they are on their way.
    pub fn abort(&mut self) -> Vec<HeldKey> {
        self.phase = GateState::Open;
        std::mem::take(&mut self.queue)
    }

    /// Drops everything and opens the gate (the session ended).
    pub fn reset(&mut self) {
        self.phase = GateState::Open;
        self.queue.clear();
    }

    fn push(&mut self, key: HeldKey) {
        if self.queue.len() < HANDOFF_QUEUE_CAP {
            self.queue.push(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn key(vk: u32, key_up: bool) -> HeldKey {
        HeldKey {
            vk,
            scan: vk,
            extended: false,
            key_up,
        }
    }

    #[test]
    fn holds_from_the_first_key_and_drains_in_order_until_settled() {
        let mut gate = KeystrokeHandoffGate::new();
        assert_eq!(gate.on_real_key(key(1, false)), HeldVerdict::Pass);
        gate.begin(key(0x4E, false));
        assert_eq!(gate.on_real_key(key(0x4E, true)), HeldVerdict::Hold);
        assert_eq!(gate.on_real_key(key(0x49, false)), HeldVerdict::Hold);
        let batch = gate.take_batch().unwrap_or_default();
        assert_eq!(
            batch,
            vec![key(0x4E, false), key(0x4E, true), key(0x49, false)]
        );
        assert_eq!(gate.phase(), HandoffPhase::Draining { pending: 3 });
        // A key typed while the batch is in flight is held behind it.
        assert_eq!(gate.on_real_key(key(0x49, true)), HeldVerdict::Hold);
        assert_eq!(gate.on_replayed_key(), DrainProgress::InFlight);
        assert_eq!(gate.on_replayed_key(), DrainProgress::InFlight);
        assert_eq!(gate.on_replayed_key(), DrainProgress::DrainAgain);
        assert_eq!(gate.take_batch(), Some(vec![key(0x49, true)]));
        assert_eq!(gate.on_replayed_key(), DrainProgress::Settled);
        assert_eq!(gate.phase(), HandoffPhase::Open);
        assert_eq!(gate.on_real_key(key(0x48, false)), HeldVerdict::Pass);
    }

    #[test]
    fn partial_injection_stops_waiting_for_keys_that_never_entered_the_queue() {
        let mut gate = KeystrokeHandoffGate::new();
        gate.begin(key(1, false));
        let _ = gate.on_real_key(key(2, false));
        let _ = gate.take_batch();
        gate.on_batch_injected(1);
        assert_eq!(gate.on_replayed_key(), DrainProgress::Settled);
        let mut empty = KeystrokeHandoffGate::new();
        empty.begin(key(1, false));
        let _ = empty.take_batch();
        empty.on_batch_injected(0);
        assert_eq!(empty.phase(), HandoffPhase::Open);
    }

    #[test]
    fn abort_returns_held_keys_and_reset_drops_them() {
        let mut gate = KeystrokeHandoffGate::new();
        gate.begin(key(1, false));
        let _ = gate.on_real_key(key(1, true));
        assert_eq!(gate.abort(), vec![key(1, false), key(1, true)]);
        assert!(!gate.is_engaged());
        gate.begin(key(2, false));
        gate.reset();
        assert_eq!(gate.take_batch(), None);
        assert_eq!(gate.on_replayed_key(), DrainProgress::Ignored);
    }

    #[test]
    fn queue_cap_passes_overflow_through() {
        let mut gate = KeystrokeHandoffGate::new();
        gate.begin(key(0, false));
        for vk in 1..HANDOFF_QUEUE_CAP as u32 {
            assert_eq!(gate.on_real_key(key(vk, false)), HeldVerdict::Hold);
        }
        assert_eq!(gate.on_real_key(key(999, false)), HeldVerdict::Pass);
    }

    #[test]
    fn native_text_input_and_readiness_rules() {
        let chinese = ImeTextState {
            open: true,
            native: true,
        };
        let english_sub_mode = ImeTextState {
            open: true,
            native: false,
        };
        let closed = ImeTextState {
            open: false,
            native: true,
        };
        assert!(requires_native_text_input(true, Some(chinese)));
        assert!(!requires_native_text_input(true, Some(english_sub_mode)));
        assert!(!requires_native_text_input(true, Some(closed)));
        assert!(requires_native_text_input(true, None));
        assert!(!requires_native_text_input(false, Some(chinese)));

        assert!(panel_text_input_ready(Some(chinese), Some(chinese)));
        assert!(!panel_text_input_ready(Some(chinese), Some(closed)));
        assert!(!panel_text_input_ready(Some(chinese), None));
        assert!(!panel_text_input_ready(
            Some(closed),
            Some(english_sub_mode)
        ));
        assert!(panel_text_input_ready(
            Some(closed),
            Some(ImeTextState {
                open: false,
                native: false
            })
        ));
        assert!(panel_text_input_ready(None, Some(english_sub_mode)));
    }
}
