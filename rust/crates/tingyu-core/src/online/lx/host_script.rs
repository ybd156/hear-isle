//! 宿主脚本定位：让 rust 工作树**自带** `host.mjs`。
//!
//! # 为什么要有这一层
//!
//! 原来 `LxConfig::host_script` 的默认值是相对 **CWD** 的 `"lxhost/host.mjs"`，
//! 而 rust 工作树里从来没有这个文件（那份脚本一直住在同仓的 Go 目录
//! `tingyu/lxhost/`）。结果：从 `rust/` 起服务时 node 后端必然 `spawn` 失败，
//! 依赖宿主的一切能力（自定义源取链、`/list` 探测）全部不可用 —— 这不是
//! 环境噪音，是包没带自己的资产。
//!
//! 现在脚本随二进制一起编译进来（[`EMBEDDED_HOST_SCRIPT`]），并按四级顺序
//! 找它的落地位置，任何一级命中就够用。
//!
//! # 四级解析顺序（顺序即优先级，理由逐条写在下面）
//!
//! 1. **`TINGYU_LX_HOST` / 显式配置**：人明确指定的路径优先，调试和
//!    「换个宿主试试」都靠它；显式给了但文件不存在时**不报错**，继续往下找
//!    （否则一个笔误就让整个通道判死，比回退更糟）。
//! 2. **`<data_dir>/lxhost/host.mjs`**：数据目录里的副本，持久、用户可改；
//!    也是第 4 级落盘的目标位置。放在 exe 之前是因为部署时 exe 目录常常
//!    只读（容器镜像、Program Files），而 data dir 一定可写。
//! 3. **`<exe 同级>/lxhost/host.mjs`**：老部署布局（脚本和可执行文件一起
//!    打包分发），保持向后兼容。
//! 4. **内嵌**：`include_str!` 的正文写到 `<data_dir>/lxhost/host.mjs`。
//!    落到这一级说明前三级都没有，属于首次启动的正常路径，不是异常。
//!
//! 解析结果只含路径与来源，**永远不含脚本正文**：39 KB 的 JS 不进日志、
//! 不进错误文案（[`HostScript::note`] 也只描述路径与原因）。

use std::path::{Path, PathBuf};

/// 内嵌的宿主脚本正文（编译期绑定，随二进制分发）。
///
/// 内容与 `tingyu/lxhost/host.mjs` 逐字节一致（39,464 B），不在此处改写。
pub const EMBEDDED_HOST_SCRIPT: &str = include_str!("../../../assets/lxhost/host.mjs");

/// 宿主脚本在数据目录/部署目录下的子目录名。
pub const HOST_DIR: &str = "lxhost";
/// 宿主脚本文件名。
pub const HOST_FILE: &str = "host.mjs";
/// `LxConfig::host_script` 的出厂默认值（相对 CWD，只在没有别的线索时用）。
pub const DEFAULT_HOST_SCRIPT: &str = "lxhost/host.mjs";
/// 找不到数据目录时，内嵌脚本的兜底落盘位置（系统临时目录下）。
pub const TEMP_HOST_DIR: &str = "tingyu-lxhost";

/// 宿主脚本来源。`as_str` 直接进 `/api/online/setup` 的 `host.source`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostSource {
    /// `TINGYU_LX_HOST` 或显式配置的路径。
    Env,
    /// `<data_dir>/lxhost/host.mjs`。
    Data,
    /// `<exe 同级>/lxhost/host.mjs`。
    Exe,
    /// 内嵌正文落盘。
    Embedded,
}

impl HostSource {
    pub fn as_str(self) -> &'static str {
        match self {
            HostSource::Env => "env",
            HostSource::Data => "data",
            HostSource::Exe => "exe",
            HostSource::Embedded => "embedded",
        }
    }
}

/// 解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostScript {
    /// 解析到的脚本路径（绝对路径，或显式配置里的原始相对路径）。
    pub path: PathBuf,
    /// 来自哪一级。
    pub source: HostSource,
    /// 非致命问题（例如「env 指定的路径不存在，已回退」）。**不含脚本正文**。
    pub note: Option<String>,
}

impl HostScript {
    /// 脚本此刻是否真的在盘上。
    pub fn installed(&self) -> bool {
        self.path.is_file()
    }

