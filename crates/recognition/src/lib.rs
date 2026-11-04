//! CFG -> DMF 识别规则、TOML 持久化与基础设备归组。

use std::collections::BTreeMap;
use std::path::Path;

use comtrade_io::{
    is_iec61850_reference, AccBran, AcvChn, Bus, Config, DmfAnalogChannel, DmfFile,
    DmfStatusChannel, Line, Transformer, TransformerWinding,
};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub mod standard_entries;
pub use standard_entries::{StandardSignal, STANDARD_SIGNALS};
pub mod analog_rules;
pub use analog_rules::{analog_is_simplified_file, analog_match_spare_rule, analog_normalize, analog_simple_group_name};
pub use analog_rules::{analog_extract_equipment, analog_is_protection_channel, AnalogEquipment};
pub mod equipment;
pub mod minimal;
pub mod pipeline;
pub use equipment::{analog_protection_equipment, extract_equipment, is_protection_channel, EquipmentMatch};
pub use minimal::{generate_minimal_dmf, is_ac_channel_type};

pub const RULE_FORMAT_VERSION: u32 = 2;

/// 按模式缓存编译好的正则。批量提取时同一模式会在海量通道名上反复使用，
/// 避免每次调用重新编译（行为与直接 `Regex::new` 完全一致）。
fn cached_regex(pattern: &str) -> Option<std::sync::Arc<Regex>> {
    static CACHE: once_cell::sync::Lazy<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<Regex>>>,
    > = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = cache.get(pattern) {
        return Some(r.clone());
    }
    let r = std::sync::Arc::new(Regex::new(pattern).ok()?);
    cache.insert(pattern.to_string(), r.clone());
    Some(r)
}

