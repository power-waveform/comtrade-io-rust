# Changelog

本文件记录 comtrade-io crate 的变更。格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

解析/写出行为的语义变化（即使签名不变）视为破坏性变更，必须升主版本或次版本并在此说明迁移方式。

## [Unreleased]

## [0.2.1] - 2026-12-23（DatBuilder 组装辅助 · cbase/dat 0.1.1）

### Added（DatBuilder 组装辅助，comtrade-dat 0.1.0 → 0.1.1）

- 新增 `DatBuilder`（`comtrade_dat::DatBuilder`，经根 facade
  `comtrade_io::DatBuilder` 导出）：运行期收到的样本（如继保装置扰动数据
  逐通道累积）按**通道显式命名**组装成 `DatFile`，屏蔽「外层按通道、内层按
  采样点」的列式下标约定。`build()` 保证：各通道采样点数一致（短列无法表达）、
  列序 = 加入序（同一份 CFG 下可重现）、空通道补零到基准长度（协议侧缺通道
  即此形）。`DatFile::builder()` 提供入口。
- 纯新增 API，无破坏性变更；下游无需迁移。

### Changed（仓库工程）

- release 工作流发布列表移除 `comtrade-recognition`（2026-11-10 已迁出至
  ComtradeModelConfigure，残留会导致 tag 触发时解析失败）。
- **comtrade-cbase 0.1.0 → 0.1.1**：0.2.0 期间 `has_inf_section()`（equipment）
  与 `days_in_year/is_leap/days_in_month`（time）由 `pub(crate)` 提升为 `pub`，
  但版本号未升——导致独立发布 comtrade-inf / comtrade-dfr 时，crates.io 上的
  cbase 0.1.0 缺这些符号、编译失败（发布验证按 crates.io 依赖解析，不走本地
  path）。本次补升并同步全部 10 处依赖声明为 `version = "0.1.1"`。
  纯可见性提升，无行为变化。

## [0.2.0] - 2026-12-02（CFG 字段规范化 · 时间工具归口 · 公共绕组）

### Added（变压器绕组位置新增公共绕组，2026-12-02）

- `cbase::equipment::WindingLocation` 新增 `Public` 变体：`parse` 接受 `Public`/`P`（大小写不敏感），
  `as_str` 输出 `Public`，`ta_id_indices` 返回空（规范无公共侧分支序号），新增
  `has_inf_section()`（`Public` 为 `false`）。
- **破坏性变更**：`WindingLocation` 是 `pub enum`，下游对该枚举做穷尽 `match` 的代码需补分支
  （`wave` / `fault-analysis` / `ComtradeModelConfigure` 已按非穷尽方式处理，故本次无代码改动）。
- **INF 限制**：DL/T 553 的 INF 段只有 `H_`/`M_`/`L_`，公共绕组无对应段。`inf/builder.rs`
  三处（`_PARAM` / `TA_Id_#N` / `_TV_CHNS`）改为按 `has_inf_section()` 过滤，导出 INF 时跳过
  公共绕组（DMF 不受影响，`location="Public"` 为字符串透传）。属已知有损场景。

### Changed（时间工具归口，2026-12-02）

- `crates/dfr` 删除本地的 `days_in_year` / `is_leap` / `days_in_month` 副本，改用
  `cbase::time` 的同名实现（`cbase` 中三者由 `pub(crate)` 提升为 `pub`）。此前同一组公历
  计算在 `cbase` 与 `dfr` 各有一份，违反「通用能力只实现一次」的既定约定；两者行为一致
  （非法月份均返回 0），无行为变化。
- 验证：`cargo test -p comtrade-dfr -p comtrade-cbase --offline` 通过；`cargo check --workspace` 通过。

### Changed（CFG 通道字段规范化，2026-11-30）

