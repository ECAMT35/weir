//! `Weir` 命令行参数定义。

use std::path::PathBuf;

use clap::Parser;

/// 面向 `river-classic` 的极简、低占用 Wayland 状态栏。
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = "weir",
    version,
    about = "面向 river-classic 的极简 Wayland 状态栏"
)]
pub struct CliArgs {
    /// 指定 TOML 配置文件路径（默认读取 `$XDG_CONFIG_HOME/weir/config.toml`）。
    #[arg(short, long, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// 指定命名管道（FIFO）路径接收 **StatusLine**（优先于配置项，未指定时监听 `stdin`）。
    #[arg(long, value_name = "PATH")]
    pub fifo: Option<PathBuf>,

    /// 仅在指定名称的 **Output** 上挂载 **Bar**（可重复传入或逗号分隔，优先于配置输出过滤）。
    #[arg(long, value_name = "NAME", value_delimiter = ',')]
    pub output: Vec<String>,

    /// 在不连接 Wayland 的情况下校验配置并退出。
    #[arg(long)]
    pub check_config: bool,

    /// 输出 `debug` 级别诊断日志到 `stderr`。
    #[arg(short, long)]
    pub verbose: bool,
}
