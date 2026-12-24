//! NVS 书签：单个 u64 条目（方案书 §5.4）。
//!
//! 设计要点（都是算过账的，不要改成多 key 或写 TF）：
//! - 书 ID + 文件偏移打包进**单个 u64** 写 NVS 并 commit。NVS 单 key
//!   更新原子，断电至多丢正在写的那条，不需要双槽+CRC；
//! - 每翻页写一次、不做节流：「拔线不丢页」优先于省磨损
//!   （24KB 分区磨损账见方案书 §5.4，够数十年）；
//! - 写入放在刷帧**之后**：nvs_set 偶发触发页回收擦除有十几到
//!   几十 ms 停顿（cache 关闭），不能卡在刷帧路径上；
//! - 不写 TF 存书签，避免掉电毁 FAT；
//! - 读取失败/无记录回退到书首（book_id=0, offset=0）兜底。
//!
//! 直接走 esp-idf-sys 的 nvs_* C API，是为了把 commit 语义写死在
//! 代码里；esp-idf-svc 的 EspNvs 包装也可，但其 set 是否自动 commit
//! 随版本变化，书签路径不赌这个。

use core::ffi::CStr;

use esp_idf_svc::sys;

use crate::util::{check, Result};

const NAMESPACE: &CStr = c"reader";
const KEY: &CStr = c"bookmark";

/// 书签：哪本书、读到文件哪个字节偏移。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Bookmark {
    pub book_id: u32,
    /// 字节偏移。u32 上限 4GiB，单本 txt 小说足够；
    /// 若将来支持超大合集文件，需要改打包格式并做版本迁移。
    pub offset: u32,
}

impl Bookmark {
    pub fn pack(self) -> u64 {
        ((self.book_id as u64) << 32) | self.offset as u64
    }

    pub fn unpack(raw: u64) -> Self {
        Self {
            book_id: (raw >> 32) as u32,
            offset: raw as u32,
        }
    }
}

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

/// 读书签。无记录或读取失败返回书首兜底，不把错误往上抛——
/// 书签坏了不该让阅读器开不了机。
pub fn load() -> Bookmark {
    match load_inner() {
        Ok(Some(bm)) => {
            log::info!(
                "bookmark loaded: book_id={} offset={}",
                bm.book_id,
                bm.offset
            );
            bm
        }
        Ok(None) => {
            log::info!("no bookmark stored, starting from book start");
            Bookmark::default()
        }
        Err(e) => {
            log::warn!("bookmark load failed ({e:?}), starting from book start");
            Bookmark::default()
        }
    }
}

fn load_inner() -> Result<Option<Bookmark>> {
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
        Ok(Some(Bookmark::unpack(raw)))
    }
}

/// 写书签并 commit。调用时机：整帧刷新完成之后（见模块头）。
pub fn save(bookmark: Bookmark) -> Result<()> {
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
