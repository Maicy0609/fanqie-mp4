# fqapi-core 依赖与 ESP32-S3 目标兼容性审计

审计对象：`fanqie-api-collection/crates/fqapi-core`（`fqapi_core` 0.3.0，约 3.0 万行）
目标：JC3248W535C_I_Y，`xtensa-esp32s3-espidf` + esp-idf-svc 0.54.2（std feature），
ESP32-S3 + 16MB Flash + 8MB Octal PSRAM（见 `docs/hardware.md`、方案书 §5）。
方法：逐依赖看 Cargo.toml 声明与源码实际引用面，对照 espidf 目标约束判定；
未实际逐个交叉编译验证，标「不确定」处不猜满。日期：2026-12-25。

## 先说清一个前提：espidf 目标有 std

`xtensa-esp32s3-espidf` 不是裸机 no_std 目标：ESP-IDF 提供 newlib + pthread +
VFS + lwIP socket，Rust std 可用（本仓 firmware 已用 esp-idf-svc `std` feature
编译通过）。所以「用了 std」本身不是不兼容理由。真正的不兼容来自四类：
异步运行时依赖 epoll/kqueue 的 reactor（tokio/mio）、原生 C 库、
目标架构汇编（ring）、以及体积/内存预算（内部 SRAM 约 512KB、PSRAM 8MB，
但帧缓冲与 Wi-Fi 缓冲已占用大头）。

## 逐依赖判定

| 依赖 | 版本/features | fqapi-core 用途（引用面） | 判定 | 依据/替代 |
|---|---|---|---|---|
| serde | 1, derive | 全仓模型序列化（63 处） | ✅ 可直接用 | no_std+alloc 支持，derive 宏 host 侧运行 |
| serde_json | 1 | 上游响应解析（158 处） | ✅ 可直接用 | 默认 std，关 default-features 用 alloc 亦可；注意大 JSON 内存峰值，章节正文需流式/分片 |
| tokio | 1, rt-multi-thread/macros/sync/time/net/fs/io-util | 全仓异步骨架（194 处） | ❌ 不兼容 | reactor 依赖 mio（epoll/kqueue/IOCP），espidf 无此接口；rt-multi-thread 假设多线程 OS 调度。设备端改同步阻塞 + FreeRTOS 任务 |
| tokio-util | 0.7, io | IO 适配（4 处） | ❌ 不兼容 | 依附 tokio io 体系，随 tokio 一起去掉 |
| reqwest | 0.13, json/http2/rustls-no-provider/stream/socks（+blocking 仅 win/linux） | 上游 HTTP 客户端（41 处） | ❌ 不兼容 | 底座 hyper+tokio；http2/socks 在设备端亦无必要。替代：esp-idf-svc 阻塞 HTTP client（esp_http_client） |
| rustls | 0.23, ring/std/tls12/logging | TLS（9 处） | ❌ 不兼容（此配置） | ring 含目标汇编，不支持 xtensa；rustls 本身换 aws-lc-rs 同样无 xtensa 支持。替代：ESP-IDF mbedTLS（esp-tls），证书校验走 IDF 配置 |
| webpki-roots | 1 | 根证书包（代码未直接引用） | ⚠️ 不需要 | 随 rustls 去掉；mbedTLS 用 IDF 证书包或自备 CA |
| aes | 0.8 | 章节/漫画解密（22 处） | ✅ 可直接用 | RustCrypto 纯 Rust，no_std；xtensa 无 AES 指令加速走软件实现，性能上板实测 |
| cbc | 0.1, alloc | CBC 模式（11 处） | ✅ 可直接用 | 同上 |
| cipher | 0.4, alloc/block-padding | 密码 trait（29 处） | ✅ 可直接用 | 同上 |
| md-5 | 0.10 | 签名哈希（11 处） | ✅ 可直接用 | 纯 Rust no_std |
| sha2 | 0.10 | 签名哈希（6 处） | ✅ 可直接用 | 纯 Rust no_std（xtensa 无 SHA 指令加速时软件实现） |
| hex | 0.4 | 编解码（61 处） | ✅ 可直接用 | no_std |
| base64 | 0.22 | 编解码（83 处） | ✅ 可直接用 | no_std+alloc |
| rand | 0.8 | 设备参数/随机（41 处） | ⚠️ 需换后端 | rand 本体可移植，但 getrandom 在 espidf 目标需确认后端（esp_fill_random）；不确定，设备端更稳妥是直接调 esp_random/esp_fill_random 填充，算法层（StdRng 等）可留 |
| num-bigint | 0.4, rand | RSA 类大数（3 处） | ⚠️ 可编译、慎用 | 纯 Rust+alloc 可移植；大数运算在 160MHz Xtensa 上慢且吃栈，设备端若只需同步客户端大概率整块不需要 |
| num-traits | 0.2 | 大数配套（3 处） | ✅ 可直接用 | no_std |
| flate2 | 1, zlib（关默认） | gzip 压缩，签名哈希其确切字节（6 处） | ⚠️ 需换实现 | zlib 是原生 C 库，espidf 交叉编译需自备；换 miniz_oxide（纯 Rust）可编，但产出字节与 zlib 不同——服务端注释明确 deflate 实现是签名输入的一部分，设备端若参与同类签名必须实测字节一致性，不能默认等价 |
| percent-encoding | 2 | URL 编码（5 处） | ✅ 可直接用 | no_std |
| once_cell | 1 | 全局静态（10 处） | ✅ 可直接用 | no_std（sync 需临界区实现，espidf std 下无碍） |
| zeroize | 1, derive | 密钥清零（5 处） | ✅ 可直接用 | no_std |
| regex | 1 | 文本匹配（18 处） | ⚠️ 能编但不划算 | std 可用、纯 Rust 可移植；体积大（regex-automata 等），reader-core 已明确零依赖不用 regex。设备端手写匹配替代 |
| url | 2 | URL 解析（219 处，引用面最大） | ⚠️ 需换实现 | 依赖 idna/icu 等重量级 Unicode 表，体积与内存对设备不友好；设备端只需拼固定路径+percent-encoding，手写足够 |
| axum | 0.8, http1/tokio/query | 服务端路由（17 处） | ❌ 不兼容 | 服务端框架且绑 tokio；设备端是客户端，整块不需要 |
| tower-http | 0.6, fs/set-header | 静态文件服务（1 处） | ❌ 不兼容 | 同上，服务端件 |
| http-body-util | 0.1 | HTTP body 适配（2 处） | ❌ 不兼容 | hyper 生态，随 reqwest/axum 去掉 |
| futures | 0.3 | 异步组合子（27 处） | ⚠️ 随异步一起去掉 | futures 本体部分可移植（no_std 子集），但用途是配 tokio 的异步流；同步重写后无存在必要 |
| log | 0.4 | 日志（106 处） | ✅ 可直接用 | 本仓 firmware 已在用 |

