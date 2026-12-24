use std::io::Cursor;

use cbx_domain::SimulatedKey;
use cbx_platform_shared::PasteShortcut;

use super::*;

const TEST_CONN_ID: u64 = 0xFF00_0000_0000_0001;
const TEST_PING_ID: u64 = 0xFF00_0000_0000_0002;
const TEST_SEAT_ID: u64 = 0xFF00_0000_0000_0003;
const TEST_DEV_ID: u64 = 0xFF00_0000_0000_0004;
const TEST_KBD_ID: u64 = 0xFF00_0000_0000_0005;
const TEST_KBD_CAP_MASK: u64 = 0x0002;

struct MemoryDuplexStream {
    rx: Cursor<Vec<u8>>,
    tx: Vec<u8>,
    fail_once_on_write_call: Option<usize>,
    write_calls: usize,
    fail_once_on_flush_call: Option<usize>,
    flush_calls: usize,
    would_block_at_eof: bool,
    nonblocking: bool,
    block_after_first_byte_when_nonblocking: bool,
}

impl MemoryDuplexStream {
    fn new(server_script: Vec<u8>, fail_once_on_flush_call: Option<usize>) -> Self {
        Self {
            rx: Cursor::new(server_script),
            tx: Vec::new(),
            fail_once_on_write_call: None,
            write_calls: 0,
            fail_once_on_flush_call,
            flush_calls: 0,
            would_block_at_eof: false,
            nonblocking: false,
            block_after_first_byte_when_nonblocking: false,
        }
    }

    fn new_nonblocking_tail(server_script: Vec<u8>) -> Self {
        Self {
            would_block_at_eof: true,
            ..Self::new(server_script, None)
        }
    }
}

impl Read for MemoryDuplexStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.nonblocking && self.block_after_first_byte_when_nonblocking && buf.len() > 1 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "split frame requires blocking mode",
            ));
        }
        let n = self.rx.read(buf)?;
        if n == 0 && self.would_block_at_eof {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "no queued frames",
            ));
        }
        Ok(n)
    }
}

impl Write for MemoryDuplexStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_calls += 1;
        if self.fail_once_on_write_call == Some(self.write_calls) {
            self.fail_once_on_write_call = None;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected transient write error",
            ));
        }
        self.tx.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_calls += 1;
        if self.fail_once_on_flush_call == Some(self.flush_calls) {
            self.fail_once_on_flush_call = None;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "injected transient flush error",
            ));
        }
        Ok(())
    }
}

fn append_server_frame(out: &mut Vec<u8>, obj: u64, opcode: u32, payload: &[u8]) {
    if let Ok(raw) = encode_eis_frame(obj, opcode, payload) {
        out.extend_from_slice(&raw);
    }
}

fn push_u64_u32(out: &mut Vec<u8>, obj: u64, op: u32, a: u64, b: u32) {
    let mut p = EisPayloadBuilder::new();
    p.put_u64(a);
    p.put_u32(b);
    append_server_frame(out, obj, op, &p.finish());
}