- **解析行为变化**：`comtrade-cfg` 0.1.1 在 `from_cfg_line` 读取阶段规范化通道字段：
  ① 通道名为空时按序号回填 `模拟量<index>` / `开关量<index>`（`fallback_channel_name`）；
  ② 相别经 `normalize_phase` 归一化——`X` 与 `UL` 归为 `L` 相，非 `{A,B,C,N,L}`
  的非法值归为 `""`（无）。两个函数经 cfg lib 与根 facade 公开导出。
- **迁移方式**：下游读取 `Config.analogs[].name/phase`、`Config.statuses[].name/phase`
  的代码将拿到非空名与枚举内相别。此前依赖空名判断"备用通道"或依赖原始相别
  字符串（如 `X`）做分支的逻辑需改用归一化后的值；备用通道判定建议改看
  `cfg` 的 `AnalogReserveRules.empty_name` 在识别层处理。CFG 写出格式不变。
- 影响范围：wave / wave-server / fault-analysis / CMC 均经 git main 无 version
  约束引用，只需 `cargo update -p comtrade-cfg` 或重新 fetch 即可跟随。

### Changed（仓库归属，2026-11-10）

- **识别规则 crate 迁出本仓库**：`crates/recognition/`（包名
  `comtrade-recognition` v0.2.0、lib 名 `recognition`）已物理迁入同级独立仓库
  `ComtradeModelConfigure/crates/cmc-recognition/`，旧目录已删除。根
  `Cargo.toml` 的 `members = ["crates/*"]` 通配自动不再包含它；根 facade
  原本就不依赖、不 re-export 该 crate，故解析、序列化、导出 API 与版本号
  均无变化，**本库功能与行为不变**。
- **下游迁移方式**：把 `comtrade-recognition` 依赖源改为新仓库的 git 主源
  `ssh://git@git.sduept.com/powerwaveform/comtrade-model-configure.git`
  （2026-11-10 第五轮远端创建后已生效；各工作区 `[patch]` 按源拆分指向本地
  工作副本），**保留 `package = "comtrade-recognition"` 键**（lib 名仍是短名
  `recognition`）；Rust 源码无需改动，只需重生成 `Cargo.lock`。切换与回退
  步骤见 `ComtradeModelConfigure/README.md` §2。
- 识别规则此后由 `ComtradeModelConfigure` 独立发版，变更记录在
  `ComtradeModelConfigure/CHANGELOG.md`；本文件保留 0.2.0 及更早的历史条目，
  不改写历史。

## [0.2.0] - 2026-11-04

> 本版本仅升级 `comtrade-recognition`（0.1.0 → 0.2.0，备用判定行为变化按
> 语义化版本升次版本）；workspace 其余 crate 维持 0.1.0 不变。

### Changed

- **「通用占位名」备用规则扩展「电流组N / 电压组N」占位**：录波器把未接入
  设备模型的备用接线按组号+相别命名（如 2_comtrade 的电流组1~27、电压组
  1~12，真实设备通道另用全名），与「母线N/线路N」同性质。正则由
  `^(母线|线路)\d+(?:_|相|$)` 扩展为
  `^(?:母线|线路|电流组|电压组)\d+(?:[\s_\-]|相|$)`（分隔符同时允许空格/连
  字符）。桌面与网页端打开文件时的备用判定、`generate` 识别的 DMF 排除表
  一并生效。实测 2_comtrade：备用通道由 0 增至 132（电流组/电压组占位全部
  判备用），使用中 28 个均为真实设备通道；1858_11125 无电流组/电压组命名，
  备用集合不变（48）。

### Added

