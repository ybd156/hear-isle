# Rust 依赖许可证清单（自动生成）

> 由 `cargo metadata --locked` 生成，覆盖 `rust/` 工作区全部 **registry crate**（不含本仓库 5 个成员）。
> 重新生成：
>
> ```bash
> cd rust
> cargo metadata --locked --format-version 1 \
>   | jq -r '.packages[] | select(.source) | "\(.name) \(.version) \(.license)"' \
>   | sort
> ```
>
> 再按许可证表达式汇总成下表（脚本或手动整理均可）。
> 本仓库自己的代码是**非商业许可**（`LICENSE`），与下表无关；下表只说明每个第三方 crate 自身的条款。

## 汇总：290 个 crate，26 种许可证表达式

| 许可证表达式 | crate 数 | 性质 |
|---|---:|---|
| `MIT OR Apache-2.0` | 149 | permissive |
| `MIT` | 67 | permissive |
| `Unicode-3.0` | 18 | permissive |
| `Apache-2.0 OR MIT` | 16 | permissive |
| `MIT/Apache-2.0` | 7 | permissive |
| `Zlib` | 6 | permissive |
| `Unlicense OR MIT` | 4 | permissive |
| `Unlicense/MIT` | 2 | permissive |
| `Apache-2.0 OR ISC OR MIT` | 2 | permissive |
| `BSD-2-Clause OR Apache-2.0 OR MIT` | 2 | permissive |
| `ISC` | 2 | permissive |
| `(MIT OR Apache-2.0) AND Unicode-3.0` | 1 | permissive |
| `MIT OR Zlib OR Apache-2.0` | 1 | permissive |
| `MIT OR Apache-2.0 OR Zlib` | 1 | permissive |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | 1 | ⚠ 限制性（本树中没有） |
| `CDLA-Permissive-2.0` | 1 | permissive |
| `BSL-1.0` | 1 | permissive |
| `BSD-3-Clause` | 1 | permissive |
| `Apache-2.0/MIT` | 1 | permissive |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 1 | permissive |
| `Apache-2.0 OR BSL-1.0` | 1 | permissive |
| `Apache-2.0 AND ISC` | 1 | permissive |
| `Apache-2.0` | 1 | permissive |
| `0BSD OR MIT OR Apache-2.0` | 1 | permissive |
| `MIT AND BSD-3-Clause` | 1 | permissive |
| `Zlib OR Apache-2.0 OR MIT` | 1 | permissive |

## 逐 crate 清单