fn build_standard_server_handshake_script() -> Vec<u8> {
    let mut script = Vec::new();
    append_server_frame(&mut script, EI_HANDSHAKE_ID, 0, &1u32.to_le_bytes());
    let mut b = EisPayloadBuilder::new();
    let _ = b.put_string("ei_keyboard");
    b.put_u32(1);
    append_server_frame(&mut script, EI_HANDSHAKE_ID, 1, &b.finish());
    let mut conn_b = EisPayloadBuilder::new();
    conn_b.put_u32(10);
    conn_b.put_u64(TEST_CONN_ID);
    append_server_frame(&mut script, EI_HANDSHAKE_ID, 2, &conn_b.finish());
    push_u64_u32(
        &mut script,
        TEST_CONN_ID,
        EI_CONNECTION_EVT_PING,
        TEST_PING_ID,
        1,
    );
    push_u64_u32(
        &mut script,
        TEST_CONN_ID,
        EI_CONNECTION_EVT_SEAT,
        TEST_SEAT_ID,
        1,
    );
    for (mask, name) in [(0x1u64, "ei_pointer"), (TEST_KBD_CAP_MASK, "ei_keyboard")] {
        let mut cb = EisPayloadBuilder::new();
        cb.put_u64(mask);
        let _ = cb.put_string(name);
        append_server_frame(
            &mut script,
            TEST_SEAT_ID,
            EI_SEAT_EVT_CAPABILITY,
            &cb.finish(),
        );
    }
    append_server_frame(&mut script, TEST_SEAT_ID, EI_SEAT_EVT_DONE, &[]);
    push_u64_u32(
        &mut script,
        TEST_SEAT_ID,
        EI_SEAT_EVT_DEVICE,
        TEST_DEV_ID,
        1,
    );
    let mut kb = EisPayloadBuilder::new();
    kb.put_u64(TEST_KBD_ID);
    let _ = kb.put_string("ei_keyboard");
    kb.put_u32(1);
    append_server_frame(
        &mut script,
        TEST_DEV_ID,
        EI_DEVICE_EVT_INTERFACE,
        &kb.finish(),
    );
    append_server_frame(&mut script, TEST_DEV_ID, EI_DEVICE_EVT_DONE, &[]);
    append_server_frame(
        &mut script,
        TEST_DEV_ID,
        EI_DEVICE_EVT_RESUMED,
        &42u32.to_le_bytes(),
    );
    script
}

fn decode_all_frames(raw: &[u8]) -> io::Result<Vec<EisFrame>> {
    let mut cur = Cursor::new(raw);
    let mut frames = Vec::new();
    while (cur.position() as usize) < raw.len() {
        frames.push(read_eis_frame(&mut cur)?);
    }
    Ok(frames)
}

#[test]
fn eis_handshake_pingpong_seat_bind_and_ctrl_shift_v_paste_roundtrip() -> io::Result<()> {
    let duplex = MemoryDuplexStream::new(build_standard_server_handshake_script(), None);
    let mut session = EisKeyboardSession::connect_and_bind(duplex)?;
    assert_eq!(session.seat_id(), TEST_SEAT_ID);
    assert_eq!(session.device_id(), TEST_DEV_ID);
    assert_eq!(session.keyboard_id(), TEST_KBD_ID);

    session.send_key_steps(&eis_paste_steps(PasteShortcut::CtrlShiftV))?;
    session.disconnect()?;

    let written = session.into_inner().tx;
    let frames = decode_all_frames(&written)?;

    // Verify ping keepalive reply and seat keyboard capability binding were sent.
    assert!(
        frames
            .iter()
            .any(|f| { f.object_id == TEST_PING_ID && f.opcode == EI_PINGPONG_REQ_DONE })
    );
    assert!(frames.iter().any(|f| {
        f.object_id == TEST_SEAT_ID
            && f.opcode == EI_SEAT_REQ_BIND
            && f.payload == TEST_KBD_CAP_MASK.to_le_bytes()
    }));

    // Extract all `ei_keyboard.key` events in wire order.
    let mut key_ops: Vec<(u32, u32)> = Vec::new();
    for f in &frames {
        if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
            let mut c = EisPayloadCursor::new(&f.payload);
            key_ops.push((c.take_u32()?, c.take_u32()?));
        }
    }
    assert_eq!(
        key_ops,
        vec![
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_LEFTSHIFT, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_V, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_V, EI_KEY_STATE_RELEASED),
            (EVDEV_KEY_LEFTSHIFT, EI_KEY_STATE_RELEASED),
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_RELEASED),
        ]
    );
    assert!(
        frames
            .iter()
            .any(|f| { f.object_id == TEST_DEV_ID && f.opcode == EI_DEVICE_REQ_STOP_EMULATING })
    );
    assert!(
        frames
            .iter()
            .any(|f| { f.object_id == TEST_CONN_ID && f.opcode == EI_CONNECTION_REQ_DISCONNECT })
    );
    Ok(())
}

