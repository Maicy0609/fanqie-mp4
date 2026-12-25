//! 阅读进度模型与冲突策略（本地书签 vs 服务端进度）。
//!
//! # 策略（写清，测试逐条钉住）
//!
//! 前提：本设备大部分时间离线阅读，本地进度有章内字符偏移
//! （`char_offset`，比服务端章粒度更细）；服务端进度行是
//! 账号在其它端（手机 App/网页）阅读位置的汇总。同步只在
//! 用户手动触发时发生，冲突判定必须一次说清、不弹窗打扰。
//!
//! **不做进度写回**（Maicy 2026-12-26 定）：本地进度
//! 不上传服务端，同步只读服务端进度。本地胜 = 保留
//! 本地位置、什么都不发；服务端胜 = 本地采用。
//!
//! 1. **只有本地**（服务端无此书进度行）：本地胜，保留。
//! 2. **只有服务端**：服务端胜，本地采用（新书/换设备）。
//! 3. **同章**（item_id 相同）：本地章内偏移更细，本地
//!    胜保留；本地不 dirty 则两边已一致。绝不因服务端
//!    章粒度把用户打回章首。
//! 4. **不同章、本地不 dirty**：本地自上次采用服务端
//!    进度后没读过，服务端是唯一变化来源，服务端胜并
//!    采用——包括用户在手机上主动回退重读（章号变小
//!    也采用）。
//! 5. **不同章、本地 dirty、服务端章更靠后**：用户在
//!    别处读得更远，服务端胜并采用，本地 dirty 清除。
//! 6. **不同章、本地 dirty、本地章更靠后或同级**：本地
//!    是离线阅读成果，本地胜保留。即使服务端时间戳
//!    更新（别处刚打开过更早的章）也不覆盖——手里
//!    这台的离线进度不许被一次同步抹掉。
//!
//! 时间戳只作记录与展示，不参与判定：设备无可靠 RTC
//! （见固件 power/settings 口径），拿不可靠时钟比大小
//! 只会制造假冲突；dirty 标记才是「本地是否变过」的
//! 可靠信号，它由阅读行为置位、**只在采用服务端进度
//! 时清除**。本地胜不上传、dirty 不清：下次同步服务端
//! 若已读得更远（规则 5）仍会采用，服务端落在后面
//! 则继续保留本地——设备是本地进度的真相源。

use alloc::string::String;

use serde::{Deserialize, Serialize};

/// 本地阅读进度（设备书签的同步视图）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalProgress {
    pub book_id: String,
    pub item_id: String,
    /// 章序号（目录位置，0 起）。
    pub chapter_index: u32,
    /// 章内字符偏移（本地独有精度，服务端只有章粒度）。
    pub char_offset: u32,
    /// 本地最后阅读时间（秒；无 RTC 时为累计通电口径，
    /// 只展示不判定，见模块头）。
    pub updated_at_secs: u64,
    /// 上次采用服务端进度后本地读过（参与冲突判定；
    /// 本地胜时不清，见模块头）。
    pub dirty: bool,
    /// 上次从服务端进度行保留的原值，只作记录
    /// （文档：read_progress 是独立整数、genre_type 随书）。
    pub read_progress: Option<u64>,
    pub genre_type: Option<u64>,
}

impl LocalProgress {
    /// 新建本地进度（刚开始读一本书，默认 dirty）。
    pub fn new(book_id: String, item_id: String, chapter_index: u32) -> Self {
        Self {
            book_id,
            item_id,
            chapter_index,
            char_offset: 0,
            updated_at_secs: 0,
            dirty: true,
            read_progress: None,
            genre_type: None,
        }
    }
}

/// 服务端进度行（library progress_list 解析结果）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProgress {
    pub book_id: String,
    pub item_id: String,
    /// 章序号（服务端行内 index）。
    pub index: u32,
    /// 独立整数（不是章序号），只作记录保留。
    pub read_progress: Option<u64>,
    /// 随书类型，只作记录保留。
    pub genre_type: Option<u64>,
    /// 服务端记录的阅读时间（秒）。
    pub read_timestamp: u64,
}

impl RemoteProgress {
    /// 采用服务端进度时落成本地形态：章首开始（服务端
    /// 无章内偏移），dirty 清除，原值字段保留。
    pub fn into_local(self) -> LocalProgress {
        LocalProgress {
            book_id: self.book_id,
            item_id: self.item_id,
            chapter_index: self.index,
            char_offset: 0,
            updated_at_secs: self.read_timestamp,
            dirty: false,
            read_progress: self.read_progress,
            genre_type: self.genre_type,
        }
    }
}