- **recognition 备用判定新增「通用占位名」规则**（默认启用，可在识别规则文件中
  单独关闭）：录波器对**未接线通道**常以「母线N / 线路N + 相别」占位命名
  （无厂站/电压等级前缀，采样值恒为噪声级），现按正则
  `^(母线|线路)\d+(?:_|相|$)` 判为备用通道——不纳入设备归组、不写 DMF，
  波形「仅使用模拟量通道」过滤随 `is_reserved_analog` 自动生效。
  实测 1858_11125：母线3/4、线路3-12 共 16 个占位通道判为备用，非备用
  通道由 64 收窄为 16（500kV 两条实际线路的电压/电流）。带厂站或电压等级
  前缀的真实设备名（如「500kV某某线」）不受影响。

- **`cbase::time` 新增完整的时间换算与格式化 API**（统一各消费方的重复实现）：
  - 新增 `time::epoch` 模块：`days_from_civil`（Howard Hinnant 民用历法换算，
    对 1970 年之前返回负值）、`to_epoch_micros`（时间戳 → 自 **Unix 纪元**起的
    微秒数）、`diff_micros`（两时间戳差，可为负）；
  - `time::format` 新增 `format_absolute`（`YYYY/MM/DD HH:MM:SS.ffffff`）、
    `format_millis`（毫秒精度）、`format_offset_from`（起点 + 偏移微秒 →
    `Option<String>`，越界为 `None`）、`format_offset_from_millis`（`f64` 偏移，
    异常回退 `-`）；原有 `format_cfg`（CFG 标准格式）保持不变；
  - `Timestamp` 新增方法 `to_unix_micros` / `from_unix_micros` / `diff_micros`。
- 根 facade（`comtrade_io`）re-export 上述全部内容，并额外导出 `time` 模块本身
  （既可 `use comtrade_io::{format_absolute, to_epoch_micros};`，
  也可 `use comtrade_io::time::*;`）。

  > **两套纪元不要混用**：`to_epoch_micros` / `format_absolute` 一族用 **Unix 纪元**
  > （面向对外展示，1970 年前为负值）；`Timestamp::add_micros` 仍用**公元 1 年纪元**
  > （仅相对偏移加减，不支持负偏移，越界返回 `None`），其语义与实现均未改动。

### Changed

- `cbase` 的 `time` 模块由「仅解析 + `format_cfg`」扩展为完整的解析 / 换算 /
  格式化入口；`TimeInfo` 等既有结构与解析行为**不变**。

### Migration

- `fault-analysis`（0.5.1 起）与 `wave-tauri` 原本各自实现了一份
  `days_from_civil` / `to_epoch_micros` / `format_*`，现统一改用
  `comtrade_io::time`：
  - `fault-analysis::status_signal::timeutil` **已删除**，请改用
    `comtrade_io::time::{format_absolute, format_offset_from, to_epoch_micros}`；
  - `wave-tauri` 的 `crate::timeutil` 保留为薄封装（签名不变，便于调用点
    平滑过渡）；其 `format_offset_from(&Timestamp, f64) -> String` 与上游
    `comtrade_io::time::format_offset_from(&Timestamp, i64) -> Option<String>`
    的差异仅在异常回退方式（`"-"` vs `None`）。

- `comtrade-recognition` 新增**一次设备 ↔ 二次通道关联** API：
  - `equipment_channels(ct, rules) -> EquipmentChannels`：解析顺序为
    ① Comtrade 的 `equipment`（DMF 优先 / INF 兜底，解析层已合并，权威定义）→
    ② 无设备配置时用人工识别规则兜底（`missing_config = true` + `warnings` 提示）→
    ③ 均无命中返回 `Err`；
  - `has_equipment_config(ct)`：判断是否携带 DMF/INF 设备配置，供分析入口
    给出「缺少配置」提示；
  - `DeviceChannels { kind, index, name, analog_channels, status_channels }`：
    单个设备的关联通道（CFG 1 基通道号，含 acv/currents 结构化通道组展开）；
  - `EquipmentChannels { devices, source, missing_config, warnings }`。
