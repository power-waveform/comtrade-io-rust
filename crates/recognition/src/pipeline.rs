//! 统一通道识别流水线。
//!
//! 模拟量与开关量共用同一套通道识别阶段，开关量在此基础上叠加 DMF
//! 类型/标识（通道类型 ch_type 与标识 flag）识别：
//!
//! ① normalize（共用 [`analog_normalize`]）
//! ② 备用通道判定（各自规则：模拟量 11 条正则 + 保留启发式；
//!    开关量 [`classify_spare`] 两阶段流水线 + 保留字段）
//! ③ 一次设备提取（★共用 [`crate::equipment`]：13 类设备正则 + 保护装置
//!    录波通道 + 简化名归并；开关量不再只依赖归组锚点）
//! ④ 相别提取（★共用 [`crate::infer_phase`]）
//! ⑤ 专属补充：模拟量 = 单位/交直流推断（au/bu）；
//!    开关量 = DMF 类型/标识（standard_entries 字典 → status 关键词规则）
//! ⑥ 归组 → Bus/Line/Transformer → [`DmfFile`](crate::DmfFile)
//!    （编排见 [`crate::generate`]，本模块提供各共用阶段）
//!
//! 人工映射（`manual_status_bindings`）在开关量上仍为最高优先级，由
//! 编排层在进入本流水线前处理。

use crate::analog_rules::{
    analog_is_simplified_file, analog_match_spare_rule, analog_normalize, analog_simple_group_name,
};
use crate::equipment::{extract_equipment, is_protection_channel, EquipmentMatch};

/// 通道种类。
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ChannelKind {
    /// 模拟量通道
    Analog,
    /// 开关量（状态量）通道
    Status,
}

/// 阶段①：名称规范化（模拟量/开关量共用同一套规范化）。
pub fn normalize_name(name: &str) -> String {
    analog_normalize(name)
}

/// 阶段③：一次设备提取（模拟量/开关量共用同一套规则）。
///
/// - 保护装置录波通道 → 设备值「保护装置」（见 [`crate::is_protection_channel`]）；
/// - 简化名文件按**文件粒度**走归并口径（需传**原始**通道名，`raw_name`）；
/// - 其余走 13 类设备正则提取；提取失败返回 `None`（调用方再走锚点兜底）。
pub fn equipment_from_name(
    normalized: &str,
    raw_name: &str,
    simplified_file: bool,
) -> Option<EquipmentMatch> {
    if is_protection_channel(normalized) {
        return Some(EquipmentMatch {
            equipment: crate::analog_protection_equipment(normalized),
            rule_id: "equip.protection",
            suppressed: false,
        });
    }
    if simplified_file {
        let g = analog_simple_group_name(raw_name);
        return if g.is_empty() {
            None
        } else {
            Some(EquipmentMatch {
                equipment: g,
                rule_id: "equip.simplified_group",
                suppressed: false,
            })
        };
    }
    let eq = extract_equipment(normalized);
    if eq.equipment.is_empty() || eq.suppressed {
        None
    } else {
        Some(eq)
    }
}

/// 阶段②（模拟量）：名称备用判定（11 条正则；保留字段判定由编排层
/// 以 [`crate::is_reserved_analog`] 叠加）。
pub fn is_spare_analog_name(normalized: &str) -> bool {
    analog_match_spare_rule(normalized).is_some()
}

/// 阶段②（开关量）：名称备用判定（classify 两阶段流水线；保留字段判定
/// 由编排层以 [`crate::is_reserved_status`] 叠加）。
pub fn is_spare_status_name(name: &str, rules: &crate::RecognitionRules) -> bool {
    crate::classify_spare(name, rules).is_some()
}

/// 阶段④：相别提取（模拟量/开关量共用）。
pub fn infer_phase(name: &str, configured: &str, rules: &crate::RecognitionRules) -> String {
    crate::infer_phase(name, configured, rules)
}

/// 文件粒度简化名判据（模拟量通道名列表；供编排层预计算）。
pub fn is_simplified_file(channel_names: &[&str]) -> bool {
    analog_is_simplified_file(channel_names)
}
