//! 一次设备提取与保护装置录波通道判定（模拟量/开关量共用）。
//!
//! 本模块是统一识别流水线的共用阶段：无论通道是模拟量还是开关量，
//! 一次设备（被监视元件）均由同一套规则从名称提取——13 类设备正则、
//! 简化名/录波默认配置前缀预处理、保护装置录波通道判定（默认设备值
//! 「保护装置」）。开关量在此之上额外叠加 DMF 类型/标识识别
//! （见 [`crate::standard_entries`] 与 status 规则）。
//!
//! 输入均为 [`crate::analog_rules::analog_normalize`] 规范化后的名称。

use once_cell::sync::Lazy;
use regex::Regex;

/// 兼容别名：历史名称，等价 [`EquipmentMatch`]。
pub type AnalogEquipment = EquipmentMatch;

// ==================================================== 阶段 2.5：保护装置录波通道

/// 保护装置录波通道判定：保护录波器输出的裸测量编码（IHA、UH0、IA10、
/// ACC10、3U0自产、Ux、IaR…）与差流/支路/一侧二侧等保护专属名称。
///
/// 命中者一次设备默认写「保护装置」（[`analog_protection_equipment`]），
/// 优先于备用判定。此函数即后续「保护通道单独识别逻辑」的预留接口：
/// 细化识别时只需扩展本判定与设备值，不动提取主链路。
///
/// 输入应为 [`analog_normalize`] 后的名称。
pub fn is_protection_channel(normalized: &str) -> bool {
    let s: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    if s.is_empty() {
        return false;
    }
    // 直流/高频/载波类明确不属于保护量（由前置过滤与备用规则处理）
    if s.contains("直流") || s.contains("高频") || s.contains("载波") {
        return false;
    }

    /// 去掉括号注记、引号、下划线后的代码主体
    fn code_core(s: &str) -> String {
        static R_PAREN: Lazy<Regex> = Lazy::new(|| Regex::new("[（(][^）)]*[）)]").unwrap());
        static R_TAIL_ZH: Lazy<Regex> =
            Lazy::new(|| Regex::new("(自产|外接|零序|正序|负序)$").unwrap());
        let t = R_PAREN.replace_all(s, "").into_owned();
        let t = R_TAIL_ZH.replace(&t, "").into_owned();
        t.chars()
            .filter(|c| !matches!(c, '_' | '\'' | '’' | '．'))
            .collect()
    }

    /// 纯西文测量编码（IHA/UH0/IA10/ACC10/ZCIH0/3U0/3I0R/Ux/IaR…）。
    /// 首位须为字母（数字开头是「5Ia」类编号占位 → 备用），长度 2–10。
    fn is_pure_code(core: &str) -> bool {
        static R_CODE: Lazy<Regex> = Lazy::new(|| {
            Regex::new("^3?[A-Za-zⅠⅡⅢⅣⅤ][A-Za-z0-9ⅠⅡⅢⅣⅤ]{1,9}$").unwrap()
        });
        static R_UNIT: Lazy<Regex> = Lazy::new(|| {
            Regex::new("^(?:[kK][VvAa]|[mM][VvAa]|[VvAaWw]|Hz|hz|kA|KA|MW|mw)$").unwrap()
        });
        R_CODE.is_match(core)
            && !core.contains("DC")
            && !core.contains("dc")
            && !R_UNIT.is_match(core)
    }

    static R_CHINESE: Lazy<Regex> = Lazy::new(|| Regex::new("[一-龥]").unwrap());
    if !R_CHINESE.is_match(&s) {
        return is_pure_code(&code_core(&s));
    }

    // 含中文：「3U0自产」类先剥自产/外接等后缀与括号注记，纯编码则命中
    let core = code_core(&s);
    if core != s && !R_CHINESE.is_match(&core) {
        return is_pure_code(&core);
    }
    // 保护专属名称（差流/保护冗余/支路NN/一侧二侧/母线+裸编码/Ua侧N）
    if s.contains("差流") || s.contains("保护冗余") {
        return true;
    }
    static R_ZHILU: Lazy<Regex> =
        Lazy::new(|| Regex::new("^支路[0-9]{1,3}").unwrap());
    static R_SIDE: Lazy<Regex> = Lazy::new(|| Regex::new("^[一二]侧(?:[A-Ca-c]相)?(?:电流|电压)").unwrap());
    static R_MU_CODE: Lazy<Regex> =
        Lazy::new(|| Regex::new("^母线[30-9ⅠⅡⅢ]{0,3}[IUVⅠⅡⅢ][A-Za-z0-9ⅠⅡⅢ]{0,3}$").unwrap());
    static R_CE: Lazy<Regex> =
        Lazy::new(|| Regex::new("^[30-9ⅠⅡⅢ]{0,2}[IUV][A-Za-z]侧[0-9]{1,3}$").unwrap());
    R_ZHILU.is_match(&s) || R_SIDE.is_match(&s) || R_MU_CODE.is_match(&s) || R_CE.is_match(&s)
}

