//! Bounded, cancellable environment commands. Raw tool stderr never reaches UI.
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub(crate) fn terminate(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}
pub(crate) struct Reap {
    child: Child,
    cleaned: bool,
    #[cfg(windows)]
    job: Option<crate::windows_job::Job>,
}
impl Reap {
    fn terminate(&mut self) {
        if !self.cleaned {
            #[cfg(windows)]
            if let Some(job) = &self.job {
                job.terminate();
            }
            terminate(&mut self.child);
            self.cleaned = true;
        }
    }
}
impl Drop for Reap {
    fn drop(&mut self) {
        self.terminate();
    }
}

impl Reap {
    pub(crate) fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

pub(crate) fn spawn(command: &mut Command) -> Result<Reap, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000 | 0x00000200 | 0x00000004);
    }
    #[allow(unused_mut)] // Windows attaches the job after spawning.
    let mut child = Reap {
        child: command
            .spawn()
            .map_err(|_| "无法启动环境准备命令，请检查可执行文件和网络")?,
        cleaned: false,
        #[cfg(windows)]
        job: None,
    };
    #[cfg(windows)]
    {
        child.job = Some(crate::windows_job::Job::attach_and_resume(&child.child)?);
    }
    Ok(child)
}

fn detail(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let action = words.next()?;
    let token = words.next()?;
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || token.len() > 100
    {
        return None;
    }
    match action {
        "Downloading" => Some(format!("正在下载：{token}")),
        "Downloaded" => Some(format!("下载完成：{token}")),
        "Resolved" | "Prepared" | "Installed" if token.bytes().all(|b| b.is_ascii_digit()) => {
            Some(format!("已处理 {token} 个依赖"))
        }
        _ => None,
    }
}
pub fn run(
    command: &mut Command,
    cancel: &AtomicBool,
    timeout: Duration,
    mut report: impl FnMut(Option<String>),
) -> Result<Vec<u8>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("操作已取消".into());
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(command)?;
    let output = child.child.stdout.take().ok_or("命令输出管道不可用")?;
    let errors = child.child.stderr.take().ok_or("命令进度管道不可用")?;
    let reader = std::thread::spawn(move || {
        let mut data = Vec::new();
        let _ = output.take(2 * 1024 * 1024).read_to_end(&mut data);
        data
    });
    let (tx, rx) = mpsc::sync_channel(16);
    let stderr = std::thread::spawn(move || {
        let mut input = BufReader::new(errors);
        loop {
            let mut bytes = Vec::new();
            match input.by_ref().take(65536).read_until(b'\n', &mut bytes) {
                Ok(0) | Err(_) => break,
                _ => {
                    if let Some(message) = detail(&String::from_utf8_lossy(&bytes)) {
                        let _ = tx.try_send(message);
                    }
                }
            }
        }
    });
    let start = Instant::now();
    let mut last = Instant::now();
    let result: Result<(), String> = loop {
        while let Ok(message) = rx.try_recv() {
            report(Some(message));
        }
        if cancel.load(Ordering::Acquire) {
            child.terminate();
            break Err("操作已取消".into());
        }
        if start.elapsed() >= timeout {
            child.terminate();
            break Err("环境准备超时，可重试当前操作".into());
        }
        match child.child.try_wait() {
            Ok(Some(status)) => {
                break if status.success() {
                    Ok(())
                } else {
                    Err("环境命令执行失败，请检查网络及项目配置后重试".into())
                };
            }
            Err(_) => {
                child.terminate();
                break Err("无法确认环境命令结果".into());
            }
            _ => {}
        }
        if last.elapsed() >= Duration::from_secs(1) {
            report(None);
            last = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // Close any remaining inherited pipes before joining readers.
    child.terminate();
    let data = reader.join().map_err(|_| "无法读取环境命令结果")?;
    let _ = stderr.join();
    result?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn job_reaps_descendants_after_launcher_exits() {
        let start = Instant::now();
        let result = run(
            Command::new("cmd.exe").args([
                "/D",
                "/C",
                "start /B ping.exe -n 30 127.0.0.1 >nul & exit /B 0",
            ]),
            &AtomicBool::new(false),
            Duration::from_secs(3),
            |_| {},
        );
        assert!(result.is_ok());
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    #[test]
    fn stderr_projection_does_not_expose_urls_or_unknown_text() {
        assert!(detail("error https://example.test/secret").is_none());
        assert!(detail("Downloading https://example.test/token").is_none());
        assert_eq!(
            detail("Downloading httpx (200 KiB)").unwrap(),
            "正在下载：httpx"
        );
    }
    #[cfg(unix)]
    #[test]
    fn timeout_kills_process_group_and_returns_promptly() {
        let start = Instant::now();
        let result = run(
            Command::new("sh").args(["-c", "sleep 30"]),
            &AtomicBool::new(false),
            Duration::from_millis(150),
            |_| {},
        );
        assert!(result.unwrap_err().contains("超时"));
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    #[cfg(unix)]
    #[test]
    fn cancellation_reaps_child_and_readers() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let signal = cancel.clone();
        let thread = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            signal.store(true, Ordering::Release);
        });
        let result = run(
            Command::new("sh").args(["-c", "sleep 30"]),
            &cancel,
            Duration::from_secs(5),
            |_| {},
        );
        thread.join().unwrap();
        assert!(result.unwrap_err().contains("取消"));
    }
}
