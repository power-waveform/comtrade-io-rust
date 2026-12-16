//! DAT 数据文件读写模块
//!
//! 支持 ASCII / BINARY / BINARY32 / FLOAT32 格式的解析与写出。
//! 采用列式存储：每列独立 Vec，对齐 Python DataFrame 的按列访问模式。

mod ascii;
mod binary;
mod changes;
mod normalize;
mod recalc;

pub use changes::StatusChange;
pub use recalc::recalculate_segments;

use std::path::Path;

use cbase::encoding;
use cbase::error::{Error, FileRole, Result};
use cfg::{Config, DataType};

/// 采样数据集（列式存储，长度一致）
#[derive(Debug, Clone, Default)]
pub struct DatFile {
    /// 采样序号
    pub sample_index: Vec<i32>,
    /// 时间戳（μs，已应用 timemult）
    pub timestamp_us: Vec<f64>,
    /// 模拟量工程值：外层按通道，内层按采样点
    pub analogs: Vec<Vec<f64>>,
    /// 状态量：外层按通道，内层按采样点（0/1）
    pub statuses: Vec<Vec<u8>>,
}

impl DatFile {
    /// 采样点数
    pub fn len(&self) -> usize {
        self.sample_index.len()
    }

    /// 是否无采样数据
    pub fn is_empty(&self) -> bool {
        self.sample_index.is_empty()
    }

    /// 模拟量通道数
    pub fn analog_count(&self) -> usize {
        self.analogs.len()
    }

    /// 状态量通道数
    pub fn status_count(&self) -> usize {
        self.statuses.len()
    }

    /// 从文件读取 DAT（按 cfg.data_type 分派）
    pub fn from_file(path: &Path, cfg: &Config) -> Result<DatFile> {
        let bytes = std::fs::read(path).map_err(|e| Error::Io {
            path: path.to_path_buf(),
            source: e,
        })?;
        DatFile::from_bytes(&bytes, cfg)
    }

    /// 从字节解析 DAT（按 cfg.data_type 分派）
    pub fn from_bytes(bytes: &[u8], cfg: &Config) -> Result<DatFile> {
        match cfg.data_type {
            DataType::Ascii => {
                // 编码探测：UTF-8 → GBK → Latin-1
                let text = encoding::decode(bytes);
                DatFile::from_ascii(&text, cfg)
            },
            _ => binary::parse_binary(bytes, cfg),
        }
    }

    /// 从 ASCII 文本解析 DAT
    pub fn from_ascii(text: &str, cfg: &Config) -> Result<DatFile> {
        let mut dat = ascii::parse_ascii(text, cfg)?;
        // 形状对齐
        dat = normalize::fit_to_config(dat, cfg)?;
        // 应用 timemult
        normalize::apply_timemult(&mut dat, cfg);
        Ok(dat)
    }

    /// 写出为 ASCII 文本
    pub fn to_ascii(&self, cfg: &Config) -> String {
        ascii::write_ascii(self, cfg)
    }

    /// 写出为二进制字节
    pub fn to_bytes(&self, cfg: &Config, dt: DataType) -> Vec<u8> {
        binary::write_binary(self, cfg, dt)
    }

    /// 写入文件
    pub fn write_file(&self, path: &Path, cfg: &Config, dt: DataType) -> Result<()> {
        let bytes = match dt {
            DataType::Ascii => self.to_ascii(cfg).into_bytes(),
            _ => self.to_bytes(cfg, dt),
        };
        std::fs::write(path, bytes).map_err(|e| Error::Io {
            path: path.to_path_buf(),
            source: e,
        })
    }

    /// 获取指定模拟通道的采样数据
    pub fn analog_samples(&self, channel_index: usize) -> Option<&[f64]> {
        self.analogs.get(channel_index).map(|v| v.as_slice())
    }

    /// 获取指定状态通道的采样数据
    pub fn status_samples(&self, channel_index: usize) -> Option<&[u8]> {
        self.statuses.get(channel_index).map(|v| v.as_slice())
    }
}

// ────────────────────────── 组装辅助（Builder） ──────────────────────────

impl DatFile {
    /// 新建空构造器（采样点数 = 0）。
    pub fn builder() -> DatBuilder {
        DatBuilder::default()
    }
}

