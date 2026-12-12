//! `sage_ai::models::ModelsService` against a local Hugging Face mock (W10 acceptance): honest
//! in-flight progress (monotonic, exact total), verification against the pinned SHA-256, cancel +
//! resume, delete refused while downloading, 1.x Qwen3 snapshots installed and never touched.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use sage_ai::models::{Arch, ModelFile, ModelGroup, ModelSpec, ModelState, ModelsConfig, ModelsService, catalog};
use sha2::{Digest, Sha256};

const REV: &str = "0123456789abcdef0123456789abcdef01234567";

fn sha_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Deterministic file content.
fn bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}

/// What the Hub serves for the fixture model: (rfilename, content). Two shards, an LFS tokenizer and
/// small JSON files — the shape of a real MLX snapshot at a few MB.
static FILES: LazyLock<Vec<(&'static str, Vec<u8>)>> = LazyLock::new(|| {
    vec![
        ("config.json", br#"{"model_type":"qwen3_5"}"#.to_vec()),
        ("model-00001-of-00002.safetensors", bytes(1, 3 * 1024 * 1024 + 123)),
        ("model-00002-of-00002.safetensors", bytes(2, 2 * 1024 * 1024 + 7)),
        ("tokenizer.json", bytes(3, 700 * 1024)),
        ("tokenizer_config.json", b"{}".to_vec()),
    ]
});
/// LFS-tracked entries of [`FILES`].
const LFS: [bool; 5] = [false, true, true, true, false];
static SHAS: LazyLock<Vec<String>> = LazyLock::new(|| FILES.iter().map(|(_, d)| sha_hex(d)).collect());
const ZERO_SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// Pinned manifest of [`FILES`]; `bad_sha`: the catalog SHA of shard 1 is wrong while the Hub listing
/// stays truthful, so only Sage's own check can catch it.
fn manifest(bad_sha: bool) -> Vec<ModelFile> {
    FILES
        .iter()
        .zip(SHAS.iter())
        .enumerate()
        .map(|(i, ((name, data), sha))| ModelFile {
            name,
            size: data.len() as u64,
            sha256: LFS[i].then_some(if bad_sha && i == 1 { ZERO_SHA } else { sha.as_str() }),
        })
        .collect()
}
static GOOD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(false));
static BAD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(true));

fn spec(id: &'static str, repo: &'static str, files: &'static [ModelFile]) -> ModelSpec {
    ModelSpec {
        id,
        name: "Fixture",
        repo,
        revision: Some(REV),
        size_bytes: files.iter().map(|f| f.size).sum(),
        ram_gb: 8,
        group: ModelGroup::NewGen,
        arch: Arch::Qwen35,
        context_tokens: 4096,
        files,
        desc_key: "models.qwen35Desc",
    }
}
static GOOD: LazyLock<[ModelSpec; 1]> = LazyLock::new(|| [spec("fx-good", "sage-tests/fx-good", GOOD_FILES.as_slice())]);
static BAD: LazyLock<[ModelSpec; 1]> = LazyLock::new(|| [spec("fx-bad", "sage-tests/fx-bad", BAD_FILES.as_slice())]);
/// The owner's 1.x model next to a downloadable fixture.
static MIXED: LazyLock<[ModelSpec; 2]> = LazyLock::new(|| [*catalog::spec("qwen3-8b-dwq").unwrap(), GOOD[0]]);

/// Minimal Hub: listing at the pinned revision (sizes + true LFS SHA-256) and file bodies streamed in
/// 64 KB chunks with `delay` between chunks. Records every request path.
struct Hub {
    base: String,
    log: Arc<Mutex<Vec<String>>>,
}

fn start_hub(specs: &[ModelSpec], delay: Duration) -> Hub {
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    for spec in specs.iter().filter(|s| s.repo.starts_with("sage-tests/")) {
        let siblings: Vec<serde_json::Value> = FILES
            .iter()
            .enumerate()
            .map(|(i, (name, data))| {
                let mut v = serde_json::json!({"rfilename": name, "size": data.len()});
                if LFS[i] {
                    v["lfs"] = serde_json::json!({"sha256": sha_hex(data), "size": data.len()});
                }
                v
            })
            .collect();
        let listing = serde_json::json!({"id": spec.repo, "sha": REV, "siblings": siblings});
        routes.insert(format!("/api/models/{}/revision/{REV}?blobs=true", spec.repo), listing.to_string().into_bytes());
        for (name, data) in FILES.iter() {
            routes.insert(format!("/{}/resolve/{REV}/{name}", spec.repo), data.clone());
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (routes, seen) = (routes.clone(), seen.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.lock().unwrap().push(path.clone());
                let mut s = stream;
                match routes.get(&path) {
                    Some(body) => {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        for chunk in body.chunks(64 * 1024) {
                            if s.write_all(chunk).and_then(|_| s.flush()).is_err() {
                                return;
                            }
                            if !path.starts_with("/api/") {
                                std::thread::sleep(delay);
                            }
                        }
                    }
                    None => {
                        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found");
                    }
                }
            });
        }
    });
    Hub { base, log }
}

