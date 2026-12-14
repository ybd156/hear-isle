//! 下载落盘后的补全：写标签、写同名 `.lrc`、内嵌封面。
//!
//! ## 旧版的问题
//!
//! 旧版把「判断该不该写」和「起 ffmpeg 干活」揉在一个函数里，于是：
//! - 想测「ape 要不要内嵌封面」就得真的跑一次 ffmpeg；
//! - 超时预算是裸的 `context.WithTimeout`，测不出来到底等了多少；
//! - 失败一律返回 error，调用方分不清「容器不支持」和「ffmpeg 挂了」。
//!
//! 这里拆成**纯计划**（[`plan`]）+ **参数生成**（[`tag_args`] / [`cover_args`]）：
//! 计划里每个被跳过的动作都带原因（[`SkipReason`]），上层可以只对真正的失败报警。
//!
//! 覆盖策略：同名 `.lrc` 已存在就不覆盖（用户手动改过的词比抓来的准）；
//! 小于 [`MIN_COVER_BYTES`] 的图直接放弃（内嵌一张 300 字节的占位图只会让播放器
//! 显示一块灰）。这两条与旧版一致，其余是新增。

use std::path::{Path, PathBuf};

/// 支持写标签的容器。
pub const TAG_EXTS: &[&str] = &["mp3", "m4a", "mp4", "aac", "flac", "ogg", "opus"];
/// 支持内嵌封面的容器（ape/wma/dsf/wav 一律跳过：ffmpeg 写不进去或会损坏文件）。
pub const COVER_EMBED_EXTS: &[&str] = &["mp3", "flac", "m4a", "mp4", "aac"];
/// 内嵌封面的最小字节数。
pub const MIN_COVER_BYTES: usize = 1024;
/// 写标签的时间预算（毫秒）。旧版 `writeTags` 20s。
pub const TAG_BUDGET_MS: u64 = 20_000;
/// 内嵌封面的时间预算（毫秒）。旧版 90s。
pub const COVER_BUDGET_MS: u64 = 90_000;
/// 远程图片大小上限（字节）。旧版 8MB。
pub const MAX_REMOTE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// 同名歌词文件后缀。
pub const LYRIC_EXT: &str = "lrc";

/// 取小写扩展名（不含点）。没有扩展名返回空串。
pub fn container_ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// 这个容器能不能写标签。
pub fn supports_tags(path: &Path) -> bool {
    let ext = container_ext(path);
    TAG_EXTS.contains(&ext.as_str())
}

/// 这个容器能不能内嵌封面。
pub fn supports_cover_embed(path: &Path) -> bool {
    let ext = container_ext(path);
    COVER_EMBED_EXTS.contains(&ext.as_str())
}

/// 同名歌词文件路径（`a/b.mp3` → `a/b.lrc`）。
pub fn lyric_path_for(path: &Path) -> PathBuf {
    path.with_extension(LYRIC_EXT)
}

/// 图床域名 → 该带的 `Referer`。表驱动，加一家只需加一行。
///
/// 顺序即优先级：先匹配更具体的域名。后缀匹配要求「域名边界」（`a.gtimg.cn`
/// 命中 `gtimg.cn`，`notgtimg.cn` 不命中），否则 `evilqq.com` 会被当成 QQ。
const REFERER_RULES: &[(&str, &str)] = &[
    ("126.net", "https://music.163.com/"),
    ("127.net", "https://music.163.com/"),
    ("music.163.com", "https://music.163.com/"),
    ("kuwo.cn", "https://www.kuwo.cn/"),
    // QQ 音乐的图床是 gtimg.cn，不是 qq.com：只写 qq.com 会漏掉全部封面
    ("gtimg.cn", "https://y.qq.com/"),
    ("qq.com", "https://y.qq.com/"),
];

/// 远程图片需要带的 `Referer`。网易/酷我/QQ 的图床都做防盗链，缺了直接 403。
pub fn referer_for(url: &str) -> Option<&'static str> {
    let host = host_of(url)?.to_ascii_lowercase();
    REFERER_RULES
        .iter()
        .find(|(suffix, _)| domain_matches(&host, suffix))
        .map(|(_, referer)| *referer)
}

