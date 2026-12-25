# epub2txt

把 EPUB 转成 fanqie-mp4 设备可直接读的本地书文件。图片、样式、脚本、封面等非文本信息自动舍去，只保留章节标题与段落正文。

## 用法

```sh
cd tools/epub2txt
cargo run --release -- <book.epub> [--out DIR] [--book-id ID]
cargo run --release -- <book.epub> --single <out.txt>
```

默认输出到 `./epub-out/`，布局与 TF 卡一致，整目录拷到卡根即可：

```text
epub-out/
  books/<book_id>/0.txt      # 章节文件：标题\n\n段落…
  books/<book_id>/1.txt
  shelf/index.txt            # FQSHELF/1 书架索引（合并已有条目）
```

- `book_id` 默认由书名+作者稳定派生（纯数字），`--book-id` 可指定。
- 书架行 `local_latest = remote_latest = 章节数`：本地书视为已下完，不会触发同步更新。
- `--single` 输出单个纯文本文件（书名/作者/逐章标题+正文），不写书架。
- 一文件含多章的 EPUB 按独立章节标题段落（`CHAPTER XIX.`、`第X章` 等）切分；标题与正文同段时不切，属已知限制。

## 依赖与许可证

EPUB 解析用 [`epub`](https://crates.io/crates/epub) crate 2.1.6（GPL-3.0-or-later），与本仓 GPL-3.0 兼容；HTML 转文本为本工具自写实现。本工具 GPL-3.0-only。

## 实测

2026-12-26 用 Project Gutenberg《Pride and Prejudice》（pg1342.epub，公有领域）实测：75 章、602,507 字，章节文件与 `FQSHELF/1` 书架行生成正确，`--single` 单文件 744,451 字节。
