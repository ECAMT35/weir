//! 非阻塞 **StatusLine** 输入流解码与 `calloop` 事件源管理（`stdin` 与 FIFO）。

use std::fs::{self, File};
use std::io::{self, ErrorKind, IsTerminal, Read};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::io::AsFd;
use std::path::{Path, PathBuf};
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode as PollMode, PostAction, RegistrationToken};
use rustix::fs::{FileType, Mode as FsMode, OFlags, fcntl_getfl, fcntl_setfl, fstat, open};
use tracing::{debug, warn};

use crate::error::WeirError;

/// 单行 **StatusLine** 默认最大缓冲字节数（64 KiB），防止缺换行符输入导致内存无界增长。
pub const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;

const READ_CHUNK_BYTES: usize = 4096;
const MAX_READS_PER_WAKEUP: usize = 16;
const FIFO_REOPEN_RETRY_DELAY: Duration = Duration::from_millis(200);

/// 逐字节增量拼装完整换行符分隔行的流解码器。
#[derive(Debug)]
pub struct StatusLineDecoder {
    pending: Vec<u8>,
    max_line_bytes: usize,
    discarding_overlong: bool,
}

impl Default for StatusLineDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl StatusLineDecoder {
    /// 使用默认行长度上限创建解码器。
    #[must_use]
    pub fn new() -> Self {
        Self::with_max_line_bytes(DEFAULT_MAX_LINE_BYTES)
    }

    /// 使用指定单行最大字节数创建解码器（超出部分将在当前行丢弃直至遇到 `\n`）。
    #[must_use]
    pub fn with_max_line_bytes(max_line_bytes: usize) -> Self {
        Self {
            pending: Vec::new(),
            max_line_bytes,
            discarding_overlong: false,
        }
    }

    /// 喂入一段新读取到的原始字节，每遇完整 `\n` 触发一次回调（剥离可选 `\r`）。
    pub fn feed_bytes(&mut self, mut bytes: &[u8], mut on_line: impl FnMut(&str)) {
        while !bytes.is_empty() {
            match bytes.iter().position(|&b| b == b'\n') {
                Some(nl_idx) => {
                    let line_bytes = &bytes[..nl_idx];
                    if !self.discarding_overlong {
                        let remaining = self.max_line_bytes.saturating_sub(self.pending.len());
                        let take_len = line_bytes.len().min(remaining);
                        self.pending.extend_from_slice(&line_bytes[..take_len]);
                        if line_bytes.len() <= remaining && self.pending.last() == Some(&b'\r') {
                            self.pending.pop();
                        }
                    }
                    let line = String::from_utf8_lossy(&self.pending);
                    on_line(&line);
                    self.pending.clear();
                    self.discarding_overlong = false;
                    bytes = &bytes[nl_idx + 1..];
                }
                None => {
                    if !self.discarding_overlong {
                        let remaining = self.max_line_bytes.saturating_sub(self.pending.len());
                        if bytes.len() <= remaining {
                            self.pending.extend_from_slice(bytes);
                        } else {
                            self.pending.extend_from_slice(&bytes[..remaining]);
                            self.discarding_overlong = true;
                        }
                    }
                    break;
                }
            }
        }
    }

    /// 在 EOF 或写端关闭时清空尚未以 `\n` 结尾的残留字节。
    pub fn finish_eof(&mut self) {
        self.pending.clear();
        self.discarding_overlong = false;
    }
}

/// 接收来自 `StatusInputController` 的 **StatusLine** 与 EOF 通知的宿主接口。
pub trait StatusInputTarget: Sized + 'static {
    /// 返回宿主持有的输入流控制器。
    fn status_input_controller(&mut self) -> &mut StatusInputController<Self>;

    /// 收到一条以 `\n` 结尾的完整 **StatusLine** 文本。
    fn on_status_line(&mut self, line: &str);

    /// 输入流到达 EOF 或 FIFO 所有写端均已关闭。
    fn on_status_eof(&mut self);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceKind {
    Stdin,
    Fifo(PathBuf),
}

#[derive(Debug)]
struct ActiveSource {
    token: RegistrationToken,
    kind: SourceKind,
}

