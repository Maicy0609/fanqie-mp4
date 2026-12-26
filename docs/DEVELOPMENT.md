# 开发流程与提交规范

> 参照 [Maicy0609/fanqie-api-collection](https://github.com/Maicy0609/fanqie-api-collection)
> 的 `docs/DEVELOPMENT.md`（2026-12-24 Maicy 定），按本仓结构适配。
> fanqie 专属约束（上游基线冻结、设备池、签名与上游偏离登记等）不迁移；
> 保留分支与审批合并、完整门禁、一次提交一件事、借用代码注明来源、
> CC-NC 禁用与测试要求等通用规范。

## 铁律

**① 未经允许，禁止向 `master` 分支合并或提交。**

`master` 只接受「经批准后的合并」。任何情况下都不允许直接
`git commit` / `git push` 到 `master`，包括「只是改一行文档」。
合并须经 Maicy 审批，并用审批卡触发 Muse App 手机推送通知她，
不要只在聊天里口头问。

例外仅限 Maicy 在任务中明确授权的直推（如建仓骨架首推），
授权范围外一步不越。

## 标准流程

### 1. 新建分支，按标准命名

| 类型 | 命名 | 例 |
|---|---|---|
| 新功能 | `feat/<描述>` | `feat/reader-sync` |
| 缺陷修复 | `fix/<描述>` | `fix/touch-int-wake` |
| 文档 | `docs/<描述>` | `docs/acceptance` |
| 构建/CI/工具链 | `chore/<描述>` | `chore/toolchain-pin` |
| 重构 | `refactor/<描述>` | `refactor/ui-state` |

从 `master` 当前 tip 切出，不要从旧分支或 tag 切。

### 2. 在分支上完成开发

- 一次只做一件事；发现别的问题就另开分支，不要顺手塞进来
- 不要改与本次目的无关的文件（格式化、顺手重命名都算）
- 一次提交一件事，提交信息写清做了什么、为什么

### 3. 通过全部检查才提交

本仓分层如下，门禁按层跑全；改哪层至少跑哪层，跨层改动全跑。
以下命令均从仓库根目录起、每段用子 shell 切目录，可整段粘贴连跑：

```bash
# crates/reader-core（纯 Rust 逻辑，host 可测）
(cd crates/reader-core && cargo fmt -- --check && \
  cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)

# crates/sync-client（同步客户端纯逻辑，host 可测）
(cd crates/sync-client && cargo fmt -- --check && \
  cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)

# sim（电脑模拟器）
(cd sim && cargo fmt -- --check && \
  cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)

# firmware（esp-idf-svc，底下 ESP-IDF v5.4.3/FreeRTOS）
source ~/export-esp.sh
(cd firmware && cargo fmt -- --check && \
  cargo clippy --release --locked -- -D warnings && \
  cargo build --release --locked && \
  cargo clippy --release --locked --features qemu -- -D warnings && \
  cargo build --release --locked --features qemu && \
  cargo clippy --release --locked --features acceptance -- -D warnings && \
  cargo build --release --locked --features acceptance)
# 上面含 QEMU 冒烟版与硬件验收版（改固件时三版都过；
# qemu 版绝不能烧真机，acceptance 版见 docs/acceptance.md）

# tools/epub2txt（EPUB 转本地书 host 工具）
(cd tools/epub2txt && cargo fmt -- --check && \
  cargo clippy --all-targets --locked -- -D warnings && cargo test --locked)

# case（OpenSCAD 外壳骨架；需 openscad CLI，生成 STL 即过）
(cd case && ./build.sh)
```

- 纯文档修正可说明未跑代码门禁的原因。
- firmware 编译通过只证明能编译，不证明能上板运行；未上板验证的
  结论（引脚、初始化表、睡眠唤醒、电流）必须如实标注「未验证」，
  不许把推断写成实测。
- UI 改动须开无头浏览器/离屏渲染截图冒烟（sim 离屏 PNG 为准，
  `docs/ui-preview.html` 是旧稿、只作历史对照），界面响应式、
  控件按真机物理尺寸（可点区域高 40~46px、列表行高 40px、
  双行书架行 44px、数字键 64×44px，细则见 `docs/ui.md`），
  文案不堆密字。

**代码风格检查**：除 `clippy -D warnings` 外，提交前自查一遍 diff ——
注释是否解释了「为什么」而不是「是什么」、是否有遗留的调试输出、
新增配置项是否进了文档与设置页说明。

**Agent 交叉检查**：提交前由另一个 Agent 复核本次 diff。
交叉检查要给出具体结论（哪一行、什么问题），不是「看起来没问题」。
交叉检查提出的问题必须处理或明确说明为什么不处理。

### 4. 清理提交

合并多余、不必单独存在的提交，保持时间线干净：

- **纯修补**（补上一个提交漏掉的东西）应并入它修补的那个提交
- **对上一个提交的事实更正**应并入被更正的提交，不让错误结论留在历史里
- 同一份文档的增量步骤可以合并
- **发布提交、带 tag 的提交不要合并** —— 它们各自对应外部可引用的锚点

清理后必须验证：`git diff <清理前 tip> <清理后 tip>` 为空
（合并提交只改历史，不改任何文件内容）。

**历史重写需要 Maicy 单独批准**，不属于日常流程。

### 5. 经批准后合并 `master`

- 由 Maicy 明确批准后才合并，审批卡触发手机推送
- 合并后 `master` 的 tip 必须能通过全部门禁
- 需要覆盖 `master`（重写历史）时，用 `--force-with-lease`，并提前说明影响
- 待 Maicy 本地/实机验证的分支直接推送远端由她 `git pull`，
  未经她实机测试通过不要合并/推送 `master`

### 6. 清理分支与多余 tag

- 合并后删除已合并的分支（本地与远端；远端分支删除清单逐条核对，
  release 分支不默认列入删除）
- 删除临时保底 tag（如 `pre-cleanup-*`），确认无误后再删
- 不要留指向孤儿提交的 tag
- 发布 tag（`v0.1.0` 等）与基线 tag（`baseline-*`）保留

## 本仓库的额外约束

- **借用/引用外部代码必须注明来源**（文件头注释或文档中写清出处与许可证）；
  CC 子许可证带 NC（非商业）标注的代码禁止直接使用，必须重写实现。
- **硬件事实分级标注**：已核实 / 推断·待实测 / 估算分开写，
  原理图与 datasheet 结论注明出处；没验证的结论不许说满。
- **中文支持是硬指标**：字体子集、GBK/UTF-8 转码、标点避头尾、
  全半角混排、缺字回退，reader-core 测试必须覆盖。
- **发布走 release 分支**（如 `release/v0.1.0`）：版本 bump、CHANGELOG
  归档在 release 分支准备，审批合并 `master` 后再建 GitHub Release，
  正文用 Added/Changed/Fixed/Security 分节（无内容小节省略）。
- **README** 靠前要有「现在支持什么功能」段并及时更新，改后先给 Maicy 过目。