#[test]
fn eis_midstream_write_failure_releases_held_modifiers_in_lifo_order_and_stops_emulating()
-> io::Result<()> {
    // Flush call #1 = handshake finish, #2 = pingpong, #3 = seat.bind,
    // #4 = start_emulating, #5 = Ctrl down, #6 = Shift down, #7 = V down (inject error here!).
    let duplex = MemoryDuplexStream::new(build_standard_server_handshake_script(), Some(7));
    let mut session = EisKeyboardSession::connect_and_bind(duplex)?;

    let err = session.send_key_steps(&eis_paste_steps(PasteShortcut::CtrlShiftV));
    assert!(err.is_err());

    let frames = decode_all_frames(&session.into_inner().tx)?;
    let mut key_ops: Vec<(u32, u32)> = Vec::new();
    for f in &frames {
        if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
            let mut c = EisPayloadCursor::new(&f.payload);
            key_ops.push((c.take_u32()?, c.take_u32()?));
        }
    }

    // Ctrl down, Shift down, failed V down attempt, followed by automatic LIFO release of
    // Shift -> Ctrl so modifiers never stay stuck in the Wayland compositor.
    let tail_len = key_ops.len();
    assert!(tail_len >= 4);
    assert_eq!(
        &key_ops[tail_len - 2..],
        &[
            (EVDEV_KEY_LEFTSHIFT, EI_KEY_STATE_RELEASED),
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_RELEASED),
        ]
    );
    assert_eq!(
        frames.last().map(|f| (f.object_id, f.opcode)),
        Some((TEST_DEV_ID, EI_DEVICE_REQ_STOP_EMULATING))
    );
    Ok(())
}

#[test]
fn counterexample_eis_flush_failure_releases_already_written_current_press_key() -> io::Result<()> {
    // Flush #7 fails right after `V down` was already written into the transport stream.
    // Rollback must release V -> Shift -> Ctrl in strict LIFO order so V is never left stuck.
    let duplex = MemoryDuplexStream::new(build_standard_server_handshake_script(), Some(7));
    let mut session = EisKeyboardSession::connect_and_bind(duplex)?;
    assert!(
        session
            .send_key_steps(&eis_paste_steps(PasteShortcut::CtrlShiftV))
            .is_err()
    );

    let frames = decode_all_frames(&session.into_inner().tx)?;
    let mut key_ops: Vec<(u32, u32)> = Vec::new();
    for f in &frames {
        if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
            let mut c = EisPayloadCursor::new(&f.payload);
            key_ops.push((c.take_u32()?, c.take_u32()?));
        }
    }
    assert_eq!(
        key_ops,
        vec![
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_LEFTSHIFT, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_V, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_V, EI_KEY_STATE_RELEASED),
            (EVDEV_KEY_LEFTSHIFT, EI_KEY_STATE_RELEASED),
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_RELEASED),
        ]
    );

    // Even a failure on the very first press (`Ctrl down`, flush #5) must release Ctrl.
    let duplex_first = MemoryDuplexStream::new(build_standard_server_handshake_script(), Some(5));
    let mut session_first = EisKeyboardSession::connect_and_bind(duplex_first)?;
    assert!(
        session_first
            .send_key_steps(&eis_paste_steps(PasteShortcut::PrimaryV))
            .is_err()
    );
    let frames_first = decode_all_frames(&session_first.into_inner().tx)?;
    let mut first_ops: Vec<(u32, u32)> = Vec::new();
    for f in &frames_first {
        if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
            let mut c = EisPayloadCursor::new(&f.payload);
            first_ops.push((c.take_u32()?, c.take_u32()?));
        }
    }
    assert_eq!(
        first_ops,
        vec![
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_PRESSED),
            (EVDEV_KEY_LEFTCTRL, EI_KEY_STATE_RELEASED),
        ]
    );
    Ok(())
}