/// 管理 `calloop` 中活跃的 **StatusLine** 非阻塞可读事件源及 FIFO 断线重连。
#[derive(Debug)]
pub struct StatusInputController<T: 'static> {
    loop_handle: LoopHandle<'static, T>,
    active: Option<ActiveSource>,
    retry_timer_token: Option<RegistrationToken>,
    generation: u64,
    stdin_eof_reached: bool,
}

impl<T: StatusInputTarget> StatusInputController<T> {
    /// 绑定 `calloop` 循环句柄并创建输入流控制器。
    #[must_use]
    pub fn new(loop_handle: LoopHandle<'static, T>) -> Self {
        Self {
            loop_handle,
            active: None,
            retry_timer_token: None,
            generation: 0,
            stdin_eof_reached: false,
        }
    }

    /// 返回当前是否仍有活跃的 `calloop` 可读事件源。
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    /// 返回当前正在监听的 FIFO 路径（若当前监听 `stdin` 或未挂载则返回 `None`）。
    #[must_use]
    pub fn current_fifo_path(&self) -> Option<&Path> {
        self.active.as_ref().and_then(|active| match &active.kind {
            SourceKind::Fifo(path) => Some(path.as_path()),
            SourceKind::Stdin => None,
        })
    }

    /// 卸载当前活跃事件源（如有）并推进代次以作废待执行的重连回调。
    pub fn detach(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(active) = self.active.take() {
            self.loop_handle.remove(active.token);
        }
        if let Some(timer_token) = self.retry_timer_token.take() {
            self.loop_handle.remove(timer_token);
        }
    }

    /// 挂载指定路径的命名管道（FIFO），先校验并打开目标管道再替换旧事件源。
    pub fn attach_fifo(&mut self, path: &Path) -> Result<(), WeirError> {
        let file = open_fifo_nonblocking(path)?;
        self.detach();
        self.register_reader_source(file, SourceKind::Fifo(path.to_path_buf()))
    }

    /// 挂载任意实现 `AsFd` 与 `&Read` 的非阻塞可读流（供测试或自定义管道接缝使用）。
    pub fn attach_pipe_reader<F>(&mut self, reader: F) -> Result<(), WeirError>
    where
        F: AsFd + 'static,
        for<'a> &'a F: Read,
    {
        set_nonblocking(&reader).map_err(|err| WeirError::StatusInput {
            path: None,
            message: format!("设置管道非阻塞模式失败: {err}"),
        })?;
        self.detach();
        self.register_reader_source(reader, SourceKind::Stdin)
    }

    fn finish_exhausted_stdin(&mut self) {
        self.detach();
        self.stdin_eof_reached = true;
    }

    fn register_reader_source<F>(&mut self, reader: F, kind: SourceKind) -> Result<(), WeirError>
    where
        F: AsFd + 'static,
        for<'a> &'a F: Read,
    {
        let expected_gen = self.generation;
        let mut decoder = StatusLineDecoder::new();
        let source_kind = kind.clone();
        let source = Generic::new(reader, Interest::READ, PollMode::Level);

        let token = self
            .loop_handle
            .insert_source(source, move |_, fd_guard, target| {
                let mut reader_ref: &F = fd_guard;
                let outcome =
                    drain_nonblocking_reader(&mut reader_ref, &mut decoder, &mut |line| {
                        target.on_status_line(line);
                    });

                match outcome {
                    DrainOutcome::Continue => Ok(PostAction::Continue),
                    DrainOutcome::Eof => {
                        decoder.finish_eof();
                        target.on_status_eof();
                        let ctrl = target.status_input_controller();
                        match &source_kind {
                            SourceKind::Stdin => {
                                ctrl.mark_stdin_eof(expected_gen);
                            }
                            SourceKind::Fifo(path) => {
                                ctrl.schedule_fifo_reopen(expected_gen, path.clone());
                            }
                        }
                        Ok(PostAction::Remove)
                    }
                    DrainOutcome::Error(err) => {
                        warn!(error = %err, "读取 StatusLine 输入流失败，移除事件源");
                        decoder.finish_eof();
                        target
                            .status_input_controller()
                            .clear_active_only(expected_gen);
                        Ok(PostAction::Remove)
                    }
                }
            })
            .map_err(|err| WeirError::StatusInput {
                path: match &kind {
                    SourceKind::Fifo(p) => Some(p.clone()),
                    SourceKind::Stdin => None,
                },
                message: format!("向 calloop 注册可读事件源失败: {}", err.error),
            })?;

        self.active = Some(ActiveSource { token, kind });
        Ok(())
    }

