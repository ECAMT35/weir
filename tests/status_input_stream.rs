//! `stdin` / FIFO **StatusLine** 非阻塞输入流与 EOF/重连集成测试（不依赖 Wayland 合成器）。

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use calloop::EventLoop;
use weir::engine::BarEngine;
use weir::error::WeirError;
use weir::model::{BarConfig, StatusEofPolicy};
use weir::status_input::{StatusInputController, StatusInputTarget, StatusLineDecoder};

struct TestHarness {
    engine: BarEngine,
    controller: StatusInputController<Self>,
    redraw_count: usize,
    eof_count: usize,
}

impl TestHarness {
    fn new(config: BarConfig, loop_handle: calloop::LoopHandle<'static, Self>) -> Self {
        Self {
            engine: BarEngine::new(config),
            controller: StatusInputController::new(loop_handle),
            redraw_count: 0,
            eof_count: 0,
        }
    }
}

impl StatusInputTarget for TestHarness {
    fn status_input_controller(&mut self) -> &mut StatusInputController<Self> {
        &mut self.controller
    }

    fn on_status_line(&mut self, line: &str) {
        if self.engine.update_status_line(line) {
            self.redraw_count += 1;
        }
    }

    fn on_status_eof(&mut self) {
        self.eof_count += 1;
        if self.engine.handle_status_eof() {
            self.redraw_count += 1;
        }
    }
}

fn make_temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "weir-stream-{prefix}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn decoder_buffers_partial_chunks_handles_crlf_and_caps_ultra_long_lines() {
    let mut decoder = StatusLineDecoder::with_max_line_bytes(32 * 1024);
    let mut lines = Vec::new();

    // 不完整行不触发输出
    decoder.feed_bytes(b"cpu 10", |line| lines.push(line.to_string()));
    assert!(lines.is_empty());

    // 换行符到来后输出完整行，并剥离 \r\n
    decoder.feed_bytes(b"%\r\nnext\n", |line| lines.push(line.to_string()));
    assert_eq!(lines, vec!["cpu 10%", "next"]);
    lines.clear();

    // 超过单次 4 KiB 读缓冲的 16 KiB 超长行分块到达后应完整拼装
    let long_payload = "x".repeat(16 * 1024);
    for chunk in long_payload.as_bytes().chunks(1024) {
        decoder.feed_bytes(chunk, |line| lines.push(line.to_string()));
    }
    assert!(lines.is_empty());
    decoder.feed_bytes(b"\n", |line| lines.push(line.to_string()));
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].len(), 16 * 1024);
    lines.clear();

    // 超出安全上限的极端超长行应安全截断并在下一个 \n 处恢复同步
    let mut capped = StatusLineDecoder::with_max_line_bytes(16);
    capped.feed_bytes(b"0123456789abcdef-overflow-bytes", |line| {
        lines.push(line.to_string())
    });
    assert!(lines.is_empty());
    capped.feed_bytes(b"-more\nafter\n", |line| lines.push(line.to_string()));
    assert_eq!(lines, vec!["0123456789abcdef", "after"]);
    lines.clear();

    // EOF 时丢弃未以 \n 结尾的残留碎片
    capped.feed_bytes(b"truncated-without-newline", |line| {
        lines.push(line.to_string())
    });
    assert!(lines.is_empty());
    capped.finish_eof();
    capped.feed_bytes(b"fresh\n", |line| lines.push(line.to_string()));
    assert_eq!(lines, vec!["fresh"]);
    lines.clear();

    // 多字节 UTF-8 字符被读块切分时仍能完整解码
    let utf8_line = "温度 28℃\n".as_bytes();
    decoder.feed_bytes(&utf8_line[..4], |line| lines.push(line.to_string()));
    assert!(lines.is_empty());
    decoder.feed_bytes(&utf8_line[4..], |line| lines.push(line.to_string()));
    assert_eq!(lines, vec!["温度 28℃"]);
}

