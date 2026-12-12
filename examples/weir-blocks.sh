#!/usr/bin/env bash
# Weir 状态栏外部状态生成脚本样例
# 用法示例：
#   ./examples/weir-blocks.sh | weir
# 或配合 FIFO：
#   mkfifo /tmp/weir.fifo
#   weir --fifo /tmp/weir.fifo &
#   ./examples/weir-blocks.sh > /tmp/weir.fifo

PID_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
[[ -d "$PID_DIR" && -w "$PID_DIR" ]] || PID_DIR="/tmp"
PID_FILE="${WEIR_PID_FILE:-${PID_DIR}/weir-blocks.pid}"
printf '%s\n' "$$" > "$PID_FILE"

# 设为 1 启用 Weir 内联着色标记（^fg(#rrggbb)...^d），设为 0 输出纯文本
USE_COLOR="${WEIR_BLOCKS_COLOR:-1}"

next_5s=$((SECONDS + 5))
last_10s=$SECONDS
last_60s=$SECONDS
prev_cpu_total=0
prev_cpu_idle=0

sig_bluetooth=0
sig_battery=0
sig_volume=0
sig_microphone=0
sig_brightness=0

# 创建自管道定时器 fd（O_RDWR 打开自身，既实现零 sleep 子进程阻塞等待，
# 又由 trap 写入 1 字节唤醒主循环，彻底规避在 trap 内重入 read 导致的 bash 挂死 Bug）
TIMER_FIFO=$(mktemp -u "${PID_DIR}/weir-timer-XXXXXX")
mkfifo -m 600 "$TIMER_FIFO"
exec {timer_fd}<>"$TIMER_FIFO"
rm -f "$TIMER_FIFO"

colorize() {
    local hex="$1"
    local text="$2"
    if [[ "$USE_COLOR" == "1" && -n "$text" ]]; then
        printf '^fg(%s)%s^d' "$hex" "$text"
    else
        printf '%s' "$text"
    fi
}

# 将 wpctl 输出中的浮点音量（如 "0.45" / "1.00"）转为整数百分比，零 awk 派生
wpctl_percent() {
    local val="$1"
    local whole="${val%%.*}"
    local frac="00"
    [[ "$val" == *.* ]] && frac="${val#*.}00"
    [[ "$whole" =~ ^[0-9]+$ && "${frac:0:2}" =~ ^[0-9]{2}$ ]] || return 1
    printf '%d' "$((10#$whole * 100 + 10#${frac:0:2}))"
}

update_time() {
    LC_TIME=en_US.UTF-8 printf -v time '%(%b-%d %a %H:%M:%S)T' -1
}

update_bluetooth() {
    local icon="󰂯"
    local level=""
    if ! pgrep -x 'bluetoothd' >/dev/null 2>&1; then
        bluetooth=$(colorize "#6c7086" "󰂲")
        return
    fi

    local line
    while IFS= read -r line; do
        if [[ "$line" == *"Battery Percentage"* && "$line" == *"("*")" ]]; then
            level="${line##*(}"
            level="${level%%)*}"
            break
        fi
    done < <(timeout 2 bluetoothctl info < /dev/null 2>/dev/null)

    if [[ -n "$level" ]]; then
        icon="󰂱"
        level="${level}%"
    fi
    bluetooth=$(colorize "#89b4fa" "${icon}${level}")
}

update_battery() {
    local icon=""
    local bat_status=""
    local bat_cap=""
    local bat

    for bat in /sys/class/power_supply/BAT*; do
        if [[ -r "$bat/status" ]]; then
            IFS= read -r bat_status < "$bat/status"
            [[ -r "$bat/capacity" ]] && IFS= read -r bat_cap < "$bat/capacity"
            break
        fi
    done

    if [[ -z "$bat_status" ]]; then
        battery=""
        return
    fi

    case "$bat_status" in
        "Discharging")
            case "$bat_cap" in
                [0-5]) icon="󰂎" ;;
                [6-9]) icon="󰁺" ;;
                1[0-9]) icon="󰁻" ;;
                2[0-9]) icon="󰁼" ;;
                3[0-9]|4[0-9]) icon="󰁽" ;;
                5[0-9]) icon="󰁾" ;;
                6[0-9]) icon="󰁿" ;;
                7[0-9]) icon="󰂀" ;;
                8[0-9]) icon="󰂁" ;;
                9[0-9]) icon="󰂂" ;;
                *) icon="󰁹" ;;
            esac
            if [[ "$bat_cap" =~ ^[0-9]+$ && "$bat_cap" -le 15 ]]; then
                battery=$(colorize "#f38ba8" "${icon}${bat_cap}%")
            elif [[ "$bat_cap" =~ ^[0-9]+$ && "$bat_cap" -le 30 ]]; then
                battery=$(colorize "#f9e2af" "${icon}${bat_cap}%")
            else
                battery=$(colorize "#a6e3a1" "${icon}${bat_cap}%")
            fi
            ;;
        "Not charging"|"Full")
            battery=$(colorize "#a6e3a1" "${bat_cap}%")
            ;;
        "Charging")
            battery=$(colorize "#94e2d5" "${bat_cap}%")
            ;;
        *)
            battery="${bat_cap}%"
            ;;
    esac
}