| crate | 版本 | 许可证 |
|---|---|---|
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| `aho-corasick` | 1.1.5 | Unlicense OR MIT |
| `any_spawner` | 0.2.0 | MIT |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 |
| `async-compression` | 0.4.54 | MIT OR Apache-2.0 |
| `async-lock` | 3.5.0 | Apache-2.0 OR MIT |
| `async-trait` | 0.1.92 | MIT OR Apache-2.0 |
| `atomic-waker` | 1.1.2 | Apache-2.0 OR MIT |
| `attribute-derive` | 0.10.5 | MIT OR Apache-2.0 |
| `attribute-derive-macro` | 0.10.5 | MIT |
| `axum` | 0.7.9 | MIT |
| `axum-core` | 0.4.5 | MIT |
| `base64` | 0.22.1 | MIT OR Apache-2.0 |
| `base64` | 0.23.1 | MIT OR Apache-2.0 |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 |
| `byteorder` | 1.5.1 | Unlicense OR MIT |
| `bytes` | 1.12.2 | MIT |
| `camino` | 1.2.6 | MIT OR Apache-2.0 |
| `cc` | 1.14.0 | MIT OR Apache-2.0 |
| `cfg_aliases` | 0.2.2 | MIT |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 |
| `chacha20` | 0.10.2 | MIT OR Apache-2.0 |
| `codee` | 0.3.5 | MIT OR Apache-2.0 |
| `collection_literals` | 1.0.3 | MIT |
| `compression-codecs` | 0.4.49 | MIT OR Apache-2.0 |
| `compression-core` | 0.4.34 | MIT OR Apache-2.0 |
| `config` | 0.15.27 | MIT OR Apache-2.0 |
| `console_error_panic_hook` | 0.1.7 | Apache-2.0/MIT |
| `const_format` | 0.2.37 | Zlib |
| `const_format_proc_macros` | 0.2.37 | Zlib |
| `const_str_slice_concat` | 0.1.0 | MIT |
| `convert_case` | 0.6.0 | MIT |
| `convert_case` | 0.7.1 | MIT |
| `cpufeatures` | 0.3.2 | MIT OR Apache-2.0 |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 |
| `crossbeam-utils` | 0.8.23 | MIT OR Apache-2.0 |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 |
| `dashmap` | 6.2.1 | MIT |
| `data-encoding` | 2.11.1 | MIT |
| `derive-where` | 1.7.0 | MIT OR Apache-2.0 |
| `digest` | 0.10.7 | MIT OR Apache-2.0 |
| `displaydoc` | 0.2.7 | MIT OR Apache-2.0 |
| `drain_filter_polyfill` | 0.1.3 | MIT OR Apache-2.0 |
| `dyn-clone` | 1.0.20 | MIT OR Apache-2.0 |
| `either` | 1.19.0 | MIT OR Apache-2.0 |
| `either_of` | 0.1.9 | MIT |
| `equivalent` | 1.0.3 | Apache-2.0 OR MIT |
| `errno` | 0.3.15 | MIT OR Apache-2.0 |
| `event-listener` | 5.4.2 | Apache-2.0 OR MIT |
| `event-listener-strategy` | 0.5.4 | Apache-2.0 OR MIT |
| `find-msvc-tools` | 0.1.18 | MIT OR Apache-2.0 |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 |
| `form_urlencoded` | 1.2.3 | MIT OR Apache-2.0 |
| `futures` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-channel` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-core` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-executor` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-io` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-macro` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-sink` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-task` | 0.3.34 | MIT OR Apache-2.0 |
| `futures-util` | 0.3.34 | MIT OR Apache-2.0 |
| `generic-array` | 0.14.7 | MIT |
| `getrandom` | 0.2.17 | MIT OR Apache-2.0 |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 |
| `gloo-net` | 0.6.0 | MIT OR Apache-2.0 |
| `gloo-timers` | 0.3.0 | MIT OR Apache-2.0 |
| `gloo-utils` | 0.2.0 | MIT OR Apache-2.0 |
| `guardian` | 1.3.0 | MIT OR Apache-2.0 |
| `hashbrown` | 0.14.5 | MIT OR Apache-2.0 |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 |
| `hex` | 0.4.3 | MIT OR Apache-2.0 |
| `html-escape` | 0.2.15 | MIT |
| `http` | 1.6.0 | MIT OR Apache-2.0 |
| `http-body` | 1.1.0 | MIT |
| `http-body-util` | 0.1.5 | MIT |
| `httparse` | 1.10.1 | MIT OR Apache-2.0 |
| `httpdate` | 1.0.3 | MIT OR Apache-2.0 |
| `hydration_context` | 0.2.1 | MIT |
| `hyper` | 1.13.1 | MIT |
| `hyper-rustls` | 0.27.10 | Apache-2.0 OR ISC OR MIT |
| `hyper-util` | 0.1.22 | MIT |
| `icu_collections` | 2.4.0 | Unicode-3.0 |
| `icu_locale_core` | 2.4.0 | Unicode-3.0 |
| `icu_normalizer` | 2.4.0 | Unicode-3.0 |
| `icu_normalizer_data` | 2.4.0 | Unicode-3.0 |
| `icu_properties` | 2.4.0 | Unicode-3.0 |
| `icu_properties_data` | 2.4.0 | Unicode-3.0 |
| `icu_provider` | 2.4.0 | Unicode-3.0 |
| `idna` | 1.1.0 | MIT OR Apache-2.0 |
| `idna_adapter` | 1.2.2 | Apache-2.0 OR MIT |
| `indexmap` | 2.15.0 | Apache-2.0 OR MIT |
| `interpolator` | 0.5.0 | MIT OR Apache-2.0 |
| `ipnet` | 2.12.3 | MIT OR Apache-2.0 |
| `itertools` | 0.14.0 | MIT OR Apache-2.0 |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 |
| `js-sys` | 0.3.107 | MIT OR Apache-2.0 |
| `konst` | 0.2.20 | Zlib |
| `konst_macro_rules` | 0.2.19 | Zlib |
| `lazy_static` | 1.5.1 | MIT OR Apache-2.0 |
| `leptos` | 0.7.8 | MIT |
| `leptos_config` | 0.7.8 | MIT |
| `leptos_dom` | 0.7.8 | MIT |
| `leptos_hot_reload` | 0.7.8 | MIT |
| `leptos_macro` | 0.7.9 | MIT |
| `leptos_server` | 0.7.8 | MIT |
| `libc` | 0.2.191 | MIT OR Apache-2.0 |
| `linear-map` | 1.2.0 | MIT/Apache-2.0 |
| `litemap` | 0.8.3 | Unicode-3.0 |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 |
| `lofty` | 0.18.2 | MIT OR Apache-2.0 |
| `lofty_attr` | 0.9.0 | MIT OR Apache-2.0 |
| `log` | 0.4.35 | MIT OR Apache-2.0 |
| `lru-slab` | 0.1.3 | MIT OR Apache-2.0 OR Zlib |
| `manyhow` | 0.11.4 | MIT OR Apache-2.0 |
| `manyhow-macros` | 0.11.4 | MIT OR Apache-2.0 |
| `matchers` | 0.2.0 | MIT |
| `matchit` | 0.7.3 | MIT AND BSD-3-Clause |
| `memchr` | 2.8.4 | Unlicense OR MIT |
| `mime` | 0.3.18 | MIT OR Apache-2.0 |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 |
| `mio` | 1.2.6 | MIT |
| `next_tuple` | 0.1.0 | MIT |
| `nu-ansi-term` | 0.50.3 | MIT |
| `oco_ref` | 0.2.1 | MIT |
| `ogg_pager` | 0.6.1 | MIT OR Apache-2.0 |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 |
| `or_poisoned` | 0.1.0 | MIT |
| `parking` | 2.2.1 | Apache-2.0 OR MIT |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 |
| `paste` | 1.0.15 | MIT OR Apache-2.0 |
| `pathdiff` | 0.2.3 | MIT/Apache-2.0 |
| `percent-encoding` | 2.3.2 | MIT OR Apache-2.0 |
| `pin-project` | 1.2.0 | Apache-2.0 OR MIT |
| `pin-project-internal` | 1.2.0 | Apache-2.0 OR MIT |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT |
| `potential_utf` | 0.1.6 | Unicode-3.0 |
| `ppv-lite86` | 0.2.21 | MIT OR Apache-2.0 |
| `prettyplease` | 0.2.37 | MIT OR Apache-2.0 |
| `proc-macro-error-attr2` | 2.0.0 | MIT OR Apache-2.0 |
| `proc-macro-error2` | 2.0.1 | MIT OR Apache-2.0 |
| `proc-macro-utils` | 0.10.0 | MIT OR Apache-2.0 |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 |
| `proc-macro2-diagnostics` | 0.10.1 | MIT/Apache-2.0 |
| `quinn` | 0.11.12 | MIT OR Apache-2.0 |
| `quinn-proto` | 0.11.19 | MIT OR Apache-2.0 |
| `quinn-udp` | 0.5.16 | MIT OR Apache-2.0 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 |
| `quote-use` | 0.8.4 | MIT |
| `quote-use-macros` | 0.8.4 | MIT |
| `r-efi` | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later |
| `rand` | 0.8.8 | MIT OR Apache-2.0 |
| `rand` | 0.10.5 | MIT OR Apache-2.0 |
| `rand_chacha` | 0.3.1 | MIT OR Apache-2.0 |
| `rand_core` | 0.6.4 | MIT OR Apache-2.0 |
| `rand_core` | 0.10.1 | MIT OR Apache-2.0 |
| `rand_pcg` | 0.10.3 | MIT OR Apache-2.0 |
| `reactive_graph` | 0.1.8 | MIT |
| `reactive_stores` | 0.1.8 | MIT |
| `reactive_stores_macro` | 0.1.8 | MIT |
| `redox_syscall` | 0.5.18 | MIT |
| `regex` | 1.13.2 | MIT OR Apache-2.0 |
| `regex-automata` | 0.4.19 | MIT OR Apache-2.0 |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 |
| `reqwest` | 0.12.28 | MIT OR Apache-2.0 |
| `ring` | 0.17.14 | Apache-2.0 AND ISC |
| `rstml` | 0.12.1 | MIT |
| `rustc-hash` | 2.1.4 | Apache-2.0 OR MIT |
| `rustls` | 0.23.49 | Apache-2.0 OR ISC OR MIT |
| `rustls-pki-types` | 1.16.0 | MIT OR Apache-2.0 |
| `rustls-webpki` | 0.103.17 | ISC |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 |
| `ryu` | 1.0.23 | Apache-2.0 OR BSL-1.0 |
| `same-file` | 1.0.6 | Unlicense/MIT |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 |
| `send_wrapper` | 0.6.0 | MIT/Apache-2.0 |
| `serde` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 |
| `serde_path_to_error` | 0.1.20 | MIT OR Apache-2.0 |
| `serde_qs` | 0.13.0 | MIT/Apache-2.0 |
| `serde_spanned` | 1.1.3 | MIT OR Apache-2.0 |
| `serde_urlencoded` | 0.7.1 | MIT/Apache-2.0 |
| `server_fn` | 0.7.8 | MIT |
| `server_fn_macro` | 0.7.8 | MIT |
| `server_fn_macro_default` | 0.7.8 | MIT |
| `sha1` | 0.10.7 | MIT OR Apache-2.0 |
| `sharded-slab` | 0.1.7 | MIT |
| `shlex` | 2.0.1 | MIT OR Apache-2.0 |
| `signal-hook-registry` | 1.4.9 | MIT OR Apache-2.0 |
| `simd-adler32` | 0.3.10 | MIT |
| `slab` | 0.4.12 | MIT |
| `slotmap` | 1.1.1 | Zlib |
| `smallvec` | 1.16.6 | MIT OR Apache-2.0 |
| `socket2` | 0.6.7 | MIT OR Apache-2.0 |
| `stable_deref_trait` | 1.2.1 | MIT OR Apache-2.0 |
| `subtle` | 2.6.1 | BSD-3-Clause |
| `syn` | 2.0.119 | MIT OR Apache-2.0 |
| `syn` | 3.0.10 | MIT OR Apache-2.0 |
| `syn_derive` | 0.2.0 | MIT OR Apache-2.0 |
| `sync_wrapper` | 1.0.3 | Apache-2.0 |
| `synstructure` | 0.14.0 | MIT |
| `tachys` | 0.1.9 | MIT |
| `thiserror` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 |
| `thiserror-impl` | 1.0.69 | MIT OR Apache-2.0 |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 |
| `thread_local` | 1.1.10 | MIT OR Apache-2.0 |
| `throw_error` | 0.2.0 | MIT |
| `tinystr` | 0.8.5 | Unicode-3.0 |
| `tinyvec` | 1.13.3 | Zlib OR Apache-2.0 OR MIT |
| `tokio` | 1.54.2 | MIT |
| `tokio-macros` | 2.7.2 | MIT |
| `tokio-rustls` | 0.26.6 | MIT OR Apache-2.0 |
| `tokio-util` | 0.7.20 | MIT |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_datetime` | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_parser` | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 |
| `toml_writer` | 1.2.0+spec-1.1.0 | MIT OR Apache-2.0 |
| `tower` | 0.4.13 | MIT |
| `tower` | 0.5.3 | MIT |
| `tower-http` | 0.6.11 | MIT |
| `tower-http` | 0.5.2 | MIT |
| `tower-layer` | 0.3.3 | MIT |
| `tower-service` | 0.3.3 | MIT |
| `tracing` | 0.1.44 | MIT |
| `tracing-attributes` | 0.1.32 | MIT |
| `tracing-core` | 0.1.37 | MIT |
| `tracing-log` | 0.2.0 | MIT |
| `tracing-subscriber` | 0.3.23 | MIT |
| `try-lock` | 0.2.5 | MIT |
| `typed-builder` | 0.20.1 | MIT OR Apache-2.0 |
| `typed-builder-macro` | 0.20.1 | MIT OR Apache-2.0 |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-segmentation` | 1.14.0 | MIT OR Apache-2.0 |
| `unicode-xid` | 0.2.6 | MIT OR Apache-2.0 |
| `untrusted` | 0.9.0 | ISC |
| `url` | 2.5.9 | MIT OR Apache-2.0 |
| `utf_types` | 1.0.0 | Apache-2.0 OR MIT |
| `utf8_iter` | 1.1.0 | Apache-2.0 OR MIT |
| `uuid` | 1.29.3 | Apache-2.0 OR MIT |
| `valuable` | 0.1.1 | MIT |
| `version_check` | 0.9.5 | MIT/Apache-2.0 |
| `walkdir` | 2.5.1 | Unlicense/MIT |
| `want` | 0.3.2 | MIT |
| `wasi` | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-futures` | 0.4.80 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-streams` | 0.4.2 | MIT OR Apache-2.0 |
| `web-sys` | 0.3.107 | MIT OR Apache-2.0 |
| `web-time` | 1.1.0 | MIT OR Apache-2.0 |
| `webpki-roots` | 1.0.12 | CDLA-Permissive-2.0 |
| `winapi-util` | 0.1.11 | Unlicense OR MIT |
| `windows_aarch64_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_aarch64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_gnu` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_i686_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_gnu` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_gnullvm` | 0.52.6 | MIT OR Apache-2.0 |
| `windows_x86_64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 |
| `windows-sys` | 0.52.0 | MIT OR Apache-2.0 |
| `windows-targets` | 0.52.6 | MIT OR Apache-2.0 |
| `winnow` | 1.0.5 | MIT |
| `writeable` | 0.6.4 | Unicode-3.0 |
| `xxhash-rust` | 0.8.21 | BSL-1.0 |
| `yansi` | 1.0.1 | MIT OR Apache-2.0 |
| `yoke` | 0.8.4 | Unicode-3.0 |
| `yoke-derive` | 0.8.4 | Unicode-3.0 |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerofrom` | 0.1.8 | Unicode-3.0 |
| `zerofrom-derive` | 0.1.8 | Unicode-3.0 |
| `zeroize` | 1.9.2 | Apache-2.0 OR MIT |
| `zerotrie` | 0.2.5 | Unicode-3.0 |
| `zerovec` | 0.11.9 | Unicode-3.0 |
| `zerovec-derive` | 0.11.7 | Unicode-3.0 |
| `zlib-rs` | 0.6.9 | Zlib |
| `zmij` | 1.0.23 | MIT |