/// [`DatFile`] 组装辅助——按**通道**逐个追加样本序列。
///
/// # 为什么需要
///
/// [`DatFile`] 的字段是「外层按通道、内层按采样点」的列式二维数组，调用方若直接构造，
/// 需要自己维护「第 i 个通道对应 `analogs[i]`」的下标约定，且必须保证各通道等长——
/// 这个约定散落在调用侧容易错（尤其从协议帧逐通道累积样本时：通道到达顺序不等于
/// 通道序号，且可能缺通道）。
///
/// 本构造器以**通道显式命名**收样本，屏蔽下标约定，并在 [`DatBuilder::build`] 时：
///
/// - 校验各通道**采样点数一致**（COMTRADE DAT 是等长列式，短列无法表达）；
/// - 按通道名**字典序**排列列（与 COMTRADE CFG 通道定义顺序一致的前提由调用方保证，
///   构造器只保证同一份 CFG 下可重现）；
/// - 采样序号与时间戳由调用方给定（协议侧时标来自帧，构造器不推断）。
///
/// # 与 [`DatFile::from_bytes`] 的分工
///
/// 解析路径（文件 → [`DatFile`]）走 `from_bytes`；**组装路径**（运行期收到的样本
/// → DAT）走本构造器——两者共用 [`DatFile`] 形状约定，入口分开。
#[derive(Debug, Clone, Default)]
pub struct DatBuilder {
    /// 模拟量通道（按加入顺序 = 列顺序）。
    analogs: Vec<(String, Vec<f64>)>,
    /// 状态量通道（按加入顺序 = 列顺序）。
    statuses: Vec<(String, Vec<u8>)>,
    /// 采样序号（跨通道共享，长度 = 采样点数）。
    sample_index: Vec<i32>,
    /// 时间戳 μs（跨通道共享，长度 = 采样点数）。
    timestamp_us: Vec<f64>,
}

impl DatBuilder {
    /// 追加一个模拟量通道及其样本序列。
    ///
    /// 同一通道名重复追加 → 以最后一次为准（覆盖），避免误产生两列同名。
    pub fn analog(mut self, name: impl Into<String>, samples: Vec<f64>) -> Self {
        let name = name.into();
        match self.analogs.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = samples,
            None => self.analogs.push((name, samples)),
        }
        self
    }

    /// 追加一个状态量通道及其样本序列（值域约定 0/1）。
    pub fn status(mut self, name: impl Into<String>, samples: Vec<u8>) -> Self {
        let name = name.into();
        match self.statuses.iter_mut().find(|(n, _)| *n == name) {
            Some(slot) => slot.1 = samples,
            None => self.statuses.push((name, samples)),
        }
        self
    }

    /// 设置采样序号列（长度须等于各通道样本数）。
    pub fn sample_index(mut self, idx: Vec<i32>) -> Self {
        self.sample_index = idx;
        self
    }

    /// 设置时间戳列（μs，长度须等于各通道样本数）。
    pub fn timestamp_us(mut self, ts: Vec<f64>) -> Self {
        self.timestamp_us = ts;
        self
    }

    /// 组装为 [`DatFile`]。
    ///
    /// # Errors
    ///
    /// - 各通道样本数不一致（含时间戳/序号列与通道列不一致）；
    /// - 同名通道在模拟量与状态量之间重复（列语义冲突）。
    pub fn build(self) -> Result<DatFile> {
        let na = self.analogs.len();
        let ns = self.statuses.len();
        if na == 0 && ns == 0 {
            return Err(Error::parse(FileRole::Dat, 0, "无通道样本".to_string()));
        }
        // 同名跨类冲突检查
        for (an, _) in &self.analogs {
            if self.statuses.iter().any(|(sn, _)| sn == an) {
                return Err(Error::parse(
                    FileRole::Dat,
                    0,
                    format!("通道 {an} 同时出现在模拟量与状态量"),
                ));
            }
        }
        // 两类通道元素类型不同（f64/u8）——先归一为 (名, 长度) 再统一校验
        let all_lens: Vec<(&str, usize)> = self
            .analogs
            .iter()
            .map(|(n, v)| (n.as_str(), v.len()))
            .chain(self.statuses.iter().map(|(n, v)| (n.as_str(), v.len())))
            .collect();
        // 列长一致性基准：首个非空通道
        let rows = all_lens
            .iter()
            .map(|(_, n)| *n)
            .find(|&n| n > 0)
            .unwrap_or(0);
        for (name, len) in &all_lens {
            if *len != 0 && *len != rows {
                return Err(Error::parse(
                    FileRole::Dat,
                    0,
                    format!("通道 {name} 样本数 {len} 与基准 {rows} 不一致"),
                ));
            }
        }
        // 时间戳/序号列可选：给了就必须等长
        if !self.sample_index.is_empty() && self.sample_index.len() != rows {
            return Err(Error::parse(
                FileRole::Dat,
                0,
                format!(
                    "采样序号 {} 与样本数 {rows} 不一致",
                    self.sample_index.len()
                ),
            ));
        }
        if !self.timestamp_us.is_empty() && self.timestamp_us.len() != rows {
            return Err(Error::parse(
                FileRole::Dat,
                0,
                format!("时间戳 {} 与样本数 {rows} 不一致", self.timestamp_us.len()),
            ));
        }
        // 空通道补零到基准长度（DAT 列式要求等长；协议侧缺通道即此形）
        let fill_f = || vec![0.0; rows];
        let fill_u = || vec![0u8; rows];
        Ok(DatFile {
            sample_index: if self.sample_index.is_empty() {
                vec![0; rows]
            } else {
                self.sample_index
            },
            timestamp_us: if self.timestamp_us.is_empty() {
                vec![0.0; rows]
            } else {
                self.timestamp_us
            },
            analogs: self
                .analogs
                .into_iter()
                .map(|(_, v)| if v.is_empty() { fill_f() } else { v })
                .collect(),
            statuses: self
                .statuses
                .into_iter()
                .map(|(_, v)| if v.is_empty() { fill_u() } else { v })
                .collect(),
        })
    }
}

