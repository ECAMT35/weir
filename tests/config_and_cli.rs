//! 配置加载、校验与 CLI 接缝集成测试（不依赖 Wayland）。

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use weir::config::{load_config_with_env, parse_config_str, resolve_default_config_path_with};
use weir::error::WeirError;
use weir::model::{BarConfig, BarPosition, Color, StatusEofPolicy};

fn make_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    let dir =
        std::env::temp_dir().join(format!("weir-test-{prefix}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn parses_partial_toml_and_merges_with_defaults() {
    let toml = r##"
position = "bottom"
height = 30
font_family = "JetBrainsMono Nerd Font"
font_size = 13.5
hide_empty_tags = true
tag_labels = ["󰣇", "󰈹", "", ""]

[margin]
top = 4
left = 8

[sections]
layout = false

[theme]
bar_bg = "#11111b80"
tag_focused = { fg = "#1e1e2e", bg = "#cba6f7" }
"##;

    let cfg = parse_config_str(toml).expect("valid partial config should parse");
    let defaults = BarConfig::default();

    assert_eq!(cfg.position, BarPosition::Bottom);
    assert_eq!(cfg.height, Some(30));
    assert_eq!(cfg.font_family.as_deref(), Some("JetBrainsMono Nerd Font"));
    assert_eq!(cfg.font_size, 13.5);
    assert!(cfg.hide_empty_tags);
    assert_eq!(cfg.tag_labels, vec!["󰣇", "󰈹", "", ""]);

    assert_eq!(cfg.margin.top, 4);
    assert_eq!(cfg.margin.left, 8);
    assert_eq!(cfg.margin.right, 0);
    assert_eq!(cfg.margin.bottom, 0);

    assert!(cfg.sections.tags);
    assert!(!cfg.sections.layout);
    assert!(cfg.sections.mode);
    assert!(cfg.sections.title);
    assert!(cfg.sections.status);

    assert_eq!(cfg.theme.bar_bg, Color::rgba(0x11, 0x11, 0x1b, 0x80));
    assert_eq!(cfg.theme.bar_fg, defaults.theme.bar_fg);
    assert_eq!(cfg.theme.tag_focused.fg, Color::rgb(0x1e, 0x1e, 0x2e));
    assert_eq!(cfg.theme.tag_focused.bg, Color::rgb(0xcb, 0xa6, 0xf7));
    assert_eq!(cfg.theme.tag_empty, defaults.theme.tag_empty);
}

#[test]
fn resolves_xdg_and_home_default_config_paths_and_falls_back_when_missing() {
    let xdg_path = resolve_default_config_path_with(
        Some(OsStr::new("/tmp/custom-xdg")),
        Some(OsStr::new("/home/tester")),
    );
    assert_eq!(
        xdg_path,
        Some(PathBuf::from("/tmp/custom-xdg/weir/config.toml"))
    );

    let home_fallback =
        resolve_default_config_path_with(Some(OsStr::new("")), Some(OsStr::new("/home/tester")));
    assert_eq!(
        home_fallback,
        Some(PathBuf::from("/home/tester/.config/weir/config.toml"))
    );

    let missing_dir = make_temp_dir("missing-xdg");
    let cfg = load_config_with_env(None, Some(missing_dir.as_os_str()), None)
        .expect("missing default config should fall back to defaults");
    assert_eq!(cfg, BarConfig::default());

    let explicit_missing = missing_dir.join("does-not-exist.toml");
    let err = load_config_with_env(Some(&explicit_missing), None, None)
        .expect_err("explicit missing --config path must error");
    assert!(matches!(err, WeirError::ConfigRead { .. }));

    let _ = fs::remove_dir_all(&missing_dir);
}

#[test]
fn rejects_syntax_errors_unknown_fields_and_invalid_values() {
    assert!(matches!(
        parse_config_str("position = [unclosed"),
        Err(WeirError::ConfigParse { .. })
    ));

    assert!(matches!(
        parse_config_str("unknown_key = 42"),
        Err(WeirError::ConfigParse { .. })
    ));

    assert!(matches!(
        parse_config_str("height = -12"),
        Err(WeirError::ConfigParse { .. })
    ));

    assert!(matches!(
        parse_config_str("height = 0"),
        Err(WeirError::ConfigValidation(_))
    ));

    assert!(matches!(
        parse_config_str("font_size = 0.0"),
        Err(WeirError::ConfigValidation(_))
    ));

    assert!(matches!(
        parse_config_str("font_family = \"  \""),
        Err(WeirError::ConfigValidation(_))
    ));

    assert!(matches!(
        parse_config_str("tag_labels = []"),
        Err(WeirError::ConfigValidation(_))
    ));

    let too_many_tags = format!(
        "tag_labels = [{}]",
        (1..=33)
            .map(|n| format!("\"{n}\""))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert!(matches!(
        parse_config_str(&too_many_tags),
        Err(WeirError::ConfigValidation(_))
    ));

    assert!(matches!(
        parse_config_str("[theme]\nbar_bg = \"1a1b26\""),
        Err(WeirError::ConfigValidation(_))
    ));

    assert!(matches!(
        parse_config_str("[theme]\nbar_fg = \"#zzzzzz\""),
        Err(WeirError::ConfigValidation(_))
    ));
}

#[test]
fn loads_existing_xdg_config_and_reports_invalid_xdg_config() {
    let xdg_dir = make_temp_dir("existing-xdg");
    let weir_dir = xdg_dir.join("weir");
    fs::create_dir_all(&weir_dir).expect("create weir config dir");
    let config_file = weir_dir.join("config.toml");

    fs::write(&config_file, "font_size = 16.0\nhide_empty_tags = true\n").expect("write config");
    let loaded = load_config_with_env(None, Some(xdg_dir.as_os_str()), None)
        .expect("existing valid xdg config should load");
    assert_eq!(loaded.font_size, 16.0);
    assert!(loaded.hide_empty_tags);

    fs::write(&config_file, "bad_field = 123\n").expect("write invalid config");
    let err = load_config_with_env(None, Some(xdg_dir.as_os_str()), None)
        .expect_err("existing invalid xdg config must error");
    assert!(matches!(err, WeirError::ConfigParse { .. }));

    let _ = fs::remove_dir_all(&xdg_dir);
}

#[test]
fn parses_cli_flags_and_runs_check_config_without_wayland() {
    use clap::Parser;
    use std::process::Command;
    use weir::cli::CliArgs;

    let parsed = CliArgs::try_parse_from([
        "weir",
        "--config",
        "/tmp/my-weir.toml",
        "--check-config",
        "--verbose",
    ])
    .expect("CLI flags should parse");
    assert_eq!(
        parsed.config.as_deref(),
        Some(std::path::Path::new("/tmp/my-weir.toml"))
    );
    assert!(parsed.check_config);
    assert!(parsed.verbose);

    let bin = env!("CARGO_BIN_EXE_weir");

    // --version 正常输出版本并退出 0
    let version_out = Command::new(bin)
        .arg("--version")
        .output()
        .expect("run weir --version");
    assert!(version_out.status.success());
    let stdout = String::from_utf8_lossy(&version_out.stdout);
    assert!(stdout.contains("weir"));
    assert!(stdout.contains(env!("CARGO_PKG_VERSION")));

    // --check-config 在无 Wayland 环境下校验合法配置应返回 0
    let tmp = make_temp_dir("cli-check");
    let valid_cfg = tmp.join("valid.toml");
    fs::write(&valid_cfg, "position = \"bottom\"\nheight = 28\n").expect("write valid cfg");

    let ok_out = Command::new(bin)
        .env_remove("WAYLAND_DISPLAY")
        .arg("--check-config")
        .arg("--config")
        .arg(&valid_cfg)
        .output()
        .expect("run weir --check-config on valid file");
    assert!(
        ok_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );

    // --check-config 遇到非法配置应返回非零退出码并向 stderr 输出诊断
    let invalid_cfg = tmp.join("invalid.toml");
    fs::write(&invalid_cfg, "[theme]\nbar_bg = \"not-a-color\"\n").expect("write invalid cfg");

    let err_out = Command::new(bin)
        .env_remove("WAYLAND_DISPLAY")
        .arg("--check-config")
        .arg("--config")
        .arg(&invalid_cfg)
        .output()
        .expect("run weir --check-config on invalid file");
    assert!(!err_out.status.success());
    assert!(!err_out.stderr.is_empty());

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn parses_and_validates_fifo_and_status_eof_config_and_cli_flag() {
    use clap::Parser;
    use weir::cli::CliArgs;

    let defaults = BarConfig::default();
    assert_eq!(defaults.fifo, None);
    assert_eq!(defaults.status_eof, StatusEofPolicy::Clear);

    let toml = r#"
fifo = "/tmp/weir-status.fifo"
status_eof = "retain"
"#;
    let cfg = parse_config_str(toml).expect("valid fifo and status_eof should parse");
    assert_eq!(
        cfg.fifo.as_deref(),
        Some(std::path::Path::new("/tmp/weir-status.fifo"))
    );
    assert_eq!(cfg.status_eof, StatusEofPolicy::Retain);

    let clear_cfg = parse_config_str("status_eof = \"clear\"\n").expect("clear should parse");
    assert_eq!(clear_cfg.status_eof, StatusEofPolicy::Clear);

    assert!(matches!(
        parse_config_str("fifo = \"  \"\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("status_eof = \"ignore\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));

    let parsed = CliArgs::try_parse_from(["weir", "--fifo", "/run/user/1000/weir.fifo"])
        .expect("--fifo flag should parse");
    assert_eq!(
        parsed.fifo.as_deref(),
        Some(std::path::Path::new("/run/user/1000/weir.fifo"))
    );
}

#[test]
fn parses_status_markup_toggle_with_default_enabled() {
    let defaults = BarConfig::default();
    assert!(defaults.status_markup);

    let disabled =
        parse_config_str("status_markup = false\n").expect("status_markup = false should parse");
    assert!(!disabled.status_markup);

    let enabled =
        parse_config_str("status_markup = true\n").expect("status_markup = true should parse");
    assert!(enabled.status_markup);

    assert!(matches!(
        parse_config_str("status_markup = \"yes\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));
}