    fn clear_active_only(&mut self, expected_gen: u64) {
        if self.generation == expected_gen {
            self.active = None;
        }
    }

    fn mark_stdin_eof(&mut self, expected_gen: u64) {
        if self.generation == expected_gen {
            self.active = None;
            self.stdin_eof_reached = true;
        }
    }

    fn schedule_fifo_reopen(&mut self, expected_gen: u64, path: PathBuf) {
        if self.generation != expected_gen {
            return;
        }
        // 先清空 active，待当前回调返回 PostAction::Remove 并关闭旧 fd 后，在 idle 中重新打开
        self.active = None;
        self.loop_handle.insert_idle(move |target| {
            target
                .status_input_controller()
                .reopen_fifo_if_generation(expected_gen, &path);
        });
    }

    fn reopen_fifo_if_generation(&mut self, expected_gen: u64, path: &Path) {
        if self.generation != expected_gen {
            return;
        }
        if self.try_register_fifo_for_generation(expected_gen, path) {
            self.retry_timer_token = None;
            return;
        }
        self.schedule_fifo_retry_timer(expected_gen, path.to_path_buf());
    }

    fn try_register_fifo_for_generation(&mut self, expected_gen: u64, path: &Path) -> bool {
        if self.generation != expected_gen {
            return false;
        }
        match open_fifo_nonblocking(path) {
            Ok(file) => {
                match self.register_reader_source(file, SourceKind::Fifo(path.to_path_buf())) {
                    Ok(()) => {
                        debug!(path = %path.display(), "FIFO 写端已关闭，已重新打开并等待新写入");
                        true
                    }
                    Err(err) => {
                        warn!(path = %path.display(), error = %err, "重新注册 FIFO 事件源失败");
                        false
                    }
                }
            }
            Err(err) => {
                warn!(path = %path.display(), error = %err, "写端关闭后重新打开 FIFO 失败，将定时重试");
                false
            }
        }
    }

    fn schedule_fifo_retry_timer(&mut self, expected_gen: u64, path: PathBuf) {
        if self.generation != expected_gen {
            return;
        }
        if let Some(old_timer) = self.retry_timer_token.take() {
            self.loop_handle.remove(old_timer);
        }
        let timer = Timer::from_duration(FIFO_REOPEN_RETRY_DELAY);
        match self.loop_handle.insert_source(timer, move |_, _, target| {
            let ctrl = target.status_input_controller();
            if ctrl.generation != expected_gen {
                return TimeoutAction::Drop;
            }
            if ctrl.try_register_fifo_for_generation(expected_gen, &path) {
                ctrl.retry_timer_token = None;
                TimeoutAction::Drop
            } else {
                TimeoutAction::ToDuration(FIFO_REOPEN_RETRY_DELAY)
            }
        }) {
            Ok(token) => {
                self.retry_timer_token = Some(token);
            }
            Err(err) => {
                warn!(error = %err.error, "创建 FIFO 重连定时器失败");
            }
        }
    }
}

