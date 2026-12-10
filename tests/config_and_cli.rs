//! 配置加载、校验与 CLI 接缝集成测试（不依赖 Wayland）。

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use weir::config::{load_config_with_env, parse_config_str, resolve_default_config_path_with};
use weir::error::WeirError;
use weir::model::{
    ActionSpec, BarConfig, BarPosition, Color, ExecCommand, PointerBinding, SectionStyle,
    StatusEofPolicy,
};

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

#[test]
fn parses_and_validates_output_filters_mirror_focus_and_focus_theme() {
    use clap::Parser;
    use weir::cli::CliArgs;

    let defaults = BarConfig::default();
    assert!(defaults.outputs.include.is_empty());
    assert!(defaults.outputs.exclude.is_empty());
    assert!(!defaults.mirror_focus);
    assert_ne!(defaults.theme.tag_focused, defaults.theme.tag_unfocused);
    assert_eq!(defaults.theme.bar_focused_bg, None);
    assert_eq!(defaults.theme.bar_focused_fg, None);
    assert_eq!(defaults.theme.bar_unfocused_bg, None);
    assert_eq!(defaults.theme.bar_unfocused_fg, None);

    let toml = r##"
outputs = ["DP-1", "HDMI-A-1"]
exclude_outputs = ["eDP-1"]
mirror_focus = true

[theme]
bar_focused_bg = "#24283b"
bar_focused_fg = "#ffffff"
bar_unfocused_bg = "#16161e"
bar_unfocused_fg = "#787c99"
tag_unfocused = { fg = "#a9b1d6", bg = "#414868" }
"##;

    let cfg = parse_config_str(toml).expect("valid multi-output config should parse");
    assert_eq!(cfg.outputs.include, vec!["DP-1", "HDMI-A-1"]);
    assert_eq!(cfg.outputs.exclude, vec!["eDP-1"]);
    assert!(cfg.mirror_focus);
    assert_eq!(cfg.theme.bar_focused_bg, Some(Color::rgb(0x24, 0x28, 0x3b)));
    assert_eq!(cfg.theme.bar_focused_fg, Some(Color::rgb(0xff, 0xff, 0xff)));
    assert_eq!(
        cfg.theme.bar_unfocused_bg,
        Some(Color::rgb(0x16, 0x16, 0x1e))
    );
    assert_eq!(
        cfg.theme.bar_unfocused_fg,
        Some(Color::rgb(0x78, 0x7c, 0x99))
    );
    assert_eq!(cfg.theme.tag_unfocused.fg, Color::rgb(0xa9, 0xb1, 0xd6));
    assert_eq!(cfg.theme.tag_unfocused.bg, Color::rgb(0x41, 0x48, 0x68));

    // 空 outputs 白名单与空白输出名应被拒绝
    assert!(matches!(
        parse_config_str("outputs = []\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("outputs = [\"DP-1\", \"  \"]\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("exclude_outputs = [\"\"]\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("mirror_focus = \"yes\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));

    // CLI --output 支持重复传入与逗号分隔
    let parsed_repeat = CliArgs::try_parse_from(["weir", "--output", "DP-1", "--output", "eDP-1"])
        .expect("repeated --output flags should parse");
    assert_eq!(parsed_repeat.output, vec!["DP-1", "eDP-1"]);

    let parsed_csv = CliArgs::try_parse_from(["weir", "--output", "DP-1,HDMI-A-1"])
        .expect("comma-delimited --output flag should parse");
    assert_eq!(parsed_csv.output, vec!["DP-1", "HDMI-A-1"]);
}

#[test]
fn parses_and_validates_pointer_bindings_for_all_zones() {
    let defaults = BarConfig::default();
    assert_eq!(defaults.pointer.tags.left, PointerBinding::Default);
    assert_eq!(defaults.pointer.tags.right, PointerBinding::Default);
    assert_eq!(defaults.pointer.tags.middle, PointerBinding::Default);
    assert_eq!(defaults.pointer.tags.scroll_up, PointerBinding::Default);
    assert_eq!(defaults.pointer.tags.scroll_down, PointerBinding::Default);
    assert_eq!(defaults.pointer.status.left, PointerBinding::Default);
    assert_eq!(defaults.pointer.empty.left, PointerBinding::Default);

    let toml = r##"
[pointer.tags]
left = { river = ["set-focused-tags", "{tag_mask}"] }
middle = { exec = ["notify-send", "Tag {tag}"] }
right = "none"
scroll_up = { river = "focus-output previous" }

[pointer.layout]
left = { river = ["send-layout-cmd", "rivertile", "main-location next"] }
scroll_up = { river = ["send-layout-cmd", "rivertile", "main-ratio +0.05"] }
scroll_down = { river = ["send-layout-cmd", "rivertile", "main-ratio -0.05"] }

[pointer.mode]
left = { river = ["enter-mode", "normal"] }

[pointer.title]
middle = { river = ["close"] }

[pointer.status]
left = { exec = "pavucontrol" }
right = { exec = ["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"] }

[pointer.empty]
left = { river = "focus-view next" }
right = "none"
"##;

    let cfg = parse_config_str(toml).expect("valid pointer config should parse");
    assert_eq!(
        cfg.pointer.tags.left,
        PointerBinding::Custom(ActionSpec::River(vec![
            "set-focused-tags".to_string(),
            "{tag_mask}".to_string(),
        ]))
    );
    assert_eq!(
        cfg.pointer.tags.middle,
        PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Argv(vec![
            "notify-send".to_string(),
            "Tag {tag}".to_string(),
        ])))
    );
    assert_eq!(cfg.pointer.tags.right, PointerBinding::Disabled);
    assert_eq!(
        cfg.pointer.tags.scroll_up,
        PointerBinding::Custom(ActionSpec::River(vec![
            "focus-output".to_string(),
            "previous".to_string(),
        ]))
    );
    assert_eq!(cfg.pointer.tags.scroll_down, PointerBinding::Default);

    assert_eq!(
        cfg.pointer.layout.left,
        PointerBinding::Custom(ActionSpec::River(vec![
            "send-layout-cmd".to_string(),
            "rivertile".to_string(),
            "main-location next".to_string(),
        ]))
    );
    assert_eq!(
        cfg.pointer.mode.left,
        PointerBinding::Custom(ActionSpec::River(vec![
            "enter-mode".to_string(),
            "normal".to_string(),
        ]))
    );
    assert_eq!(
        cfg.pointer.title.middle,
        PointerBinding::Custom(ActionSpec::River(vec!["close".to_string()]))
    );
    assert_eq!(
        cfg.pointer.status.left,
        PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Shell(
            "pavucontrol".to_string()
        )))
    );
    assert_eq!(
        cfg.pointer.status.right,
        PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Argv(vec![
            "wpctl".to_string(),
            "set-mute".to_string(),
            "@DEFAULT_AUDIO_SINK@".to_string(),
            "toggle".to_string(),
        ])))
    );
    assert_eq!(
        cfg.pointer.empty.left,
        PointerBinding::Custom(ActionSpec::River(vec![
            "focus-view".to_string(),
            "next".to_string(),
        ]))
    );
    assert_eq!(cfg.pointer.empty.right, PointerBinding::Disabled);

    // 校验错误情况：未知字段、无效字符串关键字、空指令、同时设置 river 与 exec
    assert!(matches!(
        parse_config_str("[pointer.tags]\nunknown_btn = \"none\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));
    assert!(matches!(
        parse_config_str("[pointer.unknown_zone]\nleft = \"none\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = \"invalid\"\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = {}\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = { river = \"close\", exec = \"true\" }\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = { river = [] }\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = { exec = \"   \" }\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[pointer.tags]\nleft = { exec = [\"\", \"arg\"] }\n"),
        Err(WeirError::ConfigValidation(_))
    ));
}

#[test]
fn parses_and_validates_per_section_theme_overrides() {
    let toml = r##"
[theme]
bar_bg = "#00000000"

[theme.layout]
bg = "#222222"

[theme.mode]
fg = "#1a1b26"
bg = "#39c5bb"

[theme.title]
fg = "#ffffff"

[theme.status]
fg = "#ebdbb2"
bg = "#222222a6"
"##;

    let cfg = parse_config_str(toml).expect("per-section theme overrides should parse");
    assert_eq!(cfg.theme.bar_bg, Color::rgba(0x00, 0x00, 0x00, 0x00));
    assert_eq!(
        cfg.theme.layout,
        SectionStyle {
            fg: None,
            bg: Some(Color::rgb(0x22, 0x22, 0x22)),
        }
    );
    assert_eq!(
        cfg.theme.mode,
        SectionStyle {
            fg: Some(Color::rgb(0x1a, 0x1b, 0x26)),
            bg: Some(Color::rgb(0x39, 0xc5, 0xbb)),
        }
    );
    assert_eq!(
        cfg.theme.title,
        SectionStyle {
            fg: Some(Color::rgb(0xff, 0xff, 0xff)),
            bg: None,
        }
    );
    assert_eq!(
        cfg.theme.status,
        SectionStyle {
            fg: Some(Color::rgb(0xeb, 0xdb, 0xb2)),
            bg: Some(Color::rgba(0x22, 0x22, 0x22, 0xa6)),
        }
    );

    assert!(matches!(
        parse_config_str("[theme.layout]\nbg = \"not-hex\"\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[theme.status]\nunknown = \"#ffffff\"\n"),
        Err(WeirError::ConfigParse { .. })
    ));
}

#[test]
fn parses_and_validates_layout_and_mode_aliases() {
    let toml = r##"
[layout_aliases]
"left" = "[]="
"right" = "=[]"
"hidden" = ""

[mode_aliases]
"normal" = ""
"passthrough" = "[P]"
"##;

    let cfg = parse_config_str(toml).expect("valid aliases should parse");
    assert_eq!(
        cfg.layout_aliases.get("left").map(String::as_str),
        Some("[]=")
    );
    assert_eq!(
        cfg.layout_aliases.get("right").map(String::as_str),
        Some("=[]")
    );
    assert_eq!(
        cfg.layout_aliases.get("hidden").map(String::as_str),
        Some("")
    );
    assert_eq!(cfg.mode_aliases.get("normal").map(String::as_str), Some(""));
    assert_eq!(
        cfg.mode_aliases.get("passthrough").map(String::as_str),
        Some("[P]")
    );

    assert!(matches!(
        parse_config_str("[layout_aliases]\n\"   \" = \"[]=\"\n"),
        Err(WeirError::ConfigValidation(_))
    ));
    assert!(matches!(
        parse_config_str("[mode_aliases]\n\"\" = \"[N]\"\n"),
        Err(WeirError::ConfigValidation(_))
    ));
}

#[test]
fn rejects_known_placeholders_in_string_exec_and_allows_safe_braces_or_argv() {
    let known_placeholders = [
        "tag",
        "tag_mask",
        "tag_label",
        "output",
        "output_id",
        "seat_id",
        "layout",
        "mode",
        "title",
        "status",
        "button",
    ];

    for key in known_placeholders {
        let toml = format!("[pointer.title]\nleft = {{ exec = \"notify-send '{{{key}}}'\" }}\n");
        let err = parse_config_str(&toml)
            .expect_err(&format!("string exec with {{{key}}} must be rejected"));
        let WeirError::ConfigValidation(msg) = err else {
            panic!("expected ConfigValidation for {{{key}}}, got {err:?}");
        };
        assert!(
            msg.contains("数组"),
            "error message for {{{key}}} should guide user to array form: {msg}"
        );
    }

    // 合法的无占位符 shell 命令（含 awk 大括号、未知大括号、双层大括号）必须通过
    let safe_shell_toml = r##"
[pointer.status]
left = { exec = "ps -eo comm | awk '{print $1}' | head -n 1" }
middle = { exec = "echo {unknown_brace}" }
right = { exec = "echo {{title}}" }
scroll_up = { exec = "echo '{unclosed {title}'" }
"##;
    let safe_cfg = parse_config_str(safe_shell_toml).expect("safe shell braces should pass");
    assert_eq!(
        safe_cfg.pointer.status.left,
        PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Shell(
            "ps -eo comm | awk '{print $1}' | head -n 1".to_string()
        )))
    );

    // 数组形式允许占位符（包括通过 sh -c 位置参数安全传参）
    let argv_toml = r##"
[pointer.title]
left = { exec = ["notify-send", "{title}"] }
right = { exec = ["sh", "-c", "printf '%s' \"$1\" | wl-copy", "_", "{title}"] }
"##;
    let argv_cfg = parse_config_str(argv_toml).expect("argv exec with placeholders should pass");
    assert_eq!(
        argv_cfg.pointer.title.right,
        PointerBinding::Custom(ActionSpec::Exec(ExecCommand::Argv(vec![
            "sh".to_string(),
            "-c".to_string(),
            "printf '%s' \"$1\" | wl-copy".to_string(),
            "_".to_string(),
            "{title}".to_string(),
        ])))
    );

    // --check-config 也必须在无 Wayland 环境下拒绝字符串 exec 中的已知占位符
    let bin = env!("CARGO_BIN_EXE_weir");
    let tmp = make_temp_dir("check-config-exec-placeholder");
    let bad_cfg = tmp.join("bad-exec.toml");
    fs::write(
        &bad_cfg,
        "[pointer.status]\nleft = { exec = \"notify-send {status}\" }\n",
    )
    .expect("write bad exec cfg");

    let out = std::process::Command::new(bin)
        .env_remove("WAYLAND_DISPLAY")
        .arg("--check-config")
        .arg("--config")
        .arg(&bad_cfg)
        .output()
        .expect("run weir --check-config");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("{status}") && stderr.contains("数组"),
        "expected placeholder rejection diagnostic in stderr, got: {stderr}"
    );

    let _ = fs::remove_dir_all(&tmp);
}
