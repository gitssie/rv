//! Shared runtime for interactive business operations, separate from task scheduling.
pub(crate) fn runtime()->Result<&'static tokio::runtime::Runtime,String> {
    static RUNTIME:std::sync::OnceLock<Result<tokio::runtime::Runtime,String>>=std::sync::OnceLock::new();
    RUNTIME.get_or_init(||tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("rv-business").build().map_err(|e|format!("无法启动业务执行器：{e}"))).as_ref().map_err(Clone::clone)
}

/// OS locks coordinate one-shot CLI calls with the desktop process. Refresh has
/// its own lane so an expired-token wait cannot deadlock ordinary business.
pub(crate) async fn process_lock(paths:&rv_core::StorePaths,id:&rv_core::workspace::AppId,lane:&str)->Result<std::fs::File,String> {
    use fs2::FileExt;
    let directory=paths.root.join("business-locks");
    std::fs::create_dir_all(&directory).map_err(|_|"无法创建业务锁目录")?;
    let file=std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(directory.join(format!("{}-{lane}.lock",id.as_str()))).map_err(|_|"无法打开业务锁")?;
    let deadline=tokio::time::Instant::now()+std::time::Duration::from_secs(90);
    loop {
        match file.try_lock_exclusive() {
            Ok(())=>return Ok(file),
            Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>{},
            Err(_)=>return Err("无法获取业务锁".into()),
        }
        if tokio::time::Instant::now()>=deadline {return Err("等待其它业务请求完成超时，未发送请求".into());}
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

pub(crate) fn worker_marker(paths:&rv_core::StorePaths)->Result<std::fs::File,String> {
    use fs2::FileExt;
    std::fs::create_dir_all(paths.root.join("business-locks")).map_err(|_|"无法创建任务状态目录")?;
    let file=std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(paths.root.join("business-locks/task-worker.lock")).map_err(|_|"无法打开任务状态")?;
    FileExt::lock_shared(&file).map_err(|_|"无法登记任务执行器")?;Ok(file)
}
pub(crate) fn worker_active(paths:&rv_core::StorePaths)->bool {
    use fs2::FileExt;
    let Ok(file)=std::fs::OpenOptions::new().read(true).write(true).open(paths.root.join("business-locks/task-worker.lock")) else {return false};
    match file.try_lock_exclusive() {Ok(())=>false,Err(error)=>error.kind()==std::io::ErrorKind::WouldBlock}
}
