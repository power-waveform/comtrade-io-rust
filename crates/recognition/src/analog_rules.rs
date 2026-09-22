//! 模拟量通道名称识别规则引擎（两套规则之一，与开关量规则完全独立）。
//!
//! 四阶段流水线，规则来源为 WorkBuddy `analog-channel-rules-config.json`
//! （依据 Q/GDW 11010-2013 模拟量通道部分）：
//!
//! 1. [`analog_normalize`]：全角→半角、kV 归一、罗马数字统一（含 `Ⅴ`/电压
//!    单位还原）、空白压缩；
//! 2. [`analog_match_spare_rule`]：11 条备用判定，命中即短路 →「备用间隔」；
//! 3. [`analog_extract_equipment`]：前置过滤 + 13 类一次设备名称提取
//!    （含输出抑制与编号保留）；
//! 4. 简化名文件分组：[`analog_is_simplified_file`]（文件粒度判据）+
//!    [`analog_simple_group_name`]（归并到 5 个标准名）。
//!
//! # 两条实现红线（来自人工核查口径）
//!
//! - 简化名分支必须用**原始通道名**（normalize 会把 `IA` 的 `I` 转成 `Ⅰ`，
//!   破坏裸相别后缀剥离）；
//! - 简化名标志必须按**文件粒度**传入（否则污染其他文件的同名正常通道）。

use once_cell::sync::Lazy;
use regex::Regex;

// ============================================================ 阶段 1：规范化

/// 阶段 1：模拟量名称规范化。
///
/// 全角→半角 → kV 归一（`220KV`→`220kV`）→ 罗马数字统一（含 `V`，后位
/// 小写字母守卫 + 数字 kV 补丁）→ 电压单位 `Ⅴ` 还原 → 空白压缩。
pub fn analog_normalize(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    // 1. 全角转半角：０-９ Ｋ Ｖ ｋ；全角空格
    let mut s: String = name
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32('0' as u32 + (c as u32 - '０' as u32)).unwrap_or(c),
            'Ｋ' => 'K',
            'Ｖ' => 'V',
            'ｋ' => 'k',
            '\u{3000}' => ' ',
            other => other,
        })
        .collect();

    // 2. kV 归一：数字 + [kK][vV] → 数字kV
    static KV: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"([0-9])\s*[kK][vV]").unwrap());
    s = KV.replace_all(&s, "${1}kV").into_owned();

    // 3. 罗马数字统一（最长优先；后一位小写字母守卫；数字 kV 补丁）
    s = roman_sub_analog(&s);

    // 4. 电压单位 Ⅴ 还原（两条还原规则，含前瞻，手动扫描实现）
    s = restore_volt_v(&s);

    // 5. 空白压缩
    static WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
    WS.replace_all(s.trim(), " ").into_owned()
}