    /// 给日志/接口用的一行摘要（路径 + 来源 + 字节数，不含正文）。
    pub fn describe(&self) -> String {
        let size = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        format!(
            "{}（source={} bytes={}）",
            self.path.display(),
            self.source.as_str(),
            size
        )
    }
}

/// 按四级顺序解析宿主脚本路径，必要时把内嵌正文落盘。
///
/// `explicit` 是显式配置（`TINGYU_LX_HOST` 或 `LxConfig.host_script` 被改过
/// 的值），`None` 表示「用户没表态」；`data_dir` 是 `OnlineConfig::data_dir`；
/// `exe_dir` 是可执行文件所在目录（拿不到时传 `None`）。
pub fn resolve_host_script(
    explicit: Option<&Path>,
    data_dir: Option<&Path>,
    exe_dir: Option<&Path>,
) -> HostScript {
    let mut note: Option<String> = None;

    // 1) 显式路径：给了就用，但文件不存在就记一条 note 继续往下找。
    if let Some(raw) = explicit {
        if raw.is_file() {
            return HostScript {
                path: raw.to_path_buf(),
                source: HostSource::Env,
                note,
            };
        }
        note = Some(format!(
            "显式配置的宿主脚本不存在：{}，已按 data/exe/内嵌 继续查找",
            raw.display()
        ));
    }

    // 2) 数据目录里的副本（可写、持久、用户可覆盖）。
    //    旧版内嵌资产落盘的副本带 `@tingyu-lxhost-version` 标记：版本落后时
    //    会被内嵌新版替换（旧文件先备份成 `host.mjs.bak`），否则升级后被
    //    旧宿主脚本绑住，取链会一直踩老 bug。没有标记的文件视为用户自制，
    //    保持原样。
    if let Some(dir) = data_dir {
        let candidate = dir.join(HOST_DIR).join(HOST_FILE);
        if candidate.is_file() {
            if let Some(refresh_note) = refresh_stale_host_copy(&candidate) {
                note = Some(match note {
                    Some(prev) => format!("{prev}；{refresh_note}"),
                    None => refresh_note,
                });
            }
            return HostScript {
                path: candidate,
                source: HostSource::Data,
                note,
            };
        }
    }

    // 3) exe 同级（老的打包部署布局）。
    if let Some(dir) = exe_dir {
        let candidate = dir.join(HOST_DIR).join(HOST_FILE);
        if candidate.is_file() {
            return HostScript {
                path: candidate,
                source: HostSource::Exe,
                note,
            };
        }
    }

    // 4) 内嵌：写到 data dir；data dir 不可用时退临时目录，最后退 exe 同级。
    let targets: Vec<PathBuf> = {
        let mut v = Vec::new();
        if let Some(dir) = data_dir {
            v.push(dir.join(HOST_DIR).join(HOST_FILE));
        }
        v.push(std::env::temp_dir().join(TEMP_HOST_DIR).join(HOST_FILE));
        if let Some(dir) = exe_dir {
            v.push(dir.join(HOST_DIR).join(HOST_FILE));
        }
        v
    };

    let mut last_err = String::new();
    for target in &targets {
        match materialize(target) {
            Ok(()) => {
                tracing::info!(
                    path = %target.display(),
                    bytes = EMBEDDED_HOST_SCRIPT.len(),
                    "LX 宿主脚本来自内嵌资产，已落盘"
                );
                return HostScript {
                    path: target.clone(),
                    source: HostSource::Embedded,
                    note,
                };
            }
            Err(e) => last_err = e,
        }
    }

    // 全写不进去：如实报告，交给 setup 的 missing 去提示（不 panic、不塞正文）。
    let path = targets
        .first()
        .cloned()
        .unwrap_or_else(|| PathBuf::from(HOST_DIR).join(HOST_FILE));
    note = Some(match note {
        Some(prev) => format!("{prev}；内嵌宿主脚本落盘失败：{last_err}"),
        None => format!("内嵌宿主脚本落盘失败：{last_err}"),
    });
    HostScript {
        path,
        source: HostSource::Embedded,
        note,
    }
}

/// 宿主脚本版本标记前缀。内嵌脚本开头带 `// @tingyu-lxhost-version N`。
pub const HOST_VERSION_MARKER: &str = "// @tingyu-lxhost-version ";