update_volume() {
    local vol_info
    vol_info=$(timeout 2 wpctl get-volume @DEFAULT_SINK@ < /dev/null 2>/dev/null)
    if [[ -z "$vol_info" ]]; then
        volume=""
        return
    fi
    if [[ "$vol_info" == *"[MUTED]"* ]]; then
        volume=$(colorize "#6c7086" "")
        return
    fi
    local _ raw_val pct
    read -r _ raw_val _ <<< "$vol_info"
    if pct=$(wpctl_percent "$raw_val"); then
        volume="${pct}%"
    else
        volume=""
    fi
}

update_microphone() {
    local vol_info icon="" level=""
    vol_info=$(timeout 2 wpctl get-volume @DEFAULT_AUDIO_SOURCE@ < /dev/null 2>/dev/null)
    if [[ -z "$vol_info" ]]; then
        microphone=$(colorize "#6c7086" "")
        return
    fi

    local _ raw_val pct
    read -r _ raw_val _ <<< "$vol_info"
    if pct=$(wpctl_percent "$raw_val"); then
        level="${pct}%"
    fi

    if [[ "$vol_info" == *"[MUTED]"* ]]; then
        microphone=$(colorize "#6c7086" "${level}")
    else
        microphone="${icon}${level}"
    fi
}