/// 罗马数字统一：`I/II/…/XIV` 最长优先；仅当匹配串**后一位不是小写字母**
/// 时替换；前一位小写时按「数字+kV 形态补丁」放行（`220kVI母`→`220kVⅠ母`）。
fn roman_sub_analog(s: &str) -> String {
    // 最长优先：XIV/XIII… 必须排在 I/V/X 之前，否则 II 会被拆成两个 Ⅰ
    const MAP: [(&str, &str); 15] = [
        ("XIV", "ⅩⅣ"),
        ("XIII", "ⅩⅢ"),
        ("XII", "Ⅻ"),
        ("XI", "Ⅺ"),
        ("IX", "Ⅸ"),
        ("VIII", "Ⅷ"),
        ("VII", "Ⅶ"),
        ("VI", "Ⅵ"),
        ("III", "Ⅲ"),
        ("IV", "Ⅳ"),
        ("II", "Ⅱ"),
        ("X", "Ⅹ"),
        ("V", "Ⅴ"),
        ("I", "Ⅰ"),
        ("Ⅴ", "Ⅴ"),
    ];
    let chars: Vec<char> = s.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        let mut matched = false;
        if ch == 'I' || ch == 'V' || ch == 'X' {
            for (tok, rom) in MAP {
                let t: Vec<char> = tok.chars().collect();
                if i + t.len() <= n && chars[i..i + t.len()] == t[..] {
                    let j = i + t.len();
                    let next = chars.get(j).copied().unwrap_or('\0');
                    let prev = if i > 0 { chars[i - 1] } else { '\0' };
                    // 独立字母 V：仅当**前一位是数字**（400V/1000V 电压单位形态）
                    // 才按罗马数字 Ⅴ 处理，否则保持 V——避免 220kV 被误转。
                    if tok == "V" && !prev.is_ascii_digit() {
                        break;
                    }
                    // kV 单位的 V 起始多字符 token（kV 后的 VI/VII…）不按罗马处理：
                    // 「220kVI母」是 220kV+Ⅰ母，不是 220kⅥ母
                    if matches!(tok, "VI" | "VII" | "VIII")
                        && i > 0
                        && (chars[i - 1] == 'k' || chars[i - 1] == 'K')
                    {
                        break;
                    }
                    if !next.is_ascii_lowercase() {
                        out.push_str(rom);
                        i = j;
                        matched = true;
                    } else if i >= 2
                        && chars[i - 2].is_ascii_digit()
                        && (prev == 'v' || prev == 'V' || prev == 'k' || prev == 'K')
                    {
                        // kV 补丁：数字+kV 后的罗马数字即使 prev 是 v/k 也放行
                        out.push_str(rom);
                        i = j;
                        matched = true;
                    }
                    break;
                }
            }
        }
        if !matched {
            out.push(ch);
            i += 1;
        }
    }
    // 相邻单罗马字符合并（母线ⅠⅠ → 母线Ⅱ）
    if out.contains("ⅠⅠ") {
        out = out.replace("ⅠⅠ", "Ⅱ");
    }
    out
}

/// 电压单位 Ⅴ 还原：`数字+Ⅴ` 后接 右括号/结尾/中文/数字 或 罗马数字 → `V`。
/// （正则前瞻在 regex crate 不可用，逐字符等价实现。）
fn restore_volt_v(s: &str) -> String {
    let cs: Vec<char> = s.chars().collect();
    let n = cs.len();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < n {
        if cs[i].is_ascii_digit() {
            out.push(cs[i]);
            i += 1;
            // 跳过空白后检查 Ⅴ
            let mut j = i;
            while j < n && cs[j] == ' ' {
                j += 1;
            }
            if j < n && cs[j] == 'Ⅴ' {
                // 前瞻等价：Ⅴ 后可跳过空白，再判断 右括号/结尾/中文/数字/罗马
                let mut k2 = j + 1;
                while k2 < n && cs[k2] == ' ' {
                    k2 += 1;
                }
                let after = cs.get(k2).copied().unwrap_or('\0');
                let is_volt = after == '\0'
                    || after == '）'
                    || after == ')'
                    || ('\u{4e00}'..='\u{9fa5}').contains(&after)
                    || after.is_ascii_digit()
                    || "ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩ".contains(after);
                if is_volt {
                    out.push('V');
                    // Ⅴ 后原有空格（数字+Ⅴ+空格+罗马形态）则保留
                    if k2 > j + 1 {
                        out.push(' ');
                    }
                    i = k2;
                }
                continue;
            }
            continue;
        }
        // 独立 Ⅴ（前一位为数字）：前瞻等价——Ⅴ 后跳过空白，
        // 判断 右括号/结尾/中文/数字/罗马，命中则还原为 V 并继续
        // 处理后继字符（不吞字）。
        if cs[i] == 'Ⅴ' && i > 0 && cs[i - 1].is_ascii_digit() {
            let mut j = i + 1;
            while j < n && cs[j] == ' ' {
                j += 1;
            }
            let after = cs.get(j).copied().unwrap_or('\0');
            let is_volt = after == '\0'
                || after == '）'
                || after == ')'
                || ('\u{4e00}'..='\u{9fa5}').contains(&after)
                || after.is_ascii_digit()
                || "ⅠⅡⅢⅣⅤⅥⅦⅧⅨⅩ".contains(after);
            if is_volt {
                out.push('V');
                i = j;
                continue;
            }
        }
        out.push(cs[i]);
        i += 1;
    }
    out
}

// ============================================================ 阶段 2：备用判定

