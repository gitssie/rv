use rv_runtime::process;
use rv_core::{StorePaths, registration::Environment};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub fn bundled_project() -> PathBuf {
    let development =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../python/registration/vinted");
    match std::env::current_exe() {
        Ok(executable) => locate_bundled_project(&executable, &development, cfg!(debug_assertions)),
        Err(_) if cfg!(debug_assertions) => development,
        Err(_) => PathBuf::from("registration/vinted"),
    }
}
fn locate_bundled_project(
    executable: &Path,
    development: &Path,
    development_build: bool,
) -> PathBuf {
    let directory = executable.parent().unwrap_or(Path::new("."));
    for root in [
        directory.join("registration"),
        directory.join("../Resources/registration"),
    ] {
        if root.join("vinted/pyproject.toml").is_file() {
            return root.join("vinted");
        }
    }
    if development_build {
        development.to_owned()
    } else {
        directory.join("registration/vinted")
    }
}
pub fn project(env: &Environment) -> PathBuf {
    if env.project.trim().is_empty() {
        bundled_project()
    } else {
        PathBuf::from(&env.project)
    }
}
pub fn python(paths: &StorePaths) -> PathBuf {
    paths.root.join("runtime/venv").join(if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    })
}
pub fn runtime_project(paths: &StorePaths) -> PathBuf {
    paths.root.join("runtime/project/vinted")
}

fn stage_project(paths: &StorePaths, env: &Environment, cancel: &AtomicBool) -> Result<(), String> {
    fn copy_package(from: &Path, to: &Path, cancel: &AtomicBool) -> Result<(), String> {
        std::fs::create_dir_all(to).map_err(|_| "无法创建运行环境源码目录")?;
        for entry in std::fs::read_dir(from).map_err(|_| "注册项目或相邻 SDK 源码不完整")?
        {
            if cancel.load(Ordering::Acquire) {
                return Err("操作已取消".into());
            }
            let entry = entry.map_err(|_| "无法读取注册源码")?;
            let kind = entry.file_type().map_err(|_| "无法读取源码类型")?;
            if kind.is_symlink() {
                return Err("源码包包含符号链接，请选择实际源码目录".into());
            }
            if entry.file_name() == "__pycache__" {
                continue;
            }
            let target = to.join(entry.file_name());
            if kind.is_dir() {
                copy_package(&entry.path(), &target, cancel)?;
            } else if entry.path().extension().is_some_and(|ext| ext == "py") {
                std::fs::copy(entry.path(), target).map_err(|_| "无法复制注册源码")?;
            }
        }
        Ok(())
    }
    let source = project(env);
    let sdk = source.parent().ok_or("注册项目目录无效")?.join("zxtouch");
    let unavailable = [
        source.join("pyproject.toml"),
        source.join("uv.lock"),
        sdk.join("pyproject.toml"),
    ]
    .into_iter()
    .filter_map(|file| match std::fs::metadata(&file) {
        Ok(metadata) if metadata.is_file() => None,
        Ok(_) => Some(format!("{}（不是文件）", file.display())),
        Err(error) => Some(format!("{}（{}）", file.display(), error)),
    })
    .collect::<Vec<_>>();
    if !unavailable.is_empty() {
        return Err(format!(
            "注册资源不可用，当前项目：{}；无法读取：{}。请核对注册项目路径或重新安装完整 RV。",
            source.display(),
            unavailable.join("、")
        ));
    }
    let target = paths.root.join("runtime/project");
    if let (Ok(source), Ok(target)) = (source.canonicalize(), target.canonicalize()) {
        if source.starts_with(target) {
            return Err("请选择原始源码目录，不能使用运行环境内的构建副本".into());
        }
    }
    if target.exists() {
        std::fs::remove_dir_all(&target).map_err(|_| "无法更新运行环境源码副本")?;
    }
    copy_package(
        &source.join("vinted"),
        &target.join("vinted/vinted"),
        cancel,
    )?;
    copy_package(
        &sdk.join("zxtouch"),
        &target.join("zxtouch/zxtouch"),
        cancel,
    )?;
    for (from, to) in [
        (
            source.join("pyproject.toml"),
            target.join("vinted/pyproject.toml"),
        ),
        (source.join("uv.lock"), target.join("vinted/uv.lock")),
        (
            sdk.join("pyproject.toml"),
            target.join("zxtouch/pyproject.toml"),
        ),
    ] {
        std::fs::copy(from, to).map_err(|_| "无法复制依赖配置")?;
    }
    Ok(())
}

