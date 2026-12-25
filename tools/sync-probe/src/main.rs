//! sync-probe：host 端只读联调工具。
//!
//! 复用 sync-client 的请求构造与响应解析（与固件同一套
//! 代码），HTTP 传输用 std TcpStream 手写最小实现，
//! 依次验证：搜索 → 目录 → chapters/batch 前几章正文 →
//! 书架（只读）→ 进度读。每步间隔 ≥1s，搜索只发一次。
//!
//! 用法：sync-probe [base_url] [token] [query] [--search-only|--shelf-titles]
//! 默认 base_url=http://127.0.0.1:18921 token=fqtest query=剑来
//!
//! `--shelf-titles`：只验证书架书名补齐——拉账号书架
//! （条目无书名）→ 缺书名的逐本查目录 book_info 补齐
//! （间隔 ≥1s、失败跳过）→ 合并进本地书架索引格式
//! 往返验证持久化。全程只读，不写账号。
//!
//! 输出只含状态/业务 code/解析字段与响应结构概要
//! （顶层 keys、数组长度），不打印整包 JSON，
//! 不打印 token/Cookie。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use sync_client::{HttpMethod, HttpRequest, SyncConfig};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // 位置参数与 --flag 分开，flag 放哪都行。
    let positional: Vec<&str> = args[1..]
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("--"))
        .collect();
    let base = positional
        .first()
        .copied()
        .unwrap_or("http://127.0.0.1:18921");
    let token = positional.get(1).copied().unwrap_or("fqtest");
    let query = positional.get(2).copied().unwrap_or("剑来");
    let search_only = args.iter().any(|a| a == "--search-only");
    let shelf_titles = args.iter().any(|a| a == "--shelf-titles");

    let cfg = match SyncConfig::new(base, token) {
        Ok(c) => c,
        Err(e) => {
            println!("[probe] 配置不合法：{}", e.message());
            std::process::exit(2);
        }
    };
    println!("[probe] base={} query={query}（只读验证）", cfg.base_url());

    if shelf_titles {
        std::process::exit(run_shelf_titles(&cfg));
    }

    // 1. 搜索（只发一次）
    let mut book_id: Option<String> = None;
    match cfg.search_request(query) {
        Ok(req) => match run(&req) {
            Ok((status, body)) => {
                print_head("search", status, &body);
                dump_body("search", &body, |v| {
                    let tabs = v.get("search_tabs")?.as_array()?;
                    let mut brief = Vec::new();
                    for tab in tabs {
                        brief.push(serde_json::json!({
                            "tab_type": tab.get("tab_type"),
                            "tab_name": tab.get("tab_name"),
                            "data_len": tab.get("data").and_then(|d| d.as_array()).map(|a| a.len()),
                        }));
                    }
                    Some(serde_json::json!({"tabs": brief}))
                });
                match sync_client::parse_search(status, &body) {
                    Ok(hits) => {
                        println!("[search] 解析成功，{} 条", hits.len());
                        for hit in hits.iter().take(5) {
                            println!(
                                "[search]   book_id={} 书名={} 作者={} 总字数={} 总章节={}",
                                hit.book_id,
                                hit.title,
                                hit.author.as_deref().unwrap_or("--"),
                                hit.word_count.map_or("--".into(), |n| n.to_string()),
                                hit.chapter_count.map_or("--".into(), |n| n.to_string()),
                            );
                        }
                        book_id = hits.first().map(|h| h.book_id.clone());
                    }
                    Err(e) => println!("[search] 解析失败：{e:?}"),
                }
            }
            Err(e) => println!("[search] 传输失败：{e}"),
        },
        Err(e) => println!("[search] 请求构造失败：{e:?}"),
    }
    if search_only {
        return;
    }
    pace();

    // 2. 目录 + 3. chapters/batch 前 3 章
    if let Some(book_id) = &book_id {
        let mut item_ids: Vec<String> = Vec::new();
        match cfg.directory_request(book_id) {
            Ok(req) => match run(&req) {
                Ok((status, body)) => {
                    print_head("directory", status, &body);
                    match sync_client::parse_directory_info(status, &body) {
                        Ok(directory) => {
                            let chapters = directory.chapters;
                            match &directory.book_info {
                                Some(info) => println!(
                                    "[directory] book_info 书名={} 作者={} 章数={}",
                                    info.title.as_deref().unwrap_or("--"),
                                    info.author.as_deref().unwrap_or("--"),
                                    info.chapter_count.map_or("--".into(), |n| n.to_string()),
                                ),
                                None => println!("[directory] 无 book_info（补书名会跳过）"),
                            }
                            println!("[directory] 解析成功，{} 章", chapters.len());
                            for ch in chapters.iter().take(3) {
                                println!(
                                    "[directory]   index={} item_id={} 标题={}",
                                    ch.index, ch.item_id, ch.title
                                );
                            }
                            if let Some(last) = chapters.last() {
                                println!(
                                    "[directory]   末章 index={} item_id={} 标题={}",
                                    last.index, last.item_id, last.title
                                );
                            }
                            item_ids = chapters.iter().take(3).map(|c| c.item_id.clone()).collect();
                        }
                        Err(e) => println!("[directory] 解析失败：{e:?}"),
                    }
                }
                Err(e) => println!("[directory] 传输失败：{e}"),
            },
            Err(e) => println!("[directory] 请求构造失败：{e:?}"),
        }
        pace();

        if !item_ids.is_empty() {
            let refs: Vec<&str> = item_ids.iter().map(String::as_str).collect();
            match cfg.chapters_batch_request(book_id, &refs) {
                Ok(req) => match run(&req) {
                    Ok((status, body)) => {
                        print_head("chapters/batch", status, &body);
                        dump_body("batch", &body, |v| {
                            let entry = v
                                .get("data")
                                .and_then(|d| d.as_object())
                                .and_then(|m| m.values().next())?;
                            let keys: Vec<&String> = entry
                                .as_object()
                                .map(|o| o.keys().collect())
                                .unwrap_or_default();
                            println!("[batch:dump] entry keys = {keys:?}");
                            Some(serde_json::json!({
                                "code": entry.get("code"),
                                "crypt_status": entry.get("crypt_status"),
                                "compress_status": entry.get("compress_status"),
                                "content_len": entry.get("content").and_then(|c| c.as_str()).map(|c| c.chars().count()),
                            }))
                        });
                        match sync_client::parse_chapters_batch(status, &body, book_id, &refs) {
                            Ok(chapters) => {
                                println!(
                                    "[batch] 解析成功，请求 {} 章、拿到 {} 章",
                                    refs.len(),
                                    chapters.len()
                                );
                                for ch in &chapters {
                                    let head: String = ch
                                        .paragraphs
                                        .first()
                                        .map(|p| p.chars().take(100).collect())
                                        .unwrap_or_default();
                                    println!(
                                        "[batch]   item_id={} 标题={} 段落={} 字数={} 首段前100字={head}",
                                        ch.item_id,
                                        ch.title,
                                        ch.paragraphs.len(),
                                        ch.char_count(),
                                    );
                                }
                            }
                            Err(e) => println!("[batch] 解析失败：{e:?}"),
                        }
                    }
                    Err(e) => println!("[batch] 传输失败：{e}"),
                },
                Err(e) => println!("[batch] 请求构造失败：{e:?}"),
            }
            pace();

            // 3b. 单章接口对照（batch 正文异常时定位是批量
            // 链路问题还是章节本身问题）
            if let Some(first) = item_ids.first() {
                match cfg.chapter_request(book_id, first) {
                    Ok(req) => match run(&req) {
                        Ok((status, body)) => {
                            print_head("chapter", status, &body);
                            dump_body("chapter", &body, |v| {
                                let data = v.get("data").unwrap_or(v);
                                let keys: Vec<&String> = data
                                    .as_object()
                                    .map(|o| o.keys().collect())
                                    .unwrap_or_default();
                                println!("[chapter:dump] data keys = {keys:?}");
                                Some(serde_json::json!({
                                    "code": data.get("code"),
                                    "crypt_status": data.get("crypt_status"),
                                    "compress_status": data.get("compress_status"),
                                    "content_len": data.get("content").and_then(|c| c.as_str()).map(|c| c.chars().count()),
                                }))
                            });
                            match sync_client::parse_chapter(status, &body, book_id, first) {
                                Ok(ch) => {
                                    let head: String = ch
                                        .paragraphs
                                        .first()
                                        .map(|p| p.chars().take(100).collect())
                                        .unwrap_or_default();
                                    println!(
                                        "[chapter] 解析成功 标题={} 段落={} 字数={} 首段前100字={head}",
                                        ch.title,
                                        ch.paragraphs.len(),
                                        ch.char_count()
                                    );
                                }
                                Err(e) => println!("[chapter] 解析失败：{e:?}"),
                            }
                        }
                        Err(e) => println!("[chapter] 传输失败：{e}"),
                    },
                    Err(e) => println!("[chapter] 请求构造失败：{e:?}"),
                }
                pace();
            }
        }
    } else {
        println!("[probe] 搜索无结果，跳过目录/batch");
    }

    // 4. 书架（只读）
    match run(&cfg.shelf_request()) {
        Ok((status, body)) => {
            print_head("shelf", status, &body);
            dump_body("shelf", &body, |v| {
                let data = v.get("payload").and_then(|p| p.get("data"))?;
                let keys: Vec<&String> = data
                    .as_object()
                    .map(|o| o.keys().collect())
                    .unwrap_or_default();
                println!("[shelf:dump] payload.data keys = {keys:?}");
                Some(serde_json::json!({
                    "book_shelf_info_all_len": data
                        .get("book_shelf_info_all")
                        .and_then(|a| a.as_array())
                        .map(|a| a.len()),
                }))
            });
            match sync_client::parse_shelf(status, &body) {
                Ok(books) => {
                    println!("[shelf] 解析成功，{} 本", books.len());
                    for book in books.iter().take(5) {
                        println!(
                            "[shelf]   book_id={} 书名={} 作者={} 章数={} genre_type={}",
                            book.book_id,
                            book.display_title(),
                            if book.author.is_empty() {
                                "--"
                            } else {
                                &book.author
                            },
                            book.chapter_count.map_or("--".into(), |n| n.to_string()),
                            book.genre_type.map_or("--".into(), |n| n.to_string()),
                        );
                    }
                }
                Err(e) => println!("[shelf] 解析失败：{e:?}"),
            }
        }
        Err(e) => println!("[shelf] 传输失败：{e}"),
    }
    pace();

    // 5. 进度读（只读，不写回）
    match run(&cfg.progress_list_request()) {
        Ok((status, body)) => {
            print_head("progress", status, &body);
            dump_body("progress", &body, |v| {
                let row = v
                    .get("payload")
                    .and_then(|p| p.get("data"))
                    .and_then(|d| d.as_array())
                    .and_then(|a| a.first())?;
                let mut picked = serde_json::Map::new();
                if let Some(obj) = row.as_object() {
                    for (k, val) in obj {
                        let lk = k.to_ascii_lowercase();
                        if [
                            "progress",
                            "index",
                            "order",
                            "chapter",
                            "genre",
                            "timestamp",
                            "item_id",
                            "book_id",
                        ]
                        .iter()
                        .any(|h| lk.contains(h))
                        {
                            picked.insert(k.clone(), val.clone());
                        }
                    }
                }
                Some(serde_json::Value::Object(picked))
            });
            match sync_client::parse_progress_list(status, &body) {
                Ok(rows) => {
                    println!("[progress] 解析成功，{} 行", rows.len());
                    for row in rows.iter().take(5) {
                        println!(
                            "[progress]   book_id={} item_id={} index={} read_progress={} genre_type={} read_timestamp={}",
                            row.book_id,
                            row.item_id,
                            row.index,
                            row.read_progress.map_or("--".into(), |n| n.to_string()),
                            row.genre_type.map_or("--".into(), |n| n.to_string()),
                            row.read_timestamp,
                        );
                    }
                }
                Err(e) => println!("[progress] 解析失败：{e:?}"),
            }
        }
        Err(e) => println!("[progress] 传输失败：{e}"),
    }

    println!("[probe] 完成（全程只读）");
}