#[test]
fn calloop_pipe_stream_updates_deduplicates_and_removes_source_on_eof() {
    // 场景 A：默认 Clear 策略
    let mut event_loop: EventLoop<TestHarness> = EventLoop::try_new().expect("create event loop");
    let mut harness = TestHarness::new(BarConfig::default(), event_loop.handle());
    let (reader, mut writer) = std::io::pipe().expect("create pipe");
    harness
        .controller
        .attach_pipe_reader(reader)
        .expect("attach pipe reader");
    assert!(harness.controller.is_active());

    // 半行写入不更新、不触发重绘
    writer.write_all(b"cpu ").expect("write partial");
    writer.flush().expect("flush");
    event_loop
        .dispatch(Some(Duration::from_millis(20)), &mut harness)
        .expect("dispatch partial");
    assert_eq!(harness.engine.status_line(), None);
    assert_eq!(harness.redraw_count, 0);

    // 补齐换行符后更新并触发 1 次重绘；重复相同内容不触发重绘
    writer.write_all(b"12%\ncpu 12%\n").expect("write lines");
    writer.flush().expect("flush");
    event_loop
        .dispatch(Some(Duration::from_millis(50)), &mut harness)
        .expect("dispatch lines");
    assert_eq!(harness.engine.status_line(), Some("cpu 12%"));
    assert_eq!(harness.redraw_count, 1);

    // 写端关闭触发 EOF：不退出、清空快照、触发重绘并移除可读事件源
    drop(writer);
    event_loop
        .dispatch(Some(Duration::from_millis(50)), &mut harness)
        .expect("dispatch eof");
    assert_eq!(harness.eof_count, 1);
    assert_eq!(harness.engine.status_line(), None);
    assert_eq!(harness.redraw_count, 2);
    assert!(!harness.controller.is_active());

    // 再次调度不应发生任何忙等回调
    event_loop
        .dispatch(Some(Duration::from_millis(15)), &mut harness)
        .expect("dispatch idle after eof");
    assert_eq!(harness.eof_count, 1);
    assert_eq!(harness.redraw_count, 2);

    // 场景 B：Retain 策略在 EOF 时保留最后有效快照且不触发清空重绘
    let retain_cfg = BarConfig {
        status_eof: StatusEofPolicy::Retain,
        ..BarConfig::default()
    };
    let mut retain_loop: EventLoop<TestHarness> = EventLoop::try_new().expect("create retain loop");
    let mut retain_harness = TestHarness::new(retain_cfg, retain_loop.handle());
    let (reader2, mut writer2) = std::io::pipe().expect("create pipe 2");
    retain_harness
        .controller
        .attach_pipe_reader(reader2)
        .expect("attach pipe reader 2");

    writer2.write_all(b"mem 80%\n").expect("write line");
    drop(writer2);
    for _ in 0..3 {
        if retain_harness.eof_count >= 1 {
            break;
        }
        retain_loop
            .dispatch(Some(Duration::from_millis(50)), &mut retain_harness)
            .expect("dispatch retain");
    }
    assert_eq!(retain_harness.eof_count, 1);
    assert_eq!(retain_harness.engine.status_line(), Some("mem 80%"));
    assert_eq!(retain_harness.redraw_count, 1);
    assert!(!retain_harness.controller.is_active());
}