fn ensure_current_sources(paths: &StorePaths, env: &Environment) -> Result<(), String> {
    fn collect(
        from: &Path,
        to: &mut std::collections::BTreeMap<PathBuf, Vec<u8>>,
        prefix: &Path,
    ) -> Result<(), String> {
        for entry in std::fs::read_dir(from).map_err(|_| "注册源码不完整，请重新准备并校验环境")?
        {
            let entry = entry.map_err(|_| "无法核对注册源码")?;
            let kind = entry.file_type().map_err(|_| "无法核对注册源码类型")?;
            if kind.is_symlink() {
                return Err("注册源码包含符号链接，请重新选择源码目录".into());
            }
            if entry.file_name() == "__pycache__" {
                continue;
            }
            let key = prefix.join(entry.file_name());
            if kind.is_dir() {
                collect(&entry.path(), to, &key)?;
            } else if entry.path().extension().is_some_and(|ext| ext == "py") {
                to.insert(
                    key,
                    std::fs::read(entry.path()).map_err(|_| "无法读取注册源码")?,
                );
            }
        }
        Ok(())
    }
    let source = project(env);
    let source_root = source.parent().ok_or("注册源码目录无效")?;
    let target_root = paths.root.join("runtime/project");
    let mut expected = std::collections::BTreeMap::new();
    let mut actual = std::collections::BTreeMap::new();
    for (name, source_dir) in [
        ("vinted", source.clone()),
        ("zxtouch", source_root.join("zxtouch")),
    ] {
        collect(&source_dir.join(name), &mut expected, Path::new(name))?;
        collect(
            &target_root.join(name).join(name),
            &mut actual,
            Path::new(name),
        )?;
    }
    for (file, original) in [
        ("vinted/pyproject.toml", source.join("pyproject.toml")),
        ("vinted/uv.lock", source.join("uv.lock")),
        (
            "zxtouch/pyproject.toml",
            source_root.join("zxtouch/pyproject.toml"),
        ),
    ] {
        expected.insert(
            PathBuf::from(file),
            std::fs::read(original).map_err(|_| "注册源码配置不完整")?,
        );
        actual.insert(
            PathBuf::from(file),
            std::fs::read(target_root.join(file)).map_err(|_| "请重新准备并校验注册环境")?,
        );
    }
    if expected != actual {
        return Err("注册源码已更新，请重新准备并校验注册环境".into());
    }
    Ok(())
}

