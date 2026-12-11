# Weir

Weir 是一个面向 `river-classic` 的轻量 Wayland 状态栏，使用纯 Rust 编写，设计灵感源自 [dam](https://codeberg.org/sewn/dam)。

## 优势

- **轻量化与低占用**：专注合成器事件响应与按需渲染，不内置硬件、音频或 DBus 轮询；状态内容由外部脚本通过 `stdin` 或命名管道（FIFO）按需传入，兼顾极低资源消耗(见发布版本标注)与自由定制。
- **TOML 配置与热重载**：外观、字体、配色与鼠标交互均由配置文件管理，无需修改源码重编译；支持 `--check-config` 离线校验，并可通过 `SIGHUP` 热重载（新配置有误时自动保留旧配置）。
- **多语言字体与高分屏支持**：原生支持分数缩放与多显示器独立管理；按需加载主字体与缺失字符回退字体，中文、Emoji 与 Nerd Fonts 图标共存无需启动全盘扫描，异常字体环境下也不会崩溃。
- **外观与交互高度可定制**：支持 `#rrggbbaa` 透明色与各分区独立底色、Layout/Mode 别名映射、状态文本内联着色（自动忽略不安全的内嵌执行标记），以及全分区鼠标点击与滚轮定制。

## 截图

![](examples/20261211214302.png)

![](examples/20261211214232.png)

![](examples/20261211214244.png)

## 编译、安装与使用

### 编译

构建需要 Rust 工具链（Edition 2024）：

```bash
cargo build --release
```

编译完成后，可执行文件位于 `target/release/weir`。

### 安装

```bash
# 方式一：安装到 ~/.cargo/bin/weir
cargo install --path .

# 方式二：手动安装到 PATH 目录
install -Dm755 target/release/weir ~/.local/bin/weir

# 复制配置模板（可选，默认读取 $XDG_CONFIG_HOME/weir/config.toml 或 ~/.config/weir/config.toml）
install -Dm644 examples/config.toml ~/.config/weir/config.toml
```

### 运行与常用命令

> 提示：`weir` 以换行符 `\n` 作为每条状态文本的分隔边界，请确保外部状态脚本每次输出末尾都带有换行。

```bash
# 1. 通过 stdin 接收状态输出（配合仓库自带的 Bash 示例脚本）
./examples/weir-blocks.sh | weir

# 2. 通过命名管道（FIFO）接收状态输出
mkfifo /tmp/weir.fifo
weir --fifo /tmp/weir.fifo &
./examples/weir-blocks.sh > /tmp/weir.fifo

# 3. 校验配置文件（不连接 Wayland）
weir --check-config --config ~/.config/weir/config.toml

# 4. 热重载配置
pkill -HUP weir
```

### 命令行参数

| 参数 | 说明 |
| :--- | :--- |
| `-c, --config <PATH>` | 指定 TOML 配置文件路径（默认读取 `$XDG_CONFIG_HOME/weir/config.toml` 或 `~/.config/weir/config.toml`） |
| `--fifo <PATH>` | 通过命名管道（FIFO）接收状态文本（优先于配置；未指定时从 `stdin` 读取） |
| `--output <NAME>` | 仅在指定名称的显示器（`wl_output`）上显示状态栏，可重复传入或用逗号分隔（优先于配置过滤） |
| `--check-config` | 仅校验配置文件有效性后退出，不连接 Wayland |
| `-v, --verbose` | 向 `stderr` 输出 `debug` 级别诊断日志 |
| `-h, --help` / `-V, --version` | 显示帮助或版本信息 |

## 配置项参数

仓库已提供完整的配置模板 [examples/config.toml](examples/config.toml) 和状态生成脚本 [examples/weir-blocks.sh](examples/weir-blocks.sh)。配置采用严格校验，包含未知字段时会直接报错。

### 1. 基础与布局

| 参数 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `position` | `"top" \| "bottom"` | `"top"` | 状态栏停靠在屏幕顶部或底部 |
| `height` | `u32` (> 0) | 自动推导 | 逻辑高度（px）；省略时按字体行高与 `vertical_padding` 自动计算 |
| `font_family` | `string` | 系统 `monospace` | 主字体族名称（不可为空白）；省略时使用系统默认 `monospace`，`SIGHUP` 仅在修改该项时更新字体缓存 |
| `font_size` | `f32` (> 0) | `14.0` | 主字体逻辑字号（px） |
| `vertical_padding` | `u32` | `4` | 状态栏上下内边距（px） |
| `tag_padding_x` | `u32` | `8` | 单个 Tag 的左右内边距（px） |
| `section_padding_x` | `u32` | `10` | Layout、Mode、Title、Status 区块的左右内边距（px） |
| `tag_labels` | `string[]` | `["1".."9"]` | 默认显示的 Tag 标签（1–32 个非空字符串）；10–32 号位在活跃时动态追加 |
| `hide_empty_tags` | `bool` | `false` | 是否隐藏无窗口且未聚焦、非紧急的默认 Tag |
| `outputs` | `string[]` | 全部允许 | 允许挂载状态栏的 `wl_output` 名称白名单（设置时不能为空列表） |
| `exclude_outputs` | `string[]` | `[]` | 禁止挂载状态栏的 `wl_output` 名称黑名单（优先级高于 `outputs`） |
| `mirror_focus` | `bool` | `false` | 多显示器时是否在所有状态栏上同步显示当前焦点 Mode 与窗口标题 |
| `fifo` | `string` | 无（使用 `stdin`） | 读取状态文本的 FIFO 路径（不可为空字符串） |
| `status_eof` | `"clear" \| "retain"` | `"clear"` | `stdin` 遇到 EOF 或 FIFO 写端关闭时，清空还是保留最后一条状态 |
| `status_markup` | `bool` | `true` | 是否解析状态文本中的 `^fg(#rrggbb[aa])`、`^bg(#rrggbb[aa])`、`^d`、`^^` 样式标记（刻意忽略 `^ca(...)` 内嵌命令） |

### 2. `[margin]` 外边距

设置状态栏与屏幕边缘的逻辑像素间距，包含 `top`、`right`、`bottom`、`left` 四个字段，默认均为 `0`。

### 3. `[sections]` 区块开关

控制各功能区域是否显示，包含 `tags`、`layout`、`mode`、`title`、`status` 五个布尔字段，默认均为 `true`。

### 4. `[layout_aliases]` 与 `[mode_aliases]` 名称映射

将合成器上报的原始 Layout 或 Mode 名称替换为更直观的符号或文本；若映射为空字符串 `""`，则隐藏该区块：

```toml
[layout_aliases]
"left" = "[]="
"right" = "=[]"
"top" = "[^]"
"bottom" = "[_]"
"monocle" = "[M]"

[mode_aliases]
"normal" = ""
```

### 5. `[theme]` 主题配色

所有颜色均支持 `#rrggbb` 与 `#rrggbbaa`（带透明度）格式：

- **全局与焦点配色**：
  - `bar_bg`（默认 `#1a1b26`）、`bar_fg`（默认 `#c0caf5`）
  - `bar_focused_bg` / `bar_focused_fg`（可选，显示器持有焦点时覆盖全局色）
  - `bar_unfocused_bg` / `bar_unfocused_fg`（可选，显示器未持有焦点时覆盖全局色）
- **Tag 状态配色**（每组均包含 `fg` 与 `bg`）：
  - `[theme.tag_focused]`：默认 `#1a1b26` / `#7aa2f7`
  - `[theme.tag_unfocused]`：默认 `#c0caf5` / `#3b4261`
  - `[theme.tag_occupied]`：默认 `#c0caf5` / `#292e42`
  - `[theme.tag_urgent]`：默认 `#1a1b26` / `#f7768e`
  - `[theme.tag_empty]`：默认 `#565f89` / `#1a1b26`
- **文本分区独立覆写**（均可选 `fg` 与 `bg`，省略时回退全局有效色）：
  - `[theme.layout]`、`[theme.mode]`、`[theme.title]`、`[theme.status]`（其中 `status.fg` 也是状态文本在未使用 `^fg(...)` 时的默认前景色）

### 6. `[pointer.<zone>]` 指针与滚轮动作

可配置分区 `<zone>` 包括 `tags`、`layout`、`mode`、`title`、`status`、`empty`（Bar 空白留白区）；支持的按键为 `left`、`middle`、`right`、`scroll_up`、`scroll_down`。

每个按键支持以下配置形式：

- **省略**：沿用默认行为（`tags` 区默认左键切换聚焦 Tag、右键切换显示 Tag、滚轮在可见 Tag 间切换；`empty` 空白区默认左键执行 `zoom`，多屏时先 `focus-output` 再执行；其余分区与中键默认不触发操作）。
- **`"none"`**：显式禁用该按键动作。
- **`{ river = "..." }` 或 `{ river = [...] }`**：通过 `zriver_control_v1` 协议直接向合成器发送控制指令。
- **`{ exec = "..." }` 或 `{ exec = [...] }`**：异步启动外部命令（字符串经 `sh -c` 执行，数组则直接作为命令与参数执行）。

> **安全边界**：占位符（`{tag}`、`{tag_mask}`、`{tag_label}`、`{output}`、`{output_id}`、`{seat_id}`、`{layout}`、`{mode}`、`{title}`、`{status}`、`{button}`）**仅允许用于 `river` 与数组形式 `exec = [...]`**，不能写在字符串形式 `exec = "..."` 中，以免外部窗口标题或状态文本触发 shell 命令注入（不含已知占位符的普通命令及 `awk '{print $1}'` 等大括号写法不受影响）。需要配合管道使用占位符时，可通过位置参数传参：

```toml
[pointer.tags]
scroll_up = "none"
scroll_down = "none"

[pointer.title]
left = { river = ["zoom"] }
# 安全传递窗口标题到 shell 管道：使用位置参数 "$1"，切勿拼接进字符串 exec
right = { exec = ["sh", "-c", "printf '%s' \"$1\" | wl-copy", "_", "{title}"] }

[pointer.status]
middle = { exec = ["foot"] }

[pointer.empty]
# 覆盖空白区默认的左键 zoom，例如改为顺序切换焦点窗口，或设为 "none" 禁用
left = { river = ["focus-view", "next"] }
```
