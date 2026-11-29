//! In-place local metadata editing; upload remains a separate action.
use super::*;
use gpui_component::{
    checkbox::Checkbox,
    dialog::{Dialog, DialogFooter},
    form::{Field, Form},
    radio::{Radio, RadioGroup},
};
use rv_photo::photo_time::{DateAdjustment, TimeAdjustment};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
pub(super) struct PhotoBatchUi {
    sources: Vec<PathBuf>,
    work: Option<mpsc::Receiver<Result<usize, String>>>,
    cancel: Arc<AtomicBool>,
    error: Option<String>,
    completed: Option<usize>,
    adjust_time: bool,
    specified_date: bool,
    days: Entity<InputState>,
    date: Entity<InputState>,
    hours: Entity<InputState>,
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
impl FileTransferView {
    pub(super) fn can_update_photo_metadata(path: &std::path::Path) -> bool {
        path.is_file()
            && path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png"))
    }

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

    pub(super) fn begin_photo_batch(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.photo_batch.is_some() {
            return;
        }
        let mut seen = HashSet::new();
        let sources = paths
            .into_iter()
            .filter(|p| p.is_file() && Self::can_update_photo_metadata(p) && seen.insert(p.clone()))
            .collect::<Vec<_>>();
        if sources.is_empty() {
            return;
        }
        let days = cx.new(|cx| InputState::new(window, cx).default_value("-1"));
        let date = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD"));
        let hours = cx.new(|cx| InputState::new(window, cx).default_value("8"));
        self.photo_batch = Some(PhotoBatchUi {
            sources,
            work: None,
            cancel: Arc::new(AtomicBool::new(false)),
            error: None,
            completed: None,
            adjust_time: true,
            specified_date: false,
            days,
            date,
            hours,
        });
        cx.notify();
    }
    pub(super) fn poll_photo_batch(&mut self, cx: &mut Context<Self>) {
        let result = self
            .photo_batch
            .as_ref()
            .and_then(|b| b.work.as_ref())
            .and_then(|r| match r.try_recv() {
                Ok(v) => Some(v),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("照片信息任务中断，请检查原文件".into()))
                }
                _ => None,
            });
        if let Some(result) = result {
            match result {
                Ok(count) => {
                    if let Some(b) = &mut self.photo_batch {
                        b.work = None;
                        b.completed = Some(count);
                    }
                    self.reload_local(cx);
                }
                Err(error) => {
                    if let Some(b) = &mut self.photo_batch {
                        b.work = None;
                        b.error = Some(error);
                    }
                }
            }
            cx.notify();
        }
    }
    fn submit_photo_batch(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = &mut self.photo_batch else {
            return;
        };
        if batch.work.is_some() || batch.completed.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            batch.error = Some("手机连接不可用".into());
            cx.notify();
            return;
        };
        let time_adjustment = if batch.adjust_time {
            let parsed = (|| -> Result<TimeAdjustment, String> {
                let hours = batch
                    .hours
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<i32>()
                    .map_err(|_| "小时偏移须为整数")?;
                if !(-48..=48).contains(&hours) {
                    return Err("小时偏移须在 -48 至 48 之间".into());
                }
                let date = if batch.specified_date {
                    DateAdjustment::Specified(
                        chrono::NaiveDate::parse_from_str(
                            batch.date.read(cx).value().trim(),
                            "%Y-%m-%d",
                        )
                        .map_err(|_| "指定日期格式为 YYYY-MM-DD")?,
                    )
                } else {
                    let days = batch
                        .days
                        .read(cx)
                        .value()
                        .trim()
                        .parse::<i32>()
                        .map_err(|_| "日期偏移须为整数")?;
                    if !(-36500..=36500).contains(&days) {
                        return Err("日期偏移超出范围".into());
                    }
                    DateAdjustment::RelativeDays(days)
                };
                Ok(TimeAdjustment {
                    date,
                    hours,
                    ..TimeAdjustment::default()
                })
            })();
            match parsed {
                Ok(rule) => Some(rule),
                Err(error) => {
                    batch.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let sources = batch.sources.clone();
        let cancel = batch.cancel.clone();
        let (tx, rx) = mpsc::channel();
        batch.work = Some(rx);
        batch.error = None;
        std::thread::spawn(move || {
            let result = (|| {
                let (reply, rx) = mpsc::channel();
                if !client.send(FileCommand::PhotoMetadata {
                    bundle: rv_business::photo_processing::ENVIRONMENT_BUNDLE.into(),
                    reply,
                }) {
                    return Err("当前通道忙，未修改照片".into());
                }
                let mut info = rx
                    .recv_timeout(Duration::from_secs(75))
                    .map_err(|_| "读取手机信息超时，未修改照片")??;
                info.time_adjustment = time_adjustment;
                rv_business::photo_processing::update_metadata_in_place(&sources, &info, &cancel)
            })();
            let _ = tx.send(result);
        });
        cx.notify();
    }
    pub(super) fn configure_photo_dialog(&self, dialog: Dialog, cx: &mut Context<Self>) -> Dialog {
        let close = cx.entity();
        let cancel = close.clone();
        let dialog = dialog
            .title("更新照片信息")
            .w(px(480.))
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
        let mut body=v_flex().gap_3()
            .child(crate::typography::caption(format!("已选择 {} 张 JPEG/PNG 照片",batch.sources.len()),cx))
            .child(crate::typography::label("直接更新原文件的 GPS、海拔、系统版本及下方选择的时间字段。保留其他拍摄信息及画面，不生成副本、不上传。",cx))
            .child(crate::typography::caption("位置来自手机出口 IP；海拔为 Open-Meteo 地形估算；系统版本来自当前 App 的指纹配置。逐张写入，已完成的修改不会因停止或后续失败而撤销。",cx));
        let time_locked = busy || batch.completed.is_some();
        body = body.child(
            Checkbox::new("photo-adjust-time")
                .label("统一调整照片时间")
                .checked(batch.adjust_time)
                .disabled(time_locked)
                .on_click(cx.listener(|this, value: &bool, _, cx| {
                    if let Some(b) = &mut this.photo_batch {
                        b.adjust_time = *value;
                    }
                    cx.notify();
                })),
        );
        if batch.adjust_time {
            body=body.child(Form::horizontal()
                .child(Field::new().label("日期规则").child(RadioGroup::horizontal("photo-date-mode")
                    .selected_index(Some(usize::from(batch.specified_date))).disabled(time_locked)
                    .children([Radio::new("photo-date-relative").label("原日期偏移"),Radio::new("photo-date-specified").label("指定日期")])
                    .on_click(cx.listener(|this,index:&usize,_,cx| {if let Some(b)=&mut this.photo_batch {b.specified_date=*index==1;}cx.notify();}))))
                .child(if batch.specified_date {
                    Field::new().label("指定日期").child(Input::new(&batch.date).disabled(time_locked))
                } else {
                    Field::new().label("日期偏移（天）").child(Input::new(&batch.days).disabled(time_locked))
                })
                .child(Field::new().label("小时偏移").child(Input::new(&batch.hours).disabled(time_locked))))
                .child(crate::typography::caption("先调整日期，再调整小时，保留分秒并正常跨日。缺失或无效的时间使用本批开始时的电脑 UTC+0 时间补齐。",cx));
        }
        if let Some(count) = batch.completed {
            body = body.child(gpui_component::alert::Alert::info(
                "photo-metadata-done",
                format!("已更新 {count} 张原文件"),
            ));
        }
        if busy {
            body = body.child(crate::typography::caption(
                "正在读取手机信息并更新照片…",
                cx,
            ));
        }
        if let Some(error) = &batch.error {
            body = body.child(gpui_component::alert::Alert::error(
                "photo-metadata-error",
                error.clone(),
            ));
        }
        dialog.child(body).footer(
            DialogFooter::new()
                .child(
                    Button::new("photo-metadata-cancel")
                        .label(if busy { "停止后续处理" } else { "取消" })
                        .on_click(
                            cx.listener(|this, _, _, cx| this.dismiss_component_dialog(7, cx)),
                        ),
                )
                .child(
                    Button::new("photo-metadata-write")
                        .primary()
                        .label("更新原文件")
                        .disabled(busy || batch.completed.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.submit_photo_batch(cx))),
                ),
        )
    }
}