/// `host` 是否落在 `suffix` 这个域名下（按点边界匹配）。
fn domain_matches(host: &str, suffix: &str) -> bool {
    if host.len() == suffix.len() {
        return host == suffix;
    }
    if !host.ends_with(suffix) {
        return false;
    }
    let cut = host.len() - suffix.len();
    host.as_bytes()[cut - 1] == b'.'
}

/// 从 URL 里取 host（去掉 scheme、userinfo、port、path）。
pub fn host_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let authority = authority
        .rsplit_once('@')
        .map(|(_, a)| a)
        .unwrap_or(authority);
    let host = authority.split(':').next().unwrap_or("");
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// 为什么跳过某个动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// 没有要写的标签。
    NoTags,
    /// 容器不支持写标签（如 wav）。
    UnsupportedTagContainer,
    /// 歌词为空。
    EmptyLyric,
    /// 同名 `.lrc` 已存在。
    ExistingLyric,
    /// 没有封面。
    NoCover,
    /// 封面太小。
    CoverTooSmall,
    /// 容器不支持内嵌封面。
    UnsupportedCoverContainer,
}

impl SkipReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            SkipReason::NoTags => "no_tags",
            SkipReason::UnsupportedTagContainer => "unsupported_tag_container",
            SkipReason::EmptyLyric => "empty_lyric",
            SkipReason::ExistingLyric => "existing_lyric",
            SkipReason::NoCover => "no_cover",
            SkipReason::CoverTooSmall => "cover_too_small",
            SkipReason::UnsupportedCoverContainer => "unsupported_cover_container",
        }
    }
}

/// 一次标签写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagWrite {
    pub path: PathBuf,
    /// 有序键值对（顺序稳定，便于断言）。
    pub tags: Vec<(String, String)>,
}

/// 一次歌词写入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricWrite {
    pub path: PathBuf,
    pub text: String,
}

/// 一次封面内嵌。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverEmbed {
    pub path: PathBuf,
    /// 临时图文件（由上层写到磁盘后传进来）。
    pub image_path: PathBuf,
}

/// 补全输入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostprocessInput {
    pub path: PathBuf,
    /// 要写的标签（有序）。
    pub tags: Vec<(String, String)>,
    pub lyric: Option<String>,
    pub cover: Option<Vec<u8>>,
}

/// 补全计划。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostprocessPlan {
    pub tag_write: Option<TagWrite>,
    pub lyric_write: Option<LyricWrite>,
    pub cover_embed: Option<CoverEmbed>,
    pub skipped: Vec<SkipReason>,
}

impl PostprocessPlan {
    pub fn is_empty(&self) -> bool {
        self.tag_write.is_none() && self.lyric_write.is_none() && self.cover_embed.is_none()
    }

    pub fn skipped_contains(&self, r: SkipReason) -> bool {
        self.skipped.contains(&r)
    }
}

/// 出计划。`lyric_exists` 由上层探测（本层不碰磁盘，方便单测）。
pub fn plan(input: &PostprocessInput, lyric_exists: bool, image_path: &Path) -> PostprocessPlan {
    let mut out = PostprocessPlan::default();

    // 标签
    if input.tags.is_empty() {
        out.skipped.push(SkipReason::NoTags);
    } else if !supports_tags(&input.path) {
        out.skipped.push(SkipReason::UnsupportedTagContainer);
    } else {
        out.tag_write = Some(TagWrite {
            path: input.path.clone(),
            tags: input.tags.clone(),
        });
    }

    // 歌词
    match input.lyric.as_deref() {
        None => out.skipped.push(SkipReason::EmptyLyric),
        Some(t) if t.trim().is_empty() => out.skipped.push(SkipReason::EmptyLyric),
        Some(_) if lyric_exists => out.skipped.push(SkipReason::ExistingLyric),
        Some(t) => {
            out.lyric_write = Some(LyricWrite {
                path: lyric_path_for(&input.path),
                text: t.to_string(),
            })
        }
    }

    // 封面
    match input.cover.as_ref() {
        None => out.skipped.push(SkipReason::NoCover),
        Some(b) if b.len() < MIN_COVER_BYTES => out.skipped.push(SkipReason::CoverTooSmall),
        Some(_) if !supports_cover_embed(&input.path) => {
            out.skipped.push(SkipReason::UnsupportedCoverContainer)
        }
        Some(_) => {
            out.cover_embed = Some(CoverEmbed {
                path: input.path.clone(),
                image_path: image_path.to_path_buf(),
            })
        }
    }

    out
}