/// 书架书名补齐验证（只读）：拉账号书架 → 缺书名的逐本
/// 查目录 book_info 补齐（间隔 ≥1s、单本失败跳过不阻塞，
/// 与固件 SyncFlow TitleEnrich 同口径、同一套解析代码）
/// → 合并进本地书架并做 FQSHELF/1 索引往返，证明补齐
/// 结果可持久化。返回进程退出码：书架拉取失败为 1，
/// 补齐部分失败仍为 0（汇总行如实报数）。
fn run_shelf_titles(cfg: &SyncConfig) -> i32 {
    let (status, body) = match run(&cfg.shelf_request()) {
        Ok(pair) => pair,
        Err(e) => {
            println!("[shelf-titles] 书架传输失败：{e}");
            return 1;
        }
    };
    print_head("shelf", status, &body);
    let mut books = match sync_client::parse_shelf(status, &body) {
        Ok(books) => books,
        Err(e) => {
            println!("[shelf-titles] 书架解析失败：{}", e.message());
            return 1;
        }
    };
    let missing = books.iter().filter(|b| b.needs_title()).count();
    println!(
        "[shelf-titles] 书架 {} 本，缺书名 {} 本，开始逐本查目录补齐（间隔 ≥1s）",
        books.len(),
        missing
    );
    let mut enriched = 0usize;
    let mut failed = 0usize;
    let mut dumped_book_info = false;
    for book in books.iter_mut() {
        if !book.needs_title() {
            println!(
                "[shelf-titles]   book_id={} 已有书名《{}》作者={} 章数={}",
                book.book_id,
                book.title,
                if book.author.is_empty() {
                    "--"
                } else {
                    &book.author
                },
                book.chapter_count.map_or("--".into(), |n| n.to_string()),
            );
            continue;
        }
        pace();
        let request = match cfg.directory_request(&book.book_id) {
            Ok(req) => req,
            Err(e) => {
                failed += 1;
                println!(
                    "[shelf-titles]   book_id={} 请求构造失败：{}",
                    book.book_id,
                    e.message()
                );
                continue;
            }
        };
        match run(&request) {
            Ok((status, body)) => {
                if !dumped_book_info {
                    // 首本转储 book_info 结构（keys/类型，
                    // 书名作者值可见，其余字符串只报长度），
                    // 联调核对真实字段名。
                    dump_body("directory", &body, |v| {
                        // 只转储补齐用到的字段，book_info 本体
                        // 有上百个键（简介/封面/统计），不全刷。
                        let info = v.get("data").and_then(|d| d.get("book_info"))?;
                        let mut picked = serde_json::Map::new();
                        for key in [
                            "book_id",
                            "book_name",
                            "author",
                            "word_number",
                            "serial_count",
                            "content_chapter_number",
                        ] {
                            if let Some(value) = info.get(key) {
                                picked.insert(key.to_string(), value.clone());
                            }
                        }
                        Some(serde_json::Value::Object(picked))
                    });
                    dumped_book_info = true;
                }
                match sync_client::parse_directory_info(status, &body) {
                    Ok(directory) => {
                        if book.apply_directory(&directory) {
                            enriched += 1;
                            println!(
                                "[shelf-titles]   book_id={} 补齐《{}》作者={} 目录章数={}",
                                book.book_id,
                                book.title,
                                if book.author.is_empty() {
                                    "--"
                                } else {
                                    &book.author
                                },
                                directory.chapters.len(),
                            );
                        } else {
                            failed += 1;
                            println!(
                                "[shelf-titles]   book_id={} 目录无可用 book_info，书名仍缺（目录章数={}）",
                                book.book_id,
                                directory.chapters.len(),
                            );
                        }
                    }
                    Err(e) => {
                        failed += 1;
                        println!(
                            "[shelf-titles]   book_id={} 目录解析失败（跳过）：{}",
                            book.book_id,
                            e.message()
                        );
                    }
                }
            }
            Err(e) => {
                failed += 1;
                println!(
                    "[shelf-titles]   book_id={} 目录传输失败（跳过）：{e}",
                    book.book_id
                );
            }
        }
    }
    println!(
        "[shelf-titles] 补齐完成：成功 {enriched} 本，失败 {failed} 本，仍缺书名 {} 本",
        books.iter().filter(|b| b.needs_title()).count()
    );
    // 合并进本地书架 + 索引往返：证明补齐结果落
    // /sdcard/shelf/index.txt 后重启读回仍在。
    let mut local = reader_core::shelf::Shelf::new();
    let stats = sync_client::merge_shelf_into_local(&mut local, &books);
    let index = local.to_index_string();
    let parsed = reader_core::shelf::Shelf::parse_index(&index);
    let persisted_titles = parsed
        .shelf
        .books()
        .iter()
        .filter(|b| !b.needs_title())
        .count();
    println!(
        "[shelf-titles] 本地合并 added={} titles_filled={}；索引往返 header_ok={} 书={} 有书名={}",
        stats.added,
        stats.titles_filled,
        parsed.header_ok,
        parsed.shelf.len(),
        persisted_titles,
    );
    for book in parsed.shelf.books().iter().take(5) {
        println!(
            "[shelf-titles]   索引样例 book_id={} 书名={} 作者={} 远程章数={}",
            book.book_id,
            book.display_title(),
            book.author.as_deref().unwrap_or("--"),
            book.remote_latest_chapter
                .map_or("--".into(), |n| n.to_string()),
        );
    }
    println!("[shelf-titles] 完成（全程只读，未写账号）");
    0
}

