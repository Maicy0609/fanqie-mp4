# 设备端性能基准

Maicy 2026-12-26 要求：板子性能不好，优化要有自己设计的基准实测，
不许只给估算。

## host 微基准（可重复）

```bash
cargo run --release --manifest-path tools/perf-bench/Cargo.toml
```

覆盖 paginate 整章、find_page、拼音 lookup（多输入）、
char_width/kinsoku 内层、diff_rects（小变化/整帧）、
parse_chapters_batch 20 章、sync 第二轮五项（见文末）。每项预热后 7 轮取中位数，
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

## 非阅读屏签名门控（2026-12-26，分支 perf/redraw-signature-gate）

问题：事件循环每 500ms 无条件重绘非阅读屏，静态屏每秒
两次整帧 fill（307,200B 写 PSRAM）+ 新板脏区 diff
（读 614,400B）+ 旧板整帧 QSPI 推送（307,200B，
40MHz 四线约 15.4ms/帧），画面逐像素不变纯耗电。

做法：渲染前算内容签名（reader-core `redraw`，双路
FNV 128 位），与上次成功 flush 的签名相同则跳过渲染+
flush。500ms 检查节拍不变；时间类字段按显示粒度喂入
（锁屏冷却剩余整秒、Wi-Fi 扫描已用整秒），数字变化的
那一拍签名必变、照常重绘，可见时序与无条件重绘逐拍
一致。flush 失败不记账，下一拍必然重试。

### 重绘触发点审计（2026-12-26 对 main.rs/display.rs 全量 grep）

| 触发点 | 门控行为 |
|---|---|
| 500ms 周期检查（非阅读屏） | 签名不变跳过；电量/倒计时/扫描秒数/Wi-Fi 状态变化当拍重绘 |
| 各屏点按后 render_screen | 状态变化签名必变照常画；点空白/无变化点按跳过（原为重画同帧，无可见差异；本 UI 无按压态反馈） |
| 阅读页 render_screen | 不门控（签名 None）；render_reading 入口 invalidate，回非阅读屏必重绘 |
| PIN 输错抖动两帧（handle_lock_tap 直绘） | render_lock 入口 invalidate，随后归位帧必重绘 |
| 阻塞进度帧（连 Wi-Fi/搜索中/更新回调直绘） | render_progress/render_update 入口 invalidate，结束后结果帧必重绘 |
| 首帧（开机） | 无基线必画 |
| 关屏/休眠（set_display_on/set_sleep） | invalidate，重新开屏后必重绘 |
| acceptance 模式直绘 | 不走 render_screen，门控不参与 |

签名构成：公共项（屏名/深色模式/电量百分比/TF 字库
档位）+ 各屏 render_* 全部入参（逐项对表见
firmware/src/main.rs `screen_signature` 注释）。明确
排除的不可见项：目录来源、键盘返回目标、掩码密码明文
（只喂圆点数）、列表非可见页行（喂总数+钳制页码+
可见行）。顶栏无时钟，电量是唯一周期变化的公共项。

### 基准（host，tools/perf-bench 同命令）

静态屏 60 秒 = 120 拍模拟（fill+diff 建模，文字绘制
与 QSPI 传输时间未建模、只报字节量，故 CPU 节省低估；
host 帧缓冲在 RAM、真机 PSRAM，fill/diff 真机相对
更贵）：

| 项 | 优化前 | 优化后 |
|---|---|---|
| 重绘次数 | 120 | 1（首帧） |
| fill 写 | 36,864,000 B | 307,200 B |
| diff 读（新板） | 73,728,000 B | 614,400 B |
| QSPI 推（旧板） | 36,864,000 B | 307,200 B |