#[test]
fn calloop_fifo_stream_reopens_after_writer_close_without_busy_spin() {
    let dir = make_temp_dir("fifo");
    let fifo_path = dir.join("weir.fifo");
    let mkfifo_status = Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .expect("run mkfifo");
    assert!(mkfifo_status.success());

    let cfg = BarConfig {
        fifo: Some(fifo_path.clone()),
        status_eof: StatusEofPolicy::Retain,
        ..BarConfig::default()
    };
    let mut event_loop: EventLoop<TestHarness> = EventLoop::try_new().expect("create event loop");
    let mut harness = TestHarness::new(cfg, event_loop.handle());
    harness
        .controller
        .attach_fifo(&fifo_path)
        .expect("attach fifo");
    assert!(harness.controller.is_active());

    // 在无写端时调度应安静超时且不触发 EOF/重绘
    event_loop
        .dispatch(Some(Duration::from_millis(20)), &mut harness)
        .expect("dispatch without writer");
    assert_eq!(harness.eof_count, 0);
    assert_eq!(harness.redraw_count, 0);

    // 第一位写端写入后关闭：读出内容、处理 EOF 并自动重新打开等待
    {
        let mut w1 = fs::OpenOptions::new()
            .write(true)
            .open(&fifo_path)
            .expect("open fifo writer 1");
        w1.write_all(b"bat 95%\n").expect("write 1");
        w1.flush().expect("flush 1");
    }

    for _ in 0..5 {
        if harness.eof_count >= 1 && harness.controller.is_active() {
            break;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut harness)
            .expect("dispatch writer 1");
    }
    assert_eq!(harness.engine.status_line(), Some("bat 95%"));
    assert_eq!(harness.eof_count, 1);
    assert!(harness.controller.is_active());

    // 写端全部关闭并重新打开后，空闲调度不能空转（0 次新回调）
    let before_idle_redraws = harness.redraw_count;
    let before_idle_eofs = harness.eof_count;
    event_loop
        .dispatch(Some(Duration::from_millis(30)), &mut harness)
        .expect("dispatch idle after fifo reopen");
    assert_eq!(harness.redraw_count, before_idle_redraws);
    assert_eq!(harness.eof_count, before_idle_eofs);

    // 第二位写端重新写入时正常唤醒更新
    {
        let mut w2 = fs::OpenOptions::new()
            .write(true)
            .open(&fifo_path)
            .expect("open fifo writer 2");
        w2.write_all(b"bat 80%\n").expect("write 2");
        w2.flush().expect("flush 2");
    }

    for _ in 0..5 {
        if harness.engine.status_line() == Some("bat 80%") {
            break;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut harness)
            .expect("dispatch writer 2");
    }
    assert_eq!(harness.engine.status_line(), Some("bat 80%"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn calloop_fifo_clears_on_writer_close_and_rejects_invalid_paths() {
    let dir = make_temp_dir("fifo-clear");
    let regular_file = dir.join("not-a-fifo.txt");
    fs::write(&regular_file, "hello\n").expect("write regular file");
    let missing_fifo = dir.join("missing.fifo");
    let fifo_path = dir.join("clear.fifo");
    let mkfifo_status = Command::new("mkfifo")
        .arg(&fifo_path)
        .status()
        .expect("run mkfifo");
    assert!(mkfifo_status.success());

    let mut event_loop: EventLoop<TestHarness> = EventLoop::try_new().expect("create event loop");
    let mut harness = TestHarness::new(BarConfig::default(), event_loop.handle());

    assert!(matches!(
        harness.controller.attach_fifo(&missing_fifo),
        Err(WeirError::StatusInput { .. })
    ));
    assert!(matches!(
        harness.controller.attach_fifo(&regular_file),
        Err(WeirError::StatusInput { .. })
    ));

    harness
        .controller
        .attach_fifo(&fifo_path)
        .expect("attach fifo");

    // 已有活跃事件源时切换到非法路径不应卸掉现有可用事件源
    assert!(matches!(
        harness.controller.attach_fifo(&missing_fifo),
        Err(WeirError::StatusInput { .. })
    ));
    assert!(harness.controller.is_active());
    assert_eq!(
        harness.controller.current_fifo_path(),
        Some(fifo_path.as_path())
    );

    // 写端 1 保持打开期间，状态应可见
    let mut w1 = fs::OpenOptions::new()
        .write(true)
        .open(&fifo_path)
        .expect("open w1");
    w1.write_all(b"first\n").expect("write first");
    w1.flush().expect("flush first");
    event_loop
        .dispatch(Some(Duration::from_millis(50)), &mut harness)
        .expect("dispatch first");
    assert_eq!(harness.engine.status_line(), Some("first"));

    // 写端 1 关闭后，Clear 策略应清空状态并重连等待新写端
    drop(w1);
    for _ in 0..5 {
        if harness.eof_count >= 1 && harness.controller.is_active() {
            break;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut harness)
            .expect("dispatch eof");
    }
    assert_eq!(harness.engine.status_line(), None);
    assert!(harness.controller.is_active());

    // 写端 2 重新连接写入新状态
    let mut w2 = fs::OpenOptions::new()
        .write(true)
        .open(&fifo_path)
        .expect("open w2");
    w2.write_all(b"second\n").expect("write second");
    w2.flush().expect("flush second");
    event_loop
        .dispatch(Some(Duration::from_millis(50)), &mut harness)
        .expect("dispatch second");
    assert_eq!(harness.engine.status_line(), Some("second"));

    drop(w2);
    let _ = fs::remove_dir_all(&dir);
}
