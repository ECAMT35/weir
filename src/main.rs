//! `Weir` 二进制入口：解析 CLI 参数、初始化日志并执行配置校验或启动主循环。

use std::io;

use clap::Parser;
use tracing::info;
use tracing_subscriber::EnvFilter;
use weir::RunOptions;
use weir::cli::CliArgs;

fn init_tracing(verbose: bool) {
    let filter = if verbose {
        EnvFilter::new("debug")
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"))
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .init();
}

fn main() -> anyhow::Result<()> {
    let args = CliArgs::parse();
    init_tracing(args.verbose);

    if args.check_config {
        weir::config::validate_output_names("--output", &args.output)?;
        let cfg = weir::config::load_config(args.config.as_deref())?;
        info!(
            position = ?cfg.position,
            tag_count = cfg.tag_labels.len(),
            "配置校验通过"
        );
        return Ok(());
    }

    weir::run_with_options(RunOptions {
        config: args.config,
        fifo: args.fifo,
        outputs: args.output,
    })?;
    Ok(())
}
