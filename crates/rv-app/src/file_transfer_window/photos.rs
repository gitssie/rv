//! Batch form and progress presentation. Image work and persistence live outside UI.
use super::*;
use gpui_component::{
    IndexPath,
    checkbox::Checkbox,
    dialog::{Dialog, DialogFooter},
    form::{Field, Form},
    select::{Select, SelectState},
};
use rv_photo::{OutputFormat, Settings};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
type Loaded = Result<Settings, String>;
type Prepared = Result<rv_business::photo_processing::PreparedBatch, String>;
pub(super) struct PhotoBatchUi {
    sources: Vec<PathBuf>,
    form: Option<PhotoForm>,
    loading: Option<mpsc::Receiver<Loaded>>,
    loaded: Option<Settings>,
    work: Option<mpsc::Receiver<Prepared>>,
    progress: Option<mpsc::Receiver<(usize, usize)>>,
    cancel: Arc<AtomicBool>,
    error: Option<String>,
    message: String,
}
impl PhotoBatchUi {
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Drop for PhotoBatchUi {
    fn drop(&mut self) {
        self.cancel();
    }
}
struct PhotoForm {
    settings: Settings,
    inputs: HashMap<&'static str, Entity<InputState>>,
    format: Entity<SelectState<Vec<String>>>,
}
impl PhotoForm {
    fn new(s: Settings, window: &mut Window, cx: &mut Context<FileTransferView>) -> Self {
        let fields = [
            ("iso_min", s.iso_min.to_string()),
            ("iso_max", s.iso_max.to_string()),
            ("shutter_min", s.shutter_min.to_string()),
            ("shutter_max", s.shutter_max.to_string()),
            ("start_time", s.start_time.clone()),
            ("interval", s.interval_seconds.to_string()),
            ("coordinates", s.coordinates.clone()),
            ("offset", s.utc_offset.clone()),
            ("angle_min", s.rotation_min.to_string()),
            ("angle_max", s.rotation_max.to_string()),
            ("edge", s.longest_edge.to_string()),
            ("quality", s.quality.to_string()),
        ];
        let inputs = fields
            .into_iter()
            .map(|(key, value)| {
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx);
                    state.set_value(value, window, cx);
                    if key == "start_time" {
                        state = state.placeholder("YYYY-MM-DD HH:MM:SS；留空保留");
                    }
                    if key == "coordinates" {
                        state = state.placeholder("纬度,经度；留空保留");
                    }
                    state
                });
                (key, input)
            })
            .collect();
        let format = cx.new(|cx| {
            SelectState::new(
                vec!["保留原格式".into(), "JPEG".into(), "PNG".into()],
                Some(IndexPath::new(match s.format {
                    OutputFormat::Keep => 0,
                    OutputFormat::Jpeg => 1,
                    OutputFormat::Png => 2,
                })),
                window,
                cx,
            )
        });
        Self {
            settings: s,
            inputs,
            format,
        }
    }
    fn read(&self, cx: &App) -> Result<Settings, String> {
        let text = |key| self.inputs[key].read(cx).value().to_string();
        let mut s = self.settings.clone();
        macro_rules! number {
            ($key:literal,$field:ident) => {
                s.$field = text($key)
                    .trim()
                    .parse()
                    .map_err(|_| format!("{} 必须为有效数值", $key))?;
            };
        }
        number!("iso_min", iso_min);
        number!("iso_max", iso_max);
        number!("shutter_min", shutter_min);
        number!("shutter_max", shutter_max);
        number!("interval", interval_seconds);
        number!("angle_min", rotation_min);
        number!("angle_max", rotation_max);
        number!("edge", longest_edge);
        number!("quality", quality);
        s.start_time = text("start_time");
        s.utc_offset = text("offset");
        s.coordinates = text("coordinates");
        s.format = match self.format.read(cx).selected_value().map(String::as_str) {
            Some("JPEG") => OutputFormat::Jpeg,
            Some("PNG") => OutputFormat::Png,
            _ => OutputFormat::Keep,
        };
        s.validate().map_err(|e| e.to_string())?;
        Ok(s)
    }
}
impl FileTransferView {
    pub(super) fn enqueue_photo_originals(
        &mut self,
        sources: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let mut seen = HashSet::new();
        let jobs = sources
            .into_iter()
            .filter(|p| seen.insert(p.clone()))
            .filter(|p| p.is_file() && is_image_name(&p.to_string_lossy()))
            .map(|source| {
                QueueJob::new(
                    source.file_name().unwrap().to_string_lossy().into_owned(),
                    QueueAction::PhotoUpload(source),
                )
            })
            .collect();
        self.prepare_queue(jobs, cx);
    }
    // Retained for future use; normal Photos upload intentionally bypasses processing.
    #[allow(dead_code)]
    pub(super) fn begin_photo_batch(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if !self.allow_upload
            || !self.remote.can_photos
            || self.remote.photo_busy
            || self.photo_batch.is_some()
        {
            return;
        }
        let mut sources = paths
            .into_iter()
            .filter(|p| p.is_file() && is_image_name(&p.to_string_lossy()))
            .collect::<Vec<_>>();
        let mut seen = HashSet::new();
        sources.retain(|p| seen.insert(p.clone()));
        if sources.is_empty() {
            return;
        }
        let Some(paths) = self.memory.store_paths.clone() else {
            self.status_error = Some("本连接没有可用的本地工作区".into());
            cx.notify();
            return;
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(rv_business::photo_processing::load_settings(&paths));
        });
        self.photo_batch = Some(PhotoBatchUi {
            sources,
            form: None,
            loading: Some(rx),
            loaded: None,
            work: None,
            progress: None,
            cancel: Arc::new(AtomicBool::new(false)),
            error: None,
            message: "正在载入处理设置…".into(),
        });
        cx.notify();
    }
    pub(super) fn sync_photo_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(batch) = &mut self.photo_batch {
            if let Some(settings) = batch.loaded.take() {
                batch.form = Some(PhotoForm::new(settings, window, cx));
            }
        }
    }
    pub(super) fn poll_photo_batch(&mut self, cx: &mut Context<Self>) {
        let mut prepared = None;
        if let Some(batch) = &mut self.photo_batch {
            if let Some(rx) = &batch.loading {
                match rx.try_recv() {
                    Ok(result) => {
                        batch.loading = None;
                        match result {
                            Ok(settings) => {
                                batch.loaded = Some(settings);
                                batch.message.clear();
                            }
                            Err(e) => batch.error = Some(e),
                        }
                        cx.notify();
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        batch.loading = None;
                        batch.error = Some("载入处理设置失败".into());
                        cx.notify();
                    }
                    _ => {}
                }
            }
            if let Some(rx) = &batch.progress {
                for (done, total) in rx.try_iter() {
                    batch.message = format!("正在处理 {done}/{total} 张…");
                    cx.notify();
                }
            }
            if let Some(rx) = &batch.work {
                match rx.try_recv() {
                    Ok(result) => {
                        prepared = Some(result);
                        batch.work = None;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        prepared = Some(Err("图片处理任务中断，未上传".into()));
                        batch.work = None;
                    }
                    _ => {}
                }
            }
        }
        if let Some(result) = prepared {
            match result {
                Ok(batch) => {
                    self.photo_batch = None;
                    let jobs = batch
                        .into_files()
                        .into_iter()
                        .map(|source| {
                            QueueJob::new(
                                source.file_name().unwrap().to_string_lossy().into_owned(),
                                QueueAction::PhotoUpload(source),
                            )
                        })
                        .collect();
                    self.prepare_queue(jobs, cx);
                }
                Err(error) => {
                    if let Some(batch) = &mut self.photo_batch {
                        batch.error = Some(error);
                        batch.message.clear();
                    }
                    cx.notify();
                }
            }
        }
    }
    fn submit_photo_batch(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = &mut self.photo_batch else {
            return;
        };
        if batch.work.is_some() {
            return;
        }
        let Some(form) = &batch.form else {
            return;
        };
        let settings = match form.read(cx) {
            Ok(s) => s,
            Err(e) => {
                batch.error = Some(e);
                cx.notify();
                return;
            }
        };
        let Some(client) = self.client.clone() else {
            return;
        };
        if !self.allow_upload || !self.remote.can_photos {
            batch.error = Some("相册上传当前不可用".into());
            cx.notify();
            return;
        }
        let paths = self.memory.store_paths.clone().unwrap();
        let sources = batch.sources.clone();
        let cancel = batch.cancel.clone();
        let (tx, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel();
        batch.work = Some(rx);
        batch.progress = Some(prx);
        batch.error = None;
        batch.message = "正在读取当前环境并处理整批图片…".into();
        std::thread::spawn(move || {
            let identity = || {
                let (tx, rx) = mpsc::channel();
                if !client.send(FileCommand::PhotoIdentity {
                    bundle: rv_business::photo_processing::ENVIRONMENT_BUNDLE.into(),
                    reply: tx,
                }) {
                    return Err("当前传输通道忙，无法读取环境指纹".into());
                }
                let id = rx
                    .recv_timeout(Duration::from_secs(100))
                    .map_err(|_| "读取环境指纹超时".to_string())??;
                Ok(rv_photo::Identity {
                    idfv: id.idfv,
                    model: id.model,
                    software: id.software,
                })
            };
            let result = rv_business::photo_processing::prepare(
                &paths,
                &sources,
                &settings,
                identity,
                &cancel,
                |n, total| {
                    let _ = ptx.send((n, total));
                },
            );
            let _ = tx.send(result); // Unclaimed PreparedBatch owns its cleanup.
        });
        cx.notify();
    }
    pub(super) fn configure_photo_dialog(&self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let owner = cx.entity();
        let close = owner.clone();
        let cancel = owner.clone();
        let dialog = dialog
            .title("批量处理并上传")
            .w(px(700.))
            .max_h(relative(0.9))
            .on_close(move |_, _, cx| {
                close.update(cx, |this, cx| this.dismiss_component_dialog(7, cx));
            })
            .on_cancel(move |_, _, cx| {
                cancel.update(cx, |this, cx| this.dismiss_component_dialog(7, cx));
                true
            });
        let Some(batch) = &self.photo_batch else {
            return dialog;
        };
        let busy = batch.work.is_some();
        let mut body = v_flex().gap_3().child(crate::typography::caption(
            format!("已选择 {} 张图片 · 设置应用于整批", batch.sources.len()),
            cx,
        ));
        if let Some(form) = &batch.form {
            let input =
                |key: &'static str| Input::new(&form.inputs[key]).disabled(busy).aria_label(key);
            let pair = |label: &'static str, a: &'static str, b: &'static str| {
                Field::new()
                    .label(label)
                    .child(h_flex().gap_2().child(input(a)).child("至").child(input(b)))
            };
            let check = |id: &'static str,
                         label: &'static str,
                         value: bool,
                         change: fn(&mut Settings, bool)| {
                Checkbox::new(id)
                    .label(label)
                    .checked(value)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, value: &bool, _, cx| {
                        if let Some(form) = this.photo_batch.as_mut().and_then(|b| b.form.as_mut())
                        {
                            change(&mut form.settings, *value);
                        }
                        cx.notify();
                    }))
            };
            body = body.child(check(
                "photo-metadata",
                "照片参数",
                form.settings.metadata,
                |s, v| s.metadata = v,
            ));
            if form.settings.metadata {
                body = body.child(
                    Form::horizontal()
                        .child(pair("ISO 范围", "iso_min", "iso_max"))
                        .child(pair("快门分母范围（1/秒）", "shutter_min", "shutter_max"))
                        .child(Field::new().label("起始时间").child(input("start_time")))
                        .child(
                            Field::new()
                                .label("照片间隔（秒）")
                                .child(input("interval")),
                        )
                        .child(Field::new().label("位置坐标").child(input("coordinates")))
                        .child(Field::new().label("UTC 时区偏移").child(input("offset"))),
                );
            }
            body = body.child(check(
                "photo-images",
                "图片处理",
                form.settings.images,
                |s, v| s.images = v,
            ));
            if form.settings.images {
                body = body.child(
                    Form::horizontal()
                        .child(pair("随机旋转角度（-15°～15°）", "angle_min", "angle_max"))
                        .child(Field::new().label("边缘处理").child(check(
                            "photo-crop",
                            "自动裁掉空白边缘",
                            form.settings.crop_edges,
                            |s, v| s.crop_edges = v,
                        )))
                        .child(Field::new().label("最长边（0 保留）").child(input("edge")))
                        .child(
                            Field::new()
                                .label("输出格式")
                                .child(Select::new(&form.format).disabled(busy)),
                        )
                        .child(
                            Field::new()
                                .label("JPEG 质量（1–100）")
                                .child(input("quality")),
                        ),
                );
            }
            body = body.child(crate::typography::label("信息清理", cx)).child(
                h_flex()
                    .gap_3()
                    .child(check(
                        "photo-clean-gps",
                        "EXIF GPS",
                        form.settings.clean_gps,
                        |s, v| s.clean_gps = v,
                    ))
                    .child(check(
                        "photo-clean-capture",
                        "拍摄参数",
                        form.settings.clean_capture,
                        |s, v| s.clean_capture = v,
                    ))
                    .child(check(
                        "photo-clean-xmp",
                        "XMP",
                        form.settings.clean_xmp,
                        |s, v| s.clean_xmp = v,
                    ))
                    .child(check(
                        "photo-clean-c2pa",
                        "C2PA",
                        form.settings.clean_c2pa,
                        |s, v| s.clean_c2pa = v,
                    )),
            );
        }
        if !batch.message.is_empty() {
            body = body.child(crate::typography::caption(batch.message.clone(), cx));
        }
        if let Some(error) = &batch.error {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme::danger(cx))
                    .child(error.clone()),
            );
        }
        body = body.child(crate::typography::caption(
            "原图保留，处理后的副本加入上传队列；下次自动沿用本次设置",
            cx,
        ));
        dialog.child(body).footer(
            DialogFooter::new()
                .child(
                    Button::new("photo-batch-cancel")
                        .label(if busy { "取消处理" } else { "取消" })
                        .on_click(
                            cx.listener(|this, _, _, cx| this.dismiss_component_dialog(7, cx)),
                        ),
                )
                .child(
                    Button::new("photo-batch-direct")
                        .label("直接上传原图")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(batch) = this.photo_batch.take() {
                                this.enqueue_photo_originals(batch.sources.clone(), cx);
                            }
                        })),
                )
                .child(
                    Button::new("photo-batch-upload")
                        .primary()
                        .label(format!("处理并上传 {} 张", batch.sources.len()))
                        .disabled(busy || batch.form.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.submit_photo_batch(cx))),
                ),
        )
    }
}