fn service(root: &Path, hub: &Hub, catalog: &'static [ModelSpec]) -> ModelsService {
    ModelsService::new(ModelsConfig { root: root.to_path_buf(), endpoint: hub.base.clone(), catalog })
}

/// Every `(model id, state)` notification, in order.
type StateLog = Arc<Mutex<Vec<(String, ModelState)>>>;

fn record(svc: &ModelsService) -> (StateLog, sage_ai::Subscription) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let l = log.clone();
    let sub = svc.subscribe(Arc::new(move |id: &str, st: &ModelState| l.lock().unwrap().push((id.to_string(), st.clone()))));
    (log, sub)
}

fn wait_until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn download_progress_is_honest_monotonic_and_verified() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = &GOOD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(6));
    let svc = service(tmp.path(), &hub, std::slice::from_ref(spec));
    let (log, _sub) = record(&svc);
    assert_eq!(svc.state("fx-good"), ModelState::NotInstalled);

    svc.download("fx-good");
    assert!(svc.is_downloading("fx-good"));
    wait_until("installed", 60, || svc.state("fx-good") == ModelState::Installed);

    let states: Vec<ModelState> = log.lock().unwrap().iter().map(|(_, s)| s.clone()).collect();
    let total = spec.size_bytes;
    let progress: Vec<u64> = states
        .iter()
        .filter_map(|s| match s {
            ModelState::Downloading { done, total: t } => {
                assert_eq!(*t, total, "exact manifest total");
                Some(*done)
            }
            _ => None,
        })
        .collect();
    assert!(progress.len() >= 5, "progress ticks: {progress:?}");
    assert!(progress.windows(2).all(|w| w[0] <= w[1]), "monotonic: {progress:?}");
    assert_eq!(*progress.last().unwrap(), total, "ends at 100 %");
    // In-flight bytes are counted: some tick is not a sum of whole files.
    let sizes: Vec<u64> = spec.files.iter().map(|f| f.size).collect();
    let subset_sums: Vec<u64> =
        (0..1u32 << sizes.len()).map(|m| (0..sizes.len()).filter(|i| m & (1 << i) != 0).map(|i| sizes[i]).sum()).collect();
    assert!(progress.iter().any(|d| !subset_sums.contains(d)), "in-flight bytes visible: {progress:?}");
    let verifying = states.iter().position(|s| *s == ModelState::Verifying).expect("verifying state");
    assert_eq!(states.last(), Some(&ModelState::Installed));
    assert!(verifying < states.len() - 1);

    let dir = svc.model_dir("fx-good").expect("installed dir");
    for (name, data) in FILES.iter() {
        assert_eq!(&std::fs::read(dir.join(name)).unwrap(), data, "{name}");
    }
    assert!(!dir.join(".sage-download").exists(), "marker removed");
    assert!(!svc.is_downloading("fx-good"));

    // A second download of an installed model is a no-op (no request).
    let before = hub.log.lock().unwrap().len();
    svc.download("fx-good");
    assert!(!svc.is_downloading("fx-good"));
    assert_eq!(hub.log.lock().unwrap().len(), before);
}

#[test]
fn cancel_keeps_finished_files_and_resume_skips_them() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = &GOOD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(15));
    let svc = service(tmp.path(), &hub, std::slice::from_ref(spec));
    let dir = kit_llm::hub::model_dir(tmp.path(), spec.repo);
    let first = spec.files[0];
    let shard1 = spec.files[1];

    svc.download("fx-good");
    // config.json and shard 1 complete, shard 2 in flight.
    wait_until("shard 1 on disk", 60, || std::fs::metadata(dir.join(shard1.name)).is_ok_and(|m| m.len() == shard1.size));
    wait_until("shard 2 in flight", 60, || {
        matches!(svc.state("fx-good"), ModelState::Downloading { done, .. } if done > first.size + shard1.size)
    });
    let t = Instant::now();
    svc.cancel("fx-good");
    assert_eq!(svc.state("fx-good"), ModelState::NotInstalled, "UI flips at once");
    wait_until("job wound down", 10, || !svc.is_downloading("fx-good"));
    assert!(t.elapsed() < Duration::from_secs(3), "transfer aborted promptly: {:?}", t.elapsed());
    assert_eq!(svc.state("fx-good"), ModelState::NotInstalled);
    assert!(dir.join(shard1.name).exists(), "finished files are kept");
    assert!(dir.join(".sage-download").exists(), "unfinished marker stays");
    assert!(svc.model_dir("fx-good").is_none());

    hub.log.lock().unwrap().clear();
    svc.download("fx-good");
    wait_until("installed after resume", 60, || svc.state("fx-good") == ModelState::Installed);
    let requested = hub.log.lock().unwrap().clone();
    assert!(!requested.iter().any(|p| p.ends_with(shard1.name)), "resume skips finished shard: {requested:?}");
    assert!(requested.iter().any(|p| p.ends_with(spec.files[2].name)));
}

