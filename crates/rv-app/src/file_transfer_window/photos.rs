//! In-place local metadata editing; upload remains a separate action.
use super::*;
use gpui_component::{
    dialog::{Dialog, DialogFooter},
    progress::Progress,
};
use rv_photo::{phone_metadata::PhoneMetadata, photo_time::TimeAdjustment};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
enum PhotoProgress {
    Metadata(PhoneMetadata),
    Written(usize),
}
pub(super) struct PhotoBatchUi {
    sources: Vec<PathBuf>,
    work: Option<mpsc::Receiver<Result<usize, String>>>,
    cancel: Arc<AtomicBool>,
    error: Option<String>,
    completed: Option<usize>,
    progress: Option<mpsc::Receiver<PhotoProgress>>,
    metadata: Option<PhoneMetadata>,
    processed: Option<usize>,
}
impl PhotoBatchUi {
    fn drain_progress(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.progress {
            for event in rx.try_iter() {
                match event {
                    PhotoProgress::Metadata(info) => self.metadata = Some(info),
                    PhotoProgress::Written(done) => self.processed = Some(done),
                }
                changed = true;
            }
        }
        changed
    }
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

    pub(super) fn begin_photo_batch(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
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
        self.photo_batch = Some(PhotoBatchUi {
            sources,
            work: None,
            cancel: Arc::new(AtomicBool::new(false)),
            error: None,
            completed: None,
            progress: None,
            metadata: None,
            processed: None,
        });
        cx.notify();
    }
    pub(super) fn poll_photo_batch(&mut self, cx: &mut Context<Self>) {
        if let Some(batch) = &mut self.photo_batch {
            if batch.drain_progress() {
                cx.notify();
            }
        }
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
            // The worker may finish between the first progress drain and result read.
            // Consume its metadata before releasing the channel, including tiny batches.
            if let Some(batch) = &mut self.photo_batch {
                batch.drain_progress();
            }
            match result {
                Ok(count) => {
                    if let Some(b) = &mut self.photo_batch {
                        b.work = None;
                        b.completed = Some(count);
                        b.processed = Some(count);
                        b.progress = None;
                    }
                    self.reload_local(cx);
                }
                Err(error) => {
                    if let Some(b) = &mut self.photo_batch {
                        b.work = None;
                        b.error = Some(error);
                        b.progress = None;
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
        if batch.work.is_some() || batch.completed.is_some() || batch.error.is_some() {
            return;
        }
        let Some(client) = self.client.clone() else {
            batch.error = Some("手机连接不可用".into());
            cx.notify();
            return;
        };
        let time_adjustment = Some(TimeAdjustment::default());
        let sources = batch.sources.clone();
        let cancel = batch.cancel.clone();
        let (tx, rx) = mpsc::channel();
        let (ptx, prx) = mpsc::channel();
        batch.progress = Some(prx);
        batch.processed = None;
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
                let _ = ptx.send(PhotoProgress::Metadata(info.clone()));
                rv_business::photo_processing::update_metadata_in_place(
                    &sources,
                    &info,
                    &cancel,
                    |done| {
                        let _ = ptx.send(PhotoProgress::Written(done));
                    },
                )
            })();
            let _ = tx.send(result);
        });
        cx.notify();
    }
    pub(super) fn configure_photo_dialog(
        &self,
        dialog: Dialog,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Dialog {
        let close = cx.entity();
        let cancel = close.clone();
        let Some(batch) = &self.photo_batch else {
            return dialog;
        };
        let busy = batch.work.is_some();
        let finished = batch.completed.is_some() || batch.error.is_some();
        let dialog = crate::ui::compact_dialog(
            dialog,
            window,
            (if batch.error.is_some() { 240. } else { 180. })
                + if batch.metadata.is_some() { 64. } else { 0. },
        )
        .title("更新照片信息")
        .max_h(relative(0.8))
        .on_close(move |_, _, cx| {
            close.update(cx, |this, cx| this.dismiss_component_dialog(7, cx));
        })
        .on_cancel(move |_, _, cx| {
            cancel.update(cx, |this, cx| this.dismiss_component_dialog(7, cx));
            true
        });
        let mut body = v_flex().gap_3();
        if let Some(info) = &batch.metadata {
            body = body.child(
                v_flex()
                    .gap_2()
                    .child(info_row(cx, "系统版本", format!("iOS {}", info.software)))
                    .child(info_row(
                        cx,
                        "GPS",
                        format!("{:.6}, {:.6}", info.latitude, info.longitude),
                    )),
            );
        }
        if busy {
            let done = batch.processed.unwrap_or(0);
            body = body
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(crate::typography::label(
                            if batch.processed.is_none() {
                                "读取手机信息"
                            } else {
                                "正在更新"
                            },
                            cx,
                        ))
                        .child(crate::typography::caption(
                            format!("{done} / {}", batch.sources.len()),
                            cx,
                        )),
                )
                .child(
                    Progress::new("photo-metadata-progress")
                        .loading(batch.processed.is_none())
                        .value(done as f32 * 100. / batch.sources.len() as f32)
                        .accessibility_label("照片处理进度"),
                );
        } else if let Some(count) = batch.completed {
            body = body.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(Icon::new(IconName::CircleCheck).text_color(theme::success(cx)))
                    .child(crate::typography::label("更新完成", cx))
                    .child(div().flex_1())
                    .child(crate::typography::caption(format!("{count} 张照片"), cx)),
            );
        } else if let Some(error) = &batch.error {
            body = body.child(gpui_component::alert::Alert::error(
                "photo-metadata-error",
                error.clone(),
            ));
        } else {
            body = body.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(crate::assets::AppActionIcon::Camera)
                            .text_color(theme::muted(cx)),
                    )
                    .child(crate::typography::label(
                        format!("{} 张照片", batch.sources.len()),
                        cx,
                    )),
            );
        }
        let close_button = Button::new("photo-metadata-cancel")
            .label(if busy {
                "停止"
            } else if finished {
                "关闭"
            } else {
                "取消"
            })
            .when(finished, |button| button.primary())
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_component_dialog(7, cx)));
        let mut footer = DialogFooter::new().child(close_button);
        if !busy && !finished {
            footer = footer.child(
                Button::new("photo-metadata-write")
                    .primary()
                    .label("更新")
                    .on_click(cx.listener(|this, _, _, cx| this.submit_photo_batch(cx))),
            );
        }
        dialog.child(body).footer(footer)
    }
}
