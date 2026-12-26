//! 紧凑曲目表：首页「继续听 / 最近播放 / 最常听 / 收藏」卡片与「最近播放」页共用的同一套渲染。
//!
//! 第 4 批反馈：最近播放页（`#/history`）原来用的是全站 `<TrackTable>`（带 `#` 序号列、
//! 源列与收藏/添加/下载/删除操作列），而首页「最近播放 / 继续听」是紧凑的
//! 「封面 + 曲名（下方格式 / 码率 / 来源平台 chip）+ 歌手 + 专辑 + 时长」表格，两处观感
//! 不一致。现在表格本体只此一份（[`CompactTrackTable`]），首页与最近播放页都调它，
//! 样式沿用共享的 `wb-tables.css` 的 `.wb-h-table` / `.wb-h-table-cont`（全局 `.ty-shell`
//! 作用域，任何页面都生效），首页卡片专属覆盖留在 `wb-home.css`，不再各写一份。
//!
//! 交互与首页原有「继续听」保持一致：整行可点 / 可聚焦，点击、Enter、空格都按列表内
//! 下标开播（`library::play`），与 `<TrackTable>` 的点行播放同一语义。
//!
//! 统一（第 4 批审计）：[`CompactTrackTable`]（`Track` 列表）与 [`StatCompactTable`]
//! （首页 `/api/stats/recent|top` 的 `StatItem` 列表）共用同一个表壳、同一个「曲名」格
//! （[`title_cell`]：28px 封面 + 曲名 + 格式/码率/来源 chip）、同一套 `.wb-h-table*` 类；
//! 曲名回落与歌手回落走 `util::track_title` / `util::track_artist`，不再各写一份。

use leptos::prelude::*;

use crate::api::{StatItem, Track};
use crate::logic::library;
use crate::state::{store, Store};
use crate::util::{fmt_dur, track_artist, track_cover, track_title};

/// 副信息标签：格式 / 码率 / 在线平台来源。
///
/// 首页统计表（`StatItem`）与紧凑曲目表（`Track`）共用同一口径：格式大写；码率按
/// 扫描器的 kbps 归一（旧数据可能是 bps）；在线来源用平台显示名。本地曲目没有来源标签。
pub fn meta_chips(format: &str, bitrate: i64, online_source: &str) -> Vec<(String, String)> {
    let mut chips: Vec<(String, String)> = Vec::new();
    let fmt = format.trim().to_ascii_uppercase();
    if !fmt.is_empty() {
        chips.push(("wb-h-chip fmt".to_string(), fmt));
    }
    if bitrate > 0 {
        // 扫描器写入的是 kbps，旧数据可能是 bps，做一次归一（与检查器一致）
        let kbps = if bitrate >= 10_000 {
            (bitrate as f64 / 1000.0).round() as i64
        } else {
            bitrate
        };
        if kbps > 0 {
            chips.push(("wb-h-chip br".to_string(), format!("{kbps}kbps")));
        }
    }
    let src = online_source.trim();
    if !src.is_empty() {
        chips.push(("wb-h-chip src".to_string(), crate::source::label(src)));
    }
    chips
}

/// 把 [`meta_chips`] 的结果画成 `.wb-h-meta` 副信息行；没有标签时返回 `None`。
pub fn meta_view(chips: Vec<(String, String)>) -> Option<impl IntoView> {
    (!chips.is_empty()).then(|| {
        view! {
            <span class="wb-h-meta">
                {chips
                    .into_iter()
                    .map(|(cls, txt)| view! { <span class=cls>{txt}</span> })
                    .collect_view()}
            </span>
        }
    })
}

/// 紧凑表「曲名」格：28px 小封面（`None` = 无封面不占位）+ 曲名 + 副信息行。
///
/// 曲目表与统计表共用这一格，保证两处标题字号 / 行距 / chip 排布完全一致。
fn title_cell(title: String, cover: Option<String>, meta: Option<AnyView>) -> impl IntoView {
    view! {
        <td class="wb-h-c-title">
            <div class="tt">
                {cover
                    .map(|src| {
                        view! {
                            <span class="row-cover">
                                <img src=src alt="" loading="lazy" />
                            </span>
                        }
                    })}
                <span class="tt-txt">
                    <span class="tt-name">{title}</span>
                    {meta}
                </span>
            </div>
        </td>
    }
}