/// 写标签的 ffmpeg 参数（不含程序名，末位是输出路径）。
///
/// `-c copy` 保证不重编码；mp3 固定 `-id3v2_version 3`（2.4 老播放器读不了）。
pub fn tag_args(t: &TagWrite, out_path: &Path) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-i".into(),
        t.path.to_string_lossy().into_owned(),
        "-c".into(),
        "copy".into(),
    ];
    for (k, v) in &t.tags {
        if k.trim().is_empty() || v.trim().is_empty() {
            continue;
        }
        args.push("-metadata".into());
        args.push(format!("{}={}", k.trim(), v.trim()));
    }
    if container_ext(&t.path) == "mp3" {
        args.push("-id3v2_version".into());
        args.push("3".into());
    }
    args.push(out_path.to_string_lossy().into_owned());
    args
}

/// 内嵌封面的 ffmpeg 参数（末位是输出路径）。
pub fn cover_args(c: &CoverEmbed, out_path: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-i".into(),
        c.path.to_string_lossy().into_owned(),
        "-i".into(),
        c.image_path.to_string_lossy().into_owned(),
        "-map".into(),
        "0".into(),
        "-map".into(),
        "1".into(),
        "-c".into(),
        "copy".into(),
        "-disposition:v:1".into(),
        "attached_pic".into(),
        out_path.to_string_lossy().into_owned(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn big_cover() -> Vec<u8> {
        let mut v = vec![0xFFu8, 0xD8, 0xFF, 0xE0];
        v.resize(MIN_COVER_BYTES + 10, 0x41);
        v
    }

    #[test]
    fn container_support_matrix() {
        assert!(supports_tags(&p("a/b.mp3")));
        assert!(supports_tags(&p("a/b.FLAC")));
        assert!(supports_tags(&p("a/b.opus")));
        assert!(!supports_tags(&p("a/b.wav")));
        assert!(!supports_tags(&p("a/b.ape")));
        assert!(!supports_tags(&p("a/b.dsf")));

        assert!(supports_cover_embed(&p("a/b.mp3")));
        assert!(supports_cover_embed(&p("a/b.flac")));
        assert!(
            !supports_cover_embed(&p("a/b.ogg")),
            "ogg 内嵌封面会让 ffmpeg 重编码"
        );
        assert!(!supports_cover_embed(&p("a/b.wma")));
        assert_eq!(container_ext(&p("a/b.Mp3")), "mp3");
        assert_eq!(container_ext(&p("a/noext")), "");
    }

    #[test]
    fn lyric_path_replaces_extension() {
        assert_eq!(lyric_path_for(&p("a/b.mp3")), p("a/b.lrc"));
        assert_eq!(lyric_path_for(&p("a/b.flac")), p("a/b.lrc"));
    }

    #[test]
    fn referer_mapping_matches_old_domains() {
        assert_eq!(
            referer_for("http://p1.music.126.net/x.jpg"),
            Some("https://music.163.com/")
        );
        assert_eq!(
            referer_for("https://img2.kuwo.cn/x.jpg"),
            Some("https://www.kuwo.cn/")
        );
        assert_eq!(
            referer_for("https://y.gtimg.cn/x.jpg?x=1"),
            Some("https://y.qq.com/")
        );
        assert_eq!(referer_for("https://example.com/x.jpg"), None);
        assert_eq!(host_of("https://a.b.c:8080/p/q"), Some("a.b.c"));
        assert_eq!(host_of("a.b.c/p"), Some("a.b.c"));
    }

    #[test]
    fn plan_writes_tags_lyric_and_cover() {
        let input = PostprocessInput {
            path: p("a/b.mp3"),
            tags: vec![
                ("title".into(), "游京".into()),
                ("artist".into(), "DJ筱轩".into()),
            ],
            lyric: Some("[00:01.00]词".into()),
            cover: Some(big_cover()),
        };
        let plan = plan(&input, false, &p("tmp/c.jpg"));
        assert!(plan.tag_write.is_some());
        assert_eq!(plan.lyric_write.as_ref().unwrap().path, p("a/b.lrc"));
        assert!(plan.cover_embed.is_some());
        assert!(plan.skipped.is_empty());
        assert!(!plan.is_empty());
    }

    #[test]
    fn plan_skips_with_reasons() {
        // 空输入：三件事各有理由
        let pp = plan(&PostprocessInput::default(), false, &p("x.jpg"));
        assert!(pp.skipped_contains(SkipReason::NoTags));
        assert!(pp.skipped_contains(SkipReason::EmptyLyric));
        assert!(pp.skipped_contains(SkipReason::NoCover));

        // 容器不支持
        let input = PostprocessInput {
            path: p("a/b.ape"),
            tags: vec![("title".into(), "x".into())],
            lyric: None,
            cover: Some(big_cover()),
        };
        let pp = plan(&input, false, &p("x.jpg"));
        assert!(pp.skipped_contains(SkipReason::UnsupportedTagContainer));
        assert!(pp.skipped_contains(SkipReason::UnsupportedCoverContainer));

        // 图太小
        let input = PostprocessInput {
            path: p("a/b.mp3"),
            tags: vec![],
            lyric: None,
            cover: Some(vec![0xFF, 0xD8]),
        };
        assert!(plan(&input, false, &p("x.jpg")).skipped_contains(SkipReason::CoverTooSmall));
    }

    #[test]
    fn existing_lyric_is_never_overwritten() {
        let input = PostprocessInput {
            path: p("a/b.mp3"),
            tags: vec![],
            lyric: Some("[00:01.00]抓来的词".into()),
            cover: None,
        };
        let plan = plan(&input, true, &p("x.jpg"));
        assert!(plan.lyric_write.is_none());
        assert!(plan.skipped_contains(SkipReason::ExistingLyric));
    }

    #[test]
    fn tag_args_are_copy_only_and_pin_id3v23_for_mp3() {
        let t = TagWrite {
            path: p("a/b.mp3"),
            tags: vec![
                ("title".into(), "游京".into()),
                ("".into(), "ignored".into()),
            ],
        };
        let args = tag_args(&t, &p("a/b.tmp.mp3"));
        assert_eq!(args[0], "-y");
        assert!(args.contains(&"-c".to_string()));
        assert!(args.contains(&"copy".to_string()));
        assert!(args.contains(&"title=游京".to_string()));
        assert!(!args.iter().any(|a| a.contains("ignored")));
        let i = args.iter().position(|a| a == "-id3v2_version").unwrap();
        assert_eq!(args[i + 1], "3");
        assert_eq!(args.last().unwrap(), "a/b.tmp.mp3");

        // flac 不加 id3 参数
        let t2 = TagWrite {
            path: p("a/b.flac"),
            tags: vec![("title".into(), "x".into())],
        };
        assert!(!tag_args(&t2, &p("o.flac"))
            .iter()
            .any(|a| a == "-id3v2_version"));
    }

    #[test]
    fn cover_args_attach_picture_without_reencoding() {
        let c = CoverEmbed {
            path: p("a/b.mp3"),
            image_path: p("tmp/c.jpg"),
        };
        let args = cover_args(&c, &p("a/out.mp3"));
        assert_eq!(args[0], "-y");
        assert_eq!(args.iter().filter(|a| *a == "-map").count(), 2);
        assert!(args.contains(&"copy".to_string()));
        assert!(args.contains(&"attached_pic".to_string()));
        assert_eq!(args.last().unwrap(), "a/out.mp3");
    }
}
