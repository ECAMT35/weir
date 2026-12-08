//! 异步外部命令派生与基于 `calloop` `SIGCHLD` 的非阻塞子进程回收器。

use std::process::{Child, Command, Stdio};

use tracing::{debug, warn};

use crate::model::ExecCommand;

/// 跟踪已派生的外部命令子进程并在事件循环中非阻塞回收，避免僵尸进程累积。
#[derive(Debug, Default)]
pub(crate) struct ProcessReaper {
    children: Vec<Child>,
}

impl ProcessReaper {
    /// 创建空子进程回收器。
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// 异步派生外部命令；失败时仅记录日志而不中断事件循环。
    pub(crate) fn spawn(&mut self, command: &ExecCommand) {
        self.reap();

        let mut cmd = match command {
            ExecCommand::Shell(shell_cmd) => {
                let mut c = Command::new("sh");
                c.arg("-c").arg(shell_cmd);
                c
            }
            ExecCommand::Argv(args) => {
                let Some((program, rest)) = args.split_first() else {
                    return;
                };
                let mut c = Command::new(program);
                c.args(rest);
                c
            }
        };

        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());

        match cmd.spawn() {
            Ok(child) => {
                debug!(pid = child.id(), "已异步派生外部交互命令子进程");
                self.children.push(child);
            }
            Err(err) => {
                warn!(error = %err, "派生外部交互命令失败");
            }
        }
    }

    /// 非阻塞检查并回收所有已退出的子进程，返回本次回收数量。
    pub(crate) fn reap(&mut self) -> usize {
        let mut reaped = 0usize;
        self.children.retain_mut(|child| match child.try_wait() {
            Ok(Some(status)) => {
                reaped += 1;
                if status.success() {
                    debug!(pid = child.id(), ?status, "已回收外部交互子进程");
                } else {
                    warn!(pid = child.id(), ?status, "外部交互子进程非零退出");
                }
                false
            }
            Ok(None) => true,
            Err(err) => {
                warn!(pid = child.id(), error = %err, "查询外部交互子进程退出状态失败");
                false
            }
        });
        reaped
    }

    /// 返回当前尚未被回收的活跃子进程数量。
    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        self.children.len()
    }
}

impl Drop for ProcessReaper {
    fn drop(&mut self) {
        self.reap();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use calloop::EventLoop;
    use calloop::signals::{Signal, Signals};

    use super::*;

    #[test]
    fn spawns_async_children_and_reaps_without_zombies() {
        let event_loop: EventLoop<ProcessReaper> =
            EventLoop::try_new().expect("create calloop event loop");
        let signals = Signals::new(&[Signal::SIGHUP, Signal::SIGCHLD])
            .expect("register SIGHUP and SIGCHLD signal source");
        event_loop
            .handle()
            .insert_source(signals, |event, _, reaper| {
                if event.signal() == Signal::SIGCHLD {
                    reaper.reap();
                }
            })
            .expect("insert signal source");

        let mut reaper = ProcessReaper::new();
        reaper.spawn(&ExecCommand::Argv(vec!["true".to_string()]));
        reaper.spawn(&ExecCommand::Shell("sleep 0.03".to_string()));
        assert_eq!(reaper.active_count(), 2);

        let mut total_reaped = 0usize;
        let deadline = Instant::now() + Duration::from_secs(2);
        while reaper.active_count() > 0 && Instant::now() < deadline {
            total_reaped += reaper.reap();
            if reaper.active_count() > 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        assert_eq!(reaper.active_count(), 0);
        assert_eq!(total_reaped, 2);
    }
}