/// 次要文本格内容（歌手 / 专辑）：单行省略 + 悬停 title 看全称。
fn dim_text(text: String) -> impl IntoView {
    let tip = text.clone();
    view! {
        <span class="dim-2" title=tip>
            {text}
        </span>
    }
}

/// 紧凑曲目表的一行：28px 小封面 + 曲名（下方格式 / 码率 / 来源 chip）/ 歌手 / 专辑 / 时长。
fn compact_row(t: Track, s: Store, list: Vec<Track>, idx: usize) -> impl IntoView {
    let title = track_title(&t);
    let artist = track_artist(&t);
    let album = t.album.clone();
    let dur = fmt_dur(t.duration as f64);
    let cover = track_cover(&t);
    // 本地曲目（磁盘上有文件）统一加「本地歌曲」徽标；即使回填了 onlineSource
    // 做来源追溯，也不再显示在线平台来源 chip——它已经是本地文件了。
    let is_local = crate::util::is_local_track(&t);
    let mut chips = meta_chips(
        &t.format,
        t.bitrate,
        if is_local { "" } else { &t.online_source },
    );
    if is_local {
        chips.push(("wb-h-chip local".to_string(), crate::util::LOCAL_BADGE.to_string()));
    }
    let meta = meta_view(chips).map(|v| v.into_any());
    let tip = format!("播放：{title}");
    let list_key = list.clone();
    view! {
        <tr
            class="wb-h-row"
            tabindex="0"
            title=tip
            on:click=move |_| library::play(s, list.clone(), idx)
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    library::play(s, list_key.clone(), idx);
                }
            }
        >
            {title_cell(title, Some(cover), meta)}
            <td class="wb-h-c-artist">{dim_text(artist)}</td>
            <td class="wb-h-c-album">{dim_text(album)}</td>
            <td class="num wb-h-c-dur">{dur}</td>
        </tr>
    }
}

/// 紧凑曲目表（曲名含封面 / 格式 / 来源 chip、歌手、专辑、时长）。
///
/// - `tracks`：曲目列表信号；`label`：表格 `aria-label`（「继续听」/「最近播放」）。
/// - 整行点击 / Enter / 空格按列表内下标开播（保留「点击行播放」的既有交互）。
#[component]
pub fn CompactTrackTable(
    tracks: RwSignal<Vec<Track>>,
    #[prop(into, default = String::from("曲目"))] label: String,
    /// 最多渲染多少行（默认全部）
    #[prop(default = usize::MAX)] limit: usize,
) -> impl IntoView {
    let s = store();
    let label_head = label.clone();
    let rows = move || {
        let all = tracks.get();
        all.iter()
            .take(limit)
            .cloned()
            .enumerate()
            .map(|(i, t)| compact_row(t, s, all.clone(), i))
            .collect_view()
    };
    view! {
        <div class="tracks-wrap wb-h-wrap">
            <table class="tracks wb-h-table wb-h-table-cont" aria-label=label_head>
                <thead>
                    <tr>
                        <th class="wb-h-c-title">"曲名"</th>
                        <th class="wb-h-c-artist">"歌手"</th>
                        <th class="wb-h-c-album">"专辑"</th>
                        <th class="num wb-h-c-dur">"时长"</th>
                    </tr>
                </thead>
                <tbody>{rows}</tbody>
            </table>
        </div>
    }
}

/// 点一行统计曲目：按 id 取完整曲目后开播（沿用原统计卡的点击逻辑）。
fn play_stat(it: StatItem, s: Store) {
    let id = it.id.clone();
    leptos::task::spawn_local(async move {
        if let Ok(t) = crate::api::track(&id).await {
            library::play(s, vec![t], 0);
        }
    });
}