#[test]
fn download_again_while_cancel_winds_down_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = &GOOD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(10));
    let svc = service(tmp.path(), &hub, std::slice::from_ref(spec));
    svc.download("fx-good");
    wait_until("started", 30, || matches!(svc.state("fx-good"), ModelState::Downloading { done, .. } if done > 0));
    svc.cancel("fx-good");
    svc.download("fx-good");
    assert!(matches!(svc.state("fx-good"), ModelState::Downloading { .. }), "{:?}", svc.state("fx-good"));
    wait_until("installed", 60, || svc.state("fx-good") == ModelState::Installed);
}

/// The Hub listing at the pinned commit disagrees with the catalog SHA-256 → nothing is transferred.
#[test]
fn listing_that_differs_from_the_catalog_is_refused_before_any_transfer() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = &BAD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(1));
    let svc = service(tmp.path(), &hub, std::slice::from_ref(spec));
    svc.download("fx-bad");
    wait_until("failed", 60, || matches!(svc.state("fx-bad"), ModelState::Failed(_)));
    let ModelState::Failed(msg) = svc.state("fx-bad") else { unreachable!() };
    let bad = spec.files[1].name;
    assert!(msg.contains(bad) && msg.contains("does not match"), "{msg}");
    let requested = hub.log.lock().unwrap().clone();
    assert!(requested.iter().all(|p| p.starts_with("/api/models/")), "only the listing was fetched: {requested:?}");
    let dir = kit_llm::hub::model_dir(tmp.path(), spec.repo);
    assert!(!dir.join(bad).exists());
    assert!(svc.model_dir("fx-bad").is_none());
    assert!(!svc.is_downloading("fx-bad"));
}

#[test]
fn delete_is_refused_while_downloading() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = &GOOD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(15));
    let svc = service(tmp.path(), &hub, std::slice::from_ref(spec));
    svc.download("fx-good");
    assert_eq!(svc.delete("fx-good"), Err(sage_ai::models::ModelError::Downloading));
    svc.cancel("fx-good");
    wait_until("job wound down", 10, || !svc.is_downloading("fx-good"));
    svc.download("fx-good");
    wait_until("installed", 60, || svc.state("fx-good") == ModelState::Installed);

    let dir = svc.model_dir("fx-good").unwrap();
    assert_eq!(svc.delete("fx-good"), Ok(()));
    wait_until("deleted", 10, || svc.state("fx-good") == ModelState::NotInstalled);
    assert!(!dir.exists());
    assert!(matches!(svc.delete("nope"), Err(sage_ai::models::ModelError::UnknownModel(_))));
}

