//! UI 几何与命中判定已下沉 reader-core::ui_geo（单一来源，
//! 绘制与命中共用同一套 Rect、host 可单测）。本模块只做
//! re-export，固件侧 `ui::` 路径不变。

pub use reader_core::ui_geo::*;