/// 统计表的一行：曲名格（可选封面 + 格式/码率/来源 chip）/ 歌手 / 专辑 / 播放次数，整行点击即播。
fn stat_row(it: StatItem, s: Store) -> impl IntoView {
    let title = if it.title.is_empty() {
        "未知歌曲".to_string()
    } else {
        it.title.clone()
    };
    let artist = if it.artist.is_empty() {
        "未知歌手".to_string()
    } else {
        it.artist.clone()
    };
    let album = if it.album.is_empty() {
        "—".to_string()
    } else {
        it.album.clone()
    };
    let cover = (!it.cover.is_empty()).then(|| crate::util::img_src(&it.cover));
    let plays = it.plays;
    let meta = meta_view(meta_chips(&it.format, it.bitrate as i64, &it.online_source))
        .map(|v| v.into_any());
    let tip = format!("{title} · 播放 {plays} 次");
    let it_click = it.clone();
    let it_key = it;
    view! {
        <tr
            class="wb-h-row"
            tabindex="0"
            title=tip
            on:click=move |_| play_stat(it_click.clone(), s)
            on:keydown=move |ev| {
                if ev.key() == "Enter" || ev.key() == " " {
                    ev.prevent_default();
                    play_stat(it_key.clone(), s);
                }
            }
        >
            {title_cell(title, cover, meta)}
            <td class="wb-h-c-artist">{dim_text(artist)}</td>
            <td class="wb-h-c-album">{dim_text(album)}</td>
            <td class="num wb-h-c-plays">{plays}</td>
        </tr>
    }
}