即静态屏稳态：fill 614,400 B/s → 0，diff 读
1,228,800 B/s → 0，旧板 QSPI 推 614,400 B/s → 0；
每拍只剩签名计算（host 实测书架屏 1.73 µs/次、
Wi-Fi 20 网络屏 2.03 µs/次，对照整帧 fill+diff
16.53 µs/次；60 秒模拟 CPU 1,870 µs → 224 µs，
含 120 次签名计算）。锁屏冷却 60 秒对照：120 拍
重绘 60 次（每秒一次，与倒计时显示粒度一致）。
QEMU 冒烟（截图 ~/workspace/your_files/qemu-perf-display/）：
主屏/书架静态等待 3 秒与空点后截图逐字节不变，进
书架/阅读/翻页/目录/设置/深色切换均正常重绘，
深色切回浅色与切换前逐字节一致。

### 能耗收益（估算，非实测）

真机未测，以下为模型估算：旧板每帧 QSPI 传输约
15.4ms（方案书 §5.2 口径）+ fill/文字绘制 CPU 时间
未知，设单帧重绘总活跃时间 T。静态屏省活跃占空比
2T/1000；按 battery 模型 Active 68mA、LightSleep
34mA 的差值 34mA 折算，T=15ms 时约省 1.0mA 平均
电流，T=30ms 时约省 2.0mA（5V 侧）。新板无整帧
QSPI 推送，省的是 fill+diff+文字绘制的 CPU/PSRAM
活跃时间，量级小于旧板。上板后用 acceptance 计时点
实测单帧 render+flush 耗时回填本节，估算不作结论。

## reader-core 第二轮五项（2026-12-26，分支 perf/reader-core-round2）

做法（结果严格不变，等价测试锁死）：

1. **字形行解包+整数直拷**：请求字号 == 档位字号（阅读
   16/20/24 常态）时 `Glyph::unpack_row` 整行解包 +
   `Glyph::alpha` 整数 alpha，消除逐像素双线性浮点
   （16px 整页 396 字 × 256px，旧路径每像素 4 次
   `pixel()` + 浮点混合）。非恒等缩放（界面小字）仍走
   双线性。等价性：unpack_row vs pixel 全档位/bpp 逐值
   测试、整数 alpha vs 浮点公式全灰阶测试、perf-bench
   整页帧缓冲新旧逐字节断言（16/20/24 三档）。
2. **advance+resolve 合并二分**：`resolve_with_advance`
   一次索引二分同时给字形与字宽（旧绘制每字 2 次、缺字
   3 次）；语义含缺字计数与 □/? 回退怪癖，与分开调用
   逐项对照测试。固件/sim 绘制路径已切换。
3. **拼音 collect 去分配**：预留容量、排序键打包 u64 +
   `sort_unstable`（键唯一、总序不变）、栈哈希表去重
   替代 BTreeSet 逐候选节点分配（单字母最坏约 618 条目
   /按键）。候选顺序快照测试（s/z/h/x/shi/zh/lv/nu 的
   数量/consume/头尾）锁死。
4. **CRC 表驱动**：`crc32_ieee` 256 项 const 表（1KB
   Flash）替代按位 CRC；开机三档字库 4,924,000B 校验。
   与按位参考 + 标准向量 `123456789`→0xCBF43926 对照
   测试。
5. **layout cur swap 复用**：`cur`/`carried` 双缓冲跨行、
   跨段 swap 复用容量，消除每行断行丢弃 cur 容量后
   从零 regrow（约 500–900 次多余分配/章）。分页快照
   哈希（与基准同语料 6 页 127 行）锁死。

### 基准（host 实测，同基准优化前后；沙箱共享 CPU 噪声大，取多轮 min）

| 项 | 前 | 后 | 倍率 |
|---|---|---|---|
| 字形页 16px 双线性→整数直拷 | 2,645 µs | 454 µs | ~5.8×（含帧缓冲分配） |
| advance+resolve 396 字 | 23.0 µs（分开） | 12.5 µs（合并） | ~1.8× |
| pinyin z（580 候选） | 58.4 µs | 21.9 µs | ~2.7× |
| pinyin s（501 候选） | 51.4 µs | 19.0 µs | ~2.7× |
| pinyin x（424 候选） | 31.6 µs | 15.8 µs | ~2.0× |
| CRC 三档 4.92MB | 66.9 ms（按位 verify） | 27.1 ms（表驱动） | ~2.5× |
| paginate 整章 | 53.0 µs | 34.7 µs | ~1.5× |