/// 一本书的冲突判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    /// 本地胜，保留本地位置（不做进度写回，不发请求）。
    KeepLocal,
    /// 服务端胜，本地采用服务端位置（dirty 清除）。
    AdoptRemote,
    /// 两边一致（同章且本地不 dirty），什么都不做。
    InSync,
    /// 两边都没有（不该发生，防御性返回）。
    NoProgress,
}

/// 按模块头策略判定一本书的进度冲突。调用方保证 local/
/// remote 是同一 book_id（或其一为 None）。
pub fn resolve_progress(
    local: Option<&LocalProgress>,
    remote: Option<&RemoteProgress>,
) -> ConflictDecision {
    match (local, remote) {
        (None, None) => ConflictDecision::NoProgress,
        (Some(_), None) => ConflictDecision::KeepLocal,
        (None, Some(_)) => ConflictDecision::AdoptRemote,
        (Some(local), Some(remote)) => {
            if local.item_id == remote.item_id {
                // 规则 3：同章本地偏移更细。
                if local.dirty {
                    ConflictDecision::KeepLocal
                } else {
                    ConflictDecision::InSync
                }
            } else if !local.dirty {
                // 规则 4：本地没变过，服务端是唯一变化源。
                ConflictDecision::AdoptRemote
            } else if remote.index > local.chapter_index {
                // 规则 5：别处读得更远。
                ConflictDecision::AdoptRemote
            } else {
                // 规则 6：离线成果不被抹掉。
                ConflictDecision::KeepLocal
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(item: &str, index: u32, dirty: bool) -> LocalProgress {
        LocalProgress {
            book_id: "111".into(),
            item_id: item.into(),
            chapter_index: index,
            char_offset: 500,
            updated_at_secs: 100,
            dirty,
            read_progress: None,
            genre_type: None,
        }
    }

    fn remote(item: &str, index: u32) -> RemoteProgress {
        RemoteProgress {
            book_id: "111".into(),
            item_id: item.into(),
            index,
            read_progress: Some(42),
            genre_type: Some(0),
            read_timestamp: 200,
        }
    }

    #[test]
    fn only_one_side_wins() {
        assert_eq!(
            resolve_progress(Some(&local("9", 1, false)), None),
            ConflictDecision::KeepLocal
        );
        assert_eq!(
            resolve_progress(None, Some(&remote("9", 1))),
            ConflictDecision::AdoptRemote
        );
        assert_eq!(resolve_progress(None, None), ConflictDecision::NoProgress);
    }

    #[test]
    fn same_chapter_keeps_local_offset() {
        // dirty → 本地胜保留（不写回，本地偏移不动）。
        assert_eq!(
            resolve_progress(Some(&local("9", 3, true)), Some(&remote("9", 3))),
            ConflictDecision::KeepLocal
        );
        // 不 dirty → 已一致，不打回章首。
        assert_eq!(
            resolve_progress(Some(&local("9", 3, false)), Some(&remote("9", 3))),
            ConflictDecision::InSync
        );
    }

    #[test]
    fn clean_local_follows_remote_even_backwards() {
        // 手机上回退重读：本地没读过就跟随。
        assert_eq!(
            resolve_progress(Some(&local("9", 10, false)), Some(&remote("5", 4))),
            ConflictDecision::AdoptRemote
        );
        assert_eq!(
            resolve_progress(Some(&local("9", 10, false)), Some(&remote("20", 15))),
            ConflictDecision::AdoptRemote
        );
    }

    #[test]
    fn dirty_local_yields_only_to_further_remote() {
        // 别处读得更远 → 采用服务端。
        assert_eq!(
            resolve_progress(Some(&local("9", 10, true)), Some(&remote("20", 15))),
            ConflictDecision::AdoptRemote
        );
        // 本地更靠后 → 离线成果胜，哪怕服务端时间戳更新。
        assert_eq!(
            resolve_progress(Some(&local("20", 15, true)), Some(&remote("9", 10))),
            ConflictDecision::KeepLocal
        );
    }

    #[test]
    fn adopt_remote_preserves_recorded_fields() {
        let adopted = remote("9", 3).into_local();
        assert_eq!(adopted.chapter_index, 3);
        assert_eq!(adopted.char_offset, 0);
        assert!(!adopted.dirty);
        assert_eq!(adopted.read_progress, Some(42));
        assert_eq!(adopted.genre_type, Some(0));
    }
}
