use datastratum_core::{ResultPage, Row, Value};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use tauri::ipc::Response;

const ROWS: usize = 500;
const PAGE_COUNT: usize = 4;
const REPEATS: usize = 24;
const BYTE_LIMIT: usize = 1024 * 1024;

#[derive(Copy, Clone, Serialize)]
#[serde(rename_all = "lowercase")]
enum Shape {
    Narrow,
    Wide,
}

#[derive(Copy, Clone, Serialize)]
#[serde(rename_all = "lowercase")]
enum Transport {
    Json,
    Binary,
}

#[derive(Copy, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Settings {
    shape: Shape,
    transport: Transport,
    pages: usize,
    rows: usize,
    repeats: usize,
}

struct CachedPage {
    json: String,
    checksum: u32,
}
struct Benchmark {
    settings: Settings,
    pages: Vec<CachedPage>,
}

fn fixture_row(index: usize, shape: Shape) -> Row {
    let exact_id = 9_007_199_254_740_993_u64 + index as u64;
    let mut row = vec![
        Value::Int64(exact_id.to_string()),
        Value::Decimal(format!("12345678901234567890.{index:08}")),
        Value::Bool(index.is_multiple_of(2)),
    ];
    if matches!(shape, Shape::Wide) {
        row.extend([
            Value::Text(format!(
                "row {index} café \"quoted\"\n{}",
                "abcdef".repeat(64)
            )),
            Value::Bytes((0..128).map(|n| ((index + n) % 251) as u8).collect()),
            Value::Temporal(format!("2026-11-25T12:34:{:02}.{index:06}Z", index % 60)),
            Value::Json(format!("{{\"id\":{exact_id}}}")),
            if index.is_multiple_of(3) {
                Value::Null
            } else {
                Value::Text(String::new())
            },
            Value::UInt64((u64::MAX - index as u64).to_string()),
        ]);
    }
    row
}

impl Benchmark {
    fn new(shape: Shape, transport: Transport) -> Self {
        let pages = (0..PAGE_COUNT)
            .map(|page| {
                let rows: Vec<Row> = (page * ROWS..(page + 1) * ROWS)
                    .map(|i| fixture_row(i, shape))
                    .collect();
                let encoded_bytes = serde_json::to_vec(&rows).unwrap().len();
                let json = serde_json::to_string(&ResultPage {
                    rows,
                    encoded_bytes,
                })
                .unwrap();
                assert!(
                    json.len() <= BYTE_LIMIT,
                    "synthetic page exceeds plan budget"
                );
                let checksum = json.bytes().fold(0x811c9dc5_u32, |hash, b| {
                    (hash ^ u32::from(b)).wrapping_mul(0x01000193)
                });
                CachedPage { json, checksum }
            })
            .collect();
        Self {
            settings: Settings {
                shape,
                transport,
                rows: ROWS,
                pages: PAGE_COUNT,
                repeats: REPEATS,
            },
            pages,
        }
    }
}

#[tauri::command]
fn bench_settings(state: tauri::State<'_, Benchmark>) -> Settings {
    state.settings
}

#[tauri::command]
fn bench_page(index: usize, state: tauri::State<'_, Benchmark>) -> Result<Response, &'static str> {
    let page = state.pages.get(index).ok_or("unknown benchmark page")?;
    Ok(match state.settings.transport {
        Transport::Json => Response::new(page.json.clone()),
        Transport::Binary => Response::new(page.json.as_bytes().to_vec()),
    })
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    index: usize,
    rows: usize,
    bytes: usize,
    checksum: u32,
    received_ms: f64,
    decoded_ms: f64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    user_agent: String,
    samples: Vec<Sample>,
}

#[tauri::command]
fn bench_finish(
    app: tauri::AppHandle,
    state: tauri::State<'_, Benchmark>,
    report: Report,
) -> Result<(), &'static str> {
    if report.samples.len() != REPEATS + 1 || report.user_agent.len() > 1024 {
        return Err("invalid native benchmark report");
    }
    for (i, sample) in report.samples.iter().enumerate() {
        let page = &state.pages[i % PAGE_COUNT];
        if sample.index != i % PAGE_COUNT
            || sample.rows != ROWS
            || sample.bytes != page.json.len()
            || sample.checksum != page.checksum
            || !sample.received_ms.is_finite()
            || !sample.decoded_ms.is_finite()
            || sample.received_ms < 0.0
            || sample.decoded_ms < sample.received_ms
        {
            return Err("WebView sample failed native validation");
        }
    }
    let output = serde_json::json!({ "settings": state.settings, "report": report });
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "DATASTRATUM_IPC {output}").map_err(|_| "failed writing measurement")?;
    stdout.flush().map_err(|_| "failed flushing measurement")?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn bench_fail(app: tauri::AppHandle, reason: String) {
    eprintln!(
        "IPC measurement failed: {}",
        reason.chars().take(240).collect::<String>()
    );
    app.exit(1);
}

fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let invalid = || -> ! {
        eprintln!("Usage: native-ipc --ipc-benchmark <narrow|wide> <json|binary>");
        std::process::exit(64);
    };
    let [flag, shape, mode] = args.as_slice() else {
        invalid()
    };
    if flag != "--ipc-benchmark" {
        invalid();
    }
    let shape = match shape.as_str() {
        "narrow" => Shape::Narrow,
        "wide" => Shape::Wide,
        _ => invalid(),
    };
    let transport = match mode.as_str() {
        "json" => Transport::Json,
        "binary" => Transport::Binary,
        _ => invalid(),
    };
    tauri::Builder::default()
        .manage(Benchmark::new(shape, transport))
        .invoke_handler(tauri::generate_handler![
            bench_settings,
            bench_page,
            bench_finish,
            bench_fail
        ])
        .run(tauri::generate_context!("benchmark/tauri.conf.json"))
        .expect("native IPC benchmark could not start");
}