- `comtrade-recognition` 新增**分析配置类 API**（配置推导业务从
  `fault-analysis::analysis` 下沉至此，主流程不再兜底）：
  - `rate_secondary(secondary)`：CT 额定二次电流缺省规则（非 1/5 按 1）；
  - `phase_channel(ct, want_voltage, phase)` / `a_phase_channel(ct, want_voltage)`：
    按单位与相别选取模拟量通道；
  - `derive_ratios(ct) -> Result<DerivedRatios, String>`：CT/PT 变比与额定二次
    电流推导，**不做兜底**（缺通道或 `secondary` 为 0、比值非有限时返回 `Err`）；
  - `device_name(ct) -> Option<String>`：设备名（首个一次设备名 → 站名 → `None`，
    不兜底占位名）；
  - `analysis_config(ct, rules) -> Result<AnalysisConfig, String>`：汇总进入
    故障分析所需配置（设备名 + 变比 + **权威**设备关联），任一缺失/有误即
    返回 `Err` 并说明缺失项——仅识别规则兜底结果视为「缺少 DMF/INF 配置」。
- `comtrade-recognition` 新增 **`analog_rules` 模块**（模拟量通道名称识别，
  与开关量规则独立）：`analog_normalize`（全角/kV/罗马数字统一 + 电压单位
  `Ⅴ` 还原 + 空白压缩）、`analog_match_spare_rule`（11 条备用判定）、
  `analog_extract_equipment`（13 类一次设备名称提取，含前置过滤与输出
  抑制）、`analog_is_simplified_file` / `analog_simple_group_name`（简化名
  文件分组，**须按文件粒度传入标志**）；`generate()` 的模拟量归组已接入该
  引擎（提取的设备名参与母线/线路/主变归组，备用通道不参与归组且被监视
  元件保持为空）。规则数据源：`analog-channel-rules-config.json`（依据
  Q/GDW 11010-2013，49,608 行人工核查样本回放：备用判定 2,918 条、设备
  提取 43,745 条）。
- `comtrade-recognition` 新增 **`extract_channels(ct, rules) -> ExtractedChannels`**：
  通道提取入口——按规则识别并**在内存中自动生成 DMF（不保存 DMF 文件）**，
  结构化输出模拟量（通道标识/名称/相别/单位/一次设备/录波设备名称/文件路径）
  与开关量（通道标识/名称/相别/一次设备/DMF 类型/DMF 标识/录波设备名称/文件
  路径）两类通道；备用通道带 `spare` 标志、被监视元件为空。


（待定）

## [0.1.0] - 2026-09-17

首个成功发布到 crates.io 的版本。上一个打 tag 的 `0.0.3` 仅为内部开发里程碑，从未对外发布（发布流程当时有缺陷）；本版本在保留其全部内容的基础上，修复发布并统一对外版本号。

### Fixed

- 修复 crates.io 自动发布失败：多包 workspace 下根包 `cargo publish` 被拒，因全部子 crate 依赖仅声明 `path` 而无 `version`（cargo 报
  `all dependencies must have a version requirement specified when publishing`）。为每个子 crate 依赖补 `version`，与 `path` 并存——本地构建走 `path`，发布时由 cargo 移除 `path` 改用 crates.io 上的对应版本解析。
- `release` workflow 由单次 `cargo publish` 改为按依赖拓扑序逐个 `cargo publish -p` 发布全部 12 个 crate：
  `cbase → cfg → dat → dmf → inf → cff → dfr → model → export → edit → comtrade-io → recognition`。
  父 crate 只在被其依赖的子 crate 上线后才发布，避免解析到 crates.io 上的缺失版本。
- 版本号由 `0.0.3` 统一升为 `0.1.0`（全 workspace 各 crate 与 `recognition` 对齐），作为首个正式对外发布版本；每位使用方以
  `comtrade-io = "0.1"`（或其任意子 crate 名）从 crates.io 拉取。