/// 规则加载结果。配置缺失或无法识别时 `rules` 为内置默认规则。
#[derive(Debug, Clone)]
pub struct RuleLoadResult {
    pub rules: RecognitionRules,
    pub used_default: bool,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecognitionRules {
    pub format_version: u32,
    pub basic: BasicRules,
    pub normalization: NormalizationRules,
    pub analog: AnalogRules,
    pub equipment_rules: Vec<EquipmentRule>,
    pub status_rules: Vec<StatusRule>,
    pub reserve_rules: Vec<ReserveRule>,
    /// 模拟量备用通道判定。与开关量规则分开，避免不同命名习惯相互误判。
    pub analog_reserve_rules: AnalogReserveRules,
    /// 开关量备用通道判定。
    pub status_reserve_rules: StatusReserveRules,
    /// 开关量备用通道两阶段判定（normalize + classify 流水线）。
    pub spare_rules: SpareClassifyRules,
    /// 人工配置的通道号 → 被监视元件映射（优先于一切名称规则）。
    /// 注意：映射是站点/文件特定的，请配合录波文件名等外部条件管理适用范围。
    pub manual_status_bindings: Vec<ManualStatusBinding>,
    pub thresholds: ThresholdRules,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BasicRules {
    pub case_sensitive: bool,
    pub normalize_full_width: bool,
    pub default_frequency_hz: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NormalizationRules {
    pub remove_literals: Vec<String>,
    pub remove_patterns: Vec<String>,
    pub roman_number_normalization: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AnalogRules {
    pub voltage_unit_keywords: Vec<String>,
    pub current_unit_keywords: Vec<String>,
    pub dc_keywords: Vec<String>,
    pub phase_a_keywords: Vec<String>,
    pub phase_b_keywords: Vec<String>,
    pub phase_c_keywords: Vec<String>,
    pub phase_n_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EquipmentRule {
    pub name: String,
    pub enabled: bool,
    /// bus / line / transformer。断路器模拟量使用 line。
    pub kind: String,
    pub contains: Vec<String>,
    pub patterns: Vec<String>,
    pub exclude_patterns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusRule {
    pub name: String,
    pub enabled: bool,
    pub channel_type: String,
    pub flag: String,
    pub phase: String,
    pub contains: Vec<String>,
    pub patterns: Vec<String>,
    pub exclude_patterns: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ReserveRule {
    pub name: String,
    pub enabled: bool,
    pub contains: Vec<String>,
    pub patterns: Vec<String>,
}

/// 模拟量备用通道规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AnalogReserveRules {
    pub enabled: bool,
    /// 一次、二次系数均为 1 时视为备用（允许浮点误差）。
    pub ratio_is_one: bool,
    pub empty_name: bool,
    /// 完全匹配的名称（忽略大小写及首尾空白）。
    pub exact_names: Vec<String>,
    /// 名称同时包含空白和数字时视为备用。
    pub space_and_digit: bool,
}

/// 开关量备用通道规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusReserveRules {
    pub enabled: bool,
    pub exact_names: Vec<String>,
    pub space_and_digit: bool,
}

/// 开关量备用通道两阶段判定规则（`classify` 阶段）。
///
/// 判定实现见 [`crate::match_spare_rule`]（4 条内置规则，命中即短路）；
/// 此处仅暴露可配置项：词表与备用值。默认词表覆盖
/// 母联/母差/母差保护/分段/旁路/备用/开关/压板/保护/录波/线路/电抗器/
/// 电容器/站用变。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SpareClassifyRules {
    pub enabled: bool,
    /// 「设备类词 + 纯数字」规则的词表（可按项目增删，不必改代码）
    pub device_words: Vec<String>,
    /// 命中备用后写入的被监视元件值
    pub spare_value: String,
}

impl Default for SpareClassifyRules {
    fn default() -> Self {
        Self {
            enabled: true,
            device_words: vec![
                "母联".into(),
                "母差".into(),
                "母差保护".into(),
                "分段".into(),
                "旁路".into(),
                "备用".into(),
                "开关".into(),
                "压板".into(),
                "保护".into(),
                "录波".into(),
                "线路".into(),
                "电抗器".into(),
                "电容器".into(),
                "站用变".into(),
            ],
            spare_value: "备用间隔".into(),
        }
    }
}

/// 人工配置的「通道号 → 被监视元件」显式映射。
///
/// 用途：纯占位名称（`开关量42` 等）不含设备语义，名称规则无法覆盖，
/// 只能由人工依据站内通道表配置。映射在识别时**优先于一切名称规则**，
/// 命中的通道被监视元件直接取配置值，不参与备用判定与设备归组。
///
/// 注意：映射是站点/文件特定的，请配合录波文件名等外部条件管理适用范围
/// （如仅在打开特定录波时加载含该映射的规则文件）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct ManualStatusBinding {
    /// 映射到的被监视元件（如 `220Kv母线` / `#1主变`）
    pub equipment: String,
    /// CFG 开关量通道号（1 基，精确列表）
    pub channels: Vec<usize>,
}

impl Default for ManualStatusBinding {
    fn default() -> Self {
        Self {
            equipment: String::new(),
            channels: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ThresholdRules {
    pub breaker_number_digits_min: usize,
    pub breaker_number_digits_max: usize,
    pub bus_number_digits: usize,
    pub voltage_levels_kv: Vec<f64>,
}

impl Default for RecognitionRules {
    fn default() -> Self {
        Self {
            format_version: RULE_FORMAT_VERSION,
            basic: BasicRules::default(),
            normalization: NormalizationRules::default(),
            analog: AnalogRules::default(),
            // 顺序即优先级，主变必须在线路和母线之前。
            equipment_rules: vec![
                EquipmentRule::new("主变", "transformer", &["主变", "联变", "变压器"]),
                EquipmentRule::new("母线", "bus", &["母线", "母", "母设"]),
                EquipmentRule::new(
                    "线路及断路器模拟量",
                    "line",
                    &["线路", "线", "回", "路", "断路器", "开关"],
                ),
            ],
            status_rules: default_status_rules(),
            reserve_rules: vec![
                ReserveRule {
                    name: "备用通道".into(),
                    enabled: true,
                    contains: vec![
                        "备用".into(),
                        "备用通道".into(),
                        "备用量".into(),
                        "reserve".into(),
                    ],
                    patterns: vec![],
                },
                // 通用占位名：录波器对**未接线通道**常以「母线N/线路N + 相别」
                // 占位命名（无厂站/电压等级前缀），实测其采样值恒为噪声级
                // （如 1858_11125：母线3_Ua 峰值 0.2、过零千次以上），属未使用
                // 通道——判为备用后不纳入设备、默认不显示。真实设备名通常带
                // 厂站或电压等级前缀（如「500kV某某线」），不受本规则影响；
                // 该规则可在识别规则文件中单独关闭。
                //
                // 「电流组N/电压组N + 相别」是同一性质的占位：录波器把未接入
                // 设备模型的备用接线按组号命名（如 2_comtrade 的电流组1~27、
                // 电压组1~12，真实设备通道另用全名），同样判为备用。
                ReserveRule {
                    name: "通用占位名".into(),
                    enabled: true,
                    contains: vec![],
                    patterns: vec![r"^(?:母线|线路|电流组|电压组)\d+(?:[\s_\-]|相|$)".into()],
                },
            ],
            analog_reserve_rules: AnalogReserveRules::default(),
            status_reserve_rules: StatusReserveRules::default(),
            spare_rules: SpareClassifyRules::default(),
            manual_status_bindings: Vec::new(),
            thresholds: ThresholdRules::default(),
        }
    }
}

impl Default for BasicRules {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            normalize_full_width: true,
            default_frequency_hz: 50.0,
        }
    }
}

impl Default for NormalizationRules {
    fn default() -> Self {
        Self {
            remove_literals: vec![
                "电压".into(),
                "电流".into(),
                "采样值".into(),
                "A相".into(),
                "B相".into(),
                "C相".into(),
                "N相".into(),
                "零序".into(),
                "Ua".into(),
                "Ub".into(),
                "Uc".into(),
                "Un".into(),
                "Ia".into(),
                "Ib".into(),
                "Ic".into(),
                "In".into(),
                "3U0".into(),
                "3I0".into(),
            ],
            remove_patterns: vec![r"^\w+[-_]+".into(), r"[-_\s]+".into()],
            roman_number_normalization: true,
        }
    }
}

impl Default for AnalogRules {
    fn default() -> Self {
        Self {
            voltage_unit_keywords: vec!["V".into(), "kV".into()],
            current_unit_keywords: vec!["A".into(), "kA".into()],
            dc_keywords: vec!["直流".into(), "DC".into()],
            phase_a_keywords: vec!["A相".into(), "Ua".into(), "Ia".into(), "_A".into()],
            phase_b_keywords: vec!["B相".into(), "Ub".into(), "Ib".into(), "_B".into()],
            phase_c_keywords: vec!["C相".into(), "Uc".into(), "Ic".into(), "_C".into()],
            phase_n_keywords: vec![
                "N相".into(),
                "Un".into(),
                "In".into(),
                "零序".into(),
                "3U0".into(),
                "3I0".into(),
            ],
        }
    }
}

impl EquipmentRule {
    fn new(name: &str, kind: &str, contains: &[&str]) -> Self {
        Self {
            name: name.into(),
            enabled: true,
            kind: kind.into(),
            contains: contains.iter().map(|s| (*s).into()).collect(),
            patterns: vec![],
            exclude_patterns: vec![],
        }
    }
}

impl Default for EquipmentRule {
    fn default() -> Self {
        Self::new("新设备规则", "line", &[])
    }
}

impl Default for StatusRule {
    fn default() -> Self {
        Self {
            name: "新开关量规则".into(),
            enabled: true,
            channel_type: "Other".into(),
            flag: "general".into(),
            phase: String::new(),
            contains: vec![],
            patterns: vec![],
            exclude_patterns: vec![],
        }
    }
}

impl Default for ReserveRule {
    fn default() -> Self {
        Self {
            name: "新备用规则".into(),
            enabled: true,
            contains: vec![],
            patterns: vec![],
        }
    }
}

impl Default for AnalogReserveRules {
    fn default() -> Self {
        Self {
            enabled: true,
            ratio_is_one: true,
            empty_name: true,
            exact_names: vec![
                "备用".into(),
                "备用通道".into(),
                "模拟量".into(),
                "电压".into(),
                "电流".into(),
                "电压ua".into(),
                "电压ub".into(),
                "电压uc".into(),
                "电流ia".into(),
                "电流ib".into(),
                "电流ic".into(),
                "ua".into(),
                "ub".into(),
                "uc".into(),
                "ia".into(),
                "ib".into(),
                "ic".into(),
            ],
            space_and_digit: true,
        }
    }
}

impl Default for StatusReserveRules {
    fn default() -> Self {
        Self {
            enabled: true,
            exact_names: vec![
                "备用".into(),
                "备用通道".into(),
                "开关量".into(),
                "开关".into(),
            ],
            space_and_digit: true,
        }
    }
}

impl Default for ThresholdRules {
    fn default() -> Self {
        Self {
            breaker_number_digits_min: 3,
            breaker_number_digits_max: 4,
            bus_number_digits: 1,
            voltage_levels_kv: vec![500.0, 220.0, 110.0, 35.0, 13.8, 10.0],
        }
    }
}

fn status(name: &str, channel_type: &str, flag: &str, phase: &str, words: &[&str]) -> StatusRule {
    StatusRule {
        name: name.into(),
        enabled: true,
        channel_type: channel_type.into(),
        flag: flag.into(),
        phase: phase.into(),
        contains: words.iter().map(|s| (*s).into()).collect(),
        patterns: vec![],
        exclude_patterns: vec![],
    }
}

fn default_status_rules() -> Vec<StatusRule> {
    vec![
        status(
            "A相合位",
            "Breaker",
            "HWJPhsA",
            "A",
            &["A相合位", "A相合闸", "HWJA"],
        ),
        status(
            "B相合位",
            "Breaker",
            "HWJPhsB",
            "B",
            &["B相合位", "B相合闸", "HWJB"],
        ),
        status(
            "C相合位",
            "Breaker",
            "HWJPhsC",
            "C",
            &["C相合位", "C相合闸", "HWJC"],
        ),
        status(
            "A相跳位",
            "Breaker",
            "TWJPhsA",
            "A",
            &["A相跳位", "A相分位", "A相分闸", "TWJA"],
        ),
        status(
            "B相跳位",
            "Breaker",
            "TWJPhsB",
            "B",
            &["B相跳位", "B相分位", "B相分闸", "TWJB"],
        ),
        status(
            "C相跳位",
            "Breaker",
            "TWJPhsC",
            "C",
            &["C相跳位", "C相分位", "C相分闸", "TWJC"],
        ),
        status(
            "A相跳闸",
            "Relay",
            "TrPhsA",
            "A",
            &["跳A", "A跳", "A相跳闸", "跳闸A相"],
        ),
        status(
            "B相跳闸",
            "Relay",
            "TrPhsB",
            "B",
            &["跳B", "B跳", "B相跳闸", "跳闸B相"],
        ),
        status(
            "C相跳闸",
            "Relay",
            "TrPhsC",
            "C",
            &["跳C", "C跳", "C相跳闸", "跳闸C相"],
        ),
        status("重合闸", "Relay", "RecOpCls", "", &["重合"]),
        status("永跳", "Relay", "BlkRec", "", &["永跳", "闭锁重合"]),
        status(
            "三相跳闸",
            "Relay",
            "OpTP",
            "",
            &["三相跳闸", "三跳", "跳三相", "差动跳闸"],
        ),
        status(
            "保护动作",
            "Relay",
            "Tr",
            "",
            &["保护动作", "保护跳闸", "失灵", "重瓦斯", "过激磁", "动作"],
        ),
        status("合位", "Breaker", "HWJ", "", &["合位", "合闸"]),
        status("跳位", "Breaker", "TWJ", "", &["跳位", "分位", "分闸"]),
        status("保护发信", "Relay", "ProtTx", "", &["发信"]),
        status("保护收信", "Relay", "ProtRv", "", &["收信"]),
        status("VT断线", "Warning", "WarnVt", "", &["VT断线", "PT断线"]),
        status("CT断线", "Warning", "WarnCt", "", &["CT断线"]),
        status(
            "通信告警",
            "Warning",
            "WarnComm",
            "",
            &["通道告警", "通信告警"],
        ),
        status("一般告警", "Warning", "WarnGeneral", "", &["告警", "异常"]),
    ]
}

pub fn validate(rules: &RecognitionRules) -> Result<(), String> {
    if rules.format_version > RULE_FORMAT_VERSION {
        return Err(format!(
            "规则格式版本 {} 高于软件支持版本 {}",
            rules.format_version, RULE_FORMAT_VERSION
        ));
    }
    if !rules.basic.default_frequency_hz.is_finite() || rules.basic.default_frequency_hz <= 0.0 {
        return Err("默认频率必须大于 0".into());
    }
    for pattern in rules
        .normalization
        .remove_patterns
        .iter()
        .chain(
            rules
                .equipment_rules
                .iter()
                .flat_map(|r| r.patterns.iter().chain(r.exclude_patterns.iter())),
        )
        .chain(
            rules
                .status_rules
                .iter()
                .flat_map(|r| r.patterns.iter().chain(r.exclude_patterns.iter())),
        )
        .chain(rules.reserve_rules.iter().flat_map(|r| r.patterns.iter()))
    {
        Regex::new(pattern).map_err(|e| format!("正则表达式无效 `{pattern}`: {e}"))?;
    }
    Ok(())
}

/// 严格加载规则。用于人工导入和编辑校验，错误会直接返回。
pub fn load_strict(path: &Path) -> Result<RecognitionRules, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取规则失败: {e}"))?;
    let mut rules: RecognitionRules =
        toml::from_str(&text).map_err(|e| format!("解析 TOML 失败: {e}"))?;
    rules = upgrade_rules(rules)?;
    validate(&rules)?;
    Ok(rules)
}

/// 加载规则；配置文件不存在、无法读取、格式错误或版本不支持时使用内置默认规则。
pub fn load_with_status(path: &Path) -> RuleLoadResult {
    if !path.exists() {
        return RuleLoadResult {
            rules: RecognitionRules::default(),
            used_default: true,
            warning: Some("未找到识别规则配置文件，已使用内置默认规则".into()),
        };
    }
    match load_strict(path) {
        Ok(rules) => RuleLoadResult {
            rules,
            used_default: false,
            warning: None,
        },
        Err(message) => RuleLoadResult {
            rules: RecognitionRules::default(),
            used_default: true,
            warning: Some(format!(
                "识别规则配置无法使用，已回退内置默认规则：{message}"
            )),
        },
    }
}

/// 兼容入口：始终返回可用规则，无法识别配置时回退默认规则。
pub fn load(path: &Path) -> Result<RecognitionRules, String> {
    Ok(load_with_status(path).rules)
}

/// 将旧版规则升级到当前内存格式。升级只补充/重命名字段，不覆盖用户已有配置；
/// 新版本发布时在此处追加明确的版本分支，并可由界面另存为新格式。
pub fn upgrade_rules(mut rules: RecognitionRules) -> Result<RecognitionRules, String> {
    if rules.format_version > RULE_FORMAT_VERSION {
        return Err(format!(
            "规则格式版本 {} 高于软件支持版本 {}",
            rules.format_version, RULE_FORMAT_VERSION
        ));
    }
    if rules.format_version < RULE_FORMAT_VERSION {
        // v2 将模拟量和开关量备用判定拆分。反序列化阶段已通过各字段的
        // Default 补齐新结构，此处只提升内存格式版本，不覆盖旧版自定义规则。
        rules.format_version = RULE_FORMAT_VERSION;
    }
    Ok(rules)
}

pub fn save(path: &Path, rules: &RecognitionRules) -> Result<(), String> {
    validate(rules)?;
    let text = toml::to_string_pretty(rules).map_err(|e| format!("序列化 TOML 失败: {e}"))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("写入规则临时文件失败: {e}"))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换规则文件失败: {e}")
    })
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecognitionReport {
    pub analog_count: usize,
    pub status_count: usize,
    pub bus_count: usize,
    pub line_count: usize,
    pub transformer_count: usize,
    pub other_count: usize,
    pub reserve_count: usize,
    #[serde(skip_serializing)]
    pub reserved_analog_indices: Vec<usize>,
    #[serde(skip_serializing)]
    pub reserved_status_indices: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DeviceKind {
    Bus,
    Line,
    Transformer,
}

#[derive(Debug, Clone, Default)]
struct Group {
    analogs: Vec<(usize, String, bool)>, // idx, phase, voltage
    statuses: Vec<usize>,
}

/// ASCII 罗马数字统一（`norm.roman`，两阶段流水线的阶段 1）。
///
/// 把作为**独立记号**出现的 ASCII 字母 `I / II / III / IV` 统一为 Unicode
/// 罗马数字 `Ⅰ Ⅱ Ⅲ Ⅳ`，用于线名（华杨I线→华杨Ⅰ线）、保护套号/屏号
/// （保护II→保护Ⅱ）、母线段号（I母线→Ⅰ母线）。
///
/// 实现为字符扫描而非正则：regex crate 不支持前后瞻守卫
/// `(?<![A-Za-z])…(?![A-Za-z])`。扫描逻辑按「ASCII 字母连续段」处理：
/// - 段恰好为 `I/II/III/IV` → 整段替换为对应罗马数字；
/// - 段以 `kV` 开头且余部为 `I/II/III/IV` → 替换余部（补丁：`220kVIII、IV母线`
///   的 `III` 因前置 `V` 被常规守卫拒绝，需 kV 特判）；
/// - 其余段（`SV`/`GOOSE`/`DL`/`kV`/`IVA` 等）原样保留；
/// - 字母 `V` 永不参与替换（`1000V侧`/`220V母联` 等电压单位写法，误替换会
///   损坏数据）。
pub fn roman_normalize(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 8);
    let is_ascii_letter = |c: char| c.is_ascii_alphabetic();
    let mut i = 0usize;
    while i < chars.len() {
        if is_ascii_letter(chars[i]) {
            let start = i;
            while i < chars.len() && is_ascii_letter(chars[i]) {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            match run.as_str() {
                "I" => out.push('Ⅰ'),
                "II" => out.push('Ⅱ'),
                "III" => out.push('Ⅲ'),
                "IV" => out.push('Ⅳ'),
                _ => {
                    if let Some(rest) = run.strip_prefix("kV") {
                        match rest {
                            "I" => {
                                out.push_str("kV");
                                out.push('Ⅰ');
                                continue;
                            }
                            "II" => {
                                out.push_str("kV");
                                out.push('Ⅱ');
                                continue;
                            }
                            "III" => {
                                out.push_str("kV");
                                out.push('Ⅲ');
                                continue;
                            }
                            "IV" => {
                                out.push_str("kV");
                                out.push('Ⅳ');
                                continue;
                            }
                            _ => out.push_str(&run),
                        }
                    } else {
                        out.push_str(&run);
                    }
                }
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// 开关量备用通道判定（`classify` 阶段）。输入应先经 [`roman_normalize`]
/// 规范化（`I线` 与 `Ⅰ线` 视作同一形态）。命中任一规则即短路返回规则 id，
/// 调用方把被监视元件统一置为 `rules.spare_rules.spare_value`（备用间隔）：
///
/// | id | 形态 | 示例 |
/// |---|---|---|
/// | `spare.empty_or_digit` | 空名称 / 纯数字 | `""`、`98`、`5011` |
/// | `spare.switch_channel_numbered` | `N#开关量通道` | `98#开关量通道(损坏)` |
/// | `spare.device_word_plus_number` | 设备类词+纯数字 | `母联5`、`母差保护25` |
/// | `spare.generic_switch_channel` | 通用开关量占位 | `开关量16`、`备用开关量1` |
///
/// 非备用名称（`1#主变`、`母差保护动作`、`母联1TWJ` 等含真实语义者）返回 `None`。
pub fn match_spare_rule(normalized_name: &str, rules: &RecognitionRules) -> Option<&'static str> {
    if !rules.spare_rules.enabled {
        return None;
    }
    let s = normalized_name.trim();
    // 1. 空名称 / 纯数字
    if s.is_empty() || s.chars().all(|c| c.is_ascii_digit()) {
        return Some("spare.empty_or_digit");
    }
    // 2. N#开关量通道
    if let Some(hp) = s.find('#') {
        let head = s[..hp].trim();
        let tail = s[hp + 1..].trim_start();
        if !head.is_empty()
            && head.chars().all(|c| c.is_ascii_digit())
            && tail.starts_with("开关量通道")
        {
            return Some("spare.switch_channel_numbered");
        }
    }
    // 3. 设备类词 + 纯数字（device_words 可配置，长词优先）
    let mut words: Vec<&String> = rules.spare_rules.device_words.iter().collect();
    words.sort_by_key(|w| std::cmp::Reverse(w.chars().count()));
    for w in words {
        let w = w.trim();
        if w.is_empty() {
            continue;
        }
        if let Some(rest) = s.strip_prefix(w) {
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return Some("spare.device_word_plus_number");
            }
        }
    }
    // 3.5 备用/待用/预留等关键词（具名备用间隔，如「220kV备用一线保护跳闸」
    // 「220kV待用2线开关A相跳位」）；备用词在设备之后者（Ⅳ段备用分支）保留
    for k in ["备用", "待用", "预留", "空闲", "未用"] {
        let Some(pos) = s.find(k) else { continue };
        let before = &s[..pos];
        let after = &s[pos + k.len()..];
        // 括号注记「（备用）/（待用）」：装置内该通道备用，仍判备用通道
        let in_paren = before.trim_end().ends_with('（') || before.trim_end().ends_with('(');
        if in_paren {
            return Some("spare.keyword");
        }
        // 设备的备用部件：备用词**紧邻**实体设备词之后（Ⅳ段备用分支），或后紧接
        // 部件词；其余（备用一线、待用2线、母线保护一_待用Ⅱ线）均为备用通道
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
        return Some("spare.keyword");
    }
    // 4. 通用开关量占位（可选「备用」前缀，数字可有可无）
    let stripped = s.strip_prefix("备用").unwrap_or(s).trim();
    for prefix in ["开关量通道", "开关量"] {
        if let Some(rest) = stripped.strip_prefix(prefix) {
            let rest = rest.trim();
            if rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit()) {
                return Some("spare.generic_switch_channel");
            }
        }
    }
    None
}

/// 归类入口：备用通道返回 `spare_rules.spare_value`（备用间隔），非备用
/// 返回 `None`（由调用方的后续识别逻辑接管）。先做罗马数字规范化再判定。
pub fn classify_spare(name: &str, rules: &RecognitionRules) -> Option<String> {
    let normalized = roman_normalize(name);
    match_spare_rule(&normalized, rules).map(|_| rules.spare_rules.spare_value.clone())
}

/// 按信息名称精确查询标准信号条目（忽略大小写与首尾空白，先做罗马数字
/// 规范化）。通道名与标准名**完全相等**时命中——与人工核查口径一致
/// （通道名包含标准名但另有设备/相别语义者不命中，如 `母联1TWJ` 不命中
/// `母联TWJa`）。
pub fn lookup_standard_signal(name: &str) -> Option<&'static StandardSignal> {
    let key = roman_normalize(name.trim());
    STANDARD_SIGNALS
        .iter()
        .find(|e| e.name.trim().eq_ignore_ascii_case(&key))
}

/// 标准信号条目中保护对象为**单一类别**时的查询（「、」分隔的多类别条目
/// 不参与），供设备归组投票使用。
pub fn standard_single_category(name: &str) -> Option<&'static str> {
    let e = lookup_standard_signal(name)?;
    if e.applies_to.contains('、') || e.applies_to.contains(',') {
        return None;
    }
    Some(e.applies_to)
}

fn canonical(input: &str, rules: &RecognitionRules) -> String {
    let mut out = if rules.basic.normalize_full_width {
        input
            .replace('Ａ', "A")
            .replace('Ｂ', "B")
            .replace('Ｃ', "C")
            .replace('＿', "_")
    } else {
        input.to_string()
    };
    if !rules.basic.case_sensitive {
        out = out.to_lowercase();
    }
    // ASCII 罗马数字统一（norm.roman）：I/II/III/IV → Ⅰ/Ⅱ/Ⅲ/Ⅳ（§识别规则重构）
    if rules.normalization.roman_number_normalization {
        out = roman_normalize(&out);
    }
    out
}

fn matches_rule(
    name: &str,
    contains: &[String],
    patterns: &[String],
    excludes: &[String],
    rules: &RecognitionRules,
) -> bool {
    let value = canonical(name, rules);
    if excludes
        .iter()
        .any(|p| cached_regex(p).is_some_and(|r| r.is_match(&value)))
    {
        return false;
    }
    contains
        .iter()
        .any(|word| value.contains(&canonical(word, rules)))
        || patterns
            .iter()
            .any(|p| cached_regex(p).is_some_and(|r| r.is_match(&value)))
}

/// 通用保留规则匹配（reserve_rules 词表/正则；供测试与规则诊断使用）。
pub fn is_reserve(name: &str, rules: &RecognitionRules) -> bool {
    rules
        .reserve_rules
        .iter()
        .any(|r| r.enabled && matches_rule(name, &r.contains, &r.patterns, &[], rules))
}

fn has_space_and_digit(name: &str) -> bool {
    let mut has_space = false;
    let mut has_digit = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            has_space = true;
        } else if ch.is_ascii_digit() {
            has_digit = true;
        } else {
            return false;
        }
    }
    has_space && has_digit
}

