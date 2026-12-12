//! Integration tests on lab copies of the GigaAM / TinyASR models and `say`-generated WAVs.
//!
//! Fixtures (ported from ember-rs `ember-asr`'s lab): `$KIT_ASR_LAB` = a directory with
//! `appsupport/models/{gigaam/gigaam-v3-rnnt,tinyasr/tinyasr-en-ru-uk}` (TinyASR helper installed
//! under the [`TinyAsrHelper::EMBER_V1_7_1`] file name) and `audio/{ru16,en16,long_ru,ru22}.wav`,
//! `audio/ru16.m4a`. Run with `cargo test -p kit-asr -- --ignored`. Outputs are compared with
//! `tests/golden/*.txt`; `KIT_ASR_BLESS=1` (re)writes them.

use std::path::{Path, PathBuf};

use kit_asr::{
    AsrConfig, ModelLocations, Pass, TinyASRLiveStream, TinyAsrHelper, TranscriptSegment, TranscriptionService,
    TranscriptionStatus, load_samples_16k, tinyasr,
};

const HELPER: TinyAsrHelper = TinyAsrHelper::EMBER_V1_7_1;

fn lab() -> PathBuf {
    std::env::var_os("KIT_ASR_LAB").map(PathBuf::from).expect("set KIT_ASR_LAB to the ASR lab fixture directory")
}

fn audio(name: &str) -> PathBuf {
    lab().join("audio").join(name)
}

fn render(segs: &[TranscriptSegment]) -> String {
    segs.iter().map(|s| format!("[{:.3}-{:.3}] {}\n", s.start_seconds, s.end_seconds, s.text)).collect()
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(format!("{name}.txt"));
    if std::env::var_os("KIT_ASR_BLESS").is_some() || !path.exists() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, actual).unwrap();
        return;
    }
    assert_eq!(actual, std::fs::read_to_string(&path).unwrap(), "golden {name} differs");
}

fn service() -> TranscriptionService {
    let config = AsrConfig {
        locations: ModelLocations::rooted(lab().join("appsupport")),
        tinyasr_helper: HELPER,
        download_base: None,
    };
    TranscriptionService::new(config, None)
}

fn tiny_dir() -> PathBuf {
    let d = lab().join("appsupport/models/tinyasr/tinyasr-en-ru-uk");
    assert!(tinyasr::installed(&d, &HELPER), "no TinyASR fixture in {}", d.display());
    d
}

#[test]
#[ignore = "needs lab audio fixtures ($KIT_ASR_LAB)"]
fn load_samples_16k_matches_wav_and_resamples() {
    let ru = load_samples_16k(&audio("ru16.wav"));
    assert!(!ru.is_empty(), "no audio fixture");
    let r22 = load_samples_16k(&audio("ru22.wav"));
    let digest = |x: &[f32]| x.iter().fold(0u64, |h, v| h.wrapping_mul(1_000_003).wrapping_add(v.to_bits() as u64));
    // Golden = output of the verbatim Swift loadSamples16k (lab swiftref/load16k.swift).
    golden("load16k", &format!("ru16 {} {:016x}\nru22 {} {:016x}\n", ru.len(), digest(&ru), r22.len(), digest(&r22)));
}

#[test]
#[ignore = "needs downloaded models (TinyASR, $KIT_ASR_LAB)"]
fn tinyasr_file_mode_golden() {
    let dir = tiny_dir();
    let mut out = String::new();
    for (wav, lang) in [("ru16.wav", "ru"), ("en16.wav", "en"), ("long_ru.wav", "ru")] {
        let samples = load_samples_16k(&audio(wav));
        let segs = tinyasr::transcribe(&samples, Some(lang), &dir, &HELPER, 4, &|| false).unwrap();
        assert!(!segs.is_empty(), "{wav}");
        out += &format!("# {wav} {lang} beam4\n{}", render(&segs));
    }
    golden("tinyasr_file", &out);
}

