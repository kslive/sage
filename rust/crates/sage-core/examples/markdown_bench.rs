//! Perf budget (WORK.md W02): `outline` + `plain_text` of a 1 MB note ≤ 15 ms on a worker; `render` reported.
//! Run: `cargo run -p sage-core --release --example markdown_bench`. Synthetic text only.

use std::time::Instant;

fn synthetic_note(bytes: usize) -> String {
    let block = "# Заголовок раздела\n\nОбычный абзац с **жирным**, _курсивом_ и `кодом`, ссылка [на заметку](Папка/Заметка с пробелом.md).\n\
- [ ] задача номер один\n- [x] сделано\n  - вложенный пункт\n1. первый\n> [!note] выноска\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n\
```rust\nfn main() { println!(\"# not a heading\"); }\n```\n---\n## Subsection in English\nPlain text line with some words to count.\n";
    let mut s = String::with_capacity(bytes + block.len());
    while s.len() < bytes {
        s.push_str(block);
    }
    s
}

fn best_of(n: usize, mut f: impl FnMut()) -> f64 {
    (0..n)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::INFINITY, f64::min)
}

fn main() {
    let note = synthetic_note(1 << 20);
    let worker = std::thread::spawn(move || {
        let outline_ms = best_of(10, || {
            std::hint::black_box(sage_core::markdown::outline(&note));
        });
        let plain_ms = best_of(10, || {
            std::hint::black_box(sage_core::markdown::plain_text(&note));
        });
        let render_ms = best_of(5, || {
            std::hint::black_box(sage_core::markdown::render_with_ids(&note));
        });
        (note.len(), outline_ms, plain_ms, render_ms)
    });
    let (len, outline_ms, plain_ms, render_ms) = worker.join().unwrap();
    println!(
        "note {len} B: outline {outline_ms:.2} ms + plain_text {plain_ms:.2} ms = {:.2} ms (budget 15 ms); render_with_ids {render_ms:.2} ms",
        outline_ms + plain_ms
    );
    assert!(outline_ms + plain_ms <= 15.0, "over the 15 ms budget");
}
