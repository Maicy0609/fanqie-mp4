//! Placeholder book content for the simulator.
//!
//! The prose below was written for this project as filler text (not taken
//! from any published novel). It exists so pagination/rendering can be
//! exercised before real book sync via fanqie-api-collection is wired up.
//! Paragraphs carry a two-character full-width indent, as Chinese novels do.

pub const BOOK_TITLE: &str = "山外山";
pub const CHAPTER_TITLE: &str = "第一百二十八章 雾桥夜话";

/// Placeholder catalog-jump state (docs/ui-preview.html 目录屏):
/// digits typed so far, total chapters, rows around the current one.
/// Real chapter data comes from reader-core later (TODO).
pub const JUMP_INPUT: &str = "128";
pub const TOTAL_CHAPTERS: usize = 256;
pub const CURRENT_CHAPTER: usize = 128;
pub const CATALOG_ROWS: &[(usize, &str)] =
    &[(127, "雨夜的驿站"), (128, "雾桥夜话"), (129, "桥那头的人")];

/// Placeholder lock-screen state (docs/ui-preview.html 锁屏屏):
/// digits entered so far, and the remaining cooldown seconds shown
/// by `--locked-cooldown` (greyed keypad + countdown). Real PIN
/// verification / cooldown state machine comes later (docs/ui.md).
pub const LOCK_ENTERED: usize = 2;
pub const LOCK_COOLDOWN_SECS: u32 = 47;

pub const PARAGRAPHS: &[&str] = &[
    "　　雨下了一整夜。驿站的屋檐滴着水，青石板路被冲得发亮，远处山影沉在雾里，像一幅没有干透的水墨画。林晚舟把湿透的斗笠挂在门边，抖了抖袖口的水珠，掌柜的抬起头，眯着眼打量这位深夜投宿的客人。",
    "　　“客官，山里夜路不好走，明早再赶路吧。”掌柜的说着，往炭盆里添了两块炭。火光跳起来，照亮墙上挂着的一把旧剑，剑鞘上缠着褪色的红绳。",
    "　　林晚舟没有答话，只是从怀里摸出一枚铜钱，轻轻放在柜台上。铜钱上刻着一个极小的“铃”字，掌柜的脸色变了变，随即垂下眼帘，低声道：“后院第三间，热水已经备好了。”",
    "　　这座驿站建在两山夹峙的谷口，往来商旅都要在此歇脚。白天里人声鼎沸，到了夜里却静得只剩雨声。林晚舟推开后院的门，廊下挂着一盏气死风灯，灯芯被风吹得忽明忽暗。",
    "　　他想起临行前师父的话：江湖上最难防的不是明刀明枪，而是那些看起来人畜无害的笑脸。这一趟下山，名为送信，实则要把一件东西平平安安送到江南。东西就藏在他的行囊夹层里，薄薄一片，轻得几乎没有分量。",
    "　　雨声渐渐小了。林晚舟坐在窗前，听着远处偶尔传来的犬吠，心里默默数着日子。从青崖山到临江城，少说还有七天路程。七天，足够发生很多事了。",
    "　　第二天清晨，天刚蒙蒙亮，驿站的伙计就来敲门：“客官，雨停了，山道上的雾也散了，正是赶路的好时候。”林晚舟应了一声，背起行囊，走出门去。东边的山脊上，一线金光正慢慢漫开来。",
    "　　他回头看了一眼驿站的招牌，风把旗子吹得猎猎作响。掌柜的站在门口，远远地拱了拱手。林晚舟点点头，转身踏上被雨水洗净的山道，脚步不快，却一步比一步稳。",
];

/// Wi-Fi/键盘屏的占位状态：全部用 reader-core 状态机真实驱动
/// （扫描 -> 结果 -> 选网络 -> 输密码 -> 连接），sim 渲染的
/// 状态与固件运行时一致，不是手画假状态。网络名均为虚构。
use reader_core::keyboard::{KeyboardPage, ShiftState, TextInput, TextKey};
use reader_core::wifi::{WifiCredentials, WifiFailReason, WifiFlow, WifiNetwork, WifiSecurity};