/// 根据配置挂载 **StatusLine** 输入源：优先使用 `fifo_path`，否则非阻塞监听 `stdin`。
pub fn attach_status_input<T: StatusInputTarget>(
    target: &mut T,
    fifo_path: Option<&Path>,
) -> Result<(), WeirError> {
    if let Some(path) = fifo_path {
        return target.status_input_controller().attach_fifo(path);
    }

    if target.status_input_controller().stdin_eof_reached {
        target.status_input_controller().detach();
        return Ok(());
    }

    let stdin = io::stdin();
    let stat = fstat(&stdin).map_err(|err| WeirError::StatusInput {
        path: None,
        message: format!("获取 stdin 文件状态失败: {err}"),
    })?;
    let file_type = FileType::from_raw_mode(stat.st_mode as _);

    if file_type == FileType::RegularFile {
        // 常规文件无法挂载 epoll，直接同步读到 EOF 后保持进程运行
        target.status_input_controller().finish_exhausted_stdin();
        let mut decoder = StatusLineDecoder::new();
        let mut buf = [0u8; READ_CHUNK_BYTES];
        let mut stdin_ref = &stdin;
        loop {
            match stdin_ref.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => decoder.feed_bytes(&buf[..n], |line| target.on_status_line(line)),
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(err) => {
                    warn!(error = %err, "读取常规文件 stdin 失败");
                    break;
                }
            }
        }
        decoder.finish_eof();
        target.on_status_eof();
        return Ok(());
    }

    if file_type == FileType::CharacterDevice && !stdin.is_terminal() {
        // 如 /dev/null 等非 TTY 字符设备不支持 epoll（EPERM），直接按 EOF 保活处理
        target.status_input_controller().finish_exhausted_stdin();
        target.on_status_eof();
        return Ok(());
    }

    let original_flags = set_nonblocking(&stdin).map_err(|err| WeirError::StatusInput {
        path: None,
        message: format!("设置 stdin 非阻塞模式失败: {err}"),
    })?;
    let restore_flags = stdin.is_terminal().then_some(original_flags);

    let guard = StdinFdGuard {
        stdin,
        restore_flags,
    };
    let ctrl = target.status_input_controller();
    ctrl.detach();
    if let Err(err) = ctrl.register_reader_source(guard, SourceKind::Stdin) {
        warn!(error = %err, "无法监听 stdin 事件源，按 EOF 保活继续运行");
        ctrl.finish_exhausted_stdin();
        target.on_status_eof();
    }
    Ok(())
}

struct StdinFdGuard {
    stdin: io::Stdin,
    restore_flags: Option<OFlags>,
}

impl AsFd for StdinFdGuard {
    fn as_fd(&self) -> std::os::unix::io::BorrowedFd<'_> {
        self.stdin.as_fd()
    }
}

impl Read for &StdinFdGuard {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&self.stdin).read(buf)
    }
}

impl Drop for StdinFdGuard {
    fn drop(&mut self) {
        if let Some(flags) = self.restore_flags {
            let _ = fcntl_setfl(&self.stdin, flags);
        }
    }
}

enum DrainOutcome {
    Continue,
    Eof,
    Error(io::Error),
}

fn drain_nonblocking_reader<R: Read>(
    mut reader: R,
    decoder: &mut StatusLineDecoder,
    on_line: &mut dyn FnMut(&str),
) -> DrainOutcome {
    let mut buf = [0u8; READ_CHUNK_BYTES];
    for _ in 0..MAX_READS_PER_WAKEUP {
        match reader.read(&mut buf) {
            Ok(0) => return DrainOutcome::Eof,
            Ok(n) => decoder.feed_bytes(&buf[..n], &mut *on_line),
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if err.kind() == ErrorKind::WouldBlock => return DrainOutcome::Continue,
            Err(err) => return DrainOutcome::Error(err),
        }
    }
    DrainOutcome::Continue
}

fn set_nonblocking<Fd: AsFd>(fd: &Fd) -> Result<OFlags, rustix::io::Errno> {
    let original = fcntl_getfl(fd)?;
    if !original.contains(OFlags::NONBLOCK) {
        fcntl_setfl(fd, original | OFlags::NONBLOCK)?;
    }
    Ok(original)
}

fn open_fifo_nonblocking(path: &Path) -> Result<File, WeirError> {
    let metadata = fs::metadata(path).map_err(|err| WeirError::StatusInput {
        path: Some(path.to_path_buf()),
        message: format!("无法访问 FIFO 路径: {err}"),
    })?;
    if !metadata.file_type().is_fifo() {
        return Err(WeirError::StatusInput {
            path: Some(path.to_path_buf()),
            message: "目标路径不是命名管道（FIFO）".to_string(),
        });
    }

    let owned_fd = open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        FsMode::empty(),
    )
    .map_err(|err| WeirError::StatusInput {
        path: Some(path.to_path_buf()),
        message: format!("非阻塞打开 FIFO 失败: {err}"),
    })?;

    Ok(File::from(owned_fd))
}