/// 阶段 2：备用通道判定（11 条规则，按优先级短路）。
///
/// 输入应为 [`analog_normalize`] 后的名称。返回命中的规则 id；
/// 命中后被监视元件输出「备用间隔」（由调用方按配置取值）。
pub fn analog_match_spare_rule(normalized: &str) -> Option<&'static str> {
    let n = normalized.trim();

    // 1. 空名称
    if n.is_empty() {
        return Some("analog.spare.empty");
    }

    static R_JUNK: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:模拟量通道|未知单量|未知单独通道|未知通道|元件|单量)\s*[0-9#]{1,3}\s*(?:[A-Za-z甲乙丙ⅠⅡⅢ]{0,2})?\s*$").unwrap()
    });
    if R_JUNK.is_match(n) {
        return Some("analog.spare.placeholder_junk");
    }

    // 3. 纯编号占位：纯数字 / #数字 / 单个大写标识+数字
    static R_SHORT_A: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*[#]?\s*[0-9]{1,3}\s*$").unwrap());
    static R_SHORT_B: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^\s*[ⅠⅡⅢⅣⅤA-Z]\s*\d{1,3}\s*$").unwrap());
    if R_SHORT_A.is_match(n) || R_SHORT_B.is_match(n) {
        return Some("analog.spare.placeholder_short");
    }

    // 4. 装置内部记号占位：无中文 + 非「量+相别」记号
    static R_CODE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:[0-9]{1,2}\s*[-–—]?\s*)?(?:(?:ZC|ACC)\s*)?(?:[ⅠⅡⅢ]|[A-Z]{1,4}|[A-Z][a-z]|[a-z])[A-Za-z0-9]{0,3}\s*$").unwrap()
    });
    static R_CODE_EXCL: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"^[IUV]\s*[abcABC0nN]?\s*\d{0,2}\s*[Rr]?$|^3[IU]0").unwrap());
    static R_CHINESE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\u{4e00}-\u{9fa5}]").unwrap());
    if !R_CHINESE.is_match(n) && !R_CODE_EXCL.is_match(n) && R_CODE.is_match(n) {
        return Some("analog.spare.placeholder_code");
    }

    // 5. 量词+编号占位（两式任一）
    static R_QTY_A: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:\d{1,2}\s*[-\s]\s*)?(?:电流|电压|模拟量|单元|线路|通道|支路|间隔)\s*[0-9#]{1,3}\s*(?:[A-Za-z甲乙丙ⅠⅡⅢ]{0,2})?\s*$").unwrap()
    });
    static R_QTY_B: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:电流|电压|模拟量|通道|支路|间隔)\s*\d{1,3}\s*(?:3\s*[ⅠⅡ]?0|3[IU]0|[0-9]?\s*[ⅠⅡⅢ]?\s*[IUVⅠⅡⅢ]\s*[0-9A-Za-zⅠⅡⅢ]{0,4})\s*$").unwrap()
    });
    if R_QTY_A.is_match(n) || R_QTY_B.is_match(n) {
        return Some("analog.spare.placeholder_quantity");
    }

    // 6. 基础设施占位
    static R_INFRA: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:高频通道|高频|载波|直流通道|直流电压|频率曲线|母线|母)\s*[0-9#\s]*\s*(?:[（(][^）)]*[）)])?\s*$").unwrap()
    });
    if R_INFRA.is_match(n) {
        return Some("analog.spare.placeholder_infra");
    }

    // 7. 纯量纲占位
    static R_DIM: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*(?:直流\s*\d{0,4}\s*)?(?:[（(]\s*)?(?:DC\s*)?(?:\d{1,4}\s*[-–—]\s*)?\d{1,4}\s*(?:[Vv]|mV|mA|kV)\s*(?:[）)])?\s*$").unwrap()
    });
    if R_DIM.is_match(n) {
        return Some("analog.spare.placeholder_dimension");
    }

    // 8. 编号型线路占位（必须带电气量后缀；下划线后缀同样命中）
    static R_LINE: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r"^\s*#?\d{1,3}\s*#\s*线(?:路)?\s*_?\s*(?:3\s*[ⅠⅡ]?\s*[oO0]|3[IU]0|[0-9]?\s*[ⅠⅡⅢ]?\s*[IUVⅠⅡⅢ]\s*[0-9A-Za-zⅠⅡⅢ]{0,4}|电压|电流)\s*$").unwrap()
    });
    if R_LINE.is_match(n) {
        return Some("analog.spare.placeholder_line");
    }

    // 9. 备用间隔
    static R_BAY: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s*备用\s*\d{0,3}\s*间隔").unwrap());
    if R_BAY.is_match(n) {
        return Some("analog.spare.spare_bay");
    }

    // 10. 含备用/待用/预留等关键词：
    //     - 备用词在**前**（220kV备用一线电流、待用2线开关跳位、预留负荷变）
    //       → 具名备用间隔，判备用、不纳入设备；
    //     - 备用词在**设备之后**或其部件（脱硫Ⅳ段备用分支、1号变备用）
    //       → 设备的备用部件，仍按设备处理。
    for k in ["备用", "待用", "预留", "空闲", "未用"] {
        let Some(pos) = n.find(k) else { continue };
        let before = &n[..pos];
        let after = &n[pos + k.len()..];
        // 括号注记「（备用）/（待用）」：装置内该通道备用，仍判备用通道
        let in_paren = before.trim_end().ends_with('（') || before.trim_end().ends_with('(');
        if in_paren {
            return Some("analog.spare.keyword_any");
        }
        // 设备的备用部件：备用词**紧邻**在实体设备词之后（Ⅳ段备用分支电流、
        // 1号变备用电流），或备用词后紧接部件词（备用分支/备用绕组）。
        // 其余形态（备用一线、待用2线、母线保护一_待用Ⅱ线、故障录波器备用1）
        // 均为备用通道。
        let adjacent_entity = before
            .trim_end()
            .chars()
            .next_back()
            .is_some_and(|c| "变段母机组站所厂线路开关".contains(c));
        let part_after = ["分支", "绕组", "段"]
            .iter()
            .any(|w| after.trim_start().starts_with(w));
        if adjacent_entity || part_after {
            continue;
        }
        // 备用词在最开头 → keyword_bare（保持既有规则 id 语义稳定）
        return Some(if before.trim().is_empty() {
            "analog.spare.keyword_bare"
        } else {
            "analog.spare.keyword_any"
        });
    }

    None
}

