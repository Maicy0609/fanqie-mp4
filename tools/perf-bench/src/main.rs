//! fanqie-mp4 设备端热路径 host 微基准。
//!
//! 运行：`cargo run --release --manifest-path tools/perf-bench/Cargo.toml`
//! 每项预热后跑多轮取中位数，输出 µs/次 与校验和（防优化掉、防结果漂移）。
//! 注意：host x86 绝对值不等于 ESP32-S3 真机；用途是优化前后同基准相对对比。
//! 真机计时点见 docs/perf-bench.md（acceptance 固件串口日志）。

use std::hint::black_box;
use std::time::Instant;

fn bench<T>(name: &str, iters: u32, mut f: impl FnMut() -> T, checksum: impl Fn(&T) -> u64) {
    // 预热
    for _ in 0..3 {
        black_box(f());
    }
    let mut samples = Vec::new();
    let mut sum = 0u64;
    for _ in 0..7 {
        let t = Instant::now();
        let mut acc = 0u64;
        for _ in 0..iters {
            let r = f();
            acc = acc.wrapping_add(checksum(&r));
            black_box(&r);
        }
        samples.push(t.elapsed().as_nanos() as f64 / f64::from(iters) / 1000.0);
        sum = acc;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "{name:<28} {:>10.2} µs/次  (min {:.2})  checksum={sum}",
        samples[samples.len() / 2],
        samples[0]
    );
}

/// 确定性伪小说语料：约 3000 字一章，含标点/对话/数字/英文。
fn chapter_text() -> String {
    let para = "他说：「第3章的答案是42！」然后笑了笑（小声地），问道：真的吗？\
        她点了点头……窗外雨声渐密，Chapter 12 的标题在灯下泛着微光。\
        价格是3.14元，折扣50%！这怎么可能？（是的）——他又点了点头，\
        把书翻到下一页，继续读下去，仿佛整个世界都安静了下来。";
    let mut s = String::from("第一章 雨夜\n");
    for _ in 0..18 {
        s.push_str(para);
        s.push('\n');
    }
    s
}

fn batch_json() -> (Vec<u8>, Vec<String>) {
    // 模拟 chapters/batch 20 章响应：每章约 100 段。
    let mut ids = Vec::new();
    let mut body = String::from("{\"code\":0,\"data\":{");
    for i in 0..20 {
        let id = format!("7143038691944959{i:03}");
        if i > 0 {
            body.push(',');
        }
        body.push_str(&format!(
            "\"{id}\":{{\"title\":\"第{}章\",\"content\":\"",
            i + 1
        ));
        for p in 0..100 {
            if p > 0 {
                body.push_str("\\n");
            }
            body.push_str(
                "他站在雨里，望着远处的灯火，心里想着那些没有说出口的话，久久不能平静下来。",
            );
        }
        body.push_str("\"}");
        ids.push(id);
    }
    body.push_str("}}");
    (body.into_bytes(), ids)
}