fn exact_name(name: &str, names: &[String], rules: &RecognitionRules) -> bool {
    let value = canonical(name.trim(), rules);
    names
        .iter()
        .any(|candidate| value == canonical(candidate.trim(), rules))
}

/// 按模拟量自身字段判断备用通道。规则是 OR 关系：变比为 1、空名称、
/// 约定名称或“空白+数字”任一命中即可；规则可由 TOML 覆盖。
pub fn is_reserved_analog(channel: &comtrade_io::AnalogChannel, rules: &RecognitionRules) -> bool {
    if !rules.analog_reserve_rules.enabled {
        return false;
    }
    let reserve = &rules.analog_reserve_rules;
    let ratio_one = channel.secondary.abs() > f64::EPSILON
        && (channel.primary / channel.secondary - 1.0).abs() <= 1e-9;
    (reserve.ratio_is_one && ratio_one)
        || (reserve.empty_name && channel.name.trim().is_empty())
        || exact_name(&channel.name, &reserve.exact_names, rules)
        || (reserve.space_and_digit && has_space_and_digit(&channel.name))
        || is_reserve(&channel.name, rules)
}

/// 按开关量名称判断备用通道。
pub fn is_reserved_status(channel: &comtrade_io::StatusChannel, rules: &RecognitionRules) -> bool {
    if !rules.status_reserve_rules.enabled {
        return false;
    }
    let reserve = &rules.status_reserve_rules;
    exact_name(&channel.name, &reserve.exact_names, rules)
        || (reserve.space_and_digit && has_space_and_digit(&channel.name))
        || is_reserve(&channel.name, rules)
}

