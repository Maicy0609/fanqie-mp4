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