fn pace() {
    std::thread::sleep(Duration::from_millis(1100));
}

/// 打印 HTTP 状态、业务 code 与响应结构概要（不刷整包）。
fn print_head(step: &str, status: u16, body: &[u8]) {
    let code = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .map(|v| {
            let c = v.get("code").and_then(|c| c.as_i64());
            let summary = summarize(&v, 0);
            (c.unwrap_or(i64::MIN), summary)
        });
    match code {
        Some((i64::MIN, summary)) => {
            println!(
                "[{step}] HTTP {status}，无顶层 code，body {} 字节，结构 {summary}",
                body.len()
            )
        }
        Some((c, summary)) => {
            println!(
                "[{step}] HTTP {status}，业务 code={c}，body {} 字节，结构 {summary}",
                body.len()
            )
        }
        None => println!("[{step}] HTTP {status}，body {} 字节，非 JSON", body.len()),
    }
}

/// 结构概要：对象列 keys（至多 12 个，值递归一层类型/长度），
/// 数组列长度与首元素概要，字符串只报长度不报内容。
fn summarize(value: &serde_json::Value, depth: usize) -> String {
    use serde_json::Value;
    match value {
        Value::Object(map) => {
            if depth >= 2 {
                return format!("{{{} keys}}", map.len());
            }
            let parts: Vec<String> = map
                .iter()
                .take(12)
                .map(|(k, v)| format!("{k}:{}", summarize(v, depth + 1)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => match items.first() {
            Some(first) if depth < 2 => {
                format!("[len={} {}]", items.len(), summarize(first, depth + 1))
            }
            _ => format!("[len={}]", items.len()),
        },
        Value::String(s) => format!("str({})", s.chars().count()),
        Value::Number(n) => format!("num({n})"),
        Value::Bool(b) => format!("bool({b})"),
        Value::Null => "null".into(),
    }
}

/// 最小 HTTP/1.1 阻塞执行：只支持 http://（自托管局域网
/// 场景），处理 Content-Length 与 chunked 两种响应体。
fn run(req: &HttpRequest) -> Result<(u16, Vec<u8>), String> {
    let rest = req
        .url
        .strip_prefix("http://")
        .ok_or_else(|| format!("只支持 http://，收到 {}", req.url))?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let mut stream =
        TcpStream::connect(hostport).map_err(|e| format!("connect {hostport}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|e| e.to_string())?;
    let method = match req.method {
        HttpMethod::Get => "GET",
        HttpMethod::Post => "POST",
    };
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    for (name, value) in &req.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = &req.body {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|e| format!("write head: {e}"))?;
    if let Some(body) = &req.body {
        stream
            .write_all(body)
            .map_err(|e| format!("write body: {e}"))?;
    }
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("响应无 header/body 分隔")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("响应状态行不可解析")?;
    let body = &raw[split + 4..];
    let chunked = head.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    if chunked {
        Ok((status, decode_chunked(body)?))
    } else {
        Ok((status, body.to_vec()))
    }
}

fn decode_chunked(body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = body;
    loop {
        let line_end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("chunked: 缺 size 行")?;
        let size_str = String::from_utf8_lossy(&rest[..line_end]);
        let size = usize::from_str_radix(size_str.trim().split(';').next().unwrap_or(""), 16)
            .map_err(|_| "chunked: size 不可解析")?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err("chunked: 数据截断".into());
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

/// 结构转储：递归打印 keys/类型/长度；字符串值只在
/// 键名像标题/作者/正文时截断打印，其余只报长度。
/// 用于联调定位真实字段名，不刷整包、不碰凭证类键。
fn dump(step: &str, label: &str, value: &serde_json::Value) {
    fn walk(path: &str, value: &serde_json::Value, depth: usize, out: &mut Vec<String>) {
        use serde_json::Value;
        match value {
            Value::Object(map) => {
                if depth >= 4 {
                    out.push(format!("{path} = {{ {} keys }}", map.len()));
                    return;
                }
                for (k, v) in map {
                    walk(&format!("{path}.{k}"), v, depth + 1, out);
                }
            }
            Value::Array(items) => {
                out.push(format!("{path} = [len={}]", items.len()));
                if let Some(first) = items.first() {
                    walk(&format!("{path}[0]"), first, depth + 1, out);
                }
            }
            Value::String(s) => {
                let key = path.rsplit('.').next().unwrap_or("");
                let show = [
                    "name", "title", "author", "content", "text", "abstract", "desc",
                ]
                .iter()
                .any(|hint| key.to_ascii_lowercase().contains(hint));
                if show {
                    let head: String = s.chars().take(60).collect();
                    out.push(format!("{path} = str({}) {head:?}", s.chars().count()));
                } else {
                    out.push(format!("{path} = str({})", s.chars().count()));
                }
            }
            Value::Number(n) => out.push(format!("{path} = num({n})")),
            Value::Bool(b) => out.push(format!("{path} = bool({b})")),
            Value::Null => out.push(format!("{path} = null")),
        }
    }
    let mut lines = Vec::new();
    walk(label, value, 0, &mut lines);
    for line in lines.iter().take(160) {
        println!("[{step}:dump] {line}");
    }
    if lines.len() > 160 {
        println!("[{step}:dump] …其余 {} 行省略", lines.len() - 160);
    }
}

fn dump_body(
    step: &str,
    body: &[u8],
    pick: impl Fn(&serde_json::Value) -> Option<serde_json::Value>,
) {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(body) {
        if let Some(sub) = pick(&value) {
            dump(step, step, &sub);
        }
    }
}
