//! 时间格式化
//!
//! 两类格式：
//! - [`format_cfg`]：COMTRADE CFG 标准格式 `MM/DD/YYYY,HH:MM:SS.ffffff`（写文件用）；
//! - [`format_absolute`] 等：`YYYY/MM/DD HH:MM:SS.ffffff` 人读格式，
//!   与桌面端（wave-tauri）游标读数、分析报告绝对时间保持一致。

use crate::time::Timestamp;

/// 格式化为 CFG 标准格式: MM/DD/YYYY,HH:MM:SS.ffffff
pub fn format_cfg(ts: &Timestamp) -> String {
    format!(
        "{:02}/{:02}/{:04},{:02}:{:02}:{:02}.{:06}",
        ts.month, ts.day, ts.year, ts.hour, ts.minute, ts.second, ts.micro
    )
}

/// 格式化为 `YYYY/MM/DD HH:MM:SS.ffffff`（人读绝对时间，与桌面端读数一致）。
pub fn format_absolute(ts: &Timestamp) -> String {
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02}.{:06}",
        ts.year, ts.month, ts.day, ts.hour, ts.minute, ts.second, ts.micro
    )
}

/// 格式化为 `YYYY/MM/DD HH:MM:SS.mmm`（毫秒精度）。
pub fn format_millis(ts: &Timestamp) -> String {
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02}.{:03}",
        ts.year,
        ts.month,
        ts.day,
        ts.hour,
        ts.minute,
        ts.second,
        ts.micro / 1_000
    )
}

/// 起始时间加偏移微秒后格式化；偏移越界（落到公元 1 年之前）返回 `None`。
///
/// 使用 [`Timestamp::add_micros`] 的「公元 1 年」内部纪元，偏移为负且越过
/// 起点时会返回 `None`——调用方若需表示纪元前时刻，请直接用
/// [`format_absolute`] 配合 [`to_epoch_micros`] 自行运算。
pub fn format_offset_from(start: &Timestamp, offset_us: i64) -> Option<String> {
    start.add_micros(offset_us).map(|ts| format_absolute(&ts))
}

/// 起始时间加偏移微秒后格式化到毫秒；非有限值或偏移越界回退为 `-`。
///
/// 与 [`format_offset_from`] 的区别：接受 `f64`（便于直接从页面游标位置换算）
/// 且**不返回 `Option`**，异常情况统一以 `-` 表示，方便直接填进展示字段。
pub fn format_offset_from_millis(start: &Timestamp, offset_us: f64) -> String {
    if !offset_us.is_finite() {
        return "-".to_string();
    }
    match start.add_micros(offset_us.round() as i64) {
        Some(ts) => format_millis(&ts),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32) -> Timestamp {
        Timestamp::new(y, mo, d, h, mi, s, us).expect("valid timestamp")
    }

    #[test]
    fn formats_absolute_with_padding() {
        assert_eq!(
            format_absolute(&ts(2024, 5, 1, 9, 8, 7, 654)),
            "2024/05/01 09:08:07.000654"
        );
    }

    #[test]
    fn formats_millis_truncates_micros() {
        assert_eq!(
            format_millis(&ts(2024, 5, 1, 9, 8, 7, 654_999)),
            "2024/05/01 09:08:07.654"
        );
    }

    #[test]
    fn offset_formatting_adds_micros() {
        let start = ts(2024, 5, 1, 9, 8, 7, 0);
        assert_eq!(
            format_offset_from(&start, 1_346_000).as_deref(),
            Some("2024/05/01 09:08:08.346000")
        );
    }

    #[test]
    fn offset_formatting_millis_rounds() {
        let start = ts(2024, 5, 1, 9, 8, 7, 654_999);
        assert_eq!(
            format_offset_from_millis(&start, 1_346_000.0),
            "2024/05/01 09:08:09.000"
        );
    }

    #[test]
    fn offset_formatting_millis_rejects_non_finite() {
        let start = ts(2024, 5, 1, 9, 8, 7, 0);
        assert_eq!(format_offset_from_millis(&start, f64::NAN), "-");
        assert_eq!(format_offset_from_millis(&start, f64::INFINITY), "-");
    }
}