fn main() {
    let text = chapter_text();
    println!(
        "语料: 章节 {} 字节 / {} 字",
        text.len(),
        text.chars().count()
    );
    let cfg = reader_core::LayoutConfig::default();

    bench(
        "paginate 整章",
        200,
        || reader_core::paginate(&text, &cfg),
        |pages| pages.iter().map(|p| p.lines.len() as u64).sum(),
    );

    let pages = reader_core::paginate(&text, &cfg);
    bench(
        "find_page 末尾偏移",
        100_000,
        || reader_core::layout::find_page(&pages, text.chars().count()),
        |r| r.unwrap_or(0) as u64,
    );

    for input in ["shi", "zhong", "shiri", "x", "lv", "zhuang"] {
        bench(
            &format!("pinyin lookup {input}"),
            2_000,
            || reader_core::lookup_candidates(input),
            |r| r.candidates.len() as u64,
        );
    }

    // 字形查找+像素采样：用内置兜底字库若存在则跳过（host 无 blob 时用合成）。
    // 这里测 char_width + kinsoku 判定（排版内层）。
    bench(
        "char_width+kinsoku 3k字",
        2_000,
        || {
            text.chars()
                .map(|c| {
                    u64::from(reader_core::layout::char_width(c))
                        + u64::from(reader_core::layout::is_no_start(c))
                        + u64::from(reader_core::layout::is_no_end(c))
                })
                .sum::<u64>()
        },
        |r| *r,
    );

    // 脏区 diff：小变化（顶栏一行）与整帧变化
    let prev = vec![0xFFFFu16; 320 * 480];
    let mut curr = prev.clone();
    for x in 100..170 {
        curr[10 * 320 + x] = 0;
    }
    bench(
        "diff_rects 小变化",
        2_000,
        || reader_core::dirty::diff_rects(&prev, &curr, 320, 480),
        |r| u64::from(r.total_area()),
    );
    let curr2 = vec![0u16; 320 * 480];
    bench(
        "diff_rects 整帧变化",
        2_000,
        || reader_core::dirty::diff_rects(&prev, &curr2, 320, 480),
        |r| u64::from(r.total_area()),
    );

    // 字库 parse（7552 索引校验）：旧 pick() 每次画字/测宽重跑，
    // 现 load 时解析一次缓存，此项即每帧省下的量级（×调用次数）。
    let blob = std::fs::read("firmware/assets/font16-1bpp.bin").expect("run from repo root");
    bench(
        "BitmapFont::parse 兜底字库",
        2_000,
        || reader_core::BitmapFont::parse(&blob).expect("font parse"),
        |f| f.glyph_count() as u64,
    );

    let (body, ids) = batch_json();
    let id_refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    println!("语料: batch JSON {} 字节 / 20 章", body.len());
    bench(
        "parse_chapters_batch 20章",
        50,
        || {
            sync_client::parse_chapters_batch(200, &body, "7143038691944959011", &id_refs)
                .expect("batch parse")
        },
        |r| r.iter().map(|c| c.paragraphs.len() as u64).sum(),
    );
    redraw_gate_bench();
}