// 一次设备提取与保护装置判定已抽离至 [`crate::equipment`]（模拟量/开关量共用），
// 此处保留历史名称的再导出以兼容既有调用。
pub use crate::equipment::{analog_extract_equipment, analog_is_protection_channel, analog_protection_equipment, AnalogEquipment};

// ============================================================ 阶段 4：简化名文件分组

/// 简化名文件判据（**文件粒度**）：文件内存在至少一条「括号内 I/U 开头的
/// 装置内部代码」或「括号内 3I0/3U0」，且括号外无真实设备标识。
pub fn analog_is_simplified_file(channel_names: &[&str]) -> bool {
    static CODE: Lazy<Regex> =
        Lazy::new(|| Regex::new("[（(]\\s*[IU][A-Za-z0-9_\\-]*\\s*[）)]").unwrap());
    static CODE_ZERO: Lazy<Regex> =
        Lazy::new(|| Regex::new("[（(]\\s*3[IU]0[A-Za-z0-9_\\-]*\\s*[）)]").unwrap());
    static DEV: Lazy<Regex> = Lazy::new(|| {
        Regex::new("[一-龥]{1,6}(?:线|母线|变|开关|主变|母联|分段|旁路|站|所|厂)|[0-9]{2,4}\\s*kV|#[0-9]").unwrap()
    });
    channel_names.iter().any(|nm| {
        let hit = CODE.is_match(nm) || CODE_ZERO.is_match(nm);
        hit && !DEV.is_match(&CODE.replace_all(nm, ""))
    })
}