/// 首页「最近播放 / 最常听」紧凑统计表：与 [`CompactTrackTable`] 同一表壳与曲名格，
/// 末列换成「播放次数」。`limit` 控制最多渲染多少行（默认 8）。
#[component]
pub fn StatCompactTable(
    items: RwSignal<Vec<StatItem>>,
    #[prop(into)] label: String,
    #[prop(default = 8)] limit: usize,
) -> impl IntoView {
    let s = store();
    let label_head = label.clone();
    view! {
        <div class="tracks-wrap wb-h-wrap">
            <table class="tracks wb-h-table wb-h-table-stat" aria-label=label_head>
                <thead>
                    <tr>
                        <th class="wb-h-c-title">"曲名"</th>
                        <th class="wb-h-c-artist">"歌手"</th>
                        <th class="wb-h-c-album">"专辑"</th>
                        <th class="num wb-h-c-plays">"播放次数"</th>
                    </tr>
                </thead>
                <tbody>
                    {move || {
                        items
                            .get()
                            .into_iter()
                            .take(limit)
                            .map(|it| stat_row(it, s))
                            .collect_view()
                    }}
                </tbody>
            </table>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::meta_chips;
    use crate::api::Track;
    use crate::util::{track_artist, track_title};

    // 字面量一律拆开写，避免测试源码本身出现在被检查的 include_str! 里造成自证。
    const COMPACT_SRC: &str = include_str!("compact_table.rs");
    const HOME_SRC: &str = include_str!("../views/home.rs");
    const LIBRARY_SRC: &str = include_str!("../views/library.rs");

    fn compact_use_count(src: &str) -> usize {
        src.matches(concat!("<Compact", "TrackTable")).count()
    }

    /// 首页与最近播放页用的是同一个组件（同一套列布局与样式），首页不再保留私有副本。
    #[test]
    fn home_and_history_render_the_same_compact_table() {
        assert!(
            compact_use_count(HOME_SRC) >= 1,
            "首页「继续听」应直接调用 CompactTrackTable"
        );
        assert!(
            compact_use_count(LIBRARY_SRC) >= 1,
            "最近播放页应调用 CompactTrackTable"
        );
        assert!(
            !HOME_SRC.contains(concat!("fn cont_", "row")),
            "首页不再保留私有行渲染 cont_row（已抽到 compact_table.rs）"
        );
        assert!(
            !HOME_SRC.contains(concat!("fn Cont", "Table")),
            "首页不再保留私有表组件 ContTable"
        );

        // 最近播放页：History() 内用紧凑表，不再用全站 TrackTable（带操作列的那种）
        let hist_at = LIBRARY_SRC
            .find(concat!("pub fn ", "History()"))
            .expect("History 组件存在");
        let hist = &LIBRARY_SRC[hist_at..];
        let hist_end = hist
            .find(concat!("pub fn ", "Folders"))
            .unwrap_or(hist.len());
        let hist = &hist[..hist_end];
        assert!(hist.contains(concat!("<Compact", "TrackTable")));
        assert!(
            !hist.contains(concat!("<Track", "Table")),
            "History 不应再使用全站 TrackTable"
        );
        // 计数、骨架与自动刷新依赖保持不变
        assert!(hist.contains(concat!("history_", "rev")));
        assert!(hist.contains(concat!("最近 ", "{} 首")) || hist.contains("最近 {} 首"));
        assert!(hist.contains(concat!("<StateView", " state=vs")));
    }

    /// 共享表沿用紧凑表的类名（列轨道 / 行高 / chip 样式都在 wb-tables.css 里）。
    #[test]
    fn compact_table_reuses_home_table_classes() {
        for needle in [
            concat!("tracks-wrap ", "wb-h-wrap"),
            concat!("tracks wb-h-table ", "wb-h-table-cont"),
            concat!("class=\"wb-h-", "row\""),
            concat!("class=\"wb-h-c-", "title\""),
            concat!("class=\"wb-h-c-", "artist\""),
            concat!("class=\"wb-h-c-", "album\""),
            concat!("class=\"num wb-h-c-", "dur\""),
        ] {
            assert!(COMPACT_SRC.contains(needle), "紧凑表缺少 {needle}");
        }
        // 列头：曲名 / 歌手 / 专辑 / 时长（没有全站表的 # 序号 / 源 / 操作列）
        for head in ["\"曲名\"", "\"歌手\"", "\"专辑\"", "\"时长\""] {
            assert!(COMPACT_SRC.contains(head), "紧凑表缺少列头 {head}");
        }
        for absent in [
            concat!(">", "源", "<"),
            concat!("col-", "src"),
            concat!("col-", "dur\""),
        ] {
            assert!(!COMPACT_SRC.contains(absent), "紧凑表不应出现全站表列 {absent}");
        }
        // 整行点击播放 + 键盘可达
        assert!(COMPACT_SRC.contains(concat!("library::", "play(s, list.clone(), idx)")));
        assert!(COMPACT_SRC.contains(concat!("on:", "keydown")));
    }

    #[test]
    fn meta_chips_format_bitrate_source() {
        let chips = meta_chips("flac", 9000, "");
        assert_eq!(chips.len(), 2);
        assert_eq!(chips[0], ("wb-h-chip fmt".to_string(), "FLAC".to_string()));
        assert_eq!(chips[1], ("wb-h-chip br".to_string(), "9000kbps".to_string()));
        // bps 旧数据归一成 kbps
        let chips = meta_chips("mp3", 320_000, "");
        assert_eq!(chips[1].1, "320kbps");
        assert_eq!(chips.len(), 2);
        // 在线来源出平台显示名 chip
        let chips = meta_chips("", 0, "kw");
        assert_eq!(chips.len(), 1);
        assert!(chips[0].0.contains("src"));
        assert!(meta_chips("", 0, "  ").is_empty());
    }

    /// 首页统计表也收进 compact_table.rs：home.rs 不再保留私有的 StatTable / stat_row /
    /// play_stat，四张首页卡片全部走共享紧凑表（同一表壳、同一曲名格、同一套 wb-h-table 类）。
    #[test]
    fn home_stat_tables_share_compact_table_module() {
        assert!(
            HOME_SRC.contains(concat!("<StatCompact", "Table")),
            "首页「最近播放 / 最常听」应调用 StatCompactTable"
        );
        for absent in [
            concat!("fn Stat", "Table"),
            concat!("fn stat_", "row"),
            concat!("fn play_", "stat"),
        ] {
            assert!(!HOME_SRC.contains(absent), "home.rs 不应再保留私有 {absent}");
        }
        // 首页「收藏」卡片预览也走紧凑表，不再在首页卡片里嵌一张全站 TrackTable
        assert!(
            !HOME_SRC.contains(concat!("<Track", "Table")),
            "首页卡片不应再直接嵌全站 TrackTable"
        );
        assert!(
            COMPACT_SRC.contains(concat!("tracks wb-h-table ", "wb-h-table-stat")),
            "统计表沿用 wb-h-table / wb-h-table-stat 共享类"
        );
        assert!(
            COMPACT_SRC.contains(concat!("pub fn StatCompact", "Table")),
            "StatCompactTable 应导出给首页使用"
        );
    }

    /// 曲名 / 歌手回落口径集中在 util，紧凑表与全站表共用。
    #[test]
    fn track_title_and_artist_fallbacks_are_shared() {
        let mut t = Track::default();
        t.path = "D:/music/a.flac".to_string();
        t.album_artist = "合集歌手".to_string();
        assert_eq!(track_title(&t), "D:/music/a.flac");
        assert_eq!(track_artist(&t), "合集歌手");
        t.title = "歌名".to_string();
        t.artist = "歌手".to_string();
        assert_eq!(track_title(&t), "歌名");
        assert_eq!(track_artist(&t), "歌手");
        // 全站表与紧凑表都走同一对函数，不再各自实现回落
        const TRACKLIST_SRC: &str = include_str!("tracklist.rs");
        for src in [COMPACT_SRC, TRACKLIST_SRC] {
            assert!(src.contains("track_title("));
            assert!(src.contains("track_artist("));
        }
        assert!(!TRACKLIST_SRC.contains(concat!("fn artist_", "of(")));
    }

    /// 共享紧凑表格样式集中在 wb-tables.css：首页 / 最近播放 / 下载记录共用一份；
    /// index.html 与 sw.js 都登记了它，wb-home.css 只留首页卡片覆盖。
    #[test]
    fn shared_compact_table_css_lives_in_wb_tables() {
        const TABLES_CSS: &str = include_str!("../../assets/css/wb-tables.css");
        const HOME_CSS: &str = include_str!("../../assets/css/wb-home.css");
        const INDEX_HTML: &str = include_str!("../../index.html");
        const SW_JS: &str = include_str!("../../assets/sw.js");
        for sel in [
            ".ty-shell .wb-h-table.wb-h-table-cont thead tr,",
            ".ty-shell .wb-h-table.wb-h-table-stat thead tr,",
            ".ty-shell .wb-h-table tbody tr.wb-h-row {",
            ".ty-shell .wb-h-table .wb-h-chip {",
            ".ty-shell .wb-h-table.wb-dl-table thead tr,",
            ".ty-shell .wb-dl-wrap {",
            "grid-template-columns: minmax(0, 1fr) 48px;",
        ] {
            assert!(TABLES_CSS.contains(sel), "wb-tables.css 缺少共享规则：{sel}");
        }
        // wb-home.css 只留首页卡片覆盖，不再重复定义紧凑表本体 / 下载表
        for absent in [
            ".ty-shell .wb-h-table.wb-h-table-cont thead tr",
            ".ty-shell .wb-h-table.wb-h-table-stat thead tr",
            ".ty-shell .wb-h-table .wb-h-chip",
            ".ty-shell .wb-dl-wrap",
            ".ty-shell .wb-h-table.wb-dl-table thead tr",
        ] {
            assert!(!HOME_CSS.contains(absent), "wb-home.css 仍重复定义：{absent}");
        }
        assert!(HOME_CSS.contains(".ty-shell .wb-h-card .wb-h-table thead {"));
        assert!(HOME_CSS.contains(".ty-shell .wb-h-card .wb-h-wrap,"));
        // 加载顺序：workbench.css → wb-tables.css → wb-home.css
        let tables_at = INDEX_HTML
            .find("/css/wb-tables.css")
            .expect("index.html 应引用 wb-tables.css");
        let home_at = INDEX_HTML
            .find("/css/wb-home.css")
            .expect("index.html 应引用 wb-home.css");
        let wb_at = INDEX_HTML
            .find("/css/workbench.css")
            .expect("index.html 应引用 workbench.css");
        assert!(
            wb_at < tables_at && tables_at < home_at,
            "wb-tables.css 应在 workbench.css 之后、wb-home.css 之前"
        );
        assert!(
            SW_JS.contains("'/css/wb-tables.css'"),
            "sw.js 预缓存应包含 wb-tables.css"
        );
    }

    /// 页级曲目列表（歌曲/收藏/专辑/歌单/最近播放/下载）统一为约 85% 透明并横向贴边；
    /// 首页卡片内嵌的 `.wb-h-card` 表格不受影响。
    #[test]
    fn history_page_panel_is_translucent_and_edge_to_edge() {
        const TABLES_CSS: &str = include_str!("../../assets/css/wb-tables.css");
        let hist_at = LIBRARY_SRC
            .find(concat!("pub fn ", "History()"))
            .expect("History 组件存在");
        let hist = &LIBRARY_SRC[hist_at..];
        let hist_end = hist
            .find(concat!("pub fn ", "Folders"))
            .unwrap_or(hist.len());
        let hist = &hist[..hist_end];
        // 专用 class 只加在最近播放页根节点，不扩散到其他页面
        assert!(
            hist.contains("ty-page wb-hist-page"),
            "History 页根节点应带专用 class wb-hist-page"
        );
        assert_eq!(
            LIBRARY_SRC.matches("ty-page wb-hist-page").count(),
            1,
            "wb-hist-page 只应出现在 History 页"
        );
        // 面板：底色 alpha 约 15%（≈85% 透明）、去毛玻璃/阴影、去左右边框与圆角
        let rule_at = TABLES_CSS
            .find(".ty-shell .ty-page > .wb-h-wrap {")
            .expect("wb-tables.css 应定义页级 .wb-h-wrap 统一规则");
        let rule = &TABLES_CSS[rule_at..];
        let rule = &rule[..rule.find('}').expect("规则应有闭合括号")];
        for needle in [
            "background: color-mix(in srgb, var(--surface-raised) 15%, transparent);",
            "margin-inline: -22px;",
            "border-left: 0;",
            "border-right: 0;",
            "border-radius: 0;",
            "backdrop-filter: none;",
        ] {
            assert!(rule.contains(needle), "页级列表面板规则缺少：{needle}");
        }
        // 歌曲/收藏/下载等页级表格同样套用（TrackTable 带 .tracks-wrap）
        assert!(
            TABLES_CSS.contains(".ty-shell .ty-page > .tracks-wrap,"),
            "歌曲/收藏/下载等页级 .tracks-wrap 也应统一为透明贴边面板"
        );
        // 透明表头吸顶会在滚动时浮出面板，页级表格的表头应静态排版
        assert!(
            TABLES_CSS.contains("position: static;"),
            "页级表格表头应取消 sticky"
        );
        // 贴边量跟随 .ty-main 的水平内边距断点（workbench.css：≤980px 16px、≤620px 12px）
        assert!(TABLES_CSS.contains("margin-inline: -16px;"));
        assert!(TABLES_CSS.contains("margin-inline: -12px;"));
        // 共享的 .wb-h-wrap 基础规则不带底色与负边距：首页卡片内嵌表格不受影响
        let shared_at = TABLES_CSS
            .find(".ty-shell .wb-h-wrap {")
            .expect("共享 .wb-h-wrap 基础规则存在");
        let shared = &TABLES_CSS[shared_at..];
        let shared = &shared[..shared.find('}').expect("规则应有闭合括号")];
        assert!(!shared.contains("background"));
        assert!(!shared.contains("margin-inline"));
        // 降级：系统要求降低透明度时退回实底
        assert!(TABLES_CSS.contains("prefers-reduced-transparency: reduce"));
    }
}