- 修复子 crate 短名在 crates.io 被占用：`cfg` / `dat` / `model` / `inf` / `cff` / `dfr` / `export` / `edit` / `cbase` 等通用短名
  早被别家注册，无法作为独立 crate 发布。子 crate 的**注册名（package name）**统一加 `comtrade-` 前缀（`comtrade-cfg` /
  `comtrade-dat` / …），而 **lib crate 名保持短名**（`cfg` / `dat` / …）——因此 Rust 代码 `use cfg::…`、根 facade 的 re-export
  均无需改动；依赖声明 key 则同步对齐新注册名（`comtrade-cfg = "0.1"`）。消费方可整体依赖 `comtrade-io`，也可单独依赖任一
  `comtrade-*` 子 crate 并按短名 `use`。

## [0.0.3] - 2026-09-17

### Changed

- **仓库重构为多 crate Cargo workspace**：CFG / DAT / INF / DMF / CFF / DFR / 导出 / 编辑
  拆分为 `crates/` 下的独立 crate（`cbase` / `cfg` / `dat` / `dmf` / `inf` / `cff` / `dfr` /
  `model` / `export` / `edit` / `recognition`）。根包 `comtrade-io` 降为纯 facade，
  re-export 全部子 crate。应用层既可整体依赖根包，也可单独依赖某一子 crate
  （如仅用 `cfg`、仅用 `dat`）。各子 crate 依赖方向为有向无环图，无环形依赖。
- 子 crate 命名去掉 `comtrade-` 前缀（如 `comtrade-cfg` → `cfg`）；`comtrade-recognition`
  更名 `recognition`。对外根包接口名不变，应用层无需改动。
- 版本统一为 `0.0.3`（`recognition` 由 `0.1.0` 对齐）。
- **导出与编辑能力 trait 化**：`save` / `save_with` / `to_csv` / `to_json` 改为
  `Export` trait（`export` crate）为 `Comtrade` 提供；`set_analog_column` /
  `set_status_column` / `remove_channel` / `insert_analog_channel` /
  `insert_status_channel` / `crop_rows` 改为 `DataEdit` trait（`edit` crate）。
  消费方（wave-tauri `data_edit.rs`）导入 `comtrade_io::{Export, DataEdit}` 即可。
- **大文件按功能拆分**：`cfg` 抽出 `version` / `data_type` / `tran_side` / `reference`
  独立模块，`channel.rs` 只保留通道模型；`inf` / `dmf` / `dat` / `time` / `equipment`
  等也按职责拆分，避免单文件数百上千行。全部逻辑原样搬迁，无解析/序列化语义差异。
- **内联测试拆分**：cfg / dat 等 crate 的 `#[cfg(test)]` 测试移到各自 `tests/`
  集成测试目录，生产文件不再混测试代码。测试数量与通过率不变。

### Added


- 波形数据编辑写入口：`DataEdit` trait 提供 `set_analog_column` / `set_status_column`
  （按列替换工程值/状态值，校验长度与取值）、`remove_channel` / `insert_analog_channel` /
  `insert_status_channel`（增删通道时原子同步 CFG 通道定义、计数与 DAT 列并重编号 1 基
  index）、`crop_rows`（保留 `[start,end)` 行区间并重算采样段）。`Comtrade` 另提供
  `to_cff_bytes` / `write_cff`（CFF 单文件便捷写出，封装 `CffFile::encode`）。
  新增 `ChannelKind` 枚举。编辑只改采样数据与通道定义，不重建设备拓扑（`equipment`），
  设备组引用由调用方负责。为 wave-tauri 波形数据编辑功能（方案 §4）提供底层写能力。
- 公开导出 `DmfAnalogChannel` 与 `DmfStatusChannel`（原先仅 `DmfFile` 可见），
  供调用方（wave-tauri 模型加载链）基于 CFG 构造最小 DMF。