fn sample_network(ssid: &str, rssi_dbm: i16, security: WifiSecurity, channel: u8) -> WifiNetwork {
    WifiNetwork {
        ssid: ssid.to_string(),
        rssi_dbm,
        security,
        channel,
    }
}

/// 已保存凭据的样本：列表里 Maicy-Home 标「已保存」。
fn sample_saved() -> WifiCredentials {
    WifiCredentials {
        ssid: "Maicy-Home".to_string(),
        password: "sample-password".to_string(),
        security: WifiSecurity::Wpa2,
    }
}

fn sample_scan_results() -> Vec<WifiNetwork> {
    vec![
        sample_network("Maicy-Home", -42, WifiSecurity::Wpa2, 6),
        sample_network("ChinaNet-5G", -58, WifiSecurity::Wpa2Wpa3, 36),
        sample_network("CoffeeShop", -66, WifiSecurity::Open, 1),
        sample_network("TP-LINK_8A2F", -71, WifiSecurity::Wpa2, 11),
        sample_network("邻居的路由器", -78, WifiSecurity::Wpa3, 44),
        sample_network("xfinitywifi", -85, WifiSecurity::Open, 6),
    ]
}

/// 列表屏样本：手动扫描一次拿到 6 个网络（可见 5 行，可滚动），
/// 扫完射频已关。
pub fn wifi_flow_list() -> WifiFlow {
    let mut flow = WifiFlow::new(30, Some(sample_saved()));
    flow.start_scan();
    flow.on_scan_results(sample_scan_results());
    flow
}

/// 扫描中样本：已扫 7 秒，上限 30 秒，按钮显示取消+进度。
pub fn wifi_flow_scanning() -> WifiFlow {
    let mut flow = WifiFlow::new(30, Some(sample_saved()));
    flow.start_scan();
    flow.tick(7_000);
    flow
}

/// 输密码样本：选中 Maicy-Home，已输入一段密码（掩码显示）。
/// 返回流程与键盘，渲染层取键盘绘制。
pub fn wifi_flow_password() -> WifiFlow {
    let mut flow = wifi_flow_list();
    flow.select_network(0);
    // 清掉预填的已保存密码，换成演示输入，圆点数更直观。
    // 全程走 press_key，与固件喂键路径一致。
    let prefilled = flow.keyboard().map(|k| k.len_chars()).unwrap_or(0);
    for _ in 0..prefilled {
        flow.press_key(TextKey::Backspace);
    }
    for c in "Hello2026".chars() {
        flow.press_key(TextKey::Char(c));
    }
    flow
}

/// 键盘屏样本输入：同步服务器地址（明文，同一键盘）。
pub fn keyboard_server_input() -> TextInput {
    TextInput::server_address("http://192.168.1.10:18921")
}

/// 按命令行变体调整键盘样本：切页、Shift 状态、明文显示。
pub fn adjust_keyboard_sample(
    input: &mut TextInput,
    page: KeyboardPage,
    shift: ShiftState,
    reveal: bool,
) {
    match page {
        KeyboardPage::Letters => {}
        KeyboardPage::Symbols => {
            input.press(TextKey::ToggleSymbols);
        }
        KeyboardPage::MoreSymbols => {
            input.press(TextKey::ToggleSymbols);
            input.press(TextKey::ToggleMoreSymbols);
        }
    }
    // Shift 只在字母页有意义（切符号页状态机会复位）。
    match shift {
        ShiftState::Off => {}
        ShiftState::Once => {
            input.press(TextKey::Shift);
        }
        ShiftState::Locked => {
            input.press(TextKey::Shift);
            input.press(TextKey::Shift);
        }
    }
    if reveal && input.masked() {
        input.press(TextKey::ToggleReveal);
    }
}

