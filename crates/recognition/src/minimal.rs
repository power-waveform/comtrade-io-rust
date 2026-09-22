//! 最小 DMF 模型生成（cfg → [`DmfFile`] 的轻量路径）。
//!
//! 与完整识别 [`crate::generate`] 的差异：**不做备用剔除、不做设备归组、
//! 保留全部通道**；DMF/INF 扩展字段优先，缺失处仅做通道类型/标识默认
//! 推断（[`crate::infer_default_analog_metadata`] /
//! [`crate::infer_default_status_metadata`]），其余工程值（线路参数、拓扑、
//! 通道角色等）留空，由模型配置界面人工补全。
//!
//! 自 wave 桌面端（原 `src-tauri/src/model.rs`）收敛而来，作为 cfg→DMF
//! 的第二条官方入口；`.dmf` 文件落盘仍由调用方通过 dmf crate 完成。

use comtrade_io::{is_iec61850_reference, Config, DmfAnalogChannel, DmfFile, DmfStatusChannel};

/// 判断 DMF/INF 扩展字段中的交流模拟量类型。
///
/// 不同版本的模型文件分别使用 `A`、`ACV`、`ACC` 或完整的
/// `ACVoltage`/`ACCurrent` 拼写；这些值都应采用交流通道默认的 au=1、bu=0。
pub fn is_ac_channel_type(kind: &str) -> bool {
    matches!(
        kind.trim().to_ascii_lowercase().as_str(),
        "a" | "ac" | "acv" | "acc" | "acvoltage" | "ac current" | "acccurrent" | "accurrent"
    )
}

/// 基于 CFG 生成最小 DMF。
///
/// 仅填充能从 CFG 直接确定的字段，不推断任何工程值（线路参数、拓扑、
/// 通道角色等留空，由模型配置界面人工补全）。
pub fn generate_minimal_dmf(cfg: &Config) -> DmfFile {
    let mut dmf = DmfFile {
        station_name: cfg.header.station.clone(),
        version: "1.0".to_string(),
        reference: "0".to_string(),
        rec_dev_name: cfg.header.recorder.clone(),
        ..Default::default()
    };

    for ch in &cfg.analogs {
        let ext = ch.ext.as_ref();
        let (inferred_type, inferred_flag) =
            crate::infer_default_analog_metadata(&ch.name, &ch.unit);
        let ch_type = ext
            .and_then(|e| e.channel_type.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(inferred_type);
        let flag = ext
            .and_then(|e| e.flag.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(inferred_flag);
        let is_ac = is_ac_channel_type(&ch_type);
        dmf.analogs.push(DmfAnalogChannel {
            idx_cfg: ch.index,
            idx_org: ext.and_then(|e| e.idx_org).unwrap_or(ch.index),
            ch_type,
            flag,
            freq: ext.and_then(|e| e.freq).unwrap_or(cfg.sampling.freq),
            // 交流通道的标幺换算默认值为 au=1、bu=0；其他类型仍保持
            // 未配置状态（0、0），避免伪造直流/其他通道的工程参数。
            au: ext
                .and_then(|e| e.au)
                .unwrap_or(if is_ac { 1.0 } else { 0.0 }),
            bu: ext.and_then(|e| e.bu).unwrap_or(0.0),
            unit: ch.unit.clone(),
            multiplier: 1.0,
            primary: ch.primary,
            secondary: ch.secondary,
            ps: ch.tran_side.as_str().to_string(),
            idx_rlt: 0,
            ph: ch.phase.clone(),
        });
    }

    for ch in &cfg.statuses {
        let ext = ch.ext.as_ref();
        let contact = ext.and_then(|e| e.contact).unwrap_or(ch.contact);
        let (inferred_type, inferred_flag, _) = crate::infer_default_status_metadata(&ch.name);
        let source_reference = ext
            .and_then(|e| e.reference.clone())
            .or_else(|| is_iec61850_reference(&ch.equipment).then(|| ch.equipment.clone()))
            .unwrap_or_default();
        dmf.statuses.push(DmfStatusChannel {
            idx_cfg: ch.index,
            idx_org: ext.and_then(|e| e.idx_org).unwrap_or(ch.index),
            ch_type: ext
                .and_then(|e| e.channel_type.clone())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(inferred_type),
            flag: ext
                .and_then(|e| e.flag.clone())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(inferred_flag),
            contact: if contact == 0 {
                "NormallyOpen".to_string()
            } else {
                "NormallyClosed".to_string()
            },
            src_ref: source_reference,
        });
    }

    dmf
}
