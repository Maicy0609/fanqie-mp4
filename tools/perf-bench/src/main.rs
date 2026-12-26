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
    let blob = std::fs::read("firmware/assets/font16-1bpp.bin")
        .expect("run from repo root");
    bench("BitmapFont::parse 兜底字库", 2_000, || {
        reader_core::BitmapFont::parse(&blob).expect("font parse")
    }, |f| f.glyph_count() as u64);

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
}