/// 从脚本文本前几行里读版本号（只认文件首部的标记行）。
fn shipped_version(text: &str) -> Option<String> {
    text.lines()
        .take(8)
        .find_map(|l| l.trim().strip_prefix(HOST_VERSION_MARKER))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// 数据目录里的副本若是**旧版随包资产**（带版本标记但与内嵌版本不同），
/// 备份旧文件为 `host.mjs.bak` 并用内嵌新版覆盖，返回说明文案；
/// 不是旧版（同版本、无标记的自制文件、读失败）时返回 `None` 且不动文件。
fn refresh_stale_host_copy(path: &Path) -> Option<String> {
    let existing = std::fs::read_to_string(path).ok()?;
    let shipped = shipped_version(EMBEDDED_HOST_SCRIPT)?;
    let found = shipped_version(&existing)?;
    if found == shipped {
        return None;
    }
    let bak = path.with_file_name(format!("{HOST_FILE}.bak"));
    let _ = std::fs::write(&bak, &existing);
    std::fs::write(path, EMBEDDED_HOST_SCRIPT).ok()?;
    Some(format!(
        "数据目录里的宿主脚本是旧版（{found}，当前 {shipped}），已备份为 {} 并更新",
        bak.display()
    ))
}

/// 把内嵌正文写到 `path`（目录不存在就建）。已存在且字节一致则直接返回。
fn materialize(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("建目录 {} 失败：{e}", parent.display()))?;
    }
    // 已有同内容的副本就不重写：避免每次冷启动都动文件（也会打乱 mtime 监控）
    if let Ok(existing) = std::fs::read(path) {
        if existing == EMBEDDED_HOST_SCRIPT.as_bytes() {
            return Ok(());
        }
    }
    std::fs::write(path, EMBEDDED_HOST_SCRIPT)
        .map_err(|e| format!("写 {} 失败：{e}", path.display()))
}

/// 可执行文件所在目录（拿不到时 `None`）。
pub fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