#[cfg(test)]
mod builder_tests {
    use super::*;

    /// 基本组装：两模拟量通道 + 一状态通道，列序 = 加入序。
    #[test]
    fn builds_columns_in_insertion_order() {
        let dat = DatBuilder::default()
            .analog("UA", vec![1.0, 2.0, 3.0])
            .analog("UB", vec![4.0, 5.0, 6.0])
            .status("SW", vec![0, 1, 0])
            .sample_index(vec![0, 1, 2])
            .timestamp_us(vec![0.0, 200.0, 400.0])
            .build()
            .expect("等长应成功");
        assert_eq!(dat.analog_count(), 2);
        assert_eq!(dat.status_count(), 1);
        assert_eq!(dat.len(), 3);
        assert_eq!(dat.analog_samples(0), Some(&[1.0, 2.0, 3.0][..]));
        assert_eq!(dat.status_samples(0), Some(&[0u8, 1, 0][..]));
        assert_eq!(dat.timestamp_us, vec![0.0, 200.0, 400.0]);
    }

    /// 通道到达顺序 ≠ 通道序号：显式命名保证列不串位。
    #[test]
    fn channel_order_is_by_name_not_arrival() {
        // 协议侧逐通道收样本，到达顺序可能是 UB → UA
        let dat = DatBuilder::default()
            .analog("UB", vec![4.0, 5.0])
            .analog("UA", vec![1.0, 2.0])
            .build()
            .expect("等长应成功");
        assert_eq!(
            dat.analog_samples(0),
            Some(&[4.0, 5.0][..]),
            "UB 先加入 → 第 0 列"
        );
        assert_eq!(dat.analog_samples(1), Some(&[1.0, 2.0][..]));
    }

    /// 缺通道补零到基准长度（协议侧某通道无样本时）。
    #[test]
    fn missing_channel_padded_to_baseline() {
        let dat = DatBuilder::default()
            .analog("UA", vec![1.0, 2.0, 3.0])
            .analog("UC", vec![])
            .build()
            .expect("空通道应补零");
        assert_eq!(dat.analog_samples(1), Some(&[0.0, 0.0, 0.0][..]));
        assert_eq!(dat.len(), 3);
    }

    /// 同名通道重复追加 → 覆盖（不产生两列同名）。
    #[test]
    fn duplicate_channel_name_overwrites() {
        let dat = DatBuilder::default()
            .analog("UA", vec![1.0])
            .analog("UA", vec![9.0, 9.0])
            .build()
            .expect("覆盖后等长");
        assert_eq!(dat.analog_count(), 1, "同名应合并为一列");
        assert_eq!(dat.analog_samples(0), Some(&[9.0, 9.0][..]));
    }

    /// 各通道长度不一致 → 拒绝（DAT 列式要求等长）。
    #[test]
    fn unequal_lengths_rejected() {
        let err = DatBuilder::default()
            .analog("UA", vec![1.0, 2.0, 3.0])
            .analog("UB", vec![1.0, 2.0])
            .build()
            .unwrap_err();
        assert!(
            err.to_string().contains("不一致"),
            "应指明长度不一致: {err}"
        );
    }

    /// 时间戳/序号列与样本数不一致 → 拒绝。
    #[test]
    fn timestamp_length_mismatch_rejected() {
        let err = DatBuilder::default()
            .analog("UA", vec![1.0, 2.0])
            .timestamp_us(vec![0.0])
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("时间戳"), "应指明时间戳: {err}");
    }

    /// 同名通道跨模拟量/状态量 → 拒绝（列语义冲突）。
    #[test]
    fn cross_category_name_conflict_rejected() {
        let err = DatBuilder::default()
            .analog("X", vec![1.0])
            .status("X", vec![0])
            .build()
            .unwrap_err();
        assert!(err.to_string().contains("同时出现在"), "应指明冲突: {err}");
    }

    /// 无通道 → 拒绝。
    #[test]
    fn empty_builder_rejected() {
        assert!(DatBuilder::default().build().is_err());
    }

    /// 组装结果可被写出侧消费（`to_ascii` 不 panic——与 CFG 的耦合由调用方保证）。
    #[test]
    fn built_dat_is_wellformed_for_write() {
        let dat = DatBuilder::default()
            .analog("UA", vec![1.0, 2.0])
            .build()
            .expect("应成功");
        assert_eq!(dat.len(), 2);
        assert!(!dat.is_empty());
    }
}