/// 简化名通道 → 归并后的标准设备名。
///
/// ⚠ 必须传入**原始通道名**（normalize 会把 `IA` 的 `I` 转成 `Ⅰ`，破坏裸
/// 相别后缀剥离）；简化名标志必须按**文件粒度**判定后传入。
pub fn analog_simple_group_name(raw_name: &str) -> String {
    static TAIL_CODE: Lazy<Regex> = Lazy::new(|| Regex::new("[（(][^）)]*[）)]\\s*$").unwrap());
    static MID_PHASE: Lazy<Regex> = Lazy::new(|| Regex::new("[ABC]相").unwrap());
    static NUM_PREFIX: Lazy<Regex> = Lazy::new(|| Regex::new("^(0[0-9]{3})").unwrap());
    static ZERO: Lazy<Regex> =
        Lazy::new(|| Regex::new("^(.*?)(?:外接零序|自产零序|零序)(电流|电压)?$").unwrap());
    static BARE_TAIL: Lazy<Regex> =
        Lazy::new(|| Regex::new("^.*?[0-9一-龥](I[ABC]|U[ABC])$").unwrap());
    static R_3I0R: Lazy<Regex> = Lazy::new(|| Regex::new("^3I0[Rr]?$").unwrap());
    static R_IU: Lazy<Regex> = Lazy::new(|| Regex::new("^[IU][a-zA-Z]?[Rr]?$").unwrap());
    static R_3U0: Lazy<Regex> =
        Lazy::new(|| Regex::new("^3U0(自产)?$|^Ux[A-Za-z]?电压?$|^Ux$").unwrap());
    static R_ABC: Lazy<Regex> = Lazy::new(|| Regex::new("^[ABC]相(电流|电压)$").unwrap());
    static R_DUI: Lazy<Regex> = Lazy::new(|| Regex::new("^对侧[ABC]相电流$").unwrap());
    static R_ID: Lazy<Regex> = Lazy::new(|| Regex::new("^Id[ABC]$").unwrap());

    let mut s: String = raw_name.chars().filter(|c| !c.is_whitespace()).collect();
    s = TAIL_CODE.replace(&s, "").into_owned();

    // 零序归组：摘「外接零序/自产零序/零序」，保留前主体与量词
    if let Some(c) = ZERO.captures(&s) {
        let head = c.get(1).map(|m| m.as_str()).unwrap_or("");
        if !head.is_empty() {
            s = format!("{}{}", head, c.get(2).map(|m| m.as_str()).unwrap_or(""));
        }
    }

    // 剥尾部相别（可叠加）
    const TAILS: [&str; 18] = [
        "外接零序", "外接", "零序", "A相", "B相", "C相", "N相", "自产",
        "Ia", "Ib", "Ic", "IA", "IB", "IC", "Ua", "Ub", "Uc", "UA",
    ];
    loop {
        let before = s.clone();
        for t in TAILS {
            if let Some(rest) = s.strip_suffix(t) {
                s = rest.to_string();
                break;
            }
        }
        if s == before || s.is_empty() {
            break;
        }
    }
    s = MID_PHASE.replace(&s, "").into_owned();
    if BARE_TAIL.is_match(&s) && !s.starts_with("Id") {
        s.truncate(s.len() - 2);
    }

    if s.is_empty() {
        return String::new();
    }
    if let Some(c) = NUM_PREFIX.captures(&s) {
        // 原 Python 前瞻 (?=电流|电压|$)：剩余部分须为空或以电流/电压结尾
        let rest = &s[c.get(0).unwrap().len()..];
        if rest.is_empty() || rest.ends_with("电流") || rest.ends_with("电压") {
            return c[1].to_string();
        }
    }
    if s.contains("差动") || s.contains("差流") {
        return "差动电流".into();
    }
    if s.contains("本侧") {
        return "本侧电流".into();
    }
    if s.contains("对侧") {
        return "对侧电流".into();
    }
    if s.ends_with("电压") {
        return "电压".into();
    }
    if s.ends_with("电流") {
        return "电流".into();
    }
    if R_3I0R.is_match(&s) || R_IU.is_match(&s) {
        if s.ends_with('R') || s.ends_with('r') {
            return "对侧电流".into();
        }
        return if s.starts_with('U') { "电压".into() } else { "电流".into() };
    }
    if R_3U0.is_match(&s) {
        return "电压".into();
    }
    if R_ABC.is_match(&s) {
        return if s.ends_with("电压") { "电压".into() } else { "电流".into() };
    }
    if R_DUI.is_match(&s) {
        return "对侧电流".into();
    }
    if R_ID.is_match(&s) {
        return "差动电流".into();
    }
    s
}