/// `TINGYU_LX_HOST` 的显式值（去空白，空串视为没设）。
pub fn env_host_script() -> Option<PathBuf> {
    std::env::var("TINGYU_LX_HOST")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn tmp(tag: &str) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tingyu-hostscript-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    #[test]
    fn embedded_asset_matches_expected_marker() {
        assert!(
            EMBEDDED_HOST_SCRIPT.len() > 30_000,
            "内嵌宿主脚本太小：{} 字节",
            EMBEDDED_HOST_SCRIPT.len()
        );
        let first = EMBEDDED_HOST_SCRIPT.lines().next().unwrap_or_default();
        assert!(
            first.starts_with("#!/usr/bin/env node") || first.contains("import"),
            "首行不像 node 脚本：{first}"
        );
        assert!(
            EMBEDDED_HOST_SCRIPT.contains("--serve"),
            "宿主脚本应支持 --serve"
        );
    }

    #[test]
    fn falls_through_to_embedded_and_writes_data_dir() {
        let root = tmp("embedded");
        let data = root.join("data");
        let got = resolve_host_script(None, Some(&data), None);

        assert_eq!(got.source, HostSource::Embedded);
        let want = data.join(HOST_DIR).join(HOST_FILE);
        assert_eq!(got.path, want, "内嵌落盘位置应为 <data_dir>/lxhost/host.mjs");
        assert!(want.is_file(), "脚本应被创建");
        let bytes = std::fs::read(&want).expect("读回");
        assert_eq!(bytes.len(), EMBEDDED_HOST_SCRIPT.len(), "字节数应等于内嵌长度");
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("--serve"), "内容应是宿主脚本本体");
        assert!(
            text.lines().next().unwrap_or_default().starts_with("#!/usr/bin/env node"),
            "首行应是 node shebang"
        );
        assert!(got.installed());
        assert!(got.note.is_none(), "首次落盘不该有告警 note");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn data_dir_copy_wins_over_exe_and_embedded() {
        let root = tmp("data-wins");
        let data = root.join("data");
        let exe = root.join("exe");
        std::fs::create_dir_all(data.join(HOST_DIR)).unwrap();
        std::fs::create_dir_all(exe.join(HOST_DIR)).unwrap();
        let data_copy = data.join(HOST_DIR).join(HOST_FILE);
        std::fs::write(&data_copy, "// data copy\n").unwrap();
        std::fs::write(exe.join(HOST_DIR).join(HOST_FILE), "// exe copy\n").unwrap();

        let got = resolve_host_script(None, Some(&data), Some(&exe));
        assert_eq!(got.source, HostSource::Data);
        assert_eq!(got.path, data_copy);
        // 已存在就不该被内嵌正文覆盖
        let text = std::fs::read_to_string(&got.path).unwrap();
        assert_eq!(text, "// data copy\n");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn embedded_asset_carries_shipped_version_marker() {
        let v = shipped_version(EMBEDDED_HOST_SCRIPT).expect("内嵌宿主脚本应带版本标记行");
        assert!(!v.is_empty());
        assert_eq!(
            shipped_version(&format!("{HOST_VERSION_MARKER}{v}\nrest")),
            Some(v)
        );
        assert_eq!(shipped_version("// user copy without marker\n"), None);
    }

    #[test]
    fn stale_shipped_data_copy_is_refreshed_with_backup() {
        let root = tmp("stale-host");
        let data = root.join("data");
        let copy = data.join(HOST_DIR).join(HOST_FILE);
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        std::fs::write(&copy, "#!/usr/bin/env node\n// @tingyu-lxhost-version 1\n// old\n").unwrap();

        let got = resolve_host_script(None, Some(&data), None);
        assert_eq!(got.source, HostSource::Data, "刷新后仍走 data 副本");
        assert_eq!(got.path, copy);
        let note = got.note.expect("应说明刷新了旧版宿主脚本");
        assert!(note.contains("旧版"), "note={note}");
        let text = std::fs::read_to_string(&copy).unwrap();
        assert!(text.contains("--serve"), "应换成内嵌新版正文");
        assert_eq!(text, EMBEDDED_HOST_SCRIPT);
        let bak = std::fs::read_to_string(copy.with_file_name(format!("{HOST_FILE}.bak"))).unwrap();
        assert!(bak.contains("@tingyu-lxhost-version 1"), "旧文件应备份保留");

        // 第二次解析同版本，不再刷新也不再提示
        let again = resolve_host_script(None, Some(&data), None);
        assert_eq!(again.source, HostSource::Data);
        assert!(again.note.is_none(), "同版本不该再报刷新: {:?}", again.note);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn exe_dir_used_when_data_dir_has_nothing() {
        let root = tmp("exe-wins");
        let data = root.join("data");
        let exe = root.join("exe");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(exe.join(HOST_DIR)).unwrap();
        let exe_copy = exe.join(HOST_DIR).join(HOST_FILE);
        std::fs::write(&exe_copy, "// exe copy\n").unwrap();

        let got = resolve_host_script(None, Some(&data), Some(&exe));
        assert_eq!(got.source, HostSource::Exe);
        assert_eq!(got.path, exe_copy);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_missing_path_falls_back_with_note() {
        let root = tmp("explicit");
        let data = root.join("data");
        let bogus = root.join("nope").join("host.mjs");

        let got = resolve_host_script(Some(&bogus), Some(&data), None);
        assert_eq!(got.source, HostSource::Embedded, "显式路径不存在应回退内嵌");
        assert!(got.installed());
        let note = got.note.expect("应有回退说明");
        assert!(note.contains("显式配置的宿主脚本不存在"), "note={note}");
        assert!(
            !note.contains("--serve") && note.len() < 400,
            "note 不该夹带脚本正文"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicit_existing_path_wins() {
        let root = tmp("explicit-ok");
        let data = root.join("data");
        let explicit = root.join("custom.mjs");
        std::fs::write(&explicit, "// custom\n").unwrap();

        let got = resolve_host_script(Some(&explicit), Some(&data), None);
        assert_eq!(got.source, HostSource::Env);
        assert_eq!(got.path, explicit);
        assert!(
            !data.join(HOST_DIR).join(HOST_FILE).exists(),
            "显式命中时不该再落盘内嵌副本"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn re_materialize_keeps_existing_identical_bytes() {
        let root = tmp("idempotent");
        let data = root.join("data");
        let first = resolve_host_script(None, Some(&data), None);
        let stamp = std::fs::metadata(&first.path).and_then(|m| m.modified());
        let again = resolve_host_script(None, Some(&data), None);
        assert_eq!(again.source, HostSource::Data, "第二次应直接命中 data 副本");
        assert_eq!(again.path, first.path);
        let stamp2 = std::fs::metadata(&again.path).and_then(|m| m.modified());
        assert_eq!(stamp.ok(), stamp2.ok(), "同内容不该重写（mtime 不变）");
        let _ = std::fs::remove_dir_all(&root);
    }
}
