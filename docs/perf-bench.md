# 设备端性能基准

Maicy 2026-12-26 要求：板子性能不好，优化要有自己设计的基准实测，
不许只给估算。

## host 微基准（可重复）

```bash
cargo run --release --manifest-path tools/perf-bench/Cargo.toml
```

覆盖 paginate 整章、find_page、拼音 lookup（多输入）、
char_width/kinsoku 内层、diff_rects（小变化/整帧）、
parse_chapters_batch 20 章。每项预热后 7 轮取中位数，
带校验和防结果漂移。语料确定性生成（章节 2365 字、
batch JSON 227KB/20 章），不依赖网络与真实账号数据。

**与真机差异**：host 是 x86 大核 + 大缓存，绝对 µs 不等于
ESP32-S3（240MHz、PSRAM、cache 小）；host 数字只用于优化前后
同基准相对对比。真机上 PSRAM 流量类优化（diff 行快路径、
fill_rect 行填充）相对收益通常更大，JSON/分配类需上板复测。

## 固件计时点（上板后）

acceptance 固件串口日志已有心跳/状态切换记录；上板后在
render/flush、paginate、sync 下载三处加 esp_timer 打点，
与 host 基准同语料对比，数字回填本文件。QEMU 时序不代表
真机（无 PSRAM/QSPI 真实延迟），只做功能冒烟不做性能结论。

## 2026-12-26 优化前后（host 实测，中位数）

| 项 | 前 | 后 | 倍率 |
|---|---|---|---|
| paginate 整章 | 83.89 µs | 54.96 µs | 1.53× |
| diff_rects 小变化 | 190.93 µs | 9.83 µs | 19.4× |
| diff_rects 整帧 | 196.93 µs | 178.30 µs | 1.10× |
| pinyin shi | 5.20 µs | 4.31 µs | 1.21× |
| pinyin zhong | 3.29 µs | 2.45 µs | 1.34× |
| pinyin lv | 3.62 µs | 2.71 µs | 1.34× |
| pinyin x（候选多） | 33.18 µs | 31.26 µs | 1.06× |
| parse_chapters_batch | 871.60 µs | 880.95 µs | ~1.0×（host 拷贝便宜，省的是设备内存流量） |
| BitmapFont::parse/次 | 4.54 µs（每帧几十次） | 0（load 缓存） | 消除 |
| find_page | 0.52 µs | 0.48 µs | 页数少，收益在长章 |

校验和优化前后一致（paginate 25400、diff 144000/307200000、
batch 100000 等），排版/候选/解析结果严格不变。