/// 连接中样本。
pub fn wifi_flow_connecting() -> WifiFlow {
    let mut flow = wifi_flow_list();
    flow.select_network(0);
    flow.press_key(TextKey::Confirm);
    flow
}

/// 已连接样本。
pub fn wifi_flow_connected() -> WifiFlow {
    let mut flow = wifi_flow_connecting();
    flow.on_connect_result(Ok(()));
    flow
}

/// 连接失败样本（密码错误，可重试/改密码）。
pub fn wifi_flow_failed() -> WifiFlow {
    let mut flow = wifi_flow_connecting();
    flow.on_connect_result(Err(WifiFailReason::WrongPassword));
    flow
}

/// 书架屏样本：(书名, 作者, 进度说明)。虚构书名，真实书库数据
/// 来自 TF/sync 后替换；行高 56px、一屏 7 行见 docs/ui.md。
pub const SHELF_BOOKS: &[(&str, &str, &str)] = &[
    ("山外山", "佚名", "第128章 · 52%"),
    ("雾桥夜话集", "林晚舟", "第12章 · 18%"),
    ("青崖山志", "沈青崖", "未开始"),
    ("临江城风物", "顾临江", "第40章 · 67%"),
    ("江湖夜雨十年灯", "佚名", "已读完"),
    ("铜钱与旧剑", "掌柜的", "第3章 · 5%"),
    ("江南送信人", "林晚舟", "第88章 · 91%"),
];
/// 同步屏样本：sync-client 状态机真实驱动，响应为按 API
/// 文档构造的 mock（不连真实服务/账号）。地址/token 均为
/// 演示值。
use sync_client::{LocalProgress, SyncConfig, SyncFlow};

const MOCK_SHELF: &[u8] = br#"{"resource":"shelf_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":{"book_shelf_info":[{"book_id":"111","book_name":"A"},{"book_id":"222","book_name":"B"}]}}}"#;
const MOCK_PROGRESS: &[u8] = br#"{"resource":"progress_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":[{"book_id":"222","item_id":"8001","index":"5","read_progress":9,"read_timestamp":"100","genre_type":"0"}]}}"#;
const MOCK_ACK: &[u8] =
    br#"{"code":0,"action":"progress_update","upstream_status":200,"payload":{"code":0}}"#;

fn sync_flow_base() -> SyncFlow {
    SyncFlow::new(Some(
        SyncConfig::new("192.168.1.10:18921", "fqtest").expect("sample config"),
    ))
}

fn sync_local_dirty() -> Vec<LocalProgress> {
    vec![LocalProgress {
        book_id: "111".to_string(),
        item_id: "9001".to_string(),
        chapter_index: 3,
        char_offset: 120,
        updated_at_secs: 1,
        dirty: true,
        read_progress: None,
        genre_type: None,
    }]
}

/// 未同步样本（进屏不联网）。
pub fn sync_flow_idle() -> SyncFlow {
    sync_flow_base()
}

/// 同步中样本（已手动开始，正在拉进度）。
pub fn sync_flow_running() -> SyncFlow {
    let mut flow = sync_flow_base();
    flow.start(sync_local_dirty());
    flow.on_response(200, MOCK_SHELF);
    flow
}

/// 同步完成样本（书架 2 本、采用 1 本、回传 1 本）。
pub fn sync_flow_done() -> SyncFlow {
    let mut flow = sync_flow_running();
    flow.on_response(200, MOCK_PROGRESS);
    flow.on_response(200, MOCK_ACK);
    flow
}

/// 同步失败样本（token 不对，停住不自动重试）。
pub fn sync_flow_failed() -> SyncFlow {
    let mut flow = sync_flow_base();
    flow.start(sync_local_dirty());
    flow.on_response(401, b"{}");
    flow
}

/// Token 键盘样本输入（掩码，同一英文键盘）。
pub fn keyboard_token_input() -> TextInput {
    sync_client::token_keyboard(Some("fqtest"))
}