- CFG/INF 通道 `ccbm` / `Monitored_Component` 兼容：对 `MUSV...$...`、
  `SVOUT...$...`、`PTRC$...`、`TCTR$...` 等 IEC 61850 源引用不再作为被监视元件参与
  设备归组，解析时转存到通道扩展 `reference` 字段；生成 DMF 时开关量的 `srcRef`
  保留该引用。
- 仓库改为 Cargo workspace，新增 `recognition` crate，集中提供模拟量/开关量
  通道识别、备用通道判定、母线/线路/主变基础归组和 CFG→DMF 会话模型生成；
  `wave-tauri` 改为直接依赖该 crate，不再维护识别算法副本。
- 模拟量与开关量采用独立备用规则。模拟量默认识别变比为 1、空名称、备用/模拟量/
  电压/电流及 Ua/Ub/Uc/Ia/Ib/Ic 占位名称；开关量默认识别备用/开关量/开关占位名称；
  两类均支持仅由空格和数字组成的占位名称。
- 识别规则配置缺失、损坏或版本不支持时自动回退内置默认规则；人工导入仍使用严格
  校验，避免无效文件被当作成功导入。规则格式升级到 v2，v1 配置加载时自动补齐
  分类型备用规则并升级内存格式，不覆盖已有自定义规则。
- DMF 模拟通道读取时，若交流通道省略 `au` 属性，按标准默认值补为 `1.0`；
  `bu` 和 `idx_rlt` 缺省仍分别为 `0.0` 和 `0`。显式写入的 `au`（包括 0）保持原值。
  `DmfAnalogChannel` 新增 `idx_rlt` 关联通道字段；DMF 解析兼容 `idx_rlt` 与早期
  `idx_rl` 拼法，写出统一使用 `idx_rlt`，不再固定为 0。

## [0.0.2] - 2026-08-31

### Changed

- 公开 API 命名规范化：`DatFile::get_analog_samples` / `get_status_samples`
  去掉 `get_` 前缀，改为 `analog_samples` / `status_samples`（签名不变）。
  调用方（wave-tauri、wave-server）已同步迁移。
- `Line.bus_id` 等设备模型字段维持 `String` 类型（与 Python 版的
  `bus_index: int` 不同，属于已知模型差异，见 wave-tauri 任务记录）。

### Known Issues

- 设备模型弱于 Python 版 comtrade-io：缺 `ACVBranch` / `ACCBranch` /
  `Impedance` / `Capacitance` / `MutualInductance` / `WindGroup` / `Igap`，
  模型编辑器所需可编辑字段待后续版本补充。

## [0.0.1] - 2026-08

### Added

- CFG / DAT / INF / DMF / CFF（单文件复合）全双向读写；DFR 只读。
- DAT 四种数据格式（ASCII / BINARY / BINARY32 / FLOAT32）解析与互转。
- `Comtrade::from_path` 按扩展名自动分派：`.cff` / `.dfr` 单文件模式，
  其余按 `parent + stem` 定位兄弟文件（INF/DMF/HDR 自动探测）。
- 列式存储（DAT 按通道列），`analog_channel` / `changed_statuses` 等
  按列访问 API。
- 往返保真：各格式 `parse → serialize → reparse` 语义等价，未知内容保留原文。
- 统一 `Error` 枚举，解析错误携带行号/偏移，对外不 panic。
- JSON / CSV 导出（手写实现，不依赖 serde / chrono）。
- GBK 编解码（`encoding_rs`）；可选 `gbk-builtin` feature 提供不完整的
  精简内置实现（CJK 区间解码为 `U+FFFD`，仅供实验）。

[Unreleased]: https://github.com/PowerWaveForm/comtrade-io-rust/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/PowerWaveForm/comtrade-io-rust/compare/v0.0.3...v0.1.0
[0.0.3]: https://github.com/PowerWaveForm/comtrade-io-rust/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/PowerWaveForm/comtrade-io-rust/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/PowerWaveForm/comtrade-io-rust/releases/tag/v0.0.1