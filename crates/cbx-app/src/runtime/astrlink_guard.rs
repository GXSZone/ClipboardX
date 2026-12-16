use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use astrlink::{Cancellation, Category, Model, Options, Session};
use cbx_model::{ClipItem, ClipKind, ClipRowMeta, GuardKind};
use crossbeam_channel::{Receiver, Sender, bounded};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{AppRuntime, RuntimeEventSink, UiEvent};

const REVISION: &str = "7216b6a3b897ef903d4b1ba367ae6fb95b0fa5e4";
const ASSETS: [(&str, u64, &str); 3] = [
    (
        "model_int8.onnx",
        330781,
        "0a070d3113615e33ba3b84d6bd486f663a377c04c4b056e7381732179f51832a",
    ),
    (
        "model_int8.onnx_data",
        37124608,
        "0ba34216ceead01e0ae2dfd8e46d52b67e7aee80b04f722d9b758613a91c0067",
    ),
    (
        "tokenizer.json",
        1502881,
        "0cf3b235ef125658015a6c8026a5fe6f28088bf825101a990ec18a10200feef4",
    ),
];
const MAX_BYTES: usize = crate::history::preview::MAX_PREVIEW_TEXT_BYTES;
const CACHE_LIMIT: usize = 1024;
pub(crate) const MASK: &str = "••••••••";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Status {
    #[default]
    Off,
    Standby,
    Loading,
    Downloading(u8),
    Ready,
    Failed,
}

type Key = [u8; 32];

#[derive(Clone, Copy, Default)]
struct Scores([f32; GuardKind::ALL.len()]);

impl Scores {
    fn matches(self, kinds: &[GuardKind], threshold: f32) -> bool {
        kinds.iter().any(|&kind| self.0[kind as usize] >= threshold)
    }
}

struct Policy {
    kinds: Vec<GuardKind>,
    threshold: f32,
}

struct Request {
    key: Key,
    text: Zeroizing<String>,
}

#[derive(Default)]
struct State {
    status: Status,
    scores: HashMap<Key, Option<Scores>>,
    completed: VecDeque<Key>,
}

impl State {
    fn complete(&mut self, key: Key, score: Scores) {
        if self.completed.len() >= CACHE_LIMIT
            && let Some(old) = self.completed.pop_front()
        {
            self.scores.remove(&old);
        }
        self.completed.push_back(key);
        self.scores.insert(key, Some(score));
    }

    fn cached_mask(&self, key: &Key, policy: &Policy) -> Option<bool> {
        self.scores
            .get(key)
            .map(|score| score.is_none_or(|s| s.matches(&policy.kinds, policy.threshold)))
    }

    fn mask(&mut self, key: Key, text: &str, policy: &Policy, tx: &Sender<Request>) -> bool {
        if let Some(masked) = self.cached_mask(&key, policy) {
            return masked;
        }
        if self.status != Status::Ready {
            return true;
        }
        if !tx.is_full()
            && tx
                .try_send(Request {
                    key,
                    text: Zeroizing::new(text.to_owned()),
                })
                .is_ok()
        {
            self.scores.insert(key, None);
        }
        true
    }
}

enum Start {
    ExplicitDownload,
    LocalScan(Request),
}

struct Worker {
    tx: Sender<Request>,
    stopped: Arc<AtomicBool>,
    cancel: Cancellation,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        self.cancel.cancel();
    }
}

struct ActiveGuard {
    policy: Policy,
    dir: PathBuf,
    sink: RuntimeEventSink,
    state: Arc<Mutex<State>>,
    worker: Option<Worker>,
}

impl ActiveGuard {
    fn status(&self) -> Status {
        self.state.lock().map_or(Status::Failed, |s| s.status)
    }