workspace 层无 workspace.dependencies（依赖全在各 crate 自声明）；
`[profile.release]` 的 `panic` 保持 unwind 是服务端诉求，设备端 panic 策略
另行决定（esp-idf 默认 abort 式处理），不属依赖兼容问题。

## 模块级结论

**理论上可移植的纯逻辑**（换掉异步外壳后）：`crypto.rs`、`sign/` 的算法部分、
`json.rs` 与各 endpoint 的请求参数构造/响应模型（serde 模型）、`error.rs`、
`timeutil.rs`、设备参数生成的纯计算部分。这些只依赖 ✅ 类 crate，
但注意 fqapi-core 是 GPL-3.0（衍生自 ch6vip/fqapp，见其 Cargo.toml 与 NOTICE），
搬代码进 fanqie-mp4 前先定许可证口径——这也是「重写而非移植」的另一层理由。

**必须重写的**：`network.rs`（reqwest/rustls/代理）、`upstream/http.rs` 等
HTTP 执行层、`server.rs`/`dispatch.rs`/`static_files.rs`（axum 服务端）、
`runtime/`（tokio 任务与文件系统假设）、`device/` 的持久化（std::fs 路径假设，
设备端改 NVS/TF 卡 VFS）、所有 endpoint 的 async 执行骨架（请求配方可参考，
执行改同步阻塞）。

## 对设备端同步客户端的结论

可复用的不止接口契约：签名/加解密算法、请求参数配方、响应模型这类
纯逻辑在技术上可移植（✅ 依赖支撑），但受 GPL-3.0 与「重写」决定约束，
实际做法是按接口文档与算法规格在设备端重写同步阻塞实现，
HTTP 走 esp-idf-svc 阻塞客户端 + mbedTLS，不引入 tokio/reqwest/rustls/axum。
真正零复用的是异步运行时与网络/服务层——那部分在板上没有对应物。