/// 非阅读屏 500ms 周期重绘：签名门控前后对比（60 秒静态屏）。
///
/// 模型口径（与固件一致）：每 500ms 一拍，60 秒 = 120 拍。
/// - 优化前：每拍无条件整帧 fill（307,200B 写）+ 新板脏区
///   diff（读 prev+curr 共 614,400B）+ flush（旧板整帧
///   QSPI 推 307,200B；新板 diff 为空不推）。
/// - 优化后：每拍只算内容签名问门控；静态屏首帧画、其余
///   119 拍跳过（零 fill/diff/flush）。
///
/// 文字绘制成本两边都没建模（优化后同样省掉），故 CPU
/// 节省是低估。host 帧缓冲在 RAM、真机在 PSRAM，fill/diff
/// 真机相对更贵；QSPI 传输时间 host 无对应物，只报字节量。
fn redraw_gate_bench() {
    use reader_core::{RedrawGate, SignatureBuilder};
    const W: usize = 320;
    const H: usize = 480;
    const FRAME_BYTES: u64 = (W * H * 2) as u64;
    const TICKS: u64 = 120; // 60 秒 × 2 拍/秒

    // 代表性静态帧：背景 + 若干色块（模拟主屏/书架版式）。
    let mut frame = vec![0xF7BEu16; W * H];
    for (x0, y0, w, h, color) in [
        (16, 96, 136, 120, 0xFFFFu16),
        (168, 96, 136, 120, 0xFFFF),
        (16, 232, 136, 120, 0xFFFF),
        (168, 232, 136, 120, 0xFFFF),
        (0, 29, 320, 1, 0xC618),
    ] {
        for y in y0..y0 + h {
            frame[y * W + x0..y * W + x0 + w].fill(color);
        }
    }
    let prev = frame.clone();

    // 代表性签名：书架屏（公共项 + 可见 6 本书字段），
    // 与固件 screen_signature 的 Shelf 分支同构成。
    let book_ids: Vec<String> = (0..6).map(|i| format!("71430386919449590{i:02}")).collect();
    let shelf_signature = || {
        let mut sig = SignatureBuilder::new();
        sig.write_bool(false);
        sig.write_opt_u64(Some(87));
        sig.write_usize(2);
        for has in [true, true, false] {
            sig.write_bool(has);
        }
        sig.tag("shelf");
        sig.write_usize(23);
        sig.write_usize(0);
        sig.write_opt_str(None);
        for book_id in &book_ids {
            sig.write_str(book_id);
            sig.write_str("一本名字不算短的小说标题示例");
            sig.write_opt_str(Some("作者名字"));
            sig.write_u64(128);
            sig.write_opt_u64(Some(1024));
        }
        sig.finish()
    };

    // Wi-Fi 列表签名（20 个网络全喂，签名成本上界代表）。
    let mut flow = reader_core::WifiFlow::new(30, None);
    flow.start_scan();
    flow.on_scan_results(
        (0..20)
            .map(|i| reader_core::WifiNetwork {
                ssid: format!("HomeWiFi-{i}"),
                rssi_dbm: -40 - i as i16,
                security: reader_core::WifiSecurity::Wpa2,
                channel: 6,
            })
            .collect(),
    );
    let wifi_signature = || {
        let mut sig = SignatureBuilder::new();
        sig.write_bool(false);
        sig.write_opt_u64(Some(87));
        sig.tag("wifi");
        sig.write_wifi_flow_visible(&flow);
        sig.finish()
    };

    bench("签名 书架屏(6本可见行)", 20_000, shelf_signature, |_| 1);
    bench("签名 Wi-Fi屏(20网络)", 20_000, wifi_signature, |_| 1);

    // 单次整帧重绘的 fill+diff 成本（不含文字绘制/QSPI）。
    let mut fb = frame.clone();
    bench(
        "整帧 fill+diff(静态帧)",
        2_000,
        || {
            fb.copy_from_slice(&frame);
            reader_core::dirty::diff_rects(&prev, &fb, W as u16, H as u16)
        },
        |r| u64::from(r.total_area()),
    );

    // 60 秒静态屏模拟：优化前每拍重绘 vs 优化后门控。
    // 每轮跑完整 120 拍，7 轮取中位 CPU 时间；计数确定性。
    let simulate = |gated: bool| -> (f64, u64, u64, u64) {
        let mut samples = Vec::new();
        let mut counts = (0u64, 0u64, 0u64);
        for _ in 0..7 {
            let mut fb = frame.clone();
            let mut gate = RedrawGate::new();
            let (mut redraws, mut fill_bytes, mut diff_bytes) = (0u64, 0u64, 0u64);
            let start = Instant::now();
            for _tick in 0..TICKS {
                let signature = gated.then(shelf_signature);
                if let Some(signature) = signature {
                    if !gate.should_draw(signature) {
                        continue;
                    }
                }
                fb.copy_from_slice(&frame);
                fill_bytes += FRAME_BYTES;
                let tracker = reader_core::dirty::diff_rects(&prev, &fb, W as u16, H as u16);
                diff_bytes += FRAME_BYTES * 2;
                black_box(tracker.total_area());
                redraws += 1;
                if let Some(signature) = signature {
                    gate.mark_drawn(signature);
                }
            }
            samples.push(start.elapsed().as_nanos() as f64 / 1000.0);
            counts = (redraws, fill_bytes, diff_bytes);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (samples[samples.len() / 2], counts.0, counts.1, counts.2)
    };
    let (before_us, before_redraws, before_fill, before_diff) = simulate(false);
    let (after_us, after_redraws, after_fill, after_diff) = simulate(true);
    println!("静态屏 60 秒（120 拍）host 模拟:");
    println!(
        "  优化前: 重绘 {before_redraws} 次, fill 写 {before_fill} B, diff 读 {before_diff} B,          旧板 QSPI 推 {} B, CPU {before_us:.0} µs",
        before_redraws * FRAME_BYTES
    );
    println!(
        "  优化后: 重绘 {after_redraws} 次, fill 写 {after_fill} B, diff 读 {after_diff} B,          旧板 QSPI 推 {} B, CPU {after_us:.0} µs",
        after_redraws * FRAME_BYTES
    );

    // 动态屏对照：锁屏冷却 60 秒倒计时，签名按整秒变，
    // 120 拍里应重绘 60 次（每秒一次），不多不少。
    let mut gate = RedrawGate::new();
    let mut redraws = 0u64;
    for tick in 0..TICKS {
        let remaining_secs = 60 - tick / 2;
        let mut sig = SignatureBuilder::new();
        sig.tag("lock");
        sig.write_usize(0);
        sig.write_opt_str(Some("密码错误，请重试"));
        sig.write_opt_u64(Some(remaining_secs));
        let signature = sig.finish();
        if gate.should_draw(signature) {
            redraws += 1;
            gate.mark_drawn(signature);
        }
    }
    println!("锁屏冷却 60 秒（120 拍）: 重绘 {redraws} 次（预期 60，每秒一次）");
    assert_eq!(redraws, 60);
    assert_eq!(after_redraws, 1);
    assert_eq!(before_redraws, TICKS);
}