pub fn detect_uv(paths: &StorePaths, env: &Environment) -> PathBuf {
    if !env.uv.trim().is_empty() && Path::new(&env.uv).is_file() {
        return PathBuf::from(&env.uv);
    }
    let name = if cfg!(windows) { "uv.exe" } else { "uv" };
    let mut candidates = vec![paths.root.join("runtime/uv").join(name)];
    candidates.extend(
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .map(|p| p.join(name)),
    );
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        for dir in [".local/bin", ".cargo/bin"] {
            candidates.push(Path::new(&home).join(dir).join(name));
        }
    }
    #[cfg(unix)]
    candidates.extend([
        PathBuf::from("/opt/homebrew/bin/uv"),
        PathBuf::from("/usr/local/bin/uv"),
    ]);
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// Read-only probe for the configuration view; never installs or saves anything.
pub fn detect_uv_version(paths: &StorePaths, env: &Environment) -> Result<String, String> {
    std::fs::create_dir_all(paths.root.join("runtime/tmp"))
        .map_err(|_| "无法创建运行环境临时目录")?;
    validate(paths, &detect_uv(paths, env), &AtomicBool::new(false))
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub stage: &'static str,
    pub completed: u32,
    pub total: u32,
    pub elapsed: u64,
    pub detail: Option<String>,
    pub downloaded_bytes: Option<u64>,
}
pub struct Ready {
    pub environment: Environment,
    pub graph: Option<Value>,
    pub uv_version: String,
}
pub enum Event {
    UvValidated(String),
    Progress(Progress),
    Configuration(Environment),
    Finished(Result<Ready, String>),
}
pub struct Operation {
    pub cancel: Arc<AtomicBool>,
    pub events: mpsc::Receiver<Event>,
}
pub enum Action {
    ValidateUv(PathBuf),
    Prepare { install_uv: bool },
}
type Entry = (Weak<AtomicBool>, Weak<AtomicBool>);
fn operations() -> &'static Mutex<Vec<Entry>> {
    static LIST: OnceLock<Mutex<Vec<Entry>>> = OnceLock::new();
    LIST.get_or_init(Default::default)
}
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::Release);
    let entries = operations()
        .lock()
        .map(|mut list| std::mem::take(&mut *list))
        .unwrap_or_default();
    for (cancel, _) in &entries {
        if let Some(cancel) = cancel.upgrade() {
            cancel.store(true, Ordering::Release);
        }
    }
    while entries
        .iter()
        .any(|(_, done)| done.upgrade().is_some_and(|d| !d.load(Ordering::Acquire)))
    {
        std::thread::sleep(Duration::from_millis(50));
    }
}
pub fn start(paths: StorePaths, mut env: Environment, action: Action) -> Operation {
    let cancel = Arc::new(AtomicBool::new(SHUTTING_DOWN.load(Ordering::Acquire)));
    let flag = cancel.clone();
    let done = Arc::new(AtomicBool::new(false));
    if let Ok(mut list) = operations().lock() {
        list.retain(|(_, d)| d.strong_count() > 0);
        list.push((Arc::downgrade(&cancel), Arc::downgrade(&done)));
    }
    let (tx, events) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            if flag.load(Ordering::Acquire) || SHUTTING_DOWN.load(Ordering::Acquire) {
                return Err("操作已取消".into());
            }
            std::fs::create_dir_all(paths.root.join("runtime/tmp"))
                .map_err(|_| "无法创建运行环境目录")?;
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(paths.root.join("runtime/environment.lock"))
                .map_err(|_| "无法打开环境锁")?;
            lock.try_lock()
                .map_err(|_| "另一个 RV 正在准备环境，请稍后重试")?;
            let current = paths
                .registration_environment()
                .map_err(|_| "无法读取环境配置")?;
            if current.runtime_id != env.runtime_id {
                return Err("运行环境已被其他 RV 更新，请刷新后重试".into());
            }
            let start = Instant::now();
            let report = |progress| {
                let _ = tx.send(Event::Progress(progress));
            };
            match action {
                Action::ValidateUv(path) => {
                    report(Progress {
                        stage: "校验 uv",
                        completed: 0,
                        total: 1,
                        elapsed: 0,
                        detail: None,
                        downloaded_bytes: None,
                    });
                    let version = validate(&paths, &path, &flag)?;
                    env.uv = path.to_string_lossy().into_owned();
                    paths
                        .save_registration_environment(&env)
                        .map_err(|_| "无法保存 uv 配置")?;
                    Ok(Ready {
                        environment: env,
                        graph: None,
                        uv_version: version,
                    })
                }
                Action::Prepare { install_uv } => {
                    env.runtime_id.clear();
                    paths
                        .save_registration_environment(&env)
                        .map_err(|_| "无法保存环境准备状态")?;
                    stage_project(&paths, &env, &flag)?;
                    let total = if install_uv { 5 } else { 4 };
                    let mut completed = 0;
                    if install_uv {
                        env.uv = install(&paths, &flag, |detail, bytes| {
                            report(Progress {
                                stage: "安装 uv",
                                completed,
                                total,
                                elapsed: start.elapsed().as_secs(),
                                detail,
                                downloaded_bytes: bytes,
                            })
                        })?;
                        // Keep a successful uv install if later Python preparation is cancelled.
                        paths
                            .save_registration_environment(&env)
                            .map_err(|_| "无法保存 uv 配置")?;
                        completed += 1;
                    }
                    report(Progress {
                        stage: "校验 uv",
                        completed,
                        total,
                        elapsed: start.elapsed().as_secs(),
                        detail: None,
                        downloaded_bytes: None,
                    });
                    let executable = detect_uv(&paths, &env);
                    let version = validate(&paths, &executable, &flag)?;
                    env.uv = executable.to_string_lossy().into_owned();
                    let _ = tx.send(Event::UvValidated(version.clone()));
                    completed += 1;
                    if !project(&env).join("uv.lock").is_file() {
                        return Err("注册项目缺少 uv.lock，请选择完整项目目录".into());
                    }
                    let mut python = uv_command(&paths, &env);
                    python.args(["python", "install", "--no-bin", "--no-registry", "3.13"]);
                    report(Progress {
                        stage: "安装 Python 3.13",
                        completed,
                        total,
                        elapsed: start.elapsed().as_secs(),
                        detail: None,
                        downloaded_bytes: None,
                    });
                    process::run(&mut python, &flag, Duration::from_secs(600), |detail| {
                        report(Progress {
                            stage: "安装 Python 3.13",
                            completed,
                            total,
                            elapsed: start.elapsed().as_secs(),
                            detail,
                            downloaded_bytes: None,
                        })
                    })?;
                    completed += 1;
                    let mut sync = uv_command(&paths, &env);
                    sync.args([
                        "sync",
                        "--locked",
                        "--no-editable",
                        "--managed-python",
                        "--python",
                        "3.13",
                        "--project",
                    ])
                    .arg(runtime_project(&paths));
                    report(Progress {
                        stage: "安装注册依赖",
                        completed,
                        total,
                        elapsed: start.elapsed().as_secs(),
                        detail: None,
                        downloaded_bytes: None,
                    });
                    process::run(&mut sync, &flag, Duration::from_secs(600), |detail| {
                        report(Progress {
                            stage: "安装注册依赖",
                            completed,
                            total,
                            elapsed: start.elapsed().as_secs(),
                            detail,
                            downloaded_bytes: None,
                        })
                    })?;
                    completed += 1;
                    report(Progress {
                        stage: "校验注册流程",
                        completed,
                        total,
                        elapsed: start.elapsed().as_secs(),
                        detail: None,
                        downloaded_bytes: None,
                    });
                    let graph = inspect_with(&paths, &env, &flag)?;
                    if flag.load(Ordering::Acquire) {
                        return Err("操作已取消".into());
                    }
                    env.runtime_id = uuid::Uuid::new_v4().to_string();
                    paths
                        .save_registration_environment(&env)
                        .map_err(|_| "无法保存环境配置")?;
                    report(Progress {
                        stage: "环境准备完成",
                        completed: total,
                        total,
                        elapsed: start.elapsed().as_secs(),
                        detail: None,
                        downloaded_bytes: None,
                    });
                    Ok(Ready {
                        environment: env,
                        graph: Some(graph),
                        uv_version: version,
                    })
                }
            }
        })();
        if result.is_err() {
            if let Ok(current) = paths.registration_environment() {
                let _ = tx.send(Event::Configuration(current));
            }
        }
        let _ = tx.send(Event::Finished(result));
        done.store(true, Ordering::Release);
    });
    Operation { cancel, events }
}
pub fn save_config(
    paths: &StorePaths,
    env: &Environment,
    expected_runtime: &str,
) -> Result<(), String> {
    std::fs::create_dir_all(paths.root.join("runtime")).map_err(|_| "无法创建环境目录")?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.root.join("runtime/environment.lock"))
        .map_err(|_| "无法打开环境锁")?;
    lock.try_lock()
        .map_err(|_| "运行环境正在使用或准备，请稍后保存")?;
    let current = paths
        .registration_environment()
        .map_err(|_| "无法读取环境配置")?;
    if expected_runtime != current.runtime_id {
        return Err("运行环境已更新，请刷新后保存".into());
    }
    paths
        .save_registration_environment(env)
        .map_err(|_| "无法保存环境配置".into())
}
fn contained(command: &mut Command, paths: &StorePaths) {
    for key in ["TMPDIR", "TMP", "TEMP"] {
        command.env(key, paths.root.join("runtime/tmp"));
    }
    command.env("PYTHONPYCACHEPREFIX", paths.root.join("runtime/pycache"));
}
pub(crate) fn python_command(paths: &StorePaths) -> Command {
    let mut command = Command::new(python(paths));
    contained(&mut command, paths);
    // Both sides of the private JSON pipe use UTF-8, independently of Windows locale.
    command
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    command
}
fn uv_command(paths: &StorePaths, env: &Environment) -> Command {
    let mut c = Command::new(detect_uv(paths, env));
    contained(&mut c, paths);
    for (key, folder) in [
        ("UV_PROJECT_ENVIRONMENT", "venv"),
        ("UV_PYTHON_INSTALL_DIR", "python"),
        ("UV_CACHE_DIR", "cache"),
        ("UV_PYTHON_BIN_DIR", "bin"),
        ("UV_TOOL_DIR", "tools"),
        ("PYTHONPYCACHEPREFIX", "pycache"),
    ] {
        c.env(key, paths.root.join("runtime").join(folder));
    }
    c.env("UV_COLOR", "never");
    c
}
fn validate(paths: &StorePaths, path: &Path, cancel: &AtomicBool) -> Result<String, String> {
    let mut command = Command::new(path);
    command.arg("--version");
    contained(&mut command, paths);
    let output = process::run(&mut command, cancel, Duration::from_secs(10), |_| {})?;
    let version = String::from_utf8(output).map_err(|_| "uv 版本输出无效")?;
    let version = version.trim();
    if !version.starts_with("uv ") || version.len() > 256 || version.chars().any(char::is_control) {
        return Err("所选文件不是有效的 uv 可执行文件".into());
    }
    Ok(version.into())
}
pub fn inspect(paths: &StorePaths, env: &Environment) -> Result<Value, String> {
    if env.runtime_id.is_empty() {
        return Err("请先准备注册环境".into());
    }
    inspect_with(paths, env, &AtomicBool::new(false))
}
fn inspect_with(
    paths: &StorePaths,
    env: &Environment,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    ensure_current_sources(paths, env)?;
    std::fs::create_dir_all(paths.root.join("runtime/tmp"))
        .map_err(|_| "无法创建运行环境临时目录")?;
    let mut command = python_command(paths);
    command
        .args(["-u", "-m", "vinted.rv_bridge", "--graph"])
        .current_dir(runtime_project(paths));
    let output = process::run(&mut command, cancel, Duration::from_secs(15), |_| {})?;
    let graph: Value = serde_json::from_slice(&output).map_err(|_| "注册图结构无效")?;
    validate_graph(graph)
}
fn validate_graph(graph: Value) -> Result<Value, String> {
    if graph["capabilities"]["current_network"] != true {
        return Err("注册模块版本较旧，请重新准备并校验注册环境".into());
    }
    if !graph["nodes"].is_array() || !graph["edges"].is_array() {
        return Err("注册模块未提供图结构".into());
    }
    Ok(graph)
}
fn install(
    paths: &StorePaths,
    cancel: &AtomicBool,
    mut report: impl FnMut(Option<String>, Option<u64>),
) -> Result<String, String> {
    let dir = paths.root.join("runtime/uv");
    std::fs::create_dir_all(&dir).map_err(|_| "无法创建 uv 安装目录")?;
    let script = dir.join(if cfg!(windows) {
        "install.ps1"
    } else {
        "install.sh"
    });
    let url = if cfg!(windows) {
        "https://astral.sh/uv/0.13.9/install.ps1"
    } else {
        "https://astral.sh/uv/0.13.9/install.sh"
    };
    report(Some("下载官方安装程序".into()), None);
    let mut download = Command::new("curl");
    download
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--tlsv1.2",
            "--max-time",
            "120",
            "--output",
        ])
        .arg(&script)
        .arg(url);
    contained(&mut download, paths);
    process::run(&mut download, cancel, Duration::from_secs(130), |message| {
        report(message, std::fs::metadata(&script).ok().map(|m| m.len()))
    })?;
    report(Some("运行 uv 安装程序".into()), None);
    let mut command = if cfg!(windows) {
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]);
        c
    } else {
        Command::new("sh")
    };
    command.arg(&script).env("UV_UNMANAGED_INSTALL", &dir);
    contained(&mut command, paths);
    process::run(&mut command, cancel, Duration::from_secs(300), |message| {
        report(message, None)
    })?;
    let exe = dir.join(if cfg!(windows) { "uv.exe" } else { "uv" });
    if !exe.is_file() {
        return Err("安装后未找到 uv".into());
    }
    Ok(exe.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_resource_lookup_keeps_current_installation_when_bundle_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("G drive/RV install/rv.exe");
        let development = dir.path().join("C build machine/vinted");
        assert_eq!(
            locate_bundled_project(&executable, &development, false),
            executable.parent().unwrap().join("registration/vinted")
        );
        assert_eq!(
            locate_bundled_project(&executable, &development, true),
            development
        );
    }
    #[test]
    fn missing_source_error_identifies_actual_missing_paths() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let source = dir.path().join("G drive/RV/registration/vinted");
        let env = Environment {
            project: source.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let error = stage_project(&paths, &env, &AtomicBool::new(false)).unwrap_err();
        for file in [
            source.join("pyproject.toml"),
            source.join("uv.lock"),
            source
                .parent()
                .unwrap()
                .join("zxtouch")
                .join("pyproject.toml"),
        ] {
            assert!(error.contains(&file.display().to_string()), "{error}");
        }
        assert!(!paths.root.exists());
    }

    #[cfg(unix)]
    #[test]
    fn uv_is_reported_ready_before_later_preparation_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let tool = dir.path().join("uv");
        std::fs::write(
            &tool,
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'uv fixture'; else exit 1; fi\n",
        )
        .unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut env = paths.registration_environment().unwrap();
        env.uv = tool.to_string_lossy().into_owned();
        paths.save_registration_environment(&env).unwrap();
        let operation = start(paths.clone(), env, Action::Prepare { install_uv: false });
        let mut uv_ready = false;
        loop {
            match operation
                .events
                .recv_timeout(Duration::from_secs(20))
                .unwrap()
            {
                Event::UvValidated(version) => {
                    assert_eq!(version, "uv fixture");
                    uv_ready = true;
                }
                Event::Finished(result) => {
                    assert!(result.is_err());
                    assert!(
                        uv_ready,
                        "the UI must retain uv readiness after a later failure"
                    );
                    assert!(
                        paths
                            .registration_environment()
                            .unwrap()
                            .runtime_id
                            .is_empty()
                    );
                    break;
                }
                _ => {}
            }
        }
    }
    #[test]
    fn updated_or_removed_upstream_source_requires_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        let root = dir.path().join("source");
        for name in ["vinted", "zxtouch"] {
            std::fs::create_dir_all(
                root.join(if name == "vinted" { "workflow" } else { name })
                    .join(name),
            )
            .unwrap();
            std::fs::write(
                root.join(if name == "vinted" { "workflow" } else { name })
                    .join("pyproject.toml"),
                "[project]\n",
            )
            .unwrap();
            std::fs::write(
                root.join(if name == "vinted" { "workflow" } else { name })
                    .join(name)
                    .join("__init__.py"),
                "version=1\n",
            )
            .unwrap();
        }
        std::fs::write(root.join("workflow/uv.lock"), "version=1\n").unwrap();
        let env = Environment {
            project: root.join("workflow").to_string_lossy().into_owned(),
            ..Default::default()
        };
        let stop = AtomicBool::new(false);
        stage_project(&paths, &env, &stop).unwrap();
        assert!(ensure_current_sources(&paths, &env).is_ok());
        let file = root.join("workflow/vinted/new.py");
        std::fs::write(&file, "value=1\n").unwrap();
        assert!(ensure_current_sources(&paths, &env).is_err());
        stage_project(&paths, &env, &stop).unwrap();
        assert!(ensure_current_sources(&paths, &env).is_ok());
        std::fs::remove_file(file).unwrap();
        assert!(ensure_current_sources(&paths, &env).is_err());
    }
    #[test]
    fn old_runtime_requires_preparation_before_registration() {
        assert!(validate_graph(serde_json::json!({"nodes":[],"edges":[]})).is_err());
        assert!(
            validate_graph(
                serde_json::json!({"nodes":[],"edges":[],"capabilities":{"current_network":true}})
            )
            .is_ok()
        );
    }
    #[test]
    #[ignore = "downloads an isolated Python environment; run explicitly"]
    fn fresh_environment_prepares_real_locked_runtime() {
        fn files(dir: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            let mut result = std::collections::BTreeMap::new();
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    result.extend(files(&path));
                } else {
                    result.insert(path.clone(), std::fs::read(path).unwrap());
                }
            }
            result
        }
        let source = bundled_project().parent().unwrap().to_path_buf();
        let before = files(&source);
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().to_owned());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let mut env = Environment::default();
        env.uv = detect_uv(&paths, &env).to_string_lossy().into_owned();
        let install_uv = std::env::var_os("RV_TEST_INSTALL_UV").is_some();
        let operation = start(paths.clone(), env, Action::Prepare { install_uv });
        loop {
            match operation
                .events
                .recv_timeout(Duration::from_secs(650))
                .expect("environment worker disconnected")
            {
                Event::Configuration(_) | Event::UvValidated(_) => {}
                Event::Progress(progress) => println!(
                    "{} {}/{} {}s",
                    progress.stage, progress.completed, progress.total, progress.elapsed
                ),
                Event::Finished(result) => {
                    let ready = result
                        .unwrap_or_else(|error| panic!("isolated environment failed: {error}"));
                    assert!(ready.graph.unwrap()["nodes"].as_array().unwrap().len() > 1);
                    assert!(python(&paths).is_file());
                    assert!(paths.root.join("runtime/python").is_dir());
                    assert!(paths.root.join("runtime/cache").is_dir());
                    assert!(paths.root.join("runtime/pycache").is_dir());
                    assert!(runtime_project(&paths).join("pyproject.toml").is_file());
                    assert!(!ready.environment.runtime_id.is_empty());
                    if install_uv {
                        assert!(
                            Path::new(&ready.environment.uv)
                                .starts_with(paths.root.join("runtime/uv"))
                        );
                    }
                    assert_eq!(
                        before,
                        files(&source),
                        "preparation must never modify package resources"
                    );
                    break;
                }
            }
        }
    }
    #[test]
    fn saving_configuration_cannot_replace_an_active_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        std::fs::create_dir_all(paths.root.join("runtime")).unwrap();
        let reader = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(paths.root.join("runtime/environment.lock"))
            .unwrap();
        reader.try_lock_shared().unwrap();
        assert!(save_config(&paths, &Environment::default(), "").is_err());
        drop(reader);
        save_config(&paths, &Environment::default(), "").unwrap();
    }
    #[test]
    fn stale_directory_selection_cannot_clear_a_new_runtime_revision() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        rv_core::AddressBook::load(paths.clone()).unwrap();
        paths.initialize_registration().unwrap();
        let current = Environment {
            runtime_id: "new-runtime".into(),
            ..Default::default()
        };
        paths.save_registration_environment(&current).unwrap();
        let candidate = Environment {
            project: "another-project".into(),
            runtime_id: String::new(),
            ..Default::default()
        };
        assert!(save_config(&paths, &candidate, "old-runtime").is_err());
        assert_eq!(
            paths.registration_environment().unwrap().runtime_id,
            "new-runtime"
        );
        save_config(&paths, &candidate, "new-runtime").unwrap();
        assert!(
            paths
                .registration_environment()
                .unwrap()
                .runtime_id
                .is_empty()
        );
    }
    #[test]
    fn staging_rejects_its_own_source_before_deleting_anything() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let source = runtime_project(&paths);
        let sdk = source.parent().unwrap().join("zxtouch");
        std::fs::create_dir_all(source.join("vinted")).unwrap();
        std::fs::create_dir_all(&sdk).unwrap();
        for file in [
            source.join("pyproject.toml"),
            source.join("uv.lock"),
            sdk.join("pyproject.toml"),
        ] {
            std::fs::write(file, "").unwrap();
        }
        let sentinel = source.join("vinted/keep.py");
        std::fs::write(&sentinel, "x=1").unwrap();
        let env = Environment {
            project: source.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(stage_project(&paths, &env, &AtomicBool::new(false)).is_err());
        assert!(sentinel.is_file());
    }
    #[cfg(unix)]
    #[test]
    fn stale_uv_path_falls_back_to_existing_tool_without_installing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().into());
        let tool = paths.root.join("runtime/uv/uv");
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, "#!/bin/sh\nprintf 'uv 0.9.0\\n'\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o700)).unwrap();
        let env = Environment {
            uv: dir.path().join("missing/uv").to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert_eq!(detect_uv(&paths, &env), tool);
        assert_eq!(detect_uv_version(&paths, &env).unwrap(), "uv 0.9.0");
        assert!(!paths.database.exists());
    }
    #[test]
    fn python_pipe_encoding_is_explicitly_utf8() {
        let paths = StorePaths::in_dir(PathBuf::from("/rv-data"));
        let command = python_command(&paths);
        let vars = command
            .get_envs()
            .collect::<std::collections::HashMap<_, _>>();
        assert_eq!(
            vars.get(std::ffi::OsStr::new("PYTHONUTF8")),
            Some(&Some(std::ffi::OsStr::new("1")))
        );
        assert_eq!(
            vars.get(std::ffi::OsStr::new("PYTHONIOENCODING")),
            Some(&Some(std::ffi::OsStr::new("utf-8")))
        );
    }
    #[test]
    #[ignore = "requires an installed Python; run explicitly under a legacy PYTHONIOENCODING"]
    fn python_pipe_round_trips_unicode_with_legacy_host_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let paths = StorePaths::in_dir(dir.path().join("data"));
        std::fs::create_dir_all(paths.root.join("runtime/tmp")).unwrap();
        let executable = std::env::var_os("RV_TEST_PYTHON")
            .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
        let mut setup = Command::new(executable);
        contained(&mut setup, &paths);
        let status = setup
            .args(["-m", "venv", "--without-pip"])
            .arg(paths.root.join("runtime/venv"))
            .status()
            .unwrap();
        assert!(status.success());
        stage_project(&paths, &Environment::default(), &AtomicBool::new(false)).unwrap();
        let mut child = python_command(&paths).current_dir(runtime_project(&paths))
            .args(["-u", "-c", "import json, sys; from vinted.rv_bridge import Pipe; Pipe().emit(json.load(sys.stdin))"])
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        let expected = serde_json::json!({"type":"rpc", "value":{"note":"注册完成 · vérifié"}});
        {
            let mut input = child.stdin.take().unwrap();
            serde_json::to_writer(&mut input, &expected).unwrap();
        }
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let value: Value =
            serde_json::from_slice(&output.stdout).expect("the host must receive UTF-8 JSON");
        assert_eq!(value, expected);
    }
    #[test]
    fn all_managed_directories_stay_under_existing_data_root() {
        let p = StorePaths::in_dir(PathBuf::from("/rv-data"));
        let mut env = Environment::default();
        let dir = tempfile::tempdir().unwrap();
        let selected = dir.path().join("uv");
        std::fs::write(&selected, "").unwrap();
        env.uv = selected.to_string_lossy().into_owned();
        assert_eq!(detect_uv(&p, &env), selected);
        for command in [uv_command(&p, &env), python_command(&p)] {
            let vars = command
                .get_envs()
                .collect::<std::collections::HashMap<_, _>>();
            for key in ["TMPDIR", "TMP", "TEMP"] {
                assert_eq!(
                    vars[std::ffi::OsStr::new(key)],
                    Some(p.root.join("runtime/tmp").as_os_str())
                );
            }
            for (key, value) in command.get_envs() {
                if key != "UV_COLOR" && key != "PYTHONUTF8" && key != "PYTHONIOENCODING" {
                    assert!(Path::new(value.unwrap()).starts_with(p.root.join("runtime")));
                }
            }
        }
    }
    #[cfg(unix)]
    #[test]
    fn validation_rejects_a_successful_non_uv_program() {
        assert!(
            validate(
                &StorePaths::in_dir(std::env::temp_dir()),
                Path::new("/usr/bin/true"),
                &AtomicBool::new(false)
            )
            .is_err()
        );
    }
}