校验和/快照优化前后一致（paginate hash
1c5e86265e6e7881、字形页帧缓冲 hash 9e27b448c6bf1434、
拼音候选头尾、CRC 值）。host 绝对值不等于真机；
分配类优化（拼音/layout）在 ESP32-S3 堆分配器上相对
收益通常大于 host。

### 能耗收益（估算，非实测）

真机未测，以下为模型估算（battery 模型 Active 68mA /
LightSleep 34mA @5V）：字形直拷每翻页省 CPU 活跃
约 20–35ms（旧双线性约 25–42ms/页 → 直拷约 4ms/页，
按 240MHz 周期数估），advance 合并再省约 0.1–0.4ms/页；
亮屏阅读时这段时间不会进 light sleep，按 CPU 边际功耗
50–100mW 折算约省 1–3.5mJ/翻页，主要收益是翻页响应
而非续航（千页/天量级约占电池 0.02%）。CRC 表驱动
开机省约 0.6–0.9s（按位估 0.7–1.0s → 表驱动约
0.12s），约省 0.2–0.3J/次开机。拼音单字母按键省
约 0.5–2ms（618 次节点分配消除），layout 每章省
500–900 次分配；两者单次能耗可忽略，收益在输入/
开章延迟。上板后用 acceptance 计时点回填实测。
## sync 优化第二轮（2026-12-26，分支 perf/sync-round2）

五项严格等价优化（结果逐字节/逐值不变，checksum 全同）：

1. TF 目录缓存 + BufWriter 逐段写：100 章同书
   create_dir_all 200 次（书目录+shelf 目录逐章）→ 2 次；
   章节文件不再整章拼 String。写失败失效缓存、重试
   重建自愈。索引逐章 persist 当轮未改；2026-12-26
   晚 Maicy 拍板批末写后已落地（见下节）。
2. `library_payload` 深克隆整棵 payload 子树删除
   （`Value::take` 移动）。
3. `deliver_chapter` 每章 `summary()` 全克隆只为计数
   删除（改为只数 downloaded 长度）。
4. `html_to_paragraphs` 字节扫描 + 切片拷贝（逐 char
   与标签/实体小分配全免）；差分测试
   `html_to_paragraphs_matches_reference`（旧实现作
   reference，固定边角 + 3000 组确定性片段组合）
   锁定输出逐字节一致。
5. 读章 `from_utf8` 移动零拷贝（坏字节才 lossy，
   输出不变）；HTTP body 按 Content-Length 预留
   容量（封顶 1 MiB，无头 16 KiB 起步）。

### 基准（host，tools/perf-bench 扩展覆盖本路）

公开 API 三项用 master 基线二进制与优化版交替 A/B
各 3 轮；沙箱并行任务抢 CPU 噪声大，取各轮 min
再取最小（受污染最少口径），中位数同向。固件层
三项 host 编不了，用逐行镜像新旧路径的模型同进程
A/B（TF 模型落盘字节逐文件断言一致）。

| 项 | 前 | 后 | 倍率 |
|---|---|---|---|
| parse_progress_list 1000 行（library 深克隆） | 4406 µs | 2311 µs | 1.91× |
| UpdateFlow force_all 1500 章（summary 克隆） | 5567 µs | 4999 µs | 1.11× |
| parse_chapter HTML 100 段 | 68.3 µs | 45.8 µs | 1.49× |
| TF 模型 100 章+逐章索引（host FS） | 2702 µs | 1919 µs | 1.41× |
| TF 模型 100 章索引批末写（写 100→1 次，host FS） | 2736 µs | 1147 µs | 2.39× |
| 读章模型 6299 B（lossy 双拷贝） | 4.88 µs | 4.79 µs | ~1.0×（host 拷贝便宜，省的是 1 次分配+整章拷贝） |
| HTTP body 模型 256 KiB/4 KiB chunk | 8.10 µs | 4.28 µs | 1.89× |