/// A Swift 1.x HubApi snapshot of Qwen3 8B DWQ (the owner's model; dev import copies it): installed
/// under «Прошлое поколение», and nothing the service does to other models touches it.
#[test]
fn qwen3_8b_dwq_from_1x_is_installed_and_never_touched() {
    let tmp = tempfile::tempdir().unwrap();
    let dwq = catalog::spec("qwen3-8b-dwq").unwrap();
    assert_eq!(dwq.group, ModelGroup::PreviousGen);
    let dwq_dir = kit_llm::hub::model_dir(tmp.path(), dwq.repo);
    std::fs::create_dir_all(dwq_dir.join(".cache/huggingface")).unwrap();
    for (name, data) in [("config.json", &b"{}"[..]), ("model.safetensors", b"weights"), ("tokenizer.json", b"{}")] {
        std::fs::write(dwq_dir.join(name), data).unwrap();
    }
    let snapshot = |d: &Path| {
        let mut v: Vec<(String, u64)> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.metadata().unwrap().len()))
            .collect();
        v.sort();
        v
    };
    let before = snapshot(&dwq_dir);

    let spec = &GOOD[0];
    let hub = start_hub(std::slice::from_ref(spec), Duration::from_millis(1));
    let svc = service(tmp.path(), &hub, &*MIXED);
    assert_eq!(svc.state("qwen3-8b-dwq"), ModelState::Installed, "1.x parity: config.json + shard");
    assert_eq!(svc.model_dir("qwen3-8b-dwq").as_deref(), Some(dwq_dir.as_path()));

    svc.download("fx-good");
    wait_until("other installed", 60, || svc.state("fx-good") == ModelState::Installed);
    svc.delete("fx-good").unwrap();
    wait_until("other deleted", 10, || svc.state("fx-good") == ModelState::NotInstalled);
    svc.refresh();
    svc.download("qwen3-8b-dwq"); // installed → no-op
    assert!(!svc.is_downloading("qwen3-8b-dwq"));

    assert_eq!(svc.state("qwen3-8b-dwq"), ModelState::Installed);
    assert_eq!(snapshot(&dwq_dir), before, "the 1.x snapshot is untouched");
    assert_eq!(svc.installed().iter().map(|m| m.id).collect::<Vec<_>>(), ["qwen3-8b-dwq"]);
}

#[test]
fn install_detection_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let write = |id: &str, files: &[&str]| {
        let dir = kit_llm::hub::model_dir(root, catalog::spec(id).unwrap().repo);
        std::fs::create_dir_all(&dir).unwrap();
        for f in files {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        dir
    };
    // New generation: parity does not apply (sizes must match the pinned manifest).
    write("qwen3.5-4b", &["config.json", "model.safetensors"]);
    // Qwen3 parity, but a 2.0 download of it is unfinished.
    let partial = write("qwen3-4b", &["config.json", "model.safetensors"]);
    std::fs::write(partial.join(".sage-download"), REV).unwrap();
    // Qwen3 without weights.
    write("qwen3-1.7b", &["config.json"]);
    // Qwen3 parity snapshot.
    write("qwen3-4b-2507", &["config.json", "model.safetensors"]);

    let svc = ModelsService::new(ModelsConfig::new(root));
    assert_eq!(svc.state("qwen3.5-4b"), ModelState::NotInstalled);
    assert_eq!(svc.state("qwen3-4b"), ModelState::NotInstalled);
    assert_eq!(svc.state("qwen3-1.7b"), ModelState::NotInstalled);
    assert_eq!(svc.state("qwen3-4b-2507"), ModelState::Installed);
    assert_eq!(svc.state("unknown"), ModelState::NotInstalled);

    // External removal is picked up by refresh().
    std::fs::remove_dir_all(kit_llm::hub::model_dir(root, catalog::spec("qwen3-4b-2507").unwrap().repo)).unwrap();
    assert_eq!(svc.state("qwen3-4b-2507"), ModelState::Installed, "cached until refresh");
    svc.refresh();
    assert_eq!(svc.state("qwen3-4b-2507"), ModelState::NotInstalled);
}

/// `ModelsService::state` is a cache read: cheap enough for the main thread.
#[test]
fn state_reads_are_cheap() {
    let tmp = tempfile::tempdir().unwrap();
    let svc = ModelsService::new(ModelsConfig::new(tmp.path()));
    let t = Instant::now();
    for _ in 0..10_000 {
        for m in catalog::all() {
            std::hint::black_box(svc.state(m.id));
        }
    }
    let per = t.elapsed() / (10_000 * catalog::all().len() as u32);
    assert!(per < Duration::from_micros(20), "state() {per:?}");
    let t = Instant::now();
    let _ = ModelsService::new(ModelsConfig::new(tmp.path()));
    eprintln!("ModelsService::new scan: {:?}; state(): {per:?}", t.elapsed());
}

