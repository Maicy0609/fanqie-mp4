//! NVS 阅读书签：单个 u64 条目（方案书 §5.4）。
//!
//! 打包格式在 reader-core `ShelfBookmark`（版本 2：书架下标 +
//! book_id 校验值 + 章节下标 + 章内字符偏移）。真实 book_id
//! 是最长 19 位数字串、塞不进 u64 与章/偏移共存，所以存书架
//! 下标并用校验值防书架重排后打开错书（格式细节见
//! reader-core bookmark 模块头）。旧占位格式（book_id<<32|
//! 偏移）版本位不符，读取时自然判为无书签（首屏由 Nav 定）。
//!
//! 设计要点（都是算过账的，不要改成多 key 或写 TF）：
//! - 书架下标 + 章节 + 章内偏移打包进**单个 u64** 写 NVS 并 commit。NVS 单 key
//!   更新原子，断电至多丢正在写的那条，不需要双槽+CRC；
//! - 每翻页写一次、不做节流：「拔线不丢页」优先于省磨损
//!   （24KB 分区磨损账见方案书 §5.4，够数十年）；
//! - 写入放在刷帧**之后**：nvs_set 偶发触发页回收擦除有十几到
//!   几十 ms 停顿（cache 关闭），不能卡在刷帧路径上；
//! - 不写 TF 存书签，避免掉电毁 FAT；
//! - 读取失败/无记录/旧格式回退到书架兜底。
//!
//! 直接走 esp-idf-sys 的 nvs_* C API，是为了把 commit 语义写死在
//! 代码里；esp-idf-svc 的 EspNvs 包装也可，但其 set 是否自动 commit
//! 随版本变化，书签路径不赌这个。

use core::ffi::CStr;

use esp_idf_svc::sys;

use reader_core::ShelfBookmark;

use crate::util::{check, Result};

const NAMESPACE: &CStr = c"reader";
const KEY: &CStr = c"bookmark";

/// 初始化默认 NVS 分区（partitions.csv 的 nvs 24KB）。
/// 分区损坏/版本不兼容时 IDF 惯例是擦除后重试——但擦除会丢书签，
/// 这里只在 ESP_ERR_NVS_NO_FREE_PAGES / NEW_VERSION_FOUND 时擦，
/// 并打 warn 让日志里能看到书签是为什么丢的。
pub fn init_nvs() -> Result<()> {
    let ret = unsafe { sys::nvs_flash_init() };
    if ret == sys::ESP_ERR_NVS_NO_FREE_PAGES || ret == sys::ESP_ERR_NVS_NEW_VERSION_FOUND {
        log::warn!("nvs_flash_init ret={ret:#x}, erasing NVS (bookmark will be lost)");
        unsafe {
            check(sys::nvs_flash_erase())?;
            check(sys::nvs_flash_init())?;
        }
        return Ok(());
    }
    check(ret)
}

/// 读书签。无记录/旧格式/读取失败返回 None（无书签），
/// 不把错误往上抛——书签坏了不该让阅读器开不了机。
/// 返回的书签还要经调用方对当前书架校验（下标+校验值+
/// 本地章数），校验不过同样无会话。
pub fn load() -> Option<ShelfBookmark> {
    match load_inner() {
        Ok(Some(bm)) => {
            log::info!(
                "bookmark loaded: shelf_index={} chapter={} char_offset={}",
                bm.shelf_index,
                bm.chapter_index,
                bm.char_offset
            );
            Some(bm)
        }
        Ok(None) => {
            log::info!("no usable bookmark stored, starting from shelf");
            None
        }
        Err(e) => {
            log::warn!("bookmark load failed ({e:?}), starting from shelf");
            None
        }
    }
}

fn load_inner() -> Result<Option<ShelfBookmark>> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        // 只读打开；命名空间还不存在时返回 NOT_FOUND，视作无书签。
        let ret = sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READONLY,
            &mut handle,
        );
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;

        let mut raw: u64 = 0;
        let ret = sys::nvs_get_u64(handle, KEY.as_ptr(), &mut raw);
        sys::nvs_close(handle);
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        Ok(ShelfBookmark::unpack(raw))
    }
}

/// 写书签并 commit。调用时机：整帧刷新完成之后（见模块头）。
pub fn save(bookmark: ShelfBookmark) -> Result<()> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        check(sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))?;
        let ret = sys::nvs_set_u64(handle, KEY.as_ptr(), bookmark.pack());
        if ret != sys::ESP_OK {
            sys::nvs_close(handle);
            return check(ret);
        }
        // set 只是写进缓存，commit 才落 Flash；拔线不丢页靠这一步。
        let ret = sys::nvs_commit(handle);
        sys::nvs_close(handle);
        check(ret)
    }
}
