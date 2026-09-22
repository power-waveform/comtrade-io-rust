//! Unix 纪元（1970-01-01T00:00:00）微秒换算。
//!
//! COMTRADE 文件的时标是**本地墙钟**（无时区信息），本模块只做历法换算，
//! 不做任何时区偏移，得到的微秒数应理解为「把本地时刻当作 UTC 读出的
//! Unix 时间」。这与各消费方（桌面端游标读数、分析报告绝对时间）的既有
//! 口径一致。
//!
//! 换算使用 Howard Hinnant 的 `days_from_civil` 算法：对公历全区间有效，
//! 且 1970 年之前返回负值（区别于 [`super::Timestamp::add_micros`] 所用的
//! 「公元 1 年」内部纪元，后者不支持负偏移）。

use crate::time::Timestamp;

/// 年月日 → 自 1970-01-01 起的天数（Howard Hinnant `days_from_civil`）。
///
/// 对 1970-01-01 返回 `0`，更早的日期返回负值；闰年与百年/四百年规则均正确处理。
///
/// # 参数
/// - `year`：公历年（可负，用于 1970 年之前的时刻）
/// - `month`：`1..=12`
/// - `day`：`1..=31`
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (month + 9) % 12; // 3 月为 0
    let doy = (153 * mp + 2) / 5 + day - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146_097 + doe - 719_468
}

/// 时间戳 → 自 Unix 纪元起的微秒数。
///
/// 不做时区换算：把 `ts` 的年月日时分秒当作 UTC 直接换算。
/// 1970-01-01 之前返回负值。
pub fn to_epoch_micros(ts: &Timestamp) -> i64 {
    let days = days_from_civil(ts.year as i64, ts.month as i64, ts.day as i64);
    let secs = days * 86_400 + ts.hour as i64 * 3600 + ts.minute as i64 * 60 + ts.second as i64;
    secs * 1_000_000 + ts.micro as i64
}

/// 两个时间戳之间的微秒差（`later - earlier`，可为负）。
pub fn diff_micros(later: &Timestamp, earlier: &Timestamp) -> i64 {
    to_epoch_micros(later) - to_epoch_micros(earlier)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32) -> Timestamp {
        Timestamp::new(y, mo, d, h, mi, s, us).expect("valid timestamp")
    }

    #[test]
    fn epoch_start_is_zero() {
        assert_eq!(to_epoch_micros(&ts(1970, 1, 1, 0, 0, 0, 0)), 0);
    }

    #[test]
    fn one_day_after_epoch() {
        assert_eq!(
            to_epoch_micros(&ts(1970, 1, 2, 0, 0, 0, 0)),
            86_400 * 1_000_000
        );
    }

    #[test]
    fn known_epoch_value() {
        // 2000-01-01T00:00:00Z = 946684800 秒
        assert_eq!(
            to_epoch_micros(&ts(2000, 1, 1, 0, 0, 0, 0)),
            946_684_800 * 1_000_000
        );
    }

    #[test]
    fn micros_are_preserved() {
        assert_eq!(to_epoch_micros(&ts(1970, 1, 1, 0, 0, 0, 123_456)), 123_456);
    }

    #[test]
    fn leap_day_handled() {
        // 2020 是闰年，2020-03-01 比 2020-02-29 晚一天
        let a = to_epoch_micros(&ts(2020, 2, 29, 0, 0, 0, 0));
        let b = to_epoch_micros(&ts(2020, 3, 1, 0, 0, 0, 0));
        assert_eq!(b - a, 86_400 * 1_000_000);
    }

    #[test]
    fn days_from_civil_epoch_is_zero() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn days_from_civil_before_epoch_is_negative() {
        // 1969-12-31 是纪元前一天
        assert_eq!(days_from_civil(1969, 12, 31), -1);
    }

    #[test]
    fn diff_of_trigger_after_start() {
        let start = ts(2024, 5, 1, 10, 0, 0, 0);
        let trigger = ts(2024, 5, 1, 10, 0, 0, 20_000);
        assert_eq!(diff_micros(&trigger, &start), 20_000);
    }

    #[test]
    fn diff_can_be_negative() {
        let start = ts(2024, 5, 1, 10, 0, 1, 0);
        let trigger = ts(2024, 5, 1, 10, 0, 0, 0);
        assert_eq!(diff_micros(&trigger, &start), -1_000_000);
    }
}