/// Rule 9: one real download (Qwen3.5 2B, the smallest 2.0 model, 1.75 GB) from huggingface.co at the
/// pinned revision, cancelled once mid-transfer and resumed; prints the progress timeline. Run once:
/// `SAGE_REAL_DOWNLOAD_ROOT=<dir> cargo test -p sage-ai --test models_service real_download -- --ignored --nocapture`.
#[test]
#[ignore = "real Hugging Face download (~1.75 GB); needs SAGE_REAL_DOWNLOAD_ROOT"]
fn real_download_qwen35_2b_with_cancel_and_resume() {
    let root = std::path::PathBuf::from(std::env::var("SAGE_REAL_DOWNLOAD_ROOT").expect("SAGE_REAL_DOWNLOAD_ROOT"));
    let svc = ModelsService::new(ModelsConfig::new(&root));
    let id = "qwen3.5-2b";
    let total = catalog::spec(id).unwrap().size_bytes;
    let start = Instant::now();
    let timeline: Arc<Mutex<Vec<(Duration, ModelState)>>> = Arc::default();
    let tl = timeline.clone();
    let _sub = svc.subscribe(Arc::new(move |sid: &str, st: &ModelState| {
        if sid == "qwen3.5-2b" {
            tl.lock().unwrap().push((start.elapsed(), st.clone()));
        }
    }));
    assert_eq!(svc.state(id), ModelState::NotInstalled, "start from an empty root");

    svc.download(id);
    wait_until("300 MB in flight", 600, || matches!(svc.state(id), ModelState::Downloading { done, .. } if done > 300_000_000));
    let t = Instant::now();
    svc.cancel(id);
    assert_eq!(svc.state(id), ModelState::NotInstalled);
    wait_until("cancel wound down", 30, || !svc.is_downloading(id));
    let cancel_latency = t.elapsed();
    let cancelled_at = start.elapsed();

    svc.download(id);
    wait_until("installed", 3600, || svc.state(id) == ModelState::Installed || matches!(svc.state(id), ModelState::Failed(_)));
    assert_eq!(svc.state(id), ModelState::Installed, "{:?}", svc.state(id));

    let tl = timeline.lock().unwrap();
    let ticks: Vec<(Duration, u64)> = tl
        .iter()
        .filter_map(|(t, s)| match s {
            ModelState::Downloading { done, total: tt } => {
                assert_eq!(*tt, total);
                Some((*t, *done))
            }
            _ => None,
        })
        .collect();
    type Ticks = Vec<(Duration, u64)>;
    let (before, after): (Ticks, Ticks) = ticks.iter().partition(|(t, _)| *t <= cancelled_at);
    for run in [&before, &after] {
        assert!(run.windows(2).all(|w| w[0].1 <= w[1].1), "monotonic within a run");
    }
    // Transfer ticks only: once kit hashes a finished shard the state says «Проверяю файлы…».
    let transfer_end = tl.iter().find(|(t, s)| *t > cancelled_at && *s == ModelState::Verifying).map(|x| x.0);
    let max_gap = after
        .iter()
        .filter(|(t, _)| transfer_end.is_none_or(|e| *t <= e))
        .collect::<Vec<_>>()
        .windows(2)
        .map(|w| w[1].0 - w[0].0)
        .max()
        .unwrap_or_default();
    let verify = tl.iter().position(|(_, s)| *s == ModelState::Verifying).map(|i| tl[i].0);
    let done_at = tl.last().unwrap().0;
    let run2 = done_at - after.first().map(|t| t.0).unwrap_or_default();
    eprintln!(
        "real download {id}: total {total} B; run 1 cancelled at {:.1} s after {} ticks (cancel latency {cancel_latency:?}); \
         run 2: {} ticks, max gap {max_gap:?}, {:.1} s, {:.1} MB/s; verifying at {verify:?}, installed at {done_at:?}",
        cancelled_at.as_secs_f64(),
        before.len(),
        after.len(),
        run2.as_secs_f64(),
        total as f64 / 1e6 / run2.as_secs_f64(),
    );
    assert!(max_gap < Duration::from_secs(3), "progress never looks frozen: {max_gap:?}");
    let dir = svc.model_dir(id).unwrap();
    for f in catalog::spec(id).unwrap().files {
        assert_eq!(std::fs::metadata(dir.join(f.name)).unwrap().len(), f.size, "{}", f.name);
    }
}

/// Every catalog manifest equals the live Hub listing at its pinned commit (network, ~10 small JSON
/// requests; nothing is downloaded): `cargo test -p sage-ai --test models_service real_listings -- --ignored`.
#[test]
#[ignore = "network: huggingface.co listings"]
fn real_listings_match_the_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    for spec in catalog::all() {
        // A catalog of one model whose listing must pass; cancel right after the check by asking for
        // a model dir that cannot be written (root is a file) — the listing is checked first.
        let root = tmp.path().join(spec.id);
        std::fs::write(&root, b"").unwrap();
        let svc = ModelsService::new(ModelsConfig::new(&root));
        svc.download(spec.id);
        wait_until("finished", 60, || !svc.is_downloading(spec.id));
        let ModelState::Failed(msg) = svc.state(spec.id) else { panic!("{}: {:?}", spec.id, svc.state(spec.id)) };
        assert!(!msg.contains("listing"), "{}: {msg}", spec.id);
    }
}