TF 模型在 host 文件系统上；真机 FAT 每次
create_dir_all 要走目录项、相对更贵，200→2 次的
次数差是真机收益下限口径。checksum 优化前后一致
（progress 100100000、UpdateFlow 30000、HTML
12600000、TF 2216400）。

### 能耗收益（估算，非实测）

同步期 Wi-Fi 射频是能耗大头，本轮省的是 CPU/内存
流量与 TF 目录遍历活跃时间：按 host 节省量 × 设备
慢 10–30 倍粗估，100 章下载全程 CPU 活跃时间省
约 0.1–1 秒量级（TF 目录遍历真机单次成本未知，
是最大不确定项），相对整段联网时长占比小。真正
收益是下载/翻章延迟与 RAM 峰值（payload 不再双份、
body 不再 realloc 峰值、读章少一份整章拷贝）。
上板后用 acceptance 计时点实测回填，估算不作结论。


## 索引批末写（2026-12-26 晚，Maicy 拍板）

整轮下载/同步期间书架索引只置脏，结束（成功/失败/
中断）时写一次：100 章索引写 **100→1 次**。耐久性
语义：下载中途断电丢整批 `local_latest` 推进，章节
文件已落盘、重启后按旧索引重下覆盖，不丢书、不跳章
（reader-core 恢复路径单测
`batch_end_index_power_loss_recovers_by_redownload`）。
下载 UI 全程常驻「下载中，请勿断电或关机」横条，
完成/失败后消失。TF 模型基准已改批末写并断言写次数
(100, 1) 与落盘字节一致。

## 页面跳转延迟（2027-01-01，Maicy 真机反馈）

Tap→渲染→dirty diff→flush 量化：flush 整帧 QSPI
307200B@40MHz 理论约 15ms 是下限；渲染大头是圆角
四角 alpha——旧 `signed_distance2` 每像素二分 isqrt
约 31 轮乘法，主屏一帧约 2 万角像素。alpha 公式
实际只区分 d2 的 -3/-2/-1/0/>=1，改阈值平方判定
免开方，逐像素等价（穷举单测对旧公式）。另：字形
非档位字号双线性改整表解包+轴映射预计算（浮点
公式不变）、blend /255 改乘法移位（分子<=16065
穷举等价）、flush scratch 去 resize 预清零。

host 同基准（tools/perf-bench 新增两项，checksum
优化前后一致 5960576000）：

| 项 | 前 | 后 | 倍率 |
|---|---|---|---|
| 圆角四角 alpha 主屏一帧 | 1645 µs | 188 µs | 8.7× |
| diff_rects 页面跳转40% | 121 µs | 121 µs（未改，u32 打包 host 反慢已撤） | 1.0× |

真机绝对值待刷机后看日志 `render=/flush=` 回填，
host 倍率不直接当真机结论。

### flush 78ms 深挖（同日第二轮，真机 render 59~98ms / flush 78~80ms）

flush 远超 quad 传输理论 15ms 的构成（代码审计）：
旧 scratch 是 Vec 条带 25.6KB，超
SPIRAM_MALLOC_ALWAYSINTERNAL=16KB 阈值落 PSRAM；
flush 路径 = diff 扫两帧 PSRAM + 条带 PSRAM→PSRAM
拷贝 + swap 再扫一遍 + DMA 读 PSRAM + prev 整帧
PSRAM 拷贝，约 1.8MB PSRAM 流量压过传输本身。

改动：帧缓冲新板改大端存放（写入时 swap，flush 免
swap 遍）；scratch 改内部 SRAM DMA 双缓冲 60 行条带
交替（防覆盖 DMA 在读缓冲）；prev 只同步脏矩形；
QSPI 40→60MHz（同板 ES3C35P LovyanGFX 配置默认
60MHz、80MHz 数据损坏，社区实测）；渲染+flush 的
CpuBoost 钉频 160→240MHz（DFS min 80 不变，改
sdkconfig.defaults 需删已生成 sdkconfig 才生效）。
目标跳转 <80ms，真机值待刷机日志回填。