#[test]
fn counterexample_eis_pump_pending_events_replies_ping_tracks_serial_and_rejects_paused_or_eof()
-> io::Result<()> {
    const SECOND_PING_ID: u64 = 0xFF00_0000_0000_0099;

    let mut script = build_standard_server_handshake_script();
    // Server sends ping + paused(77) + resumed(88) while session sits cached between pastes.
    {
        let mut b = EisPayloadBuilder::new();
        b.put_u64(SECOND_PING_ID);
        b.put_u32(1);
        append_server_frame(
            &mut script,
            TEST_CONN_ID,
            EI_CONNECTION_EVT_PING,
            &b.finish(),
        );
        append_server_frame(
            &mut script,
            TEST_DEV_ID,
            EI_DEVICE_EVT_PAUSED,
            &77u32.to_le_bytes(),
        );
        append_server_frame(
            &mut script,
            TEST_DEV_ID,
            EI_DEVICE_EVT_RESUMED,
            &88u32.to_le_bytes(),
        );
    }

    let mut session =
        EisKeyboardSession::connect_and_bind(MemoryDuplexStream::new_nonblocking_tail(script))?;
    assert_eq!(session.last_serial(), 42);
    session.pump_pending_events()?;
    assert_eq!(session.last_serial(), 88);
    assert!(session.is_resumed());
    session.send_key_steps(&eis_key_tap_steps(SimulatedKey::Tab))?;

    let frames = decode_all_frames(&session.into_inner().tx)?;
    assert!(
        frames
            .iter()
            .any(|f| f.object_id == SECOND_PING_ID && f.opcode == EI_PINGPONG_REQ_DONE)
    );
    let start_serial = frames
        .iter()
        .find(|f| f.object_id == TEST_DEV_ID && f.opcode == EI_DEVICE_REQ_START_EMULATING)
        .and_then(|f| EisPayloadCursor::new(&f.payload).take_u32().ok());
    assert_eq!(start_serial, Some(88));

    // Paused device without subsequent resumed must fail closed so caller reconnects.
    let mut paused_script = build_standard_server_handshake_script();
    append_server_frame(
        &mut paused_script,
        TEST_DEV_ID,
        EI_DEVICE_EVT_PAUSED,
        &99u32.to_le_bytes(),
    );
    let mut paused_session = EisKeyboardSession::connect_and_bind(
        MemoryDuplexStream::new_nonblocking_tail(paused_script),
    )?;
    let paused_err = paused_session.pump_pending_events();
    assert_eq!(
        paused_err.err().map(|e| e.kind()),
        Some(io::ErrorKind::BrokenPipe)
    );
    assert!(!paused_session.is_resumed());

    // Server closing the socket (EOF) must fail closed instead of pretending no events arrived.
    let mut eof_session = EisKeyboardSession::connect_and_bind(MemoryDuplexStream::new(
        build_standard_server_handshake_script(),
        None,
    ))?;
    let eof_err = eof_session.pump_pending_events();
    assert_eq!(
        eof_err.err().map(|e| e.kind()),
        Some(io::ErrorKind::ConnectionReset)
    );
    Ok(())
}

#[test]
fn property_eis_flush_failure_at_any_step_leaves_zero_stuck_keys_in_wire_stream() -> io::Result<()>
{
    let sequences = [
        eis_paste_steps(PasteShortcut::PrimaryV),
        eis_paste_steps(PasteShortcut::CtrlShiftV),
        eis_key_tap_steps(SimulatedKey::Tab),
        eis_key_tap_steps(SimulatedKey::Enter),
    ];

    for seq in &sequences {
        // Flush #4 is start_emulating; #5..(5 + seq.len()) cover every press and release step.
        for fail_call in 4..=(5 + seq.len()) {
            let duplex =
                MemoryDuplexStream::new(build_standard_server_handshake_script(), Some(fail_call));
            let mut session = EisKeyboardSession::connect_and_bind(duplex)?;
            assert!(
                session.send_key_steps(seq).is_err(),
                "expected error at fail_call={fail_call}"
            );

            let frames = decode_all_frames(&session.into_inner().tx)?;
            assert_eq!(
                frames.last().map(|f| (f.object_id, f.opcode)),
                Some((TEST_DEV_ID, EI_DEVICE_REQ_STOP_EMULATING)),
                "missing STOP_EMULATING at fail_call={fail_call}"
            );

            let mut pressed = std::collections::BTreeSet::new();
            for f in &frames {
                if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
                    let mut c = EisPayloadCursor::new(&f.payload);
                    let code = c.take_u32()?;
                    let state = c.take_u32()?;
                    if state == EI_KEY_STATE_PRESSED {
                        pressed.insert(code);
                    } else {
                        pressed.remove(&code);
                    }
                }
            }
            assert!(
                pressed.is_empty(),
                "keys stayed pressed after failure at fail_call={fail_call}: {pressed:?}"
            );
            assert_eis_frame_protocol_invariants(&frames)?;
        }
    }
    Ok(())
}

