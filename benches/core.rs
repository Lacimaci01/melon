//! Microbenchmarks for the work Melon does on the UI thread: address bar
//! resolution, IPC framing and parsing, session (de)serialisation, database
//! open and history queries.
//!
//! `cargo bench --bench core [-- [--save FILE] [--baseline FILE] [filter]]`
//!
//! Each benchmark runs for a fixed time after a warm-up and reports the median
//! of its batches in nanoseconds per iteration. `--save` writes the results as
//! JSON; `--baseline` compares against such a file and exits with status 1 if
//! any benchmark is more than 25% slower than its baseline (timing noise on a
//! desktop makes tighter limits unreliable).
//!
//! No benchmark framework: a few dozen lines of std keep the dependency tree
//! (and build time) unchanged.

use std::hint::black_box;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use melon::browser::engine::{Command, Event, FrameDecoder, base64_decode, encode_frame};
use melon::browser::history;
use melon::browser::navigation::target_for_input;
use melon::browser::session::{Session, SessionTab, WindowState};
use melon::search::SearchEngines;
use melon::search::resolver::resolve;
use melon::storage::Database;
use serde_json::{Map, Value, json};

const WARMUP: Duration = Duration::from_millis(200);
const MEASURE: Duration = Duration::from_millis(800);
const BATCHES: usize = 25;
const REGRESSION: f64 = 1.25;

struct Result {
    name: &'static str,
    median_ns: f64,
    min_ns: f64,
}

struct Runner {
    filter: Option<String>,
    results: Vec<Result>,
}

impl Runner {
    fn bench<T>(&mut self, name: &'static str, mut f: impl FnMut() -> T) {
        if self.filter.as_deref().is_some_and(|flt| !name.contains(flt)) {
            return;
        }
        // Warm up and size a batch so it lasts about MEASURE / BATCHES.
        let start = Instant::now();
        let mut n = 0u64;
        while start.elapsed() < WARMUP {
            black_box(f());
            n += 1;
        }
        let per_iter = WARMUP.as_secs_f64() / n.max(1) as f64;
        let batch = ((MEASURE.as_secs_f64() / BATCHES as f64) / per_iter).max(1.0) as u64;
        let mut samples = Vec::with_capacity(BATCHES);
        for _ in 0..BATCHES {
            let t = Instant::now();
            for _ in 0..batch {
                black_box(f());
            }
            samples.push(t.elapsed().as_nanos() as f64 / batch as f64);
        }
        samples.sort_by(f64::total_cmp);
        let r = Result { name, median_ns: samples[BATCHES / 2], min_ns: samples[0] };
        println!("{:<34} {:>12} {:>12}", r.name, fmt_ns(r.median_ns), fmt_ns(r.min_ns));
        self.results.push(r);
    }
}

fn fmt_ns(ns: f64) -> String {
    if ns >= 1e6 {
        format!("{:.2} ms", ns / 1e6)
    } else if ns >= 1e3 {
        format!("{:.2} us", ns / 1e3)
    } else {
        format!("{ns:.1} ns")
    }
}

fn frame_bytes(v: &Value) -> Vec<u8> {
    encode_frame(v)
}

fn sample_session(tabs: usize) -> Session {
    Session {
        saved_at: 1_700_000_000_000,
        window: Some(WindowState { x: 10, y: 20, width: 1280, height: 820, maximized: false }),
        active: tabs / 2,
        tabs: (0..tabs)
            .map(|i| SessionTab {
                url: format!("https://example{i}.com/some/path/page-{i}.html?query=value&n={i}"),
                title: format!("Example page number {i} - a typical title length"),
            })
            .collect(),
    }
}

fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("melon-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mut save: Option<PathBuf> = None;
    let mut baseline: Option<PathBuf> = None;
    let mut filter = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--save" => save = args.next().map(PathBuf::from),
            "--baseline" => baseline = args.next().map(PathBuf::from),
            "--bench" => {} // passed by cargo bench
            other if !other.starts_with('-') => filter = Some(other.to_owned()),
            _ => {}
        }
    }
    let mut r = Runner { filter, results: Vec::new() };
    println!("{:<34} {:>12} {:>12}", "benchmark", "median", "min");

    // Address bar input -> navigation target.
    let engines = SearchEngines::default();
    r.bench("resolve/url", || resolve(black_box("https://www.example.com/path?q=1")));
    r.bench("resolve/host", || resolve(black_box("example.co.uk")));
    r.bench("resolve/search", || resolve(black_box("how fast is a melon browser")));
    r.bench("resolve/idn", || resolve(black_box("bücher.de")));
    r.bench("target_for_input/search", || target_for_input(black_box("rust gecko embedding"), &engines));

    // IPC: a typical event frame decoded and parsed, a command encoded.
    let location = frame_bytes(&json!({"t":"location","id":3,"url":"https://www.example.com/a/b?c=d",
        "back":true,"forward":false,"error":false,"same_document":false}));
    r.bench("ipc/decode+parse location", || {
        let mut d = FrameDecoder::default();
        d.push(black_box(&location));
        let m: Map<String, Value> = d.next_message().unwrap().unwrap();
        Event::parse(&m)
    });
    let mut burst = Vec::new();
    for i in 0..100 {
        burst.extend(frame_bytes(&json!({"t":"progress","id":i % 8,"value":i as f64 / 100.0})));
    }
    r.bench("ipc/decode 100 progress frames", || {
        let mut d = FrameDecoder::default();
        d.push(black_box(&burst));
        let mut n = 0;
        while let Ok(Some(m)) = d.next_message() {
            n += Event::parse(&m).is_some() as usize;
        }
        n
    });
    let cmd = Command::Navigate { id: 3, url: "https://www.example.com/path?q=1".into(), schemeless: false };
    r.bench("ipc/encode navigate", || encode_frame(&black_box(&cmd).to_json()));
    // A 16x16 favicon PNG is ~1 KB; a 32x32 one ~4 KB, as base64.
    let icon = "iVBORw0KGgo".repeat(500);
    r.bench("ipc/base64 favicon 5.5KB", || base64_decode(black_box(&icon)));

    // Session save and restore with 50 tabs.
    let session = sample_session(50);
    let text = session.to_json();
    r.bench("session/to_json 50 tabs", || black_box(&session).to_json());
    r.bench("session/from_json 50 tabs", || Session::from_json(black_box(&text)));

    // Database: opening an existing database is on the startup path.
    let dir = temp_dir();
    let path = dir.join("melon.sqlite");
    drop(Database::open(&path).expect("create db"));
    r.bench("db/open existing", || Database::open(black_box(&path)).expect("open"));
    r.bench("db/open in memory", || Database::open_in_memory().expect("open"));

    // History with 10,000 entries: suggestions run on every keystroke.
    let db = Database::open(&dir.join("history.sqlite")).expect("db");
    {
        let tx = db.conn().unchecked_transaction().expect("tx");
        for i in 0..10_000 {
            history::record_visit_at(
                &db,
                &format!("https://site{}.example.com/page/{i}", i % 700),
                &format!("Page {i} on site {}", i % 700),
                1_700_000_000_000 + i,
            )
            .expect("visit");
        }
        tx.commit().expect("commit");
    }
    r.bench("history/suggest 10k rows", || history::suggest(&db, black_box("site42"), 8).expect("suggest"));
    r.bench("history/suggest 10k no match", || history::suggest(&db, black_box("zzzz"), 8).expect("suggest"));
    let mut n = 0i64;
    r.bench("history/record_visit", || {
        n += 1;
        history::record_visit_at(&db, "https://bench.example.com/", "Bench", 1_800_000_000_000 + n).expect("visit")
    });
    r.bench("history/list page 100", || history::list(&db, "", 100, 0).expect("list"));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);

    if let Some(path) = save {
        let map: Map<String, Value> =
            r.results.iter().map(|x| (x.name.to_owned(), json!({"median_ns": x.median_ns, "min_ns": x.min_ns}))).collect();
        std::fs::write(&path, serde_json::to_string_pretty(&Value::Object(map)).unwrap()).expect("write results");
        println!("saved {}", path.display());
    }
    if let Some(path) = baseline {
        let text = std::fs::read_to_string(&path).expect("read baseline");
        let base: Value = serde_json::from_str(&text).expect("baseline JSON");
        let mut regressed = 0;
        println!("\n{:<34} {:>12} {:>12} {:>8}", "vs baseline", "baseline", "now", "ratio");
        for x in &r.results {
            let Some(b) = base.get(x.name).and_then(|v| v.get("median_ns")).and_then(Value::as_f64) else {
                continue;
            };
            let ratio = x.median_ns / b;
            let flag = if ratio > REGRESSION { "  SLOWER" } else { "" };
            regressed += (ratio > REGRESSION) as usize;
            println!("{:<34} {:>12} {:>12} {:>7.2}x{flag}", x.name, fmt_ns(b), fmt_ns(x.median_ns), ratio);
        }
        if regressed > 0 {
            println!("{regressed} benchmark(s) more than {:.0}% slower than the baseline", (REGRESSION - 1.0) * 100.0);
            std::process::exit(1);
        }
    }
}