/// 开关量动作标志启发式（无 DMF/扩展字段时的默认推断）。
///
/// 自 fault-analysis「M5 占位实现」收敛而来：按通道名关键词映射
/// TrPhsA/TrPhsB/TrPhsC/TWJ/HWJ/RecOpCls，兜底 `Tr`。
/// 有 DMF 模型时应以 DMF 的 flag 为权威，不要调用本函数。
///
/// # 中文保护/位置信号（2026-09 增强）
///
/// 装置录波的开关量通道多为中文命名（如「500kV某线_5011开关_保护一_A相跳闸」
/// 「保护跳C」「开关A相位置（分位）」），ASCII 词表无法覆盖。现按名称关键词
/// 提取相别与信号类型：
///
/// | 名称含 | flag | 相别提取 |
/// |---|---|---|
/// | 跳A / A相跳闸 / A跳 / A相出口 | `TrPhsA` | A |
/// | 跳B / B相跳闸 / B跳 / B相出口 | `TrPhsB` | B |
/// | 跳C / C相跳闸 / C跳 / C相出口 | `TrPhsC` | C |
/// | A相位置 / A相分位（TWJ） | `TWJA` | A |
/// | A相合位（HWJ） | `HWJA` | A |
/// | 重合 | `RecOpCls` | — |
///
/// 原有 ASCII 规则（PHSA/尾字符 A-C/TWJ/HWJ）保持不变，置于中文规则之后兜底。
pub fn infer_flag_heuristic(name: &str) -> String {
    let n = name.to_ascii_uppercase();
    // —— 中文保护跳闸/开关位置信号：名称关键词 + 相别提取 ——
    // 相别判定优先级：显式「跳A/A相」字样 → 通道名末字符 → 无相别。
    let phase = if n.contains("跳A") || n.contains("A相") {
        Some('A')
    } else if n.contains("跳B") || n.contains("B相") {
        Some('B')
    } else if n.contains("跳C") || n.contains("C相") {
        Some('C')
    } else {
        None
    };
    if let Some(p) = phase {
        if n.contains("分位") {
            return format!("TWJ{p}"); // 分位 = 开关在跳闸位置
        }
        if n.contains("合位") {
            return format!("HWJ{p}"); // 合位 = 开关在合闸位置
        }
        if n.contains("跳") || n.contains("出口") || n.contains("保护") {
            return format!("TrPhs{p}"); // 保护跳闸出口
        }
    }
    if n.contains("重合") {
        return "RecOpCls".into();
    }
    // —— 原有 ASCII 规则 ——
    if n.contains("PHSA") || n.ends_with('A') {
        "TrPhsA".into()
    } else if n.contains("PHSB") || n.ends_with('B') {
        "TrPhsB".into()
    } else if n.contains("PHSC") || n.ends_with('C') {
        "TrPhsC".into()
    } else if n.contains("TWJ") {
        "TWJ".into()
    } else if n.contains("HWJ") {
        "HWJ".into()
    } else if n.contains("重合") {
        "RecOpCls".into()
    } else {
        "Tr".into()
    }
}

/// 使用默认规则判断 CFG 通道是否为备用通道，供波形默认选择使用。
pub fn is_reserved_name(name: &str) -> bool {
    let rules = RecognitionRules::default();
    exact_name(name, &rules.analog_reserve_rules.exact_names, &rules)
        || exact_name(name, &rules.status_reserve_rules.exact_names, &rules)
        || has_space_and_digit(name)
        || is_reserve(name, &rules)
}

fn infer_phase(name: &str, configured: &str, rules: &RecognitionRules) -> String {
    if !configured.trim().is_empty() {
        return configured.to_uppercase();
    }
    let value = canonical(name, rules);
    for (phase, words) in [
        ("A", &rules.analog.phase_a_keywords),
        ("B", &rules.analog.phase_b_keywords),
        ("C", &rules.analog.phase_c_keywords),
        ("N", &rules.analog.phase_n_keywords),
    ] {
        if words.iter().any(|w| value.contains(&canonical(w, rules))) {
            return phase.into();
        }
    }
    String::new()
}

fn analog_metadata(name: &str, unit: &str, rules: &RecognitionRules) -> (String, String) {
    let value = canonical(&format!("{} {}", name, unit), rules);
    let unit_value = canonical(unit.trim(), rules);
    let keyword_matches = |keywords: &[String]| {
        keywords.iter().any(|word| {
            let keyword = canonical(word.trim(), rules);
            if keyword.is_empty() {
                false
            } else if keyword.chars().count() <= 1 {
                unit_value == keyword
            } else {
                value.contains(&keyword)
            }
        })
    };
    let name_value = canonical(name, rules);
    let is_voltage = keyword_matches(&rules.analog.voltage_unit_keywords)
        || unit_value.ends_with('v')
        || ["ua", "ub", "uc", "un", "ul", "3u0", "电压"]
            .iter()
            .any(|suffix| name_value.ends_with(suffix) || name_value.contains(suffix));
    let is_current = keyword_matches(&rules.analog.current_unit_keywords)
        || unit_value.ends_with('a')
        || ["ia", "ib", "ic", "in", "3i0", "电流"]
            .iter()
            .any(|suffix| name_value.ends_with(suffix) || name_value.contains(suffix));
    let is_dc = rules
        .analog
        .dc_keywords
        .iter()
        .any(|word| value.contains(&canonical(word, rules)));

    // 电流判定优先：线路等名称自带「220kV」前缀的电流通道（kV 命中
    // 电压关键词）不得误判为电压通道
    if is_current {
        (
            if is_dc { "D" } else { "A" }.into(),
            if is_dc { "DA" } else { "ACC" }.into(),
        )
    } else if is_voltage {
        (
            if is_dc { "D" } else { "A" }.into(),
            if is_dc { "DV" } else { "ACV" }.into(),
        )
    } else {
        ("O".into(), "general".into())
    }
}

fn status_metadata(name: &str, rules: &RecognitionRules) -> (String, String, String) {
    rules
        .status_rules
        .iter()
        .find(|rule| {
            rule.enabled
                && matches_rule(
                    name,
                    &rule.contains,
                    &rule.patterns,
                    &rule.exclude_patterns,
                    rules,
                )
        })
        .map(|rule| {
            (
                rule.channel_type.clone(),
                rule.flag.clone(),
                rule.phase.clone(),
            )
        })
        .unwrap_or_else(|| ("Other".into(), "general".into(), String::new()))
}

/// 使用内置默认规则推断模拟量的 DMF 类型和标识。
///
/// 用于没有 DMF/INF 扩展字段时的最小会话模型；用户保存的规则仍由
/// `generate` 在“重新识别”流程中统一应用。
pub fn infer_default_analog_metadata(name: &str, unit: &str) -> (String, String) {
    analog_metadata(name, unit, &RecognitionRules::default())
}

/// 使用内置默认规则推断开关量的 DMF 类型、标识和相别。
pub fn infer_default_status_metadata(name: &str) -> (String, String, String) {
    status_metadata(name, &RecognitionRules::default())
}

fn normalized_name(name: &str, equipment: &str, rules: &RecognitionRules) -> String {
    let mut out = if equipment.trim().is_empty() {
        name.to_string()
    } else {
        equipment.to_string()
    };
    for literal in &rules.normalization.remove_literals {
        out = out.replace(literal, "");
        out = out.replace(&literal.to_lowercase(), "");
    }
    for pattern in &rules.normalization.remove_patterns {
        if let Some(regex) = cached_regex(pattern) {
            out = regex.replace_all(&out, "").into_owned();
        }
    }
    if rules.normalization.roman_number_normalization {
        out = out
            .replace('Ⅰ', "1")
            .replace('Ⅱ', "2")
            .replace('Ⅲ', "3")
            .replace('Ⅳ', "4");
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        name.trim().to_string()
    } else {
        trimmed
    }
}

/// 归组设备名的「核心名」：循环剥离量测/侧别修饰词，得到可被开关量名称
/// 以**前缀/包含**方式引用的设备基础名。
///
/// 例：`#1主变高压侧电流` → `#1主变`；`I母线电压` → `I母线`；
/// `某某线电流` → `某某线`。全部修饰词剥完则返回原名（保守）。
pub fn core_equipment_name(name: &str) -> String {
    const STRIP_WORDS: &[&str] = &[
        "高压侧", "中压侧", "低压侧", "侧", "电流", "电压",
        "I0", "I0", "3U0", "3I0",
    ];
    let mut cur = name.trim().to_string();
    loop {
        let before = cur.clone();
        for w in STRIP_WORDS {
            if cur.len() > w.len() {
                if let Some(rest) = cur.strip_prefix(w) {
                    // 仅当剩余部分以非 ASCII 字母开头时剥离，避免拆散英文单词
                    if !rest.starts_with(|c: char| c.is_ascii_alphabetic()) {
                        cur = rest.to_string();
                        continue;
                    }
                }
                if let Some(rest2) = cur.strip_suffix(w) {
                    if !rest2.is_empty()
                        && !rest2.ends_with(|c: char| c.is_ascii_alphabetic())
                    {
                        cur = rest2.to_string();
                    }
                }
            }
        }
        if cur == before || cur.is_empty() {
            break;
        }
    }
    if cur.is_empty() {
        name.trim().to_string()
    } else {
        cur
    }
}

/// 提取通道名称中用于跨模拟量/开关量关联的设备锚点。
///
/// 常见录波命名以 `设备编号_...` 或 `设备编号 ...` 开头；IEC 参引已在
/// CFG 解析层从 equipment 字段分离，因此这里只比较名称前缀，避免把
/// `PTRC$ST$...` 误当作被监视元件。无法提取时返回完整规范化名称。
fn equipment_anchor(name: &str, rules: &RecognitionRules) -> String {
    let trimmed = name.trim();
    let anchor = trimmed
        .split_once('_')
        .map(|(prefix, _)| prefix)
        .or_else(|| trimmed.split_whitespace().next())
        .unwrap_or(trimmed);
    canonical(anchor, rules)
}

fn device_kind(name: &str, rules: &RecognitionRules) -> Option<DeviceKind> {
    rules
        .equipment_rules
        .iter()
        .filter(|r| r.enabled)
        .find_map(|r| {
            if !matches_rule(name, &r.contains, &r.patterns, &r.exclude_patterns, rules) {
                return None;
            }
            match r.kind.to_ascii_lowercase().as_str() {
                "bus" => Some(DeviceKind::Bus),
                "line" => Some(DeviceKind::Line),
                "transformer" => Some(DeviceKind::Transformer),
                _ => None,
            }
        })
}