#[test]
#[ignore = "needs downloaded models (TinyASR, $KIT_ASR_LAB)"]
fn tinyasr_abort_returns_empty() {
    let dir = tiny_dir();
    let samples = load_samples_16k(&audio("long_ru.wav"));
    let start = std::time::Instant::now();
    let segs = tinyasr::transcribe(&samples, Some("ru"), &dir, &HELPER, 4, &|| start.elapsed().as_millis() > 100).unwrap();
    assert!(segs.is_empty());
}

#[test]
#[ignore = "needs downloaded models (TinyASR, $KIT_ASR_LAB)"]
fn tinyasr_stream_mode_golden() {
    let dir = tiny_dir();
    let samples = load_samples_16k(&audio("ru16.wav"));
    let stream: TinyASRLiveStream = tinyasr::live_stream(&dir, &HELPER, Some("ru"), "ru").unwrap();
    let mut committed = Vec::new();
    let mut partials = 0;
    for block in samples.chunks(3200) {
        for u in stream.push(block).unwrap() {
            committed.extend(u.committed);
            partials += u.partial.is_some() as usize;
        }
    }
    // Trailing silence lets the recognizer commit the last utterance.
    for block in vec![0.0f32; 16000 * 2].chunks(3200) {
        for u in stream.push(block).unwrap() {
            committed.extend(u.committed);
        }
    }
    stream.stop();
    assert!(partials > 0);
    assert!(!committed.is_empty());
    golden("tinyasr_stream", &render(&committed));
}

#[test]
#[ignore = "needs downloaded models (GigaAM, $KIT_ASR_LAB)"]
fn gigaam_service_golden() {
    let service = service();
    assert!(service.is_downloaded("gigaam-v3-rnnt"), "no GigaAM fixture");
    service.ensure_loaded("gigaam-v3-rnnt");
    assert_eq!(service.status(), TranscriptionStatus::Ready);
    let mut out = String::new();
    for wav in ["ru16.wav", "en16.wav", "long_ru.wav", "ru22.wav"] {
        let samples = load_samples_16k(&audio(wav));
        let segs = service.transcribe_samples(&samples, None, Pass::FinalInterruptible);
        out += &format!("# {wav}\n{}", render(&segs));
    }
    // Mixed-file path goes through the same loader.
    let ru16 = load_samples_16k(&audio("ru16.wav"));
    let via_url = service.transcribe_url(&audio("ru16.wav"), None);
    assert_eq!(render(&via_url), render(&service.transcribe_samples(&ru16, None, Pass::Live)));
    // Abort is honored only by interruptible passes.
    service.request_abort();
    assert!(service.transcribe_samples(&ru16, None, Pass::FinalInterruptible).is_empty());
    assert!(!service.transcribe_samples(&ru16, None, Pass::Final).is_empty());
    service.clear_abort();
    assert!(!TranscriptionService::has_in_flight_work());
    service.unload();
    assert_eq!(service.status(), TranscriptionStatus::Idle);
    golden("gigaam", &out);
}

/// TinyASR through the service (rooted lab locations): final interruptible pass (beam 4) with an
/// explicit language, then the file path.
#[test]
#[ignore = "needs downloaded models (TinyASR, $KIT_ASR_LAB)"]
fn tinyasr_service_final_pass() {
    tiny_dir();
    let service = service();
    service.ensure_loaded("tinyasr-en-ru-uk");
    assert_eq!(service.status(), TranscriptionStatus::Ready);
    service.clear_abort();
    let ru = load_samples_16k(&audio("ru16.wav"));
    let segs = service.transcribe_samples(&ru, Some("ru"), Pass::FinalInterruptible);
    assert!(service.transcribe_samples(&[], Some("ru"), Pass::FinalInterruptible).is_empty());
    let golden_file = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/tinyasr_file.txt")).unwrap();
    let first = golden_file.lines().nth(1).unwrap();
    assert_eq!(render(&segs).lines().next().unwrap(), first);
    let live = service.make_tinyasr_live_stream(Some("ru"), "ru").unwrap().expect("TinyASR loaded");
    live.stop();
    assert!(!service.transcribe_url(&audio("ru16.m4a"), Some("ru")).is_empty());
    service.unload();
    assert_eq!(service.status(), TranscriptionStatus::Idle);
}