    fn start(&mut self, trigger: Start) {
        let download = matches!(trigger, Start::ExplicitDownload);
        let (tx, rx) = bounded(64);
        let dir = self.dir.clone();
        let sink = self.sink.clone();
        let state = self.state.clone();
        if let Ok(mut s) = state.lock() {
            s.status = Status::Loading;
            if let Start::LocalScan(request) = trigger {
                s.scores.insert(request.key, None);
                let _ = tx.try_send(request);
            }
        }
        let stopped = Arc::new(AtomicBool::new(false));
        let cancel = Cancellation::default();
        let worker_stopped = stopped.clone();
        let worker_cancel = cancel.clone();
        let result = std::thread::Builder::new()
            .name("preview-guard".into())
            .spawn(move || {
                let notify = |status| {
                    if let Ok(mut state) = state.lock() {
                        state.status = status;
                    }
                    sink.notify_ui(match status {
                        Status::Loading | Status::Downloading(_) => UiEvent::GuardProgress,
                        _ => UiEvent::GuardUpdated,
                    });
                };
                let run = || {
                    let mut session = load_session(&dir).or_else(|err| {
                        if !download {
                            tracing::warn!(%err, "astrlink guard local session load failed");
                            return Err(());
                        }
                        if let Err(dl_err) = download_assets(&dir, &worker_stopped, &notify) {
                            if !worker_stopped.load(Ordering::Acquire) {
                                tracing::warn!(err = %dl_err, "astrlink guard asset download failed");
                            }
                            return Err(());
                        }
                        load_session(&dir).map_err(|load_err| {
                            tracing::warn!(err = %load_err, "astrlink guard session load after download failed");
                        })
                    })?;
                    notify(Status::Ready);
                    run_scans(
                        &mut session,
                        rx,
                        &state,
                        &worker_cancel,
                        &worker_stopped,
                        &sink,
                    )
                };
                if run().is_err() && !worker_stopped.load(Ordering::Acquire) {
                    notify(Status::Failed);
                }
            });
        match result {
            Ok(_) => {
                self.worker = Some(Worker {
                    tx,
                    stopped,
                    cancel,
                });
            }
            Err(err) => {
                tracing::warn!(%err, "failed to spawn preview-guard worker thread");
                self.worker = None;
                if let Ok(mut state) = self.state.lock() {
                    state.status = Status::Failed;
                }
            }
        }
    }

    fn mask(&mut self, key: Key, text: &str) -> bool {
        if let Some(worker) = &self.worker {
            return self
                .state
                .lock()
                .map_or(true, |mut s| s.mask(key, text, &self.policy, &worker.tx));
        }
        if let Ok(state) = self.state.lock()
            && let Some(masked) = state.cached_mask(&key, &self.policy)
        {
            return masked;
        }
        self.start(Start::LocalScan(Request {
            key,
            text: Zeroizing::new(text.to_owned()),
        }));
        true
    }
}

#[derive(Default)]
pub(crate) struct PreviewGuard {
    active: RefCell<Option<ActiveGuard>>,
}

impl PreviewGuard {
    pub(crate) fn sync(
        &self,
        runtime: &AppRuntime,
        cfg: &cbx_model::AppConfig,
        allow_download: bool,
    ) {
        let mut slot = self.active.borrow_mut();
        if !cfg.astrlink_enabled {
            *slot = None;
            return;
        }
        let policy = Policy {
            kinds: cfg.astrlink_kinds.clone(),
            threshold: f32::from(cfg.astrlink_confidence.clamp(50, 100)) / 100.0,
        };
        if let Some(active) = slot.as_mut()
            && !(allow_download && active.status() == Status::Failed)
        {
            active.policy = policy;
            return;
        }
        let mut active = ActiveGuard {
            policy,
            dir: runtime
                .data_dir()
                .join("models/astrlink-guard")
                .join(REVISION),
            sink: runtime.event_sink(),
            state: Arc::new(Mutex::new(State {
                status: Status::Standby,
                ..State::default()
            })),
            worker: None,
        };
        if allow_download {
            active.start(Start::ExplicitDownload);
        }
        *slot = Some(active);
    }

    #[cfg(test)]
    fn has_worker(&self) -> bool {
        self.active
            .borrow()
            .as_ref()
            .is_some_and(|a| a.worker.is_some())
    }

    pub(crate) fn status(&self) -> Status {
        self.active
            .borrow()
            .as_ref()
            .map_or(Status::Off, ActiveGuard::status)
    }

    pub(crate) fn sleep(&self) {
        let mut slot = self.active.borrow_mut();
        let Some(active) = slot.as_mut() else {
            return;
        };
        if active.status() != Status::Ready {
            return;
        }
        active.worker = None;
        let mut cached = active
            .state
            .lock()
            .map(|mut state| std::mem::take(&mut *state))
            .unwrap_or_default();
        cached.scores.retain(|_, score| score.is_some());
        cached.status = Status::Standby;
        active.state = Arc::new(Mutex::new(cached));
    }

    pub(crate) fn mask_row(&self, row: &ClipRowMeta) -> bool {
        self.mask_texts(row, None, None)
    }