fn assign_acv(acv: &mut AcvChn, phase: &str, idx: usize) {
    match phase {
        "A" => acv.ua_idx = idx,
        "B" => acv.ub_idx = idx,
        "C" => acv.uc_idx = idx,
        "L" => acv.ul_idx = idx,
        _ => acv.un_idx = idx,
    }
}

fn assign_acc(acc: &mut AccBran, phase: &str, idx: usize) {
    match phase {
        "A" => acc.ia_idx = idx,
        "B" => acc.ib_idx = idx,
        "C" => acc.ic_idx = idx,
        _ => acc.in_idx = idx,
    }
}

/// 依据规则生成会话 CFG 覆盖值和 DMF。备用通道保留 CFG、从 DMF 排除。
pub fn generate(
    cfg: &Config,
    rules: &RecognitionRules,
) -> Result<(Config, DmfFile, RecognitionReport), String> {
    validate(rules)?;
    let mut cfg_out = cfg.clone();
    let mut dmf = DmfFile {
        station_name: cfg.header.station.clone(),
        rec_dev_name: cfg.header.recorder.clone(),
        version: "1.0".into(),
        reference: "0".into(),
        ..Default::default()
    };
    let mut groups: BTreeMap<(DeviceKind, String), Group> = BTreeMap::new();
    let mut group_anchors: BTreeMap<String, (DeviceKind, String)> = BTreeMap::new();
    let mut report = RecognitionReport::default();

    // 简化名文件判据（文件粒度）：全部模拟量通道名参与判定
    let analog_names: Vec<&str> = cfg_out
        .analogs
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    let simplified_file = pipeline::is_simplified_file(&analog_names);

    for ch in &mut cfg_out.analogs {
        let normalized = analog_rules::analog_normalize(&ch.name);
        // 保护装置录波通道（裸测量编码/差流等）：优先于一切判定，
        // 一次设备默认「保护装置」；细化识别接口见 analog_is_protection_channel
        let is_protection = equipment::is_protection_channel(&normalized);
        // 人工配置的精确保留名与空名优先于名称提取
        let config_reserved = !is_protection
            && rules.analog_reserve_rules.enabled
            && ((rules.analog_reserve_rules.empty_name && ch.name.trim().is_empty())
                || exact_name(&ch.name, &rules.analog_reserve_rules.exact_names, rules));
        if config_reserved {
            report.reserve_count += 1;
            report.reserved_analog_indices.push(ch.index);
            ch.equipment.clear();
            continue;
        }
        // 模拟量识别（§模拟量规则）：**名称提取优先**——名称可识别设备时
        // 以名称为准（变比 1 等保留启发式不覆盖具名设备）；
        // 备用/未识别通道的被监视元件一律清空（CFG 自带残留值不透传），
        // 不参与设备归组。
        // 阶段③：一次设备提取（模拟量/开关量共用，见 pipeline）
        let extracted = pipeline::equipment_from_name(&normalized, &ch.name, simplified_file)
            .map(|eq| {
                let kind = match eq.rule_id {
                    "equip.transformer" => "transformer",
                    "equip.bus" => "bus",
                    _ => "line",
                };
                (eq.equipment.clone(), eq.rule_id, kind)
            });
        if extracted.is_none() {
            ch.equipment.clear();
            if !is_protection && is_reserved_analog(ch, rules) {
                report.reserve_count += 1;
                report.reserved_analog_indices.push(ch.index);
                continue;
            }
            // 未识别且非备用：保留通道进入 DMF（映射为 Other）
        }
        // 未识别通道的设备值保持清空：DMF 归组的 core_equipment_name
        // 回填只针对「名称本身识别出设备」的通道，避免高频/直流母线等
        // 不识别类与 CFG 残留值在此复活。
        // 备用通道（备用词表命中）不纳入设备：即便名称可提取出设备
        // （如「220kV母联200备用」），也按备用排除（不归组、不写 DMF）
        if !is_protection && pipeline::is_spare_analog_name(&normalized) {
            ch.equipment.clear();
            report.reserve_count += 1;
            report.reserved_analog_indices.push(ch.index);
            continue;
        }
        let unrecognized = extracted.is_none();
        if let Some((equipment, _, _)) = extracted.as_ref() {
            ch.equipment = equipment.clone();
            ch.phase = if ch.phase.trim().is_empty() {
                infer_phase(&ch.name, &ch.phase, rules)
            } else {
                ch.phase.clone()
            };
        }
        ch.phase = if ch.phase.trim().is_empty() {
            infer_phase(&ch.name, &ch.phase, rules)
        } else {
            ch.phase.clone()
        };
        let (ch_type, flag) = analog_metadata(&ch.name, &ch.unit, rules);
        let is_voltage = flag == "ACV" || flag == "DV";
        let is_ac = ch_type == "A";
        // 分组类别：名称提取的规则类别优先——母联/分段/旁路（equip.bay）
        // 归**线路**而非母线；未识别通道名称含母联/母旁/分段/旁路字样的
        // 同样按线路处理；其余才落归组词表规则
        let bay_word = ["母联", "母旁", "分段", "旁路"]
            .iter()
            .any(|w| {
                ch.name.contains(w) || ch.equipment.contains(w)
            });
        let kind = extracted
            .as_ref()
            .map(|(_, rule_id, kind_str)| {
                if *rule_id == "equip.bay" || bay_word {
                    DeviceKind::Line
                } else {
                    match *kind_str {
                        "transformer" => DeviceKind::Transformer,
                        "bus" => DeviceKind::Bus,
                        _ => DeviceKind::Line,
                    }
                }
            })
            .or_else(|| {
                let joined = format!("{} {}", ch.name, ch.equipment);
                if bay_word {
                    Some(DeviceKind::Line)
                } else {
                    device_kind(&joined, rules)
                }
            });
        // 录波/通道配置类标题通道：判定为不识别，不参与任何设备归组
        let title_channel = extracted
            .as_ref()
            .is_some_and(|(_, rule_id, _)| *rule_id == "equip.suppressed");
        if let Some(kind) = kind {
            if !title_channel {
                // 归组名取「核心设备名」：剥离 高压侧/电流 等量测修饰词，
                // 使同名设备的高/低压侧、电流/电压/I0 通道与开关量归入同一设备
                // （如 `#1主变高压侧电流` 与 `#1主变保护动作` 同属 `#1主变`）。
                // 归组键直接用识别出的设备名（保留 Ⅰ/Ⅱ 罗马原文；normalized_name
                // 的罗马归一会把组名损坏成「1母线/2母线」）
                let group_name = if ch.equipment.trim().is_empty() {
                    core_equipment_name(&normalized_name(&ch.name, "", rules))
                } else {
                    ch.equipment.clone()
                };
                if ch.equipment.trim().is_empty() && !unrecognized {
                    ch.equipment = group_name.clone();
                }
                let key = (kind, group_name.clone());
                group_anchors
                    .entry(equipment_anchor(&ch.name, rules))
                    .or_insert_with(|| key.clone());
                groups
                    .entry(key)
                    .or_default()
                    .analogs
                    .push((ch.index, ch.phase.clone(), is_voltage));
            }
        }
        if ch_type == "O" || kind.is_none() || title_channel {
            report.other_count += 1;
        }
        dmf.analogs.push(DmfAnalogChannel {
            idx_cfg: ch.index,
            idx_org: ch.index,
            ch_type,
            flag,
            freq: if cfg.sampling.freq > 0.0 {
                cfg.sampling.freq
            } else {
                rules.basic.default_frequency_hz
            },
            // 交流电压/电流的标幺换算默认采用单位增益、零偏移。
            // 直流和无法识别通道不自动填充工程参数。
            au: if is_ac { 1.0 } else { 0.0 },
            bu: 0.0,
            unit: ch.unit.clone(),
            multiplier: ch.multiplier,
            primary: ch.primary,
            secondary: ch.secondary,
            ps: ch.tran_side.as_str().into(),
            idx_rlt: 0,
            ph: ch.phase.clone(),
        });
        report.analog_count += 1;
    }

    let group_names: Vec<_> = groups.keys().cloned().collect();
    for ch in &mut cfg_out.statuses {
        // 人工映射（最高优先级）：占位名称无法从文字推断设备，命中映射者
        // 直接取配置的被监视元件，不参与备用判定与设备归组、不写入 DMF。
        if let Some(binding) = rules
            .manual_status_bindings
            .iter()
            .find(|b| b.channels.contains(&ch.index) && !b.equipment.trim().is_empty())
        {
            ch.equipment = binding.equipment.clone();
            continue;
        }
        // 两阶段流水线阶段 2（classify）：备用通道判定（先 normalize 再匹配，
        // 命中即短路）。命中者被监视元件统一为「备用间隔」，不参与设备归组。
        let is_spare = classify_spare(&ch.name, rules).is_some() || is_reserved_status(ch, rules);
        if is_spare {
            // 备用通道：不参与设备归组、不写入 DMF（与旧行为一致）。
            // 被监视元件**清空**（含 CFG 自带残留值，UI 显示默认「-」）；
            // 备用判定结果经 reserved_status_indices 传递给调用方。
            ch.equipment.clear();
            report.reserve_count += 1;
            report.reserved_status_indices.push(ch.index);
            continue;
        }
        // CCBM 位置可能直接承载 IEC 61850 参引。将其从被监视元件
        // 中移出，确保既不会参与设备归组，也不会在生成 DMF 时丢失。
        let ccbm_reference = if ch
            .ext
            .as_ref()
            .and_then(|ext| ext.reference.clone())
            .is_none()
            && is_iec61850_reference(&ch.equipment)
        {
            let reference = std::mem::take(&mut ch.equipment);
            ch.ext.get_or_insert_with(Default::default).reference = Some(reference.clone());
            Some(reference)
        } else {
            None
        };
        // 标准信号字典（§识别规则重构）：通道名与标准信息名称完全相等时，
        // DMF 类型/标识取自字典（权威定义）；未命中再落回关键词启发式。
        let (channel_type, flag, phase) =
            if let Some(std_entry) = lookup_standard_signal(&ch.name) {
                (
                    std_entry.ch_type.to_string(),
                    std_entry.flag.to_string(),
                    String::new(),
                )
            } else {
                status_metadata(&ch.name, rules)
            };
        if channel_type == "Other" {
            report.other_count += 1;
        }
        if ch.phase.trim().is_empty() {
            ch.phase = if phase.is_empty() {
                infer_phase(&ch.name, "", rules)
            } else {
                phase
            };
        }
        // 阶段③：一次设备提取（★模拟量/开关量共用同一套规则，名称提取
        // 优先并覆盖 CFG 残留值，如「220kV某线保护I断路器A相跳闸信号」
        // 的 CFG 设备 '0' →「220kV某线」）
        if let Some(eq) =
            pipeline::equipment_from_name(&pipeline::normalize_name(&ch.name), &ch.name, false)
        {
            ch.equipment = eq.equipment;
        }
        if ch.equipment.trim().is_empty() {
            // 兜底：归组名包含匹配 → 归组锚点
            let normalized = normalized_name(&ch.name, "", rules);
            if let Some((_, device)) = group_names.iter().find(|(_, device)| {
                canonical(&normalized, rules).contains(&canonical(device, rules))
                    || canonical(&ch.name, rules).contains(&canonical(device, rules))
            }) {
                ch.equipment = device.clone();
            }
            // 名称包含相同设备编号时优先使用模拟量已建立的分组，
            // 比较完整通道名更稳定（如 `000F#001_...`）。
            if ch.equipment.trim().is_empty() {
                if let Some((_, device)) = group_anchors.get(&equipment_anchor(&ch.name, rules)) {
                    ch.equipment = device.clone();
                }
            }
        }
        if !ch.equipment.is_empty() {
            // 精确匹配优先；失败时按包含关系归组（状态量设备值常带 kV
            // 前缀，如「220kV某乙线」应归入「某乙线」组），最长设备名优先
            let exact = group_names
                .iter()
                .find(|(_, name)| canonical(name, rules) == canonical(&ch.equipment, rules));
            let key = match exact {
                Some(k) => Some(k.clone()),
                None => group_names
                    .iter()
                    .filter(|(_, name)| {
                        let dn = canonical(name, rules);
                        !dn.is_empty()
                            && (canonical(&ch.equipment, rules).contains(&dn)
                                || canonical(&ch.name, rules).contains(&dn))
                    })
                    .max_by_key(|(_, name)| canonical(name, rules).chars().count())
                    .cloned(),
            };
            if let Some(key) = key {
                groups.entry(key).or_default().statuses.push(ch.index);
            }
        }
        dmf.statuses.push(DmfStatusChannel {
            idx_cfg: ch.index,
            idx_org: ch.index,
            ch_type: channel_type,
            flag,
            contact: if ch.contact == 0 {
                "NormallyOpen".into()
            } else {
                "NormallyClosed".into()
            },
            // 非法 CCBM 被 CFG 解析层移入 StatusExt.reference；它是 IEC 61850
            // 参引，不得重新作为被监视元件写回。
            src_ref: ccbm_reference
                .or_else(|| ch.ext.as_ref().and_then(|ext| ext.reference.clone()))
                .unwrap_or_default(),
        });
        report.status_count += 1;
    }

    let mut next_bus = 1usize;
    let mut next_line = 1usize;
    let mut next_transformer = 1usize;
    // ===== 归组建模：设备命名、额定值推导与通道分配 =====
    // 通道元数据（名称/变比），用于母线/线路/主变的一次额定值推导
    let ch_meta: std::collections::HashMap<usize, (&String, f64, f64)> = cfg_out
        .analogs
        .iter()
        .map(|c| (c.index, (&c.name, c.primary, c.secondary)))
        .collect();

    /// 变比 → 一次额定电压（kV）：变比 × 二次额定 100V 折算，就近吸附
    /// 标准电压等级（容差 3%）。
    fn ratio_to_kv(primary: f64, secondary: f64) -> f64 {
        if primary <= 0.0 || secondary <= 0.0 {
            return 0.0;
        }
        let kv = primary / secondary * 0.1;
        if kv <= 0.0 {
            return 0.0;
        }
        const LEVELS: [f64; 13] = [
            0.38, 6.0, 10.0, 20.0, 35.0, 66.0, 110.0, 220.0, 330.0, 345.0, 500.0, 750.0, 1000.0,
        ];
        for lv in LEVELS {
            if (kv - lv).abs() / lv <= 0.03 {
                return lv;
            }
        }
        (kv * 10.0).round() / 10.0
    }

    /// 母线命名序号：识别名剥 kV 前缀与「母线」后缀；罗马数字转 #N
    /// （Ⅰ→#1、Ⅱ→#2，ⅡA→#2A）；#1/#1A/A1 等写法原样保留。
    fn bus_designation(name: &str) -> String {
        let mut s = name.trim();
        if let Some(pos) = s.find("kV") {
            if !s[..pos].is_empty() && s[..pos].chars().all(|c| c.is_ascii_digit() || c == '.') {
                s = s[pos + 2..].trim();
            }
        }
        let s = s.strip_suffix("母线").unwrap_or(s).trim();
        if s.is_empty() {
            return String::new();
        }
        if s.starts_with('#') || s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
            return s.to_string();
        }
        for (r, n) in [("Ⅲ", "3"), ("Ⅱ", "2"), ("Ⅳ", "4"), ("Ⅴ", "5"), ("Ⅰ", "1")] {
            if let Some(rest) = s.strip_prefix(r) {
                return format!("#{n}{rest}");
            }
        }
        s.to_string()
    }

    // 先建母线（线路/主变通过 bus_id=母线序号 引用母线的电压等级与电压通道组）
    let mut built_buses: Vec<(usize, String, f64, AcvChn)> = Vec::new();
    for ((kind, name), group) in &groups {
        if *kind != DeviceKind::Bus {
            continue;
        }
        let mut bus = Bus {
            idx: next_bus,
            name: name.clone(),
            tv_pos: "BUS".into(),
            sta_chns: group.statuses.clone(),
            // 二次额定电压默认 100V
            v_rtg_snd: 100.0,
            ..Default::default()
        };
        // 一次额定电压：按关联电压通道组的变比推导
        let mut kv = 0.0f64;
        for (idx, phase, voltage) in &group.analogs {
            if *voltage {
                assign_acv(&mut bus.acv, phase, *idx);
                if kv == 0.0 {
                    if let Some((_, p, s)) = ch_meta.get(idx) {
                        kv = ratio_to_kv(*p, *s);
                    }
                }
            } else {
                bus.ana_chns.push(*idx);
            }
        }
        // 命名：{一次额定电压}kV{母线序号}母线（如 220kV#1母线）；
        // 电压等级推导失败时保留识别名
        let seq = bus_designation(&name);
        bus.name = if kv > 0.0 {
            let kv_str = if kv == kv.trunc() {
                format!("{}", kv as i64)
            } else {
                format!("{kv}")
            };
            match seq.as_str() {
                "" => format!("{kv_str}kV母线"),
                s => format!("{kv_str}kV{s}母线"),
            }
        } else {
            name.clone()
        };
        bus.v_rtg = kv;
        bus.v_rtg = kv;
        built_buses.push((bus.idx, bus.name.clone(), kv, bus.acv.clone()));
        dmf.buses.push(bus);
        next_bus += 1;
    }

    for ((kind, name), group) in &groups {
        if *kind != DeviceKind::Line {
            continue;
        }
        // 母联/分段为母线联络（BUS_CONNECTION），旁路为带旁路（BYPASS）
        let object_type = if name.contains("旁路") {
            "BYPASS"
        } else if ["母联", "母旁", "分段"].iter().any(|w| name.contains(w)) {
            "BUS_CONNECTION"
        } else {
            "LINE"
        };
        let mut line = Line {
            idx: next_line,
            name: name.clone(),
            object_type: object_type.into(),
            sta_chns: group.statuses.clone(),
            ..Default::default()
        };
        let mut current = AccBran {
            bran_idx: 1,
            ..Default::default()
        };
        let mut v_rtg = 0.0f64;
        for (idx, phase, is_voltage) in &group.analogs {
            // 组内电压通道仅用于推导电压等级：线路不挂电压通道组，
            // 通过 bus_id 引用母线获取电压
            if *is_voltage && v_rtg == 0.0 {
                if let Some((_, p, s)) = ch_meta.get(idx) {
                    v_rtg = ratio_to_kv(*p, *s);
                }
            }
            if !*is_voltage {
                assign_acc(&mut current, phase, *idx);
            }
            line.ana_chns.push(*idx);
        }
        // 关联母线（bus_id 引用）与一次额定电压：名称匹配的「线路电压」
        // 通道定等级 → 同电压等级母线 → 首条母线
        if v_rtg == 0.0 {
            let core = name
                .trim_start_matches(|c: char| c.is_ascii_digit() || c == '.' || c == ' ')
                .trim_start_matches("kV")
                .trim();
            for c in &cfg_out.analogs {
                if c.name.contains("线路电压") && (core.is_empty() || c.name.contains(core)) {
                    v_rtg = ratio_to_kv(c.primary, c.secondary);
                    break;
                }
            }
        }
        let level = if v_rtg > 0.0 {
            v_rtg
        } else {
            name.split("kV")
                .next()
                .and_then(|p| p.trim().parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let pick = built_buses
            .iter()
            .find(|(_, _, kv, _)| *kv > 0.0 && level > 0.0 && (*kv - level).abs() < 1.0)
            .or_else(|| built_buses.iter().find(|(_, _, kv, _)| *kv > 0.0));
        if let Some((bus_idx, _, kv, _)) = pick {
            // bus_id 引用母线（与模型配置页按母线序号匹配的口径一致）
            line.bus_id = bus_idx.to_string();
            if v_rtg == 0.0 {
                v_rtg = *kv;
            }
        }
        if !current.is_empty() {
            line.currents.push(current);
            line.bran_num = 1;
        }
        line.v_rtg = v_rtg;
        dmf.lines.push(line);
        next_line += 1;
    }

    for ((kind, name), group) in &groups {
        if *kind != DeviceKind::Transformer {
            continue;
        }
        let mut transformer = Transformer {
            idx: next_transformer,
            name: name.clone(),
            object_type: "MAIN".into(),
            sta_chns: group.statuses.clone(),
            ..Default::default()
        };
        // 三侧绕组：按**通道名**定侧（高中低压侧），构成各侧电流/电压绕组
        let mut sides: BTreeMap<&'static str, TransformerWinding> = BTreeMap::new();
        let mut side_kv: BTreeMap<&'static str, f64> = BTreeMap::new();
        for (idx, phase, is_voltage) in &group.analogs {
            let ch_name = ch_meta.get(idx).map(|(n, _, _)| n.as_str()).unwrap_or("");
            let side: &'static str = if ch_name.contains("中压侧") || ch_name.contains('中') {
                "Medium"
            } else if ch_name.contains("低压侧") || ch_name.contains('低') {
                "Low"
            } else {
                "High"
            };
            // 通道名携带电压等级（如 220kV侧）时记录，供绕组电压兜底选母线
            if let Some(kv_str) = ch_name
                .split(|c: char| !c.is_ascii_digit() && c != '.')
                .find(|seg| seg.len() >= 2)
            {
                if let Ok(kv) = kv_str.parse::<f64>() {
                    if kv >= 0.38 && side_kv.get(side).is_none_or(|v| *v == 0.0) {
                        side_kv.insert(side, kv);
                    }
                }
            }
            let winding = sides
                .entry(side)
                .or_insert_with(|| TransformerWinding {
                    location: side.to_string(),
                    ..Default::default()
                });
            if *is_voltage {
                assign_acv(&mut winding.acv, phase, *idx);
                if winding.v_rtg == 0.0 {
                    if let Some((_, p, s)) = ch_meta.get(idx) {
                        winding.v_rtg = ratio_to_kv(*p, *s);
                    }
                }
            } else {
                if winding.currents.is_empty() {
                    winding.currents.push(AccBran {
                        bran_idx: 1,
                        ..Default::default()
                    });
                }
                assign_acc(&mut winding.currents[0], phase, *idx);
                winding.bran_num = 1;
            }
            transformer.ana_chns.push(*idx);
        }
        // 绕组电压兜底：无绕组电压时取对应电压等级的母线电压，仍无则取
        // 首条母线电压（高压侧优先分配）
        for side in ["High", "Medium", "Low"] {
            let Some(w) = sides.get_mut(side) else { continue };
            if !w.acv.is_empty() {
                continue;
            }
            let level = side_kv.get(side).copied().unwrap_or(0.0);
            let pick = built_buses
                .iter()
                .find(|(_, _, kv, _)| *kv > 0.0 && level > 0.0 && (*kv - level).abs() < 1.0)
                .or_else(|| built_buses.iter().find(|(_, _, kv, _)| *kv > 0.0));
            if let Some((bus_idx, _, kv, acv)) = pick {
                w.acv = acv.clone();
                w.bus_id = bus_idx.to_string();
                if w.v_rtg == 0.0 {
                    w.v_rtg = *kv;
                }
            }
        }
        // 绕组顺序固定 高压 → 中压 → 低压
        transformer.windings = ["High", "Medium", "Low"]
            .iter()
            .filter_map(|s| sides.remove(s))
            .collect();
        transformer.winding_num = transformer.windings.len();
        dmf.transformers.push(transformer);
        next_transformer += 1;
    }
    report.bus_count = dmf.buses.len();
    report.line_count = dmf.lines.len();
    report.transformer_count = dmf.transformers.len();
    Ok((cfg_out, dmf, report))
}

