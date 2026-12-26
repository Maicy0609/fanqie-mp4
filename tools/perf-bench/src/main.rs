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
    round2_bench(&text);
}

/// reader-core 第二轮五项（字形直拷/advance+resolve 合并/拼音
/// collect 去分配/CRC 表驱动/layout cur 复用）的基准与结果快照。
/// 旧路径参考实现保留在本文件内同基准对照；新路径走 reader-core
/// 公开 API。两边帧缓冲/校验和断言逐字节一致，漂移即 panic。
fn round2_bench(text: &str) {
    // 分页快照：全部行文本+偏移的 FNV 哈希（layout 改动防漂移）。
    let pages = reader_core::paginate(text, &reader_core::LayoutConfig::default());
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for page in &pages {
        for line in &page.lines {
            for b in line.text.bytes() {
                hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
            }
            hash = (hash ^ line.char_offset as u64).wrapping_mul(0x0000_0100_0000_01b3);
            hash = (hash ^ line.byte_offset as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    println!(
        "快照 paginate: {} 页 {} 行 hash={hash:016x}",
        pages.len(),
        pages.iter().map(|p| p.lines.len()).sum::<usize>()
    );

    // 拼音候选快照（顺序防漂移）+ 单字母最坏输入基准。
    for input in [
        "s", "z", "h", "x", "shi", "zh", "zg", "lv", "nu", "zhongguo",
    ] {
        let lookup = reader_core::lookup_candidates(input);
        let head: String = lookup.candidates.iter().take(16).map(|c| c.ch).collect();
        let tail: String = lookup
            .candidates
            .iter()
            .rev()
            .take(4)
            .map(|c| c.ch)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        println!(
            "快照 pinyin {input}: {} 候选 consume={} head={head} tail={tail}",
            lookup.candidates.len(),
            lookup.consume_len
        );
    }
    for input in ["s", "z", "h"] {
        bench(
            &format!("pinyin lookup {input}"),
            2_000,
            || reader_core::lookup_candidates(input),
            |r| r.candidates.len() as u64,
        );
    }

    // 三档 TF 字库（4bpp）：CRC + 字形绘制 + advance/resolve。
    let blobs: Vec<Vec<u8>> = [16u8, 20, 24]
        .iter()
        .map(|px| std::fs::read(format!("assets/font/font{px}.bin")).expect("run from repo root"))
        .collect();
    let total: usize = blobs.iter().map(Vec::len).sum();
    println!("语料: 三档字库共 {total} 字节");
    let fonts: Vec<reader_core::BitmapFont<'_>> = blobs
        .iter()
        .map(|b| reader_core::BitmapFont::parse(b).expect("tier font parse"))
        .collect();

    // CRC：旧按位参考 vs verify_crc（表驱动后同行测新实现）。
    bench(
        "CRC 按位参考 三档",
        20,
        || {
            blobs
                .iter()
                .map(|b| crc32_bitwise(&b[32..]))
                .fold(0u32, |a, c| a ^ c)
        },
        |r| u64::from(*r),
    );
    bench(
        "CRC verify_crc 三档",
        20,
        || {
            fonts
                .iter()
                .map(|f| f.verify_crc().map(|()| 1u64).unwrap_or(0))
                .sum::<u64>()
        },
        |r| *r,
    );

    // 阅读页语料：16px 档 18 字/行 × 22 行 = 396 字（真实字形）。
    let page_text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .take(396)
        .collect();
    let font16 = fonts[0];
    bench(
        "advance+resolve 分开 396字",
        2_000,
        || {
            let mut counter = reader_core::MissingGlyphCounter::new();
            page_text
                .chars()
                .map(|ch| {
                    u64::from(font16.advance(ch))
                        + u64::from(font16.resolve(ch, &mut counter).map_or(0, |g| g.advance))
                })
                .sum::<u64>()
        },
        |r| *r,
    );
    bench(
        "resolve_with_advance 396字",
        2_000,
        || {
            let mut counter = reader_core::MissingGlyphCounter::new();
            page_text
                .chars()
                .map(|ch| {
                    let (glyph, advance) = font16.resolve_with_advance(ch, &mut counter);
                    u64::from(advance) + u64::from(glyph.map_or(0, |g| g.advance))
                })
                .sum::<u64>()
        },
        |r| *r,
    );

    // 字形绘制整页：旧双线性浮点参考 vs 整数行解包直拷。
    // 帧缓冲模型与固件 blend_pixel 同口径（RGB565 alpha 混合）。
    let old_fb = render_page_bilinear(&font16, &page_text);
    let new_fb = render_page_identity(&font16, &page_text);
    assert_eq!(old_fb, new_fb, "identity blit must be byte-identical");
    println!(
        "快照 字形页帧缓冲 hash={:016x}",
        old_fb.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, p| {
            (h ^ u64::from(*p)).wrapping_mul(0x0000_0100_0000_01b3)
        })
    );
    bench(
        "字形页 双线性参考 16px",
        200,
        || render_page_bilinear(&font16, &page_text),
        |fb| fb.iter().map(|p| u64::from(*p)).sum(),
    );
    bench(
        "字形页 整数直拷 16px",
        200,
        || render_page_identity(&font16, &page_text),
        |fb| fb.iter().map(|p| u64::from(*p)).sum(),
    );
    // 20/24 档恒等缩放同样逐字节断言（epsilon 边界）。
    for font in &fonts[1..] {
        let old_fb = render_page_bilinear(font, &page_text);
        let new_fb = render_page_identity(font, &page_text);
        assert_eq!(
            old_fb,
            new_fb,
            "identity blit {}px byte-identical",
            font.px()
        );
    }
}

/// 旧按位 CRC-32 参考（优化前 verify_crc 实现，留作对照）。
fn crc32_bitwise(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn blend565(fb: &mut [u16], x: i32, y: i32, color: u16, alpha: u16) {
    if x < 0 || y < 0 || x >= 320 || y >= 480 || alpha == 0 {
        return;
    }
    let idx = y as usize * 320 + x as usize;
    if alpha >= 255 {
        fb[idx] = color;
        return;
    }
    let bg = fb[idx];
    let mix = |shift: u16, mask: u16| -> u16 {
        let f = (color >> shift) & mask;
        let b = (bg >> shift) & mask;
        ((f * alpha + b * (255 - alpha)) / 255) << shift
    };
    fb[idx] = mix(11, 0x1F) | mix(5, 0x3F) | mix(0, 0x1F);
}

/// 旧绘制路径参考：逐像素双线性浮点（固件优化前 draw_text 内层）。
fn render_page_bilinear(font: &reader_core::BitmapFont<'_>, text: &str) -> Vec<u16> {
    let mut fb = vec![0xFFFFu16; 320 * 480];
    let px = font.px();
    let tier = f32::from(px);
    let mut counter = reader_core::MissingGlyphCounter::new();
    for (i, ch) in text.chars().enumerate() {
        let pen_x = 16 + (i % 18) as i32 * i32::from(px);
        let baseline_y = 40 + (i / 18) as i32 * (i32::from(px) + 4);
        let Some(glyph) = font.resolve(ch, &mut counter) else {
            continue;
        };
        let top = baseline_y as f32 - f32::from(px) * 0.82;
        let max_level = f32::from(glyph.max_level());
        for dy in 0..i32::from(px) {
            let sy = (dy as f32 + 0.5) / f32::from(px) * tier - 0.5;
            for dx in 0..i32::from(px) {
                let sx = (dx as f32 + 0.5) / f32::from(px) * tier - 0.5;
                let level = bilinear_ref(&glyph, sx, sy) / max_level;
                if level > 0.0 {
                    blend565(
                        &mut fb,
                        pen_x + dx,
                        top as i32 + dy,
                        0x0000,
                        (level.clamp(0.0, 1.0) * 255.0) as u16,
                    );
                }
            }
        }
    }
    fb
}

fn bilinear_ref(glyph: &reader_core::Glyph<'_>, sx: f32, sy: f32) -> f32 {
    let x0 = sx.floor() as i32;
    let y0 = sy.floor() as i32;
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let sample = |x: i32, y: i32| -> f32 {
        if x < 0 || y < 0 || x >= i32::from(glyph.px) || y >= i32::from(glyph.px) {
            0.0
        } else {
            f32::from(glyph.pixel(x as u8, y as u8))
        }
    };
    sample(x0, y0) * (1.0 - fx) * (1.0 - fy)
        + sample(x0 + 1, y0) * fx * (1.0 - fy)
        + sample(x0, y0 + 1) * (1.0 - fx) * fy
        + sample(x0 + 1, y0 + 1) * fx * fy
}

/// 新绘制路径：恒等缩放整数行解包直拷（固件优化后 draw_text 内层）。
fn render_page_identity(font: &reader_core::BitmapFont<'_>, text: &str) -> Vec<u16> {
    let mut fb = vec![0xFFFFu16; 320 * 480];
    let px = font.px();
    let mut counter = reader_core::MissingGlyphCounter::new();
    let mut row = [0u8; 64];
    for (i, ch) in text.chars().enumerate() {
        let pen_x = 16 + (i % 18) as i32 * i32::from(px);
        let baseline_y = 40 + (i / 18) as i32 * (i32::from(px) + 4);
        let Some(glyph) = font.resolve(ch, &mut counter) else {
            continue;
        };
        let top = (baseline_y as f32 - f32::from(px) * 0.82) as i32;
        for dy in 0..px {
            glyph.unpack_row(dy, &mut row);
            for dx in 0..px {
                let alpha = glyph.alpha(row[usize::from(dx)]);
                if alpha > 0 {
                    blend565(
                        &mut fb,
                        pen_x + i32::from(dx),
                        top + i32::from(dy),
                        0x0000,
                        alpha,
                    );
                }
            }
        }
    }
    fb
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