fn assert_eis_frame_protocol_invariants(frames: &[EisFrame]) -> io::Result<()> {
    let mut keys_in_current_frame = std::collections::BTreeSet::new();
    let mut prev_ts = 0u64;
    for f in frames {
        if f.object_id == TEST_KBD_ID && f.opcode == EI_KEYBOARD_REQ_KEY {
            let mut c = EisPayloadCursor::new(&f.payload);
            let code = c.take_u32()?;
            assert!(
                keys_in_current_frame.insert(code),
                "libei violation: duplicate keycode {code} emitted within a single ei_device.frame"
            );
        } else if f.object_id == TEST_DEV_ID && f.opcode == EI_DEVICE_REQ_FRAME {
            let mut c = EisPayloadCursor::new(&f.payload);
            let _serial = c.take_u32()?;
            let ts = c.take_u64()?;
            assert!(
                ts >= prev_ts,
                "non-monotonic EIS frame timestamp: {ts} < {prev_ts}"
            );
            prev_ts = ts;
            keys_in_current_frame.clear();
        }
    }
    assert!(
        keys_in_current_frame.is_empty(),
        "uncommitted ei_keyboard.key requests remained without closing ei_device.frame: {keys_in_current_frame:?}"
    );
    Ok(())
}

#[test]
fn counterexample_eis_write_fault_and_split_nonblocking_read_obey_libei_protocol() -> io::Result<()>
{
    // 1. Failing any write during key injection must never split `(key, frame)` across
    //    rollback or emit the same keycode twice inside one `ei_device.frame`.
    let steps = eis_paste_steps(PasteShortcut::PrimaryV);
    for step_write_fault in 1..=(steps.len() + 2) {
        let mut session = EisKeyboardSession::connect_and_bind(MemoryDuplexStream::new(
            build_standard_server_handshake_script(),
            None,
        ))?;
        session.stream.write_calls = 0;
        session.stream.fail_once_on_write_call = Some(step_write_fault);
        assert!(
            session.send_key_steps(&steps).is_err(),
            "expected write fault at call {step_write_fault}"
        );
        let frames = decode_all_frames(&session.into_inner().tx)?;
        assert_eis_frame_protocol_invariants(&frames)?;
    }

    // 2. When a queued server frame arrives split across reads, probing the first byte in
    //    non-blocking mode and switching to blocking mode for the remainder must succeed and
    //    always restore blocking mode on return.
    let mut script = build_standard_server_handshake_script();
    append_server_frame(
        &mut script,
        TEST_DEV_ID,
        EI_DEVICE_EVT_RESUMED,
        &105u32.to_le_bytes(),
    );
    let mut stream = MemoryDuplexStream::new_nonblocking_tail(script);
    stream.block_after_first_byte_when_nonblocking = true;
    let mut session = EisKeyboardSession::connect_and_bind(stream)?;
    session.pump_pending_events_with_mode_switch(|s, nb| {
        s.nonblocking = nb;
        Ok(())
    })?;
    assert_eq!(session.last_serial(), 105);
    assert!(!session.into_inner().nonblocking);
    Ok(())
}

