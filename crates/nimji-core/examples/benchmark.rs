use nimji_core::config::load_config;
use nimji_core::protocol::headers::{filter_google_dot_com_cookies, merge_cookie_header};
use nimji_core::protocol::payload::build_stream_payload;
use nimji_core::protocol::stream::parse_stream_chunks;
use nimji_core::{GenerateOptions, NimjiClient, extract_response};
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;
use tokio::sync::mpsc;

fn build_synthetic_stream(chunk_count: usize) -> String {
    let mut raw = String::from(")]}'\n");
    for i in 0..chunk_count {
        let mut inner = vec![serde_json::Value::Null; 100];
        inner[1] = json!(["c_bench1234", "r_bench5678"]);
        inner[4] = json!([[
            "rc_bench9999",
            [format!(
                "Candidate response text slice #{i} with structured formatting and reasoning tokens."
            )]
        ]]);
        let inner_json = serde_json::Value::Array(inner).to_string();
        let outer = json!([["wrb.fr", null, inner_json]]).to_string();
        raw.push_str(&format!("{}\n{outer}\n", outer.len()));
    }
    raw
}

#[tokio::main]
async fn main() {
    let run_live = std::env::args().any(|a| a == "--live");

    println!("============================================================");
    println!("              RUSTY-NIMJI PERFORMANCE BENCHMARK             ");
    println!("============================================================\n");

    // 1. Stream chunk parser + canonical payload extractor (Pure CPU)
    let sample_stream = build_synthetic_stream(50);
    let iterations: usize = 2_000;
    let start = Instant::now();
    let mut total_chunks: usize = 0;
    for _ in 0..iterations {
        let chunks = parse_stream_chunks(&sample_stream);
        total_chunks += chunks.len();
        let extracted = extract_response(&chunks, None);
        std::hint::black_box(extracted);
    }
    let elapsed = start.elapsed();
    let secs = elapsed.as_secs_f64();
    let total_bytes = (sample_stream.len() * iterations) as f64;
    let mb_per_sec = (total_bytes / (1024.0 * 1024.0)) / secs;
    let streams_per_sec = (iterations as f64) / secs;
    let us_per_run = (secs * 1_000_000.0) / (iterations as f64);

    println!("[1/3] Local Stream Chunk Parser & Canonical Extractor (50 chunks/stream)");
    println!("  • Iterations:         {iterations} runs ({total_chunks} total chunks)");
    println!(
        "  • Total Time:         {:.2} ms ({:.1} µs/stream)",
        secs * 1000.0,
        us_per_run
    );
    println!(
        "  • Throughput:         {:.2} MB/s ({:.0} streams/sec)\n",
        mb_per_sec, streams_per_sec
    );

    // 2. Payload serialization + Cookie merge/scoping (Pure CPU)
    let overrides = HashMap::from([
        (
            "COOKIES".into(),
            "SID=s1; HSID=h1; __Secure-1PSID=p1; __Secure-1PSIDTS=t1; OSID=o1; COMPASS=c1; _ga=g1"
                .into(),
        ),
        ("AT_TOKEN".into(), "EXAMPLE_AT_TOKEN:1700000000000".into()),
        ("F_SID".into(), "-1234567890123456789".into()),
    ]);
    let bench_cfg = load_config(None, Some(&overrides)).expect("load synthetic bench config");
    let set_cookies = vec![
        "__Secure-1PSIDTS=rotated_new_token; Path=/; Secure; HttpOnly".to_string(),
        "__Secure-1PSIDCC=rotated_cc; Path=/; Secure".to_string(),
    ];

    let proto_iters: usize = 20_000;
    let p_start = Instant::now();
    for _ in 0..proto_iters {
        let body = build_stream_payload(&bench_cfg, "Explain Rust ownership briefly.", None, None);
        let merged = merge_cookie_header(&bench_cfg.auth.cookies, &set_cookies);
        let scoped = filter_google_dot_com_cookies(&merged);
        std::hint::black_box((body, scoped));
    }
    let p_secs = p_start.elapsed().as_secs_f64();
    let proto_ops = (proto_iters as f64) / p_secs;
    let proto_us = (p_secs * 1_000_000.0) / (proto_iters as f64);

    println!("[2/3] Protocol Payload Build + Cookie Merge & Host Scoping");
    println!("  • Iterations:         {proto_iters} runs");
    println!(
        "  • Avg Latency:        {:.2} µs/op ({:.0} ops/sec)\n",
        proto_us, proto_ops
    );

    if !run_live {
        println!(
            "[3/3] Live Gemini End-to-End Benchmark skipped (pass `--live` with valid .env credentials)."
        );
        return;
    }

    println!("[3/3] Live Gemini Web End-to-End (Cold vs Warm Pool + Keepalive)");
    let live_cfg = load_config(None, None).expect("load live config");
    let client = NimjiClient::new(live_cfg).expect("missing live credentials in .env or env");

    // Auth probe
    let auth_t0 = Instant::now();
    let auth = client.check_session().await;
    let auth_ms = auth_t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "  • Auth Check (/app):  {:.0} ms (signed_in={})",
        auth_ms, auth.signed_in
    );

    // Keepalive
    let ka_t0 = Instant::now();
    let ka_ok = client.keepalive_once().await.is_ok();
    let ka_ms = ka_t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "  • Keepalive Cycle:    {:.0} ms (RotateCookies + /batchexecute, ok={})",
        ka_ms, ka_ok
    );

    // Turn 1 (Cold TLS)
    let (tx1, mut rx1) = mpsc::unbounded_channel::<String>();
    let t1_start = Instant::now();
    let ttft1_handle = tokio::spawn(async move {
        let mut ttft: Option<f64> = None;
        while rx1.recv().await.is_some() {
            if ttft.is_none() {
                ttft = Some(t1_start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        ttft
    });
    let mut opts1 = GenerateOptions::new("Name 3 primary colors in one short sentence.");
    opts1.include_images = false;
    let res1 = client
        .generate(opts1, None, Some(tx1))
        .await
        .expect("turn 1 failed");
    let t1_total = t1_start.elapsed().as_secs_f64() * 1000.0;
    let ttft1 = ttft1_handle.await.ok().flatten();
    println!(
        "  • Turn 1 (Cold TLS):  TTFT={} ms | Total={:.0} ms | {} chars ({} chunks)",
        ttft1
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "N/A".into()),
        t1_total,
        res1.text.as_deref().unwrap_or("").len(),
        res1.meta.chunk_count
    );

    // Turn 2 (Warm pooled HTTP/2 socket)
    let (tx2, mut rx2) = mpsc::unbounded_channel::<String>();
    let t2_start = Instant::now();
    let ttft2_handle = tokio::spawn(async move {
        let mut ttft: Option<f64> = None;
        while rx2.recv().await.is_some() {
            if ttft.is_none() {
                ttft = Some(t2_start.elapsed().as_secs_f64() * 1000.0);
            }
        }
        ttft
    });
    let mut opts2 = GenerateOptions::new("Now name 3 secondary colors in one short sentence.");
    opts2.include_images = false;
    let res2 = client
        .generate(opts2, Some(res1.conversation), Some(tx2))
        .await
        .expect("turn 2 failed");
    let t2_total = t2_start.elapsed().as_secs_f64() * 1000.0;
    let ttft2 = ttft2_handle.await.ok().flatten();
    println!(
        "  • Turn 2 (Warm Pool): TTFT={} ms | Total={:.0} ms | {} chars ({} chunks)",
        ttft2
            .map(|v| format!("{v:.0}"))
            .unwrap_or_else(|| "N/A".into()),
        t2_total,
        res2.text.as_deref().unwrap_or("").len(),
        res2.meta.chunk_count
    );
}
