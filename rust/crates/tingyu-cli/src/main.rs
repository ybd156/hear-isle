//! 听屿命令行工具（占位）。
//!
//! 目前只打印一行说明：真正的子命令（`scan` / `export` / `stats`）依赖服务端的
//! domain 层，等接口稳定再落地。刻意不引入任何依赖，避免 manifest 里挂着一堆
//! 「声明了但没用」的 crate（`cargo check` 会直接报 unused dependency）。
fn main() {
    println!("tingyu-cli: 子命令尚未实现（scan / export / stats 计划中）");
}