update_brightness() {
    local max="" curr="" bl
    for bl in /sys/class/backlight/*; do
        if [[ -r "$bl/max_brightness" && -r "$bl/brightness" ]]; then
            IFS= read -r max < "$bl/max_brightness"
            IFS= read -r curr < "$bl/brightness"
            break
        fi
    done

    if [[ ! "$max" =~ ^[0-9]+$ || ! "$curr" =~ ^[0-9]+$ || "$max" -le 0 ]]; then
        brightness=""
        return
    fi

    local level=$((curr * 100 / max))
    local icon=""
    case "$level" in
        [0-9]) icon="" ;;
        1[0-9]) icon="" ;;
        2[0-9]|3[0-9]) icon="" ;;
        4[0-9]) icon="" ;;
        5[0-9]) icon="" ;;
        6[0-9]) icon="" ;;
        7[0-9]) icon="" ;;
        8[0-9]) icon="" ;;
    esac
    brightness="${icon}${level}%"
}

update_ethernet() {
    local eth_status="" iface
    for iface in /sys/class/net/e*; do
        if [[ -r "$iface/operstate" ]]; then
            IFS= read -r eth_status < "$iface/operstate"
            [[ "$eth_status" == "up" ]] && break
        fi
    done
    if [[ "$eth_status" == "up" ]]; then
        ethernet=$(colorize "#a6e3a1" "󰛳")
    else
        ethernet=""
    fi
}

update_wifi() {
    local wifi_status="" iface level=""
    for iface in /sys/class/net/w*; do
        if [[ -r "$iface/operstate" ]]; then
            IFS= read -r wifi_status < "$iface/operstate"
            [[ "$wifi_status" == "up" ]] && break
        fi
    done

    if [[ "$wifi_status" == "up" ]]; then
        if [[ -r /proc/net/wireless ]]; then
            local wl_iface _ link pct
            while read -r wl_iface _ link _; do
                if [[ "$wl_iface" == w* ]]; then
                    link="${link%%.*}"
                    if [[ "$link" =~ ^[0-9]+$ ]]; then
                        pct=$((link * 100 / 70))
                        ((pct > 100)) && pct=100
                        level="${pct}%"
                    fi
                    break
                fi
            done < /proc/net/wireless
        fi
        wifi=$(colorize "#89b4fa" "󰖩${level}")
    else
        wifi=$(colorize "#6c7086" "󰖪")
    fi
}

update_temperature() {
    local thermal="/sys/class/thermal/thermal_zone0/temp"
    local raw_temp=""
    if [[ ! -r "$thermal" ]]; then
        temperature="󱔱"
        return
    fi
    IFS= read -r raw_temp < "$thermal"
    if [[ ! "$raw_temp" =~ ^[0-9]+$ ]]; then
        temperature="󱔱"
        return
    fi
    local value=$((raw_temp / 1000))
    if [[ "$value" -ge 75 ]]; then
        temperature=$(colorize "#f38ba8" "${value}°C")
    elif [[ "$value" -ge 55 ]]; then
        temperature=$(colorize "#f9e2af" "${value}°C")
    elif [[ "$value" -ge 40 ]]; then
        temperature="${value}°C"
    else
        temperature="${value}°C"
    fi
}

update_cpu() {
    local _ user nice sys idle iowait irq softirq steal
    read -r _ user nice sys idle iowait irq softirq steal _ < /proc/stat
    local new_total=$((user + nice + sys + idle + iowait + irq + softirq + steal))
    local new_idle=$idle

    local cpu_usage=0
    if [[ "$prev_cpu_total" -gt 0 ]]; then
        local diff_total=$((new_total - prev_cpu_total))
        local diff_idle=$((new_idle - prev_cpu_idle))
        if [[ "$diff_total" -gt 0 ]]; then
            cpu_usage=$((100 - (diff_idle * 100 / diff_total)))
        fi
    fi
    prev_cpu_total="$new_total"
    prev_cpu_idle="$new_idle"

    if [[ "$cpu_usage" -ge 80 ]]; then
        cpu=$(colorize "#f38ba8" "${cpu_usage}%")
    else
        cpu="${cpu_usage}%"
    fi
}

update_memory() {
    local key val total=0 avail=0 free=0 buffers=0 cached=0
    while read -r key val _; do
        case "$key" in
            MemTotal:) total=$val ;;
            MemAvailable:) avail=$val; break ;;
            MemFree:) free=$val ;;
            Buffers:) buffers=$val ;;
            Cached:) cached=$val ;;
        esac
    done < /proc/meminfo

    local mem_usage=0
    if [[ "$total" -gt 0 ]]; then
        local used
        if [[ "$avail" -gt 0 ]]; then
            used=$((total - avail))
        else
            used=$((total - free - buffers - cached))
        fi
        mem_usage=$((used * 100 / total))
    fi
    memory="${mem_usage}%"
}

update_ttylogin() {
    local count=0 line
    while IFS= read -r line; do
        [[ -n "$line" ]] && count=$((count + 1))
    done < <(timeout 2 who < /dev/null 2>/dev/null)
    local icon=""
    [[ "$count" -gt 1 ]] && icon=""
    ttylogin="${icon}${count}"
}

display() {
    # 注意：Weir 按换行符 \n 切分 StatusLine，必须带末尾 \n
    local net_part="$wifi"
    [[ -n "$ethernet" ]] && net_part="${wifi} ${ethernet}"

    local media_part="" item
    for item in "$brightness" "$microphone" "$volume"; do
        [[ -n "$item" ]] && media_part="${media_part}${media_part:+ }${item}"
    done

    printf '[%s][%s][%s %s][%s %s %s][%s][%s]\n' \
        "$net_part" \
        "$media_part" \
        "$battery" "$bluetooth" \
        "$cpu" "$temperature" "$memory" \
        "$ttylogin" \
        "$time"
}

# 初始化所有模块并立即输出首帧
update_time
update_wifi
update_ethernet
update_brightness
update_microphone
update_volume
update_battery
update_bluetooth
update_cpu
update_temperature
update_memory
update_ttylogin
display

# 外部事件即时刷新信号：仅置位标记并写自管道唤醒主循环，避免在 trap 中调用任何外部命令或重入 read
trap 'sig_bluetooth=1; printf "\n" >&"$timer_fd"'  RTMIN     # 34
trap 'sig_battery=1; printf "\n" >&"$timer_fd"'    RTMIN+1   # 35
trap 'sig_volume=1; printf "\n" >&"$timer_fd"'     RTMIN+2   # 36
trap 'sig_microphone=1; printf "\n" >&"$timer_fd"' RTMIN+3   # 37
trap 'sig_brightness=1; printf "\n" >&"$timer_fd"' RTMIN+4   # 38
trap 'rm -f "$PID_FILE"; exit 0' INT TERM EXIT

while true; do
    wait_sec=$((next_5s - SECONDS))
    if ((wait_sec > 0)); then
        if IFS= read -r -t "$wait_sec" -u "$timer_fd"; then
            # 排空自管道内积压的多余唤醒换行
            while read -r -t 0 -u "$timer_fd" 2>/dev/null; do
                IFS= read -r -u "$timer_fd" || break
            done
        fi
    fi

    need_display=0
    if ((sig_bluetooth)); then
        sig_bluetooth=0
        update_bluetooth
        need_display=1
    fi
    if ((sig_battery)); then
        sig_battery=0
        update_battery
        need_display=1
    fi
    if ((sig_volume)); then
        sig_volume=0
        update_volume
        need_display=1
    fi
    if ((sig_microphone)); then
        sig_microphone=0
        update_microphone
        need_display=1
    fi
    if ((sig_brightness)); then
        sig_brightness=0
        update_brightness
        need_display=1
    fi

    now=$SECONDS
    if ((now >= next_5s)); then
        update_time
        if ((now - last_10s >= 10)); then
            last_10s=$now
            update_battery
            update_bluetooth
            update_ethernet
            update_wifi
            update_temperature
            update_cpu
            update_memory
        fi
        if ((now - last_60s >= 60)); then
            last_60s=$now
            update_ttylogin
        fi
        next_5s=$((now + 5))
        need_display=1
    fi

    ((need_display)) && display
done
