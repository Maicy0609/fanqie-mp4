# sync-client

JC3248W535C（ESP32-S3）自制番茄小说阅读器的**同步客户端
纯逻辑层**：对接用户自托管的 `fanqie-api-collection`
HTTP 服务，同步账号书架、拉取阅读进度（只读，不做
进度写回）、按需拉目录与章节
正文。设备端不保存番茄账号凭证，只存自托管服务的
地址与 Bearer token。协议说明见 `../../docs/sync-protocol.md`。

**设备端重写，不是移植**：服务端 Rust 代码面向桌面生态
（tokio 异步运行时等），无法直接编译到 esp-idf 目标。
本 crate 按其 API 文档（`docs/API.md`、
`docs/ACCOUNT-WRITE-API.md`）的接口契约从零新写，只对
接口形状，不搬运服务端实现。无 async 运行时依赖：
本层只构造请求、解析响应、判定冲突、驱动手动同步
状态机；固件用 esp-idf-svc **阻塞** HTTP 客户端逐个
执行请求，sim 用 mock 数据渲染同步屏。

为什么不放进 reader-core：reader-core 是零依赖
`#![no_std]` 核心（排版/书签/键盘/Wi-Fi 状态机），
同步解析需要 serde。单独成 crate 让零依赖不变量不动，
固件/sim 按需依赖。本 crate 同样 `#![no_std]` + `alloc`，
`std` feature 仅方便 host 测试；依赖只有 reader-core
（Rect 几何+英文键盘）与 serde/serde_json（alloc 模式），
**不引入 tokio 等桌面生态**。许可证 GPL-3.0-only
（与 fanqie-mp4 / fanqie-api-collection 一致）。

## 模块

| 模块 | 内容 |
| --- | --- |
| `api` | 配置校验（地址归一/token 掩码键盘）、接口请求构造（含 chapters/batch 批量正文，每批至多 20 章）、serde 容错响应解析、错误归类 |
| `progress` | 本地/服务端进度模型与冲突策略（dirty 标记判定，时间戳不参与） |
| `cache` | 离线缓存：书架/目录/章节正文 LRU 字节预算/本地进度，JSON 序列化 |
| `flow` | 手动同步状态机（书架→补书名→进度→判定，不做进度写回，不自动联网/不重试）+ 一键更新状态机（逐本检测→分批下载新章节，整批失败/缺章回退单章接口，逐章保序交付）+ 同步屏大按钮几何 |

## 测试

```sh
export PATH="$HOME/.cargo/bin:$PATH"   # 沙箱环境
cargo test                              # mock 响应单测，不连真实服务
cargo build --no-default-features       # 验证 no_std 不依赖 std
```

覆盖：请求形状与文档契约逐项对表（路径/鉴权头/body
字段、cookie 省略、未知字段不发）、id 本地校验、
书架/进度/目录/正文 mock 解析与包装错误、批量正文
容器多形状容错与缺章语义、HTTP/业务错误区分、冲突
策略六规则、缓存 LRU 淘汰与预取计划、状态机全流程/
分批切分/缺章与整批失败回退单拉/失败停住保留缓冲
重试续跑/取消/无配置、同步屏几何下限。

## 未验证

未上板、未真实连服务；library payload 内层、正文容器
与 chapters/batch 响应容器形状文档未逐字段声明，解析层
容错提取（数组/map/嵌套容器多形状），联调后收紧。
详见 `../../docs/sync-protocol.md` 未验证项。