/// 保护装置录波通道的一次设备值。当前默认「保护装置」；
/// 后续细化识别（区分装置/间隔）只改此处，不动提取主链路。
pub fn analog_protection_equipment(_normalized: &str) -> String {
    "保护装置".to_string()
}

// ============================================================ 阶段 3：一次设备提取

/// 设备提取结果：`equipment` 为被监视元件值（空 = 输出抑制/未提取），
/// `rule_id` 为命中规则，`suppressed` 表示命中但按口径不落列。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EquipmentMatch {
    pub equipment: String,
    pub rule_id: &'static str,
    pub suppressed: bool,
}

/// 阶段 3：一次设备名称提取（前置过滤 + 设备规则，优先级顺序与规则配置
/// 一致；未命中返回空设备名）。
pub fn extract_equipment(normalized: &str) -> EquipmentMatch {
    let none = || EquipmentMatch {
        equipment: String::new(),
        rule_id: "",
        suppressed: false,
    };
    let n_str = normalized.trim();
    if n_str.is_empty() {
        return none();
    }
    // 录波默认配置前缀：剥前缀、合并重复电压等级（220kV220kV → 220kV），
    // 其后的设备名按正常规则识别（不再整体视为标题名）
    static R_REC_PREFIX: Lazy<Regex> = Lazy::new(|| {
        Regex::new("^(?:录波默认配置|默认配置|录波配置|通道配置|通道录波|录波通道)+").unwrap()
    });
    static R_DUP_KV: Lazy<Regex> =
        Lazy::new(|| Regex::new("([0-9]{2,4}kV)\\s*[0-9]{2,4}kV").unwrap());
    let n_owner = match R_REC_PREFIX.captures(n_str) {
        Some(p) => {
            let rest = n_str[p.get(0).unwrap().end()..].trim_start();
            R_DUP_KV.replace(rest, "${1}").into_owned()
        }
        None => n_str.to_string(),
    };
    if n_owner.is_empty() {
        return none();
    }
    let n: &str = &n_owner;

    // 前置过滤：录波/通道配置类标题名、纯基础设施与频率量；
    // 高频通道与直流母线不识别一次设备
    static R_NO_EQUIP: Lazy<Regex> = Lazy::new(|| {
        Regex::new(
            "通道录波|录波通道|通道配置|录波配置|录波默认|默认配置|频率曲线|频率量|^频率$|^高频$|^高频通道$|^直流通道$|^载波$|高频|直流母线",
        )
        .unwrap()
    });
    if R_NO_EQUIP.is_match(n) {
        // 录波/通道配置类标题通道：判定为不识别（suppressed 标记，
        // 编排层据此跳过设备归组）
        return EquipmentMatch {
            equipment: String::new(),
            rule_id: "equip.suppressed",
            suppressed: true,
        };
    }

    static R_KV: Lazy<Regex> = Lazy::new(|| {
        // 注：原 Python 模式带前后瞻守卫（(?<![0-9A-Za-z])…(?![A-Za-z0-9ⅠⅡⅢ]|V|X)），
        // regex crate 不支持；守卫缺失的影响限于「数字紧贴 kV」的罕见形态。
        Regex::new("([0-9]{2,4})\\s*[kK][vV]").unwrap()
    });
    // 剥离电压等级前缀（整个「220kV」连同数字移除），避免 kV 的 k/V 被
    // 误当编号或母线前缀（10kV母线Ⅰ 曾被拆成 V 而误判为「V母线」）。
    // 需要电压等级时用 R_KV.captures(n) 从原名重新提取。
    let strip_kv = |s: &str| -> String {
        match R_KV.captures(s) {
            Some(c) => {
                let full = c.get(0).unwrap().as_str().to_string();
                s.replace(&full, "")
            }
            None => s.to_string(),
        }
    };

    // ---- 变压器 / 主变 ----
    {
        static R_T1: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:[0-9]{2,4}\\s*kV\\s*)?#?\\s*[ⅠⅡⅢⅣⅤ0-9]{0,3}\\s*[#号]?\\s*主变)").unwrap()
        });
        static R_T_STATION: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(#?[0-9]{1,3}\\s*[#号]?\\s*(?:启备变|备用变|站用变|厂用变|高压变|站变|厂变|厂备变|所用变|公用变|励磁变|高厂变|厂高变|低厂变|动力变|整流变|发变组|高公变|高备变|分裂变|接地变|消弧变|联络变|综合变|联变|调试变))").unwrap()
        });
        // 具名变压器词表（最长优先）：高压脱硫变 / 脱硫变 / 输煤变 等
        static R_T_NAMED: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:#?[0-9]{1,3}\\s*[#号]?\\s*)?(?:高压脱硫变|低压脱硫变|脱硫变|脱硝变|除尘变|输煤变|化水变|除灰变|空压变))").unwrap()
        });
        static R_T_GEN: Lazy<Regex> =
            Lazy::new(|| Regex::new("((?:#?[0-9]{0,3}\\s*[#号]?\\s*)?发电机)").unwrap());
        if let Some(c) = R_T1.captures(n) {
            let mut v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            // 罗马编号转阿拉伯（#Ⅰ → #1；编号可出现在名称中部，全局替换）
            for (r, a) in
                [("#Ⅰ", "#1"), ("#Ⅱ", "#2"), ("#Ⅲ", "#3"), ("#Ⅳ", "#4"), ("#Ⅴ", "#5")]
            {
                v = v.replace(r, a);
            }
            return EquipmentMatch { equipment: v, rule_id: "equip.transformer", suppressed: false };
        }
        if let Some(c) = R_T_STATION.captures(n) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            return EquipmentMatch { equipment: v, rule_id: "equip.transformer", suppressed: false };
        }
        if let Some(c) = R_T_NAMED.captures(n) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            return EquipmentMatch { equipment: v, rule_id: "equip.transformer", suppressed: false };
        }
        if let Some(c) = R_T_GEN.captures(n) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            return EquipmentMatch { equipment: v, rule_id: "equip.transformer", suppressed: false };
        }
        // 「N#变 / #N变」编号变压器（1#变电流 Ia → #1变；3#变220KV侧Ia → #3变），
        // 统一为「#N变」形态（与 #1主变 一致）
        static R_T_HASH: Lazy<Regex> =
            Lazy::new(|| Regex::new("([0-9]{1,3})\\s*#\\s*变|#\\s*([0-9]{1,3})\\s*变").unwrap());
        if let Some(c) = R_T_HASH.captures(n) {
            let d = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
            return EquipmentMatch {
                equipment: format!("#{d}变"),
                rule_id: "equip.transformer",
                suppressed: false,
            };
        }
        if n.contains("主变") {
            return EquipmentMatch {
                equipment: "主变".into(),
                rule_id: "equip.transformer",
                suppressed: false,
            };
        }
        // 通用「<描述>变」兜底（负前瞻在 regex crate 不可用，
        // 歧义尾词改由下方 bad_tail 代码排除）
        static R_T_GENERIC: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:#?[0-9]{1,3}\\s*[#号]?\\s*)?[一-龥]{1,3}变)").unwrap()
        });
        if let Some(c) = R_T_GENERIC.captures(n) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            let bad_tail = ["母线", "母联", "线路", "线", "开关", "压器", "电组", "流比", "侧化", "变量"]
                .iter()
                .any(|w| v.ends_with(w));
            if !bad_tail {
                return EquipmentMatch {
                    equipment: v,
                    rule_id: "equip.transformer",
                    suppressed: false,
                };
            }
        }
    }

    let n_kv = strip_kv(n);

    // 电压等级前缀：从原名提取「220kV」并保留其与设备名之间的分隔
    // （220kV母线A1 → 220kV母线A1；220kV #1电抗器 → 220kV #1电抗器）
    let (kv_tok, kv_sep) = match R_KV.captures(n) {
        Some(c) => {
            let end = c.get(0).unwrap().end();
            let sep = match n[end..].chars().next() {
                Some(ch) if ch.is_whitespace() || ch == '_' => " ",
                _ => "",
            };
            (format!("{}kV", c.get(1).unwrap().as_str()), sep.to_string())
        }
        None => (String::new(), String::new()),
    };
    let with_kv = |base: String| -> String { format!("{kv_tok}{kv_sep}{base}") };

    // ---- 母线（含电压等级前缀）----
    {
        // 「A段母线_#1A母线」形态：下划线后段的「#N+大写 母线」为实际母线
        static R_BUS_US: Lazy<Regex> = Lazy::new(|| {
            Regex::new("_(#?[0-9ⅠⅡⅢⅣⅤ]{1,3}[A-Z]{0,2})母线").unwrap()
        });
        if let Some(c) = R_BUS_US.captures(&n_kv) {
            let mut v: String = c[1].chars().filter(|ch| !ch.is_whitespace()).collect();
            for (r, a) in
                [("#Ⅰ", "#1"), ("#Ⅱ", "#2"), ("#Ⅲ", "#3"), ("#Ⅳ", "#4"), ("#Ⅴ", "#5")]
            {
                v = v.replace(r, a);
            }
            return EquipmentMatch {
                equipment: format!("{v}母线"),
                rule_id: "equip.bus",
                suppressed: false,
            };
        }
        static R_BUS1: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:#\\s*)?(?:[0-9]{1,3}\\s*[A-Za-z]|[0-9]{1,3}|[ⅠⅡⅢⅣⅤ]{1,3}|[A-Z])?\\s*#?\\s*母线)").unwrap()
        });
        static R_ROMAN_MU: Lazy<Regex> =
            Lazy::new(|| Regex::new("([ⅠⅡⅢⅣⅤ]{1,3}\\s*母)").unwrap());
        static R_CN_MU: Lazy<Regex> =
            Lazy::new(|| Regex::new("([一二三四五六七八九十])\\s*母(?:线)?").unwrap());
        // 负前瞻（母后非 线/联/差/兼/分/旁）在 regex crate 不可用，
        // 改为捕获后检查后继字符。
        static EXCL: Lazy<Regex> = Lazy::new(|| Regex::new("^(线|联|差|兼|分|旁)").unwrap());
        // 「Ⅰ乙母线」等：罗马编号 + 甲乙丙丁段别 →「#1乙母线」
        static R_BUS_JY: Lazy<Regex> =
            Lazy::new(|| Regex::new("([ⅠⅡⅢⅣⅤ])\\s*([甲乙丙丁])\\s*母线").unwrap());
        if let Some(c) = R_BUS_JY.captures(&n_kv) {
            let arab = match &c[1] {
                "Ⅰ" => "1",
                "Ⅱ" => "2",
                "Ⅲ" => "3",
                "Ⅳ" => "4",
                "Ⅴ" => "5",
                _ => "",
            };
            if !arab.is_empty() {
                let base = format!("#{arab}{}母线", &c[2]);
                return EquipmentMatch {
                    equipment: with_kv(base),
                    rule_id: "equip.bus",
                    suppressed: false,
                };
            }
        }
        if let Some(c) = R_BUS1.captures(&n_kv) {
            let mut base: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            base = base.trim_start_matches('#').to_string();
            if base != "母线" && !base.is_empty() {
                // 小写编号归一为大写（1a → 1A）
                if let Some(rest) = base.strip_suffix("母线") {
                    let mut cs = rest.chars();
                    if let Some(last) = cs.next_back() {
                        if last.is_ascii_lowercase()
                            && cs.clone().last().map_or(false, |c| c.is_ascii_digit())
                        {
                            base = format!("{}{}母线", cs.collect::<String>(), last.to_ascii_uppercase());
                        }
                    }
                }
                let kv = R_KV
                    .captures(n)
                    .map(|c| format!("{}kV", c.get(1).unwrap().as_str()));
                let equipment = match kv {
                    Some(k) => format!("{k} {base}"),
                    None => base,
                };
                return EquipmentMatch { equipment, rule_id: "equip.bus", suppressed: false };
            }
        }
        if let Some(c) = R_ROMAN_MU.captures(&n_kv) {
            let whole = c.get(1).unwrap();
            let after = &n_kv[whole.end()..];
            if !EXCL.is_match(after) {
                let mut v: String = whole.as_str().chars().filter(|c| !c.is_whitespace()).collect();
                v.push_str("线");
                // 有电压等级则「<kV> <母线名>」（如 220kV Ⅰ母线）
                let kv = R_KV
                    .captures(n)
                    .map(|c| format!("{}kV", c.get(1).unwrap().as_str()));
                let equipment = match kv {
                    Some(k) => format!("{k} {v}"),
                    None => v,
                };
                return EquipmentMatch { equipment, rule_id: "equip.bus", suppressed: false };
            }
        }
        if let Some(c) = R_CN_MU.captures(&n_kv) {
            // 中文数字母线的负前瞻等价排除：取整个匹配（含「母/母线」）
            // 之后的字符判断。不能按字节偏移切片——中文是多字节字符。
            let after = &n_kv[c.get(0).unwrap().end()..];
            let bad = after.starts_with('联')
                || after.starts_with('差')
                || after.starts_with('兼')
                || after.starts_with('分')
                || after.starts_with('旁');
            if !bad {
                // 有电压等级则「<kV> <母线名>」（与其他母线分支一致）
                let base = format!("{}母线", &c[1]);
                return EquipmentMatch {
                    equipment: with_kv(base),
                    rule_id: "equip.bus",
                    suppressed: false,
                };
            }
        }
        // 母线后缀编号：「母线1」「母线A1」「母线#1B」「母线Ⅰ/母线Ⅱ」均保留
        // 原文（母线Ⅱ 不转 #2母线；「母线1A相…」的 A 为相别标记则剥离）
        static R_BUS_TAIL: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(母线)\\s*_?\\s*(#?\\s*[0-9ⅠⅡⅢⅣⅤ]{1,3}\\s*[A-Za-z]?|[A-Z]\\s*[0-9]{1,3}|[0-9]{1,3}|[ⅠⅡⅢⅣⅤ]{1,4})").unwrap()
        });
        if let Some(c) = R_BUS_TAIL.captures(&n_kv) {
            let whole_end = c.get(0).unwrap().end();
            let mut suf: String = c[2].chars().filter(|ch| !ch.is_whitespace()).collect();
            if suf.ends_with(|ch: char| ch.is_ascii_alphabetic())
                && !suf.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '#')
                && n_kv[whole_end..].starts_with('相')
            {
                suf.pop();
            }
            return EquipmentMatch {
                equipment: with_kv(format!("母线{suf}")),
                rule_id: "equip.bus",
                suppressed: false,
            };
        }
        // 「#1母PT合并单元…」「1母A相电压」「ⅠA母电压」：编号+母（无「线」）
        static R_BUS_MU_PT: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(#?\\s*[0-9ⅠⅡⅢⅣⅤ]{1,3}[A-Za-z]?)\\s*号?\\s*母\\s*(?:[A-Za-z]\\s*相\\s*)?(?:PT|pt|合并|保护电压|电压)").unwrap()
        });
        if let Some(c) = R_BUS_MU_PT.captures(&n_kv) {
            let mut v: String = c[1].chars().filter(|ch| !ch.is_whitespace()).collect();
            for (r, a) in
                [("#Ⅰ", "#1"), ("#Ⅱ", "#2"), ("#Ⅲ", "#3"), ("#Ⅳ", "#4"), ("#Ⅴ", "#5")]
            {
                v = v.replace(r, a);
            }
            return EquipmentMatch {
                equipment: with_kv(format!("{v}母")),
                rule_id: "equip.bus",
                suppressed: false,
            };
        }
        // 「Ⅰ段母线电压」→ 保留段别全名（220kVI段母线电压 → 220kVⅠ段母线电压）
        static R_BUS_DUAN: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(?:[0-9ⅠⅡⅢⅣⅤ]{1,3}|[A-Za-z])\\s*段\\s*母线(?:电压|电流)?").unwrap()
        });
        if let Some(c) = R_BUS_DUAN.captures(&n_kv) {
            let v: String = c[0].chars().filter(|ch| !ch.is_whitespace()).collect();
            return EquipmentMatch {
                equipment: with_kv(v),
                rule_id: "equip.bus",
                suppressed: false,
            };
        }
        // 裸字母母（V母电压 → V母线）
        static R_BUS_LETTER: Lazy<Regex> =
            Lazy::new(|| Regex::new("^([A-Z]{1,2})母(?:线)?").unwrap());
        if let Some(c) = R_BUS_LETTER.captures(n_kv.trim()) {
            let rest = &n_kv.trim()[c.get(0).unwrap().len()..];
            let is_bus_ctx = rest.is_empty()
                || rest.contains("电压")
                || rest.contains("电流")
                || rest
                    .chars()
                    .next()
                    .is_some_and(|ch| ch.is_ascii_digit());
            if is_bus_ctx {
                return EquipmentMatch {
                    equipment: format!("{}母线", &c[1]),
                    rule_id: "equip.bus",
                    suppressed: false,
                };
            }
        }
        // 电压量纲专属通道（110kV电压 3U0）→ 归属该电压等级母线
        static R_VOLT_ONLY: Lazy<Regex> =
            Lazy::new(|| Regex::new("^\\s*电压\\s*[0-9A-Za-zⅠⅡⅢⅣⅤ]*\\s*$").unwrap());
        if !kv_tok.is_empty() && R_VOLT_ONLY.is_match(n_kv.trim()) {
            return EquipmentMatch {
                equipment: with_kv("母线".to_string()),
                rule_id: "equip.bus",
                suppressed: false,
            };
        }
    }

    // ---- 母联 / 分段 ----
    {
        // 母联：编号可前可后（分隔可为空格或下划线）；无编号时须有量词上下文
        // （220kV母联A相电流 → 220kV母联；200母联A相电流 → 200母联；
        //   220kV母联_2245开关 → 220kV母联2245）
        static R_BAY1: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:[0-9]{1,4}\\s*_?\\s*)?母联\\s*(?:[ⅠⅡⅢ]{0,3}\\s*_?\\s*[0-9]{1,4}\\s*)?[A-Za-z]?)").unwrap()
        });
        static R_BAY_CTX: Lazy<Regex> = Lazy::new(|| {
            Regex::new("^[_相]?\\s*(?:电流|电压|保护|开关|断路器|控制|失灵|启动|充电|位置|跳位)").unwrap()
        });
        static HAS_DIGIT: Lazy<Regex> = Lazy::new(|| Regex::new("[0-9]").unwrap());
        if let Some(c) = R_BAY1.captures(&n_kv) {
            let whole = c.get(1).unwrap();
            let after = &n_kv[whole.end()..];
            if HAS_DIGIT.is_match(whole.as_str()) || R_BAY_CTX.is_match(after) {
                let mut v: String = whole
                    .as_str()
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '_')
                    .collect();
                // 尾随单字母后继是「相」时为相别（母联A相电流 → 母联）；
                // 编号后缀（母联21F）不受影响；「开关/断路器」后缀不进设备名
                if v.ends_with(|c: char| c.is_ascii_alphabetic())
                    && after.starts_with('相')
                {
                    v.pop();
                }
                for w in ["开关", "断路器"] {
                    if v.ends_with(w) {
                        v = v[..v.len() - w.len()].to_string();
                    }
                }
                let kv = R_KV
                    .captures(n)
                    .map(|c| format!("{}kV", c.get(1).unwrap().as_str()))
                    .unwrap_or_default();
                return EquipmentMatch {
                    equipment: format!("{kv}{v}"),
                    rule_id: "equip.bay",
                    suppressed: false,
                };
            }
        }
        // 分段：「I母分段电流A相」→「分段」（剥离「Ⅰ母」位置前缀，保留编号）
        static R_BAY2: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(?:(?:[0-9ⅠⅡⅢⅣⅤ]{1,4})?\\s*母\\s*)?(分段(?:\\s*[0-9]{1,4}\\s*[A-Za-z]?)?)").unwrap()
        });
        if let Some(c) = R_BAY2.captures(&n_kv) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            return EquipmentMatch { equipment: v, rule_id: "equip.bay", suppressed: false };
        }
    }

    // ---- 具名线路（排除录波标题名）----
    {
        static R_NO_TITLE: Lazy<Regex> =
            Lazy::new(|| Regex::new("通道录波|录波通道|通道配置|录波配置").unwrap());
        if R_NO_TITLE.is_match(&n_kv) {
            return none();
        }
        static R_LINE1: Lazy<Regex> = Lazy::new(|| {
            // 线路名可含字母/数字/罗马（某某T线、某甲V线、某乙2213Ⅰ线）；
            // 负前瞻 (?![路]) 在 regex crate 不可用：捕获后由调用处判断后继
            Regex::new("([一-龥][一-龥A-Za-z0-9ⅠⅡⅢⅣⅤ]{1,9}?[ⅠⅡⅢⅣⅤ]{0,2}线)").unwrap()
        });
        static R_LINE2: Lazy<Regex> = Lazy::new(|| Regex::new("([一-龥]{2,6}\\s*线路)").unwrap());
        if let Some(c) = R_LINE1.captures(&n_kv) {
            let whole = c.get(1).unwrap();
            // 原负前瞻 (?![路])：匹配结尾后跟「路」（即「XX线路」）→ 交 R_LINE2
            if !n_kv[whole.end()..].starts_with('路') {
                let v: String = whole.as_str().chars().filter(|c| !c.is_whitespace()).collect();
                // 母线/母联/分段/旁路属母线与母联分支：
                // 「Ⅰ段母线」被吞成「段母线」、「母联」被吞成「母联线」均由此排除
                if !["母线", "母联", "分段", "旁路"].iter().any(|w| v.contains(w)) {
                    return EquipmentMatch {
                        equipment: with_kv(v),
                        rule_id: "equip.line_named",
                        suppressed: false,
                    };
                }
            }
        }
        if let Some(c) = R_LINE2.captures(&n_kv) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            if !["母线", "母联", "分段", "旁路"].iter().any(|w| v.contains(w)) {
                return EquipmentMatch { equipment: with_kv(v), rule_id: "equip.line_named", suppressed: false };
            }
        }
        // 出线 / 引线 / 进线 / 联络线 / 备用线（可带编号，如 出线5）
        static R_LINE3: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:出线|引线|进线|联络线|备用线|备用[ABC]线|待用[ⅠⅡⅢ]{1,2}线)(?:[0-9]{1,3}|[一二三四五六七八九十])?)").unwrap()
        });
        if let Some(c) = R_LINE3.captures(&n_kv) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            return EquipmentMatch { equipment: with_kv(v), rule_id: "equip.line_named", suppressed: false };
        }
        // 「线路名_编号开关_」形态：线路在前（220kV某甲线I_218开关_Ia → 220kV某甲线），
        // 不得识别为开关编号；线路名后缀罗马数字按写法剥离（某甲线I/某甲线II → 某甲线）。
        // 母联/分段/旁路/母线归各自分支（母联_2245开关 不按线路提取）
        static R_LINE_US: Lazy<Regex> = Lazy::new(|| {
            Regex::new("([一-龥]{2,6})[ⅠⅡⅢⅣⅤ]{0,2}_[0-9]{1,4}(?:开关|断路器)").unwrap()
        });
        if let Some(c) = R_LINE_US.captures(&n_kv) {
            let core = &c[1];
            let is_bay_word = ["母联", "分段", "旁路"].iter().any(|w| core.contains(w))
                || core.contains("母线");
            if !is_bay_word {
                return EquipmentMatch {
                    equipment: with_kv(format!("{core}线")),
                    rule_id: "equip.line_named",
                    suppressed: false,
                };
            }
        }
        // 「某某Ⅰ回」回路名（220kV某乙线Ⅰ回 Ia → 220kV某乙线Ⅰ回）
        static R_LINE_HUI: Lazy<Regex> =
            Lazy::new(|| Regex::new("([一-龥]{1,6}[ⅠⅡⅢⅣⅤ0-9]{0,3}回)").unwrap());
        if let Some(c) = R_LINE_HUI.captures(&n_kv) {
            let whole = c.get(1).unwrap();
            // 捕获组含「回」：组后即「回」的后继字符；不接中文（排除「回收」等词）
            let after = &n_kv[whole.end()..];
            let ok = after
                .chars()
                .next()
                .map_or(true, |ch| !('\u{4e00}'..='\u{9fa5}').contains(&ch));
            if ok {
                let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
                return EquipmentMatch {
                    equipment: with_kv(v),
                    rule_id: "equip.line_named",
                    suppressed: false,
                };
            }
        }
        // 「线路电压」通用线路电压通道（220kV线路电压 Ua → 220kV线路电压）
        if n_kv.contains("线路电压") {
            return EquipmentMatch {
                equipment: with_kv("线路电压".to_string()),
                rule_id: "equip.line_named",
                suppressed: false,
            };
        }

        // ---- 母联/旁路/分段关键词兜底（220kV母联 → 220kV母联）----
        // 名称含关键词即命中（kV 前缀已在 n_kv 中）
        // 「母旁」= 母联旁路型间隔，与母联同属母线联络支路
        for w in ["母兼旁", "母旁", "母联", "旁路", "分段"] {
            if n_kv.contains(w) {
                let kv = R_KV
                    .captures(n)
                    .map(|c| format!("{}kV", c.get(1).unwrap().as_str()))
                    .unwrap_or_default();
                return EquipmentMatch {
                    equipment: format!("{kv}{w}"),
                    rule_id: "equip.bay",
                    suppressed: false,
                };
            }
        }
    }

    // ---- 电抗器 / 电容器 / 配电 / SVG / 断路器前置编号等设备 ----
    {
        // 220kV #1电抗器_Ia → 220kV #1电抗器
        static R_REACTOR: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:#?\\s*[0-9ⅠⅡⅢⅣⅤ]{1,3}\\s*[#号]?\\s*)?(?:并联|高压|低压|串联|集合式)?电抗器(?:组)?)").unwrap()
        });
        // 10kV电容补偿Ia → 10kV电容补偿
        static R_CAP: Lazy<Regex> = Lazy::new(|| {
            Regex::new("((?:#?\\s*[0-9ⅠⅡⅢⅣⅤ]{1,3}\\s*[#号]?\\s*)?(?:并联|串联|集合式)?(?:电容补偿|补偿电容|电容器(?:组)?))").unwrap()
        });
        // 10kV中压实验公用配电Ia → 10kV中压实验公用配电
        static R_PEIDIAN: Lazy<Regex> =
            Lazy::new(|| Regex::new("([一-龥]{2,8}配电(?:柜|室|箱)?)").unwrap());
        // 35kV#3SVG_Ia → 35kV#3SVG
        static R_SVG: Lazy<Regex> =
            Lazy::new(|| Regex::new("((?:#?\\s*[0-9ⅠⅡⅢⅣⅤ]{1,3}\\s*)?(?:SVG|SVC))").unwrap());
        // 500kV断路器5011_Ia → 500kV断路器5011（断路器在编号前）
        static R_BRK_PRE: Lazy<Regex> =
            Lazy::new(|| Regex::new("((?:断路器|开关)\\s*[0-9]{1,4})").unwrap());
        for re in [&R_REACTOR, &R_CAP, &R_PEIDIAN, &R_SVG, &R_BRK_PRE] {
            if let Some(c) = re.captures(&n_kv) {
                let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
                return EquipmentMatch {
                    equipment: with_kv(v),
                    rule_id: "equip.device",
                    suppressed: false,
                };
            }
        }
    }

    // ---- 开关 / 断路器（含编号）----
    {
        static R_BRK: Lazy<Regex> =
            Lazy::new(|| Regex::new("(#?[0-9]{2,4}\\s*(?:开关|断路器))").unwrap());
        if let Some(c) = R_BRK.captures(&n_kv) {
            let v: String = c[1].trim().to_string();
            return EquipmentMatch { equipment: v, rule_id: "equip.breaker", suppressed: false };
        }
        // 编号+量（225电流 Ia → 225开关；50333_保护… → 50333开关；
        // 500kV 5071_Ia → 5071开关）
        static R_BRK_QTY: Lazy<Regex> = Lazy::new(|| {
            Regex::new("^\\s*#?\\s*([0-9]{2,5})\\s*_?\\s*(?:电流|电压|有功|无功|功率|保护|[3ⅠⅡⅢ0-9]?[IUV][A-Za-z0-9]{0,3})").unwrap()
        });
        if let Some(c) = R_BRK_QTY.captures(&n_kv) {
            return EquipmentMatch {
                equipment: format!("{}开关", &c[1]),
                rule_id: "equip.breaker",
                suppressed: false,
            };
        }
    }

    // ---- 母线端口位号（A630I电压4 → A630I母线）----
    {
        static R_PORT: Lazy<Regex> = Lazy::new(|| {
            Regex::new("(?i)^\\s*([ABCLabc]\\s*[0-9]{2,4}\\s*[ⅠⅡⅢⅣⅤ]?)\\s*(?:电压|电流)").unwrap()
        });
        if let Some(c) = R_PORT.captures(&n_kv) {
            let v: String = c[1].chars().filter(|c| !c.is_whitespace()).collect();
            let kv = R_KV
                .captures(n)
                .map(|c| format!("{}kV ", c.get(1).unwrap().as_str()))
                .unwrap_or_default();
            return EquipmentMatch {
                equipment: format!("{kv}{v}母线"),
                rule_id: "equip.bus_port",
                suppressed: false,
            };
        }
    }

    none()
}


/// 兼容别名：历史名称，等价 [`extract_equipment`]。
pub fn analog_extract_equipment(normalized: &str) -> EquipmentMatch {
    extract_equipment(normalized)
}

/// 兼容别名：历史名称，等价 [`is_protection_channel`]。
pub fn analog_is_protection_channel(normalized: &str) -> bool {
    is_protection_channel(normalized)
}