// ===================== 一次设备 ↔ 二次通道关联 =====================

/// 一次设备与其关联的二次通道（通道号均为 CFG 1 基编号）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceChannels {
    /// 设备类别：`bus`（母线）/ `line`（线路）/ `transformer`（主变）
    pub kind: String,
    /// 同类设备内序号（1 基）
    pub index: usize,
    /// 设备名
    pub name: String,
    /// 关联模拟量通道号（电压 + 电流 + 其他，升序去重）
    pub analog_channels: Vec<usize>,
    /// 关联开关量通道号（升序去重）
    pub status_channels: Vec<usize>,
}

/// 设备-通道关联解析结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentChannels {
    /// 设备列表（母线 → 线路 → 主变 顺序）
    pub devices: Vec<DeviceChannels>,
    /// 数据来源：`dmf` / `inf` / `recognition`（人工识别兜底）
    pub source: String,
    /// 是否缺少 DMF/INF 设备配置（true 表示已用人工识别规则兜底）
    pub missing_config: bool,
    /// 提示信息（缺配置提示、无设备告警等）
    pub warnings: Vec<String>,
}

/// 交流电压通道组 → 有效通道号列表（0 为未配置，剔除）。
fn acv_channel_indices(acv: &AcvChn) -> Vec<usize> {
    [acv.ua_idx, acv.ub_idx, acv.uc_idx, acv.un_idx, acv.ul_idx]
        .into_iter()
        .filter(|&i| i != 0)
        .collect()
}

