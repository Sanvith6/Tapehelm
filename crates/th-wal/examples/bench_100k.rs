//! Benchmark example: writes 100,000 `L2Tick` WAL frames, replays twice,
//! asserts identical SHA-256 replay digests, and reports timings.

use std::time::Instant;
use th_core::{DepthLevel, Event, InstrumentToken, L2Tick, Price, Qty};
use th_wal::{hash_to_hex, replay_stream, SyncPolicy, WalWriter};

const TICK_COUNT: u64 = 100_000;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir();
    let wal_path = dir.join("tapehelm_bench_100k.wal");
    let _ = std::fs::remove_file(&wal_path);

    let (mut writer, _) =
        WalWriter::open_or_recover_with_policy(&wal_path, SyncPolicy::Never)?;

    let t_write = Instant::now();
    for i in 0..TICK_COUNT {
        let base = 15_200_000_i64 + (i as i64 % 500) * 100;
        let bid = DepthLevel {
            price: Price::from_raw(base - 500),
            quantity: Qty::from_raw(100 + (i as i64 % 50)),
            orders: 4,
        };
        let ask = DepthLevel {
            price: Price::from_raw(base + 500),
            quantity: Qty::from_raw(120 + (i as i64 % 40)),
            orders: 3,
        };
        let event = Event::Tick(L2Tick {
            instrument_token: InstrumentToken(408_065),
            ts_ns: 1_700_000_000_000_000_000 + i * 1_000,
            last_price: Price::from_raw(base),
            last_qty: Qty::from_raw(10),
            volume: 100_000 + i,
            oi: 5_000,
            bids: [bid; 5],
            asks: [ask; 5],
        });
        let _seq = writer.append(&event)?;
    }
    writer.flush_and_sync()?;
    let write_elapsed = t_write.elapsed();
    let write_hash = writer.current_hash();
    drop(writer);

    let file_bytes = std::fs::metadata(&wal_path)?.len();

    let mut count1 = 0u64;
    let t_r1 = Instant::now();
    let hash1 = replay_stream(&wal_path, |_| count1 += 1)?;
    let r1_elapsed = t_r1.elapsed();

    let mut count2 = 0u64;
    let t_r2 = Instant::now();
    let hash2 = replay_stream(&wal_path, |_| count2 += 1)?;
    let r2_elapsed = t_r2.elapsed();

    let _ = std::fs::remove_file(&wal_path);

    assert_eq!(count1, TICK_COUNT);
    assert_eq!(count2, TICK_COUNT);
    assert_eq!(write_hash, hash1);
    assert_eq!(hash1, hash2);

    let w_us = write_elapsed.as_micros();
    let r1_us = r1_elapsed.as_micros();
    let r2_us = r2_elapsed.as_micros();
    println!("frames={TICK_COUNT} file_bytes={file_bytes}");
    println!("write_ms={}.{:02}", w_us / 1000, (w_us % 1000) / 10);
    println!("replay1_ms={}.{:02}", r1_us / 1000, (r1_us % 1000) / 10);
    println!("replay2_ms={}.{:02}", r2_us / 1000, (r2_us % 1000) / 10);
    println!("sha256={}", hash_to_hex(&hash1));

    Ok(())
}