    pub(crate) fn mask_item(&self, item: &ClipItem, keys: &PreviewKeys) -> bool {
        self.mask_texts(&item.summary, Some(&item.full_text), Some(keys))
    }

    fn mask_texts(
        &self,
        row: &ClipRowMeta,
        full: Option<&str>,
        keys: Option<&PreviewKeys>,
    ) -> bool {
        if !matches!(row.kind, ClipKind::Text | ClipKind::RichText) {
            return false;
        }
        let mut slot = self.active.borrow_mut();
        let Some(active) = slot.as_mut() else {
            return false;
        };
        let texts = [
            Some(row.preview_text.as_str()),
            row.derived_text.as_deref(),
            row.match_snippet.as_deref(),
            full,
        ];
        texts.iter().enumerate().any(|(i, &raw)| {
            let Some(raw) = raw else {
                return false;
            };
            if raw.is_empty() || texts[..i].contains(&Some(raw)) {
                return false;
            }
            let (text, _) = crate::history::preview::slice_utf8_preview_window(raw, MAX_BYTES);
            let digest = || Sha256::digest(text.as_bytes()).into();
            let key = match keys {
                Some(keys) => *keys.0[i].get_or_init(digest),
                None => digest(),
            };
            active.mask(key, text)
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct PreviewKeys([std::cell::OnceCell<Key>; 4]);

fn load_session(dir: &Path) -> Result<Session, astrlink::Error> {
    Model::load(
        dir,
        Options {
            workers: 2,
            max_in_flight: 1,
            max_bytes: MAX_BYTES,
            ..Options::default()
        },
    )
    .and_then(|model| model.session(0))
}

fn scan_scores(
    session: &mut Session,
    text: &str,
    cancel: &Cancellation,
) -> Result<Scores, astrlink::Error> {
    let scan = session.scan(text, 0.5, cancel)?;
    let mut scores = Scores::default();
    for span in scan.spans {
        let kind = match span.category {
            Category::CommonSecret => GuardKind::Secret,
            Category::Email => GuardKind::Email,
            Category::Phone => GuardKind::Phone,
            Category::Account => GuardKind::Account,
            Category::PaymentCard => GuardKind::PaymentCard,
            Category::IpAddress => GuardKind::Ip,
            Category::PrivateAddress => GuardKind::Address,
            Category::PrivatePerson => GuardKind::Person,
            Category::PrivateDate | Category::Url => continue,
        };
        let score = &mut scores.0[kind as usize];
        *score = score.max(span.confidence);
    }
    Ok(scores)
}

fn run_scans(
    session: &mut Session,
    rx: Receiver<Request>,
    state: &Mutex<State>,
    cancel: &Cancellation,
    stopped: &AtomicBool,
    sink: &RuntimeEventSink,
) -> Result<(), ()> {
    let mut last_refresh = std::time::Instant::now();
    for request in &rx {
        if stopped.load(Ordering::Acquire) {
            break;
        }
        let score = scan_scores(session, &request.text, cancel).map_err(|err| {
            if !stopped.load(Ordering::Acquire) {
                tracing::warn!(%err, "astrlink guard scan failed");
            }
        })?;
        state.lock().map_err(|_| ())?.complete(request.key, score);
        if rx.is_empty() || last_refresh.elapsed() >= Duration::from_millis(16) {
            sink.notify_ui(UiEvent::GuardUpdated);
            last_refresh = std::time::Instant::now();
        }
    }
    Ok(())
}

fn download_assets(
    dir: &Path,
    stopped: &AtomicBool,
    mut notify: impl FnMut(Status),
) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(180)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let total: u64 = ASSETS.iter().map(|a| a.1).sum();
    let mut done = 0;
    let mut percent = 0;
    notify(Status::Downloading(0));
    for (file, size, hash) in ASSETS {
        if stopped.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let mut progress = |count: u64| -> io::Result<()> {
            if stopped.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            done += count;
            let next = (done * 100 / total) as u8;
            if next != percent {
                percent = next;
                notify(Status::Downloading(next));
            }
            Ok(())
        };
        if verified_asset(&dir.join(file), size, hash) {
            progress(size)?;
            continue;
        }
        let url = format!(
            "https://huggingface.co/QuantumNous/astrlink-guard/resolve/{REVISION}/int8/{file}"
        );
        let mut response = agent.get(url).call().map_err(io::Error::other)?;
        install_asset(
            dir,
            file,
            size,
            hash,
            response.body_mut().as_reader(),
            progress,
        )?;
    }
    notify(Status::Loading);
    Ok(())
}

fn verified_asset(path: &Path, size: u64, hash: &str) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() == size)
        && cbx_ocr::compute_file_sha256_hex(path).is_ok_and(|actual| actual == hash)
}

fn install_asset(
    dir: &Path,
    file: &str,
    size: u64,
    hash: &str,
    reader: impl Read,
    mut progress: impl FnMut(u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut digest = Sha256::new();
    let mut reader = reader.take(size + 1);
    let mut buffer = [0u8; 32768];
    let mut written = 0;
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        tmp.write_all(&buffer[..n])?;
        digest.update(&buffer[..n]);
        progress(n as u64)?;
    }
    if written != size || hex::encode(digest.finalize()) != hash {
        return Err(io::ErrorKind::InvalidData.into());
    }
    tmp.as_file().sync_all()?;
    tmp.persist(dir.join(file)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_install_rejects_short_oversized_and_corrupt_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let hash = cbx_storage::sha256_hex(b"good");
        install_asset(dir.path(), "weights", 4, &hash, &b"good"[..], |_| Ok(()))?;
        for input in ["bad", "good!", "evil"] {
            assert!(
                install_asset(
                    dir.path(),
                    "weights",
                    4,
                    &hash,
                    input.as_bytes(),
                    |_| Ok(())
                )
                .is_err()
            );
        }
        let path = dir.path().join("weights");
        assert!(verified_asset(&path, 4, &hash));
        assert!(!verified_asset(&path, 3, &hash));
        assert!(!verified_asset(&path, 4, &cbx_storage::sha256_hex(b"evil")));
        assert_eq!(std::fs::read(path)?, b"good");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn guard_hides_pending_deduplicates_and_reuses_confidence() {
        let mut state = State {
            status: Status::Ready,
            ..State::default()
        };
        let (tx, rx) = bounded(1);
        let mut policy = Policy {
            kinds: vec![GuardKind::Secret],
            threshold: 0.8,
        };
        for status in [Status::Loading, Status::Downloading(43)] {
            state.status = status;
            assert!(state.mask([1; 32], "sample", &policy, &tx));
            assert!(rx.is_empty());
        }
        state.status = Status::Ready;
        assert!(state.mask([1; 32], "sample", &policy, &tx));
        assert!(state.mask([2; 32], "other", &policy, &tx));
        let Ok(request) = rx.try_recv() else {
            panic!("missing scan");
        };
        assert!(state.mask([1; 32], "sample", &policy, &tx));
        assert!(rx.is_empty());
        let mut scores = Scores::default();
        scores.0[GuardKind::Secret as usize] = 0.8;
        state.complete(request.key, scores);
        assert!(state.mask([1; 32], "sample", &policy, &tx));
        policy.threshold = 0.85;
        assert!(!state.mask([1; 32], "sample", &policy, &tx));
        policy.threshold = 0.8;
        policy.kinds = vec![GuardKind::Email];
        assert!(!state.mask([1; 32], "sample", &policy, &tx));
        assert!(rx.is_empty());
        state.status = Status::Failed;
        assert!(state.mask([2; 32], "other", &policy, &tx));
    }

    #[test]
    fn restored_settings_wait_for_preview_and_never_download()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let rt = AppRuntime::new_for_headless_ui_test(root.path().to_path_buf())?;
        rt.update_config(|cfg| cfg.astrlink_enabled = true);
        assert_eq!(rt.guard.status(), Status::Standby);
        assert!(!rt.guard.has_worker());
        let id = rt.engine.create_text_item("ordinary text", "", None)?;
        let item = rt.engine.load_cold_clip(id)?;
        let keys = PreviewKeys::default();
        assert!(rt.guard.mask_item(&item, &keys));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rt.guard.status() != Status::Failed {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!root.path().join("models").exists());
        assert!(rt.guard.mask_item(&item, &keys));
        rt.toggle_preview_guard();
        assert!(!rt.guard.mask_item(&item, &keys));
        rt.engine.shutdown();
        Ok(())
    }

    #[test]
    #[ignore = "Downloads the pinned public model (~39 MB) into an isolated directory"]
    fn astrlink_download_and_offline_reload() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let mut progress = Vec::new();
        download_assets(root.path(), &AtomicBool::new(false), &mut |s| {
            progress.push(s)
        })?;
        assert!(progress.contains(&Status::Downloading(100)));
        progress.clear();
        download_assets(root.path(), &AtomicBool::new(false), |s| progress.push(s))?;
        assert!(progress.len() <= ASSETS.len() + 2);
        assert!(progress.contains(&Status::Downloading(100)));
        load_session(root.path()).map_err(|_| "model failed offline verification")?;
        Ok(())
    }