/// 电流分支 → 有效通道号列表（0 为未配置，剔除）。
fn acc_channel_indices(acc: &AccBran) -> Vec<usize> {
    [acc.ia_idx, acc.ib_idx, acc.ic_idx, acc.in_idx]
        .into_iter()
        .filter(|&i| i != 0)
        .collect()
}

/// 排序去重。
fn dedup_sorted(mut v: Vec<usize>) -> Vec<usize> {
    v.retain(|&i| i != 0);
    v.sort_unstable();
    v.dedup();
    v
}

/// 把设备组（Bus/Line/Transformer 三元组，DMF 与 INF 模型同构）映射为
/// 设备-通道关联列表。
fn devices_from_equipment(
    buses: &[Bus],
    lines: &[Line],
    transformers: &[Transformer],
) -> Vec<DeviceChannels> {
    let mut devices = Vec::new();
    for bus in buses {
        let mut analogs = acv_channel_indices(&bus.acv);
        analogs.extend(&bus.ana_chns);
        devices.push(DeviceChannels {
            kind: "bus".into(),
            index: bus.idx,
            name: bus.name.clone(),
            analog_channels: dedup_sorted(analogs),
            status_channels: dedup_sorted(bus.sta_chns.clone()),
        });
    }
    for line in lines {
        let mut analogs = Vec::new();
        for acv in &line.voltages {
            analogs.extend(acv_channel_indices(acv));
        }
        for acc in &line.currents {
            analogs.extend(acc_channel_indices(acc));
        }
        analogs.extend(&line.ana_chns);
        devices.push(DeviceChannels {
            kind: "line".into(),
            index: line.idx,
            name: line.name.clone(),
            analog_channels: dedup_sorted(analogs),
            status_channels: dedup_sorted(line.sta_chns.clone()),
        });
    }
    for t in transformers {
        let mut analogs = t.ana_chns.clone();
        let mut statuses = t.sta_chns.clone();
        for w in &t.windings {
            analogs.extend(acv_channel_indices(&w.acv));
            for acc in &w.currents {
                analogs.extend(acc_channel_indices(acc));
            }
            analogs.push(w.igap.zgap_idx);
            analogs.push(w.igap.zsgap_idx);
            analogs.push(w.ta_zs);
            analogs.push(w.ta_zs_gap);
            statuses.extend(&w.sta_chns);
        }
        devices.push(DeviceChannels {
            kind: "transformer".into(),
            index: t.idx,
            name: t.name.clone(),
            analog_channels: dedup_sorted(analogs),
            status_channels: dedup_sorted(statuses),
        });
    }
    devices
}

/// CT 额定二次电流缺省规则：`secondary` 非 1/5（含 0、非法值）时按 1 处理。
pub fn rate_secondary(secondary: f64) -> f64 {
    if (secondary - 1.0).abs() < f64::EPSILON || (secondary - 5.0).abs() < f64::EPSILON {
        secondary
    } else {
        1.0
    }
}

/// 首个指定相别、指定类型的模拟量通道（`A` 相 + 电压/电流）。
///
/// 单位判据：电压 `V`/`kV`、电流 `A`/`kA`（大小写不敏感）；`phase` 取 CFG
/// 相别字段并去空白。找不到返回 `None`。
pub fn phase_channel<'a>(
    ct: &'a comtrade_io::Comtrade,
    want_voltage: bool,
    phase: &str,
) -> Option<&'a comtrade_io::AnalogChannel> {
    ct.config.analogs.iter().find(|ch| {
        let unit_ok = if want_voltage {
            ch.unit.eq_ignore_ascii_case("V") || ch.unit.eq_ignore_ascii_case("kV")
        } else {
            ch.unit.eq_ignore_ascii_case("A") || ch.unit.eq_ignore_ascii_case("kA")
        };
        unit_ok && ch.phase.trim().eq_ignore_ascii_case(phase)
    })
}

/// 首个 A 相电流 / 电压通道（[`phase_channel`] 的 `A` 相便捷形式）。
pub fn a_phase_channel(
    ct: &comtrade_io::Comtrade,
    want_voltage: bool,
) -> Option<&comtrade_io::AnalogChannel> {
    phase_channel(ct, want_voltage, "A")
}

/// 由 CFG 通道推导的变比参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DerivedRatios {
    /// CT 变比（`primary / secondary`）
    pub ct_ratio: f64,
    /// PT 变比（`primary / secondary`）
    pub pt_ratio: f64,
    /// CT 额定二次电流（[`rate_secondary`] 缺省规则）
    pub ct_rated_secondary: f64,
}

/// 从 CFG 推导 CT/PT 变比与 CT 额定二次电流。
///
/// 取首个 A 相电流通道的 `primary/secondary` 为 CT 变比、其 `secondary`
/// （经 [`rate_secondary`] 规范化）为额定二次电流；取首个 A 相电压通道的
/// `primary/secondary` 为 PT 变比。
///
/// **不做兜底**：缺少 A 相电流或 A 相电压通道、或变比非法（`secondary`
/// 为 0、比值非有限/为 0）时返回 `Err`，由调用方决定是否进入分析。
pub fn derive_ratios(ct: &comtrade_io::Comtrade) -> Result<DerivedRatios, String> {
    let pick = |want_voltage: bool, what: &str| -> Result<&comtrade_io::AnalogChannel, String> {
        a_phase_channel(ct, want_voltage).ok_or_else(|| format!("缺少 A 相{what}通道"))
    };
    let ratio_of = |ch: &comtrade_io::AnalogChannel, what: &str| -> Result<f64, String> {
        if ch.secondary == 0.0 {
            return Err(format!("A 相{what}通道变比有误：secondary = 0"));
        }
        let ratio = ch.primary / ch.secondary;
        if !ratio.is_finite() || ratio == 0.0 {
            return Err(format!(
                "A 相{what}通道变比有误：primary/secondary = {}/{}",
                ch.primary, ch.secondary
            ));
        }
        Ok(ratio)
    };
    let current = pick(false, "电流")?;
    let voltage = pick(true, "电压")?;
    Ok(DerivedRatios {
        ct_ratio: ratio_of(current, "电流")?,
        pt_ratio: ratio_of(voltage, "电压")?,
        ct_rated_secondary: rate_secondary(current.secondary),
    })
}