#[test]
fn counterexample_eis_keyboard_opcode_2_key_never_clobbers_serial_while_opcode_3_modifiers_updates_serial()
-> io::Result<()> {
    let mut script = build_standard_server_handshake_script();
    // Server emits `ei_keyboard.key(keycode=47, state=1)` (event opcode 2) followed by
    // `ei_keyboard.modifiers(serial=314, depressed=1, locked=0, latched=0, group=0)` (opcode 3).
    let mut key_evt = EisPayloadBuilder::new();
    key_evt.put_u32(EVDEV_KEY_V);
    key_evt.put_u32(EI_KEY_STATE_PRESSED);
    append_server_frame(&mut script, TEST_KBD_ID, 2, &key_evt.finish());

    let mut session_after_key = EisKeyboardSession::connect_and_bind(
        MemoryDuplexStream::new_nonblocking_tail(script.clone()),
    )?;
    session_after_key.pump_pending_events()?;
    // Opcode 2 (`ei_keyboard.key`) carries `(key, state)` with no serial and must NOT
    // overwrite `last_serial` (42) with `EVDEV_KEY_V` (47).
    assert_eq!(session_after_key.last_serial(), 42);

    let mut mod_evt = EisPayloadBuilder::new();
    mod_evt.put_u32(314);
    mod_evt.put_u32(1);
    mod_evt.put_u32(0);
    mod_evt.put_u32(0);
    mod_evt.put_u32(0);
    append_server_frame(&mut script, TEST_KBD_ID, 3, &mod_evt.finish());

    let mut session_after_mods =
        EisKeyboardSession::connect_and_bind(MemoryDuplexStream::new_nonblocking_tail(script))?;
    session_after_mods.pump_pending_events()?;
    assert_eq!(session_after_mods.last_serial(), 314);
    session_after_mods.send_key_steps(&eis_key_tap_steps(SimulatedKey::Enter))?;

    let frames = decode_all_frames(&session_after_mods.into_inner().tx)?;
    let start_serial = frames
        .iter()
        .find(|f| f.object_id == TEST_DEV_ID && f.opcode == EI_DEVICE_REQ_START_EMULATING)
        .and_then(|f| EisPayloadCursor::new(&f.payload).take_u32().ok());
    assert_eq!(start_serial, Some(314));
    Ok(())
}

#[test]
fn counterexample_eis_handshake_declares_sender_context_type_per_libei_spec() -> io::Result<()> {
    // libei `ei_handshake.context_type` enum: receiver = 1, sender = 2. This client emits
    // sender-only requests (`ei_device.start_emulating`, `ei_keyboard.key`, `ei_device.frame`),
    // so it must negotiate `sender` or a spec-compliant EIS disconnects/drops every key.
    let duplex = MemoryDuplexStream::new(build_standard_server_handshake_script(), None);
    let mut session = EisKeyboardSession::connect_and_bind(duplex)?;
    session.send_key_steps(&eis_paste_steps(PasteShortcut::PrimaryV))?;
    let written = session.into_inner().tx;
    let frames = decode_all_frames(&written)?;

    let ctx_frame = frames
        .iter()
        .find(|f| f.object_id == EI_HANDSHAKE_ID && f.opcode == EI_HANDSHAKE_REQ_CONTEXT_TYPE)
        .ok_or_else(|| io::Error::other("client never sent ei_handshake.context_type"))?;
    let mut cur = EisPayloadCursor::new(&ctx_frame.payload);
    assert_eq!(cur.take_u32()?, 2, "context_type must be sender (2)");

    // The handshake request ordering is fixed: handshake_version first, then context_type,
    // name, interface_version entries and finish last before the connection event.
    let handshake_ops: Vec<u32> = frames
        .iter()
        .filter(|f| f.object_id == EI_HANDSHAKE_ID)
        .map(|f| f.opcode)
        .collect();
    assert_eq!(
        handshake_ops.first(),
        Some(&EI_HANDSHAKE_REQ_HANDSHAKE_VERSION)
    );
    assert_eq!(handshake_ops.get(1), Some(&EI_HANDSHAKE_REQ_CONTEXT_TYPE));
    assert_eq!(handshake_ops.last(), Some(&EI_HANDSHAKE_REQ_FINISH));
    assert!(
        frames
            .iter()
            .any(|f| f.object_id == TEST_DEV_ID && f.opcode == EI_DEVICE_REQ_START_EMULATING)
    );
    Ok(())
}