    #[test]
    #[ignore = "Requires pinned local AstrLink Guard assets in CBX_GUARD_TEST_DIR"]
    fn astrlink_runtime_uses_cached_assets_and_reapplies_threshold()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let source = PathBuf::from(std::env::var("CBX_GUARD_TEST_DIR")?);
        let dir = root.path().join("models/astrlink-guard").join(REVISION);
        std::fs::create_dir_all(&dir)?;
        for (name, _, _) in ASSETS {
            std::fs::copy(source.join(name), dir.join(name))?;
        }
        let rt = AppRuntime::new_for_headless_ui_test(root.path().to_path_buf())?;
        let sample = "P@ssw0rd!2024#Kx";
        let id = rt.engine.create_text_item(sample, "", None)?;
        let item = rt.engine.load_cold_clip(id)?;
        let keys = PreviewKeys::default();
        assert!(!rt.guard.mask_item(&item, &keys));
        assert!(keys.0.iter().all(|key| key.get().is_none()));
        rt.toggle_preview_guard();
        let mut ordinary = item.summary.clone();
        ordinary.preview_text = "MainWindowView42".to_owned();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            assert!(rt.guard.mask_item(&item, &keys));
            assert_ne!(rt.guard.status(), Status::Failed);
            if rt.guard.status() == Status::Ready && !rt.guard.mask_row(&ordinary) {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rt.guard.mask_row(&item.summary));
        assert!(keys.0[0].get().is_some());
        rt.update_config(|cfg| cfg.astrlink_confidence = 95);
        assert!(!rt.guard.mask_item(&item, &keys));
        rt.update_config(|cfg| cfg.astrlink_confidence = 80);
        assert!(rt.guard.mask_item(&item, &keys));
        assert_eq!(rt.engine.load_cold_clip(id)?.full_text, sample);
        rt.guard.sleep();
        assert_eq!(rt.guard.status(), Status::Standby);
        assert!(!rt.guard.has_worker());
        assert!(!rt.guard.mask_row(&ordinary));
        assert!(rt.guard.mask_item(&item, &keys));
        assert_eq!(rt.guard.status(), Status::Standby);
        assert!(!rt.guard.has_worker());
        rt.update_config(|cfg| cfg.astrlink_kinds = vec![GuardKind::Email]);
        assert!(!rt.guard.mask_item(&item, &keys));
        let mut email = ordinary.clone();
        email.preview_text = "hello@example.org".into();
        assert!(rt.guard.mask_row(&email));
        rt.update_config(|cfg| cfg.astrlink_kinds = vec![GuardKind::Secret]);
        while rt.guard.mask_row(&email) {
            assert_ne!(rt.guard.status(), Status::Failed);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        rt.update_config(|cfg| cfg.astrlink_kinds.push(GuardKind::Email));
        assert!(rt.guard.mask_row(&email));
        rt.update_config(|cfg| cfg.astrlink_enabled = false);
        assert_eq!(rt.guard.status(), Status::Off);
        assert!(!rt.guard.mask_item(&item, &keys));
        rt.engine.shutdown();
        Ok(())
    }

    #[test]
    #[ignore = "Requires pinned local AstrLink Guard assets in CBX_GUARD_TEST_DIR"]
    fn astrlink_real_model_separates_secrets_and_email() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::var("CBX_GUARD_TEST_DIR")?;
        let mut session = load_session(Path::new(&dir)).map_err(|_| "invalid model assets")?;
        let cancel = Cancellation::default();
        let mut scan =
            |text: &str| scan_scores(&mut session, text, &cancel).map_err(|_| "scan failed");
        let sample = ["P@ssw0rd!", "2024#Kx"].concat();
        assert!(scan(&sample)?.matches(&[GuardKind::Secret], 0.8));
        let email = scan("hello@example.org")?;
        assert!(!email.matches(&[GuardKind::Secret], 0.5));
        assert!(email.matches(&[GuardKind::Email], 0.8));
        assert!(!scan("MainWindowView42")?.matches(&[GuardKind::Secret], 0.5));
        Ok(())
    }
}