/// 分析用设备名：优先首个一次设备（DMF/INF 线路）名，其次站名；
/// 均缺失返回 `None`（**不兜底**为占位名）。
pub fn device_name(ct: &comtrade_io::Comtrade) -> Option<String> {
    if let Some(line) = ct.equipment.lines.first() {
        if !line.name.trim().is_empty() {
            return Some(line.name.clone());
        }
    }
    let station = ct.config.header.station.trim();
    if !station.is_empty() {
        return Some(station.to_string());
    }
    None
}

/// 进入故障分析所需的配置汇总。
#[derive(Debug, Clone)]
pub struct AnalysisConfig {
    /// 分析设备名
    pub device_name: String,
    /// CT/PT 变比与 CT 额定二次电流
    pub ratios: DerivedRatios,
    /// 一次设备 ↔ 二次通道关联（设备配置须为权威定义，见
    /// [`analysis_config`]）
    pub equipment: EquipmentChannels,
}

/// 校验并汇总**进入故障分析所需的配置**；任一必需项缺失或有误即返回 `Err`
/// （消息中列出缺失/有误项），**不做兜底替代**。
///
/// 校验项：
/// 1. 一次设备配置存在且为**权威定义**（DMF/INF 解析结果）——仅有识别规则
///    兜底结果时视为「缺少设备配置」（`equipment_channels` 的
///    `missing_config == true`），因为分析需要准确的设备-通道关联；
/// 2. A 相电流 / A 相电压通道存在且变比合法（[`derive_ratios`]）；
/// 3. 设备名可确定（[`device_name`]）。
///
/// 配置不全时调用方应退回「仅数值计算」模式并提示用户完成配置，
/// 而**不是**猜测替代值。
pub fn analysis_config(
    ct: &comtrade_io::Comtrade,
    rules: &RecognitionRules,
) -> Result<AnalysisConfig, String> {
    let equipment = equipment_channels(ct, rules)?;
    if equipment.missing_config {
        return Err(
            "缺少 DMF/INF 一次设备配置（当前仅有识别规则兜底结果），无法进入故障分析；             请提供设备配置文件后重试"
                .into(),
        );
    }
    let device_name = device_name(ct)
        .ok_or_else(|| "缺少设备名（DMF/INF 一次设备定义与站名均为空）".to_string())?;
    let ratios = derive_ratios(ct)?;
    Ok(AnalysisConfig {
        device_name,
        ratios,
        equipment,
    })
}

/// 提取的模拟量通道（识别结果）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtractedAnalogChannel {
    /// 通道标识（CFG 通道号，1 基）
    pub index: usize,
    /// 通道名称
    pub name: String,
    /// 通道相别
    pub phase: String,
    /// 通道单位
    pub unit: String,
    /// 一次设备（识别结果；备用/未识别为空）
    pub equipment: String,
    /// 录波设备名称
    pub device_name: String,
    /// 文件路径
    pub file_path: String,
}

/// 提取的开关量通道（识别结果）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtractedStatusChannel {
    /// 通道标识（CFG 通道号，1 基）
    pub index: usize,
    /// 通道名称
    pub name: String,
    /// 通道相别
    pub phase: String,
    /// 一次设备（识别结果；备用/未识别为空）
    pub equipment: String,
    /// DMF 类型（Relay/Switch/Warning/Breaker/Other）
    pub ch_type: String,
    /// DMF 标识（general/TrPhsA/HWJ/PnlSwOn/WarnCT…）
    pub flag: String,
    /// 是否判定为备用通道（备用间隔；被监视元件保持为空）
    pub spare: bool,
    /// 录波设备名称
    pub device_name: String,
    /// 文件路径
    pub file_path: String,
}

/// 通道提取结果（模拟量 + 开关量，DMF 仅在内存中生成、不落盘）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExtractedChannels {
    /// 录波设备名称
    pub device_name: String,
    /// 文件路径（CFG；未加载文件时为空）
    pub file_path: String,
    pub analogs: Vec<ExtractedAnalogChannel>,
    pub statuses: Vec<ExtractedStatusChannel>,
    /// 识别提示（如「缺少 DMF/INF 设备配置，已人工识别兜底」）
    pub warnings: Vec<String>,
}

/// 配置级提取：仅凭 CFG 与识别规则提取通道及识别结果，**不加载 DAT、
/// 不读取 DMF/INF 设备配置**（DMF 仅在内存中生成、不落盘）。
///
/// `device_name` 为录波设备名称（调用方给定；`None` 时结果置空），
/// `file_path` 为 CFG 路径，两者原样写入结果。批量提取等仅有 CFG 的
/// 场景使用；带设备配置的完整流程见 [`extract_channels`]。
pub fn extract_channels_from_config(
    config: &Config,
    rules: &RecognitionRules,
    device_name: Option<&str>,
    file_path: &str,
) -> ExtractedChannels {
    let device_name = device_name.unwrap_or_default().to_string();
    let file_path = file_path.to_string();

    let Ok((cfg_out, dmf, report)) = generate(config, rules) else {
        // 识别整体失败（无通道等）：仍返回通道骨架，类型/标识留空
        let mut out = ExtractedChannels {
            device_name: device_name.clone(),
            file_path: file_path.clone(),
            ..Default::default()
        };
        for ch in &config.analogs {
            out.analogs.push(ExtractedAnalogChannel {
                index: ch.index,
                name: ch.name.clone(),
                phase: ch.phase.clone(),
                unit: ch.unit.clone(),
                equipment: String::new(),
                device_name: device_name.clone(),
                file_path: file_path.clone(),
            });
        }
        for ch in &config.statuses {
            out.statuses.push(ExtractedStatusChannel {
                index: ch.index,
                name: ch.name.clone(),
                phase: ch.phase.clone(),
                equipment: String::new(),
                ch_type: String::new(),
                flag: String::new(),
                spare: false,
                device_name: device_name.clone(),
                file_path: file_path.clone(),
            });
        }
        return out;
    };

    // DMF 状态量通道（非备用通道的类型/标识来源）
    let dmf_status = |idx: usize| -> Option<(&str, &str)> {
        dmf.statuses
            .iter()
            .find(|s| s.idx_cfg == idx)
            .map(|s| (s.ch_type.as_str(), s.flag.as_str()))
    };

    let mut out = ExtractedChannels {
        device_name: device_name.clone(),
        file_path: file_path.clone(),
        ..Default::default()
    };

    for ch in &cfg_out.analogs {
        out.analogs.push(ExtractedAnalogChannel {
            index: ch.index,
            name: ch.name.clone(),
            phase: ch.phase.clone(),
            unit: ch.unit.clone(),
            equipment: ch.equipment.clone(),
            device_name: device_name.clone(),
            file_path: file_path.clone(),
        });
    }
    for ch in &cfg_out.statuses {
        // 备用通道不写入 DMF：类型/标识按默认 Other/general 填充
        let (ch_type, flag) =
            dmf_status(ch.index).unwrap_or(("Other", "general"));
        let spare = report.reserved_status_indices.contains(&ch.index);
        out.statuses.push(ExtractedStatusChannel {
            index: ch.index,
            name: ch.name.clone(),
            phase: ch.phase.clone(),
            equipment: ch.equipment.clone(),
            ch_type: ch_type.to_string(),
            flag: flag.to_string(),
            spare,
            device_name: device_name.clone(),
            file_path: file_path.clone(),
        });
    }
    out
}

/// 提取模拟量与开关量通道及识别结果。
///
/// 流程与 [`generate`] 一致：按 `rules` 识别（开关量含备用判定/标准信号
/// 字典/人工映射；模拟量含规范化/备用判定/一次设备提取/简化名分组），
/// **在内存中自动生成 DMF 但不保存 DMF 文件**。输出的被监视元件即识别
/// 结果（备用/未识别通道为空）。录波设备名优先 DMF/INF 一次设备名、
/// 其次站名（[`device_name`]）。
pub fn extract_channels(
    ct: &comtrade_io::Comtrade,
    rules: &RecognitionRules,
) -> ExtractedChannels {
    let file_path = ct
        .paths
        .cfg
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dev = device_name(ct);
    extract_channels_from_config(&ct.config, rules, dev.as_deref(), &file_path)
}

/// Comtrade 是否携带设备配置（DMF 或 INF 解析出的 `equipment` 非空）。
///
/// 供分析入口判断是否缺少 DMF/INF 配置并给出提示。
pub fn has_equipment_config(ct: &comtrade_io::Comtrade) -> bool {
    let e = &ct.equipment;
    !(e.buses.is_empty() && e.lines.is_empty() && e.transformers.is_empty())
}

/// 解析一次设备与二次通道的关联关系（分析底座的一次/二次关联权威入口）。
///
/// 解析顺序：
/// 1. **Comtrade 的 equipment**（解析层已做 DMF 优先、INF 兜底合并）——
///    这是录波器/配置文件声明的权威设备定义；
/// 2. 无设备配置时，用 `rules`（人工识别规则）对 CFG 通道名做归组兜底
///    （内部复用 [`generate`]），此时 `missing_config = true` 并在
///    `warnings` 中给出提示；
/// 3. 兜底也未识别出任何设备 → 返回 `Err`，由调用方决定是否降级。
///
/// `source` 取值：`dmf`（有 DMF 设备）/ `inf`（仅 INF 设备）/
/// `recognition`（人工识别兜底）。
pub fn equipment_channels(
    ct: &comtrade_io::Comtrade,
    rules: &RecognitionRules,
) -> Result<EquipmentChannels, String> {
    let e = &ct.equipment;
    let has_equipment = has_equipment_config(ct);
    if has_equipment {
        let devices = devices_from_equipment(&e.buses, &e.lines, &e.transformers);
        if !devices.is_empty() {
            return Ok(EquipmentChannels {
                source: if ct.dmf.is_some() { "dmf".into() } else { "inf".into() },
                devices,
                missing_config: false,
                warnings: Vec::new(),
            });
        }
    }

    // 人工识别兜底：按规则从 CFG 通道名重新归组
    let (_, dmf, _) = generate(&ct.config, rules)?;
    let devices = devices_from_equipment(&dmf.buses, &dmf.lines, &dmf.transformers);
    if devices.is_empty() {
        return Err("未识别出任何一次设备（缺少 DMF/INF 配置且人工识别无命中）".into());
    }
    Ok(EquipmentChannels {
        source: "recognition".into(),
        devices,
        missing_config: true,
        warnings: vec![
            "缺少 DMF/INF 设备配置，已按人工识别规则兜底；建议提供设备配置文件以保证关联准确"
                .into(),
        ],
    })
}
