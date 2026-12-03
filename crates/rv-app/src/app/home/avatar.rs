//! Compact automatic/upload avatar dialog; confirmation uses the existing upload.
use super::*;
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Disableable, IconName, Sizable, WindowExt,
    alert::Alert,
    avatar::Avatar,
    button::{Button, ButtonVariants},
    dialog::DialogFooter,
    h_flex,
    radio::{Radio, RadioGroup},
    tab::{Tab, TabBar},
    v_flex,
};
use rv_business::avatar::{AvatarGender, PreparedAvatar};
use std::{path::PathBuf, rc::Rc, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AvatarMode {
    Automatic,
    Upload,
}
impl AvatarMode {
    fn index(self) -> usize {
        if self == Self::Automatic { 0 } else { 1 }
    }
}
struct AvatarImage {
    image: PreparedAvatar,
    preview: Arc<Image>,
}
struct AvatarCandidate {
    paths: rv_core::StorePaths,
    id: AppId,
    mode: AvatarMode,
    gender: AvatarGender,
    images: [Option<AvatarImage>; 2],
    loading: bool,
    generation: u64,
    error: Option<String>,
}
impl AvatarCandidate {
    fn current(&self) -> Option<&AvatarImage> {
        self.images[self.mode.index()].as_ref()
    }
    fn begin(&mut self, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        self.loading = true;
        self.generation += 1;
        self.error = None;
        cx.notify();
        window.refresh();
        self.generation
    }
    fn finish(
        &mut self,
        generation: u64,
        mode: AvatarMode,
        result: Result<Option<PreparedAvatar>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation || mode != self.mode {
            return;
        }
        self.loading = false;
        match result {
            Ok(Some(image)) => {
                let preview =
                    Arc::new(Image::from_bytes(ImageFormat::Jpeg, image.bytes().to_vec()));
                self.images[mode.index()] = Some(AvatarImage { image, preview });
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
        cx.notify();
        window.refresh();
    }
    fn switch_mode(&mut self, mode: AvatarMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.generation += 1;
        self.mode = mode;
        self.loading = false;
        self.error = None;
        cx.notify();
        window.refresh();
    }
    fn select_gender(&mut self, gender: AvatarGender, window: &mut Window, cx: &mut Context<Self>) {
        if self.gender == gender {
            return;
        }
        self.gender = gender;
        self.generation += 1;
        self.loading = false;
        self.images[0] = None;
        self.error = None;
        cx.notify();
        window.refresh();
    }
    fn regenerate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.mode != AvatarMode::Automatic {
            return;
        }
        self.images[0] = None;
        let generation = self.begin(window, cx);
        let (paths, id, gender) = (self.paths.clone(), self.id.clone(), self.gender);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rv_business::avatar::generate(&paths, &id, gender).map(Some) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish(generation, AvatarMode::Automatic, result, window, cx)
            });
        })
        .detach();
    }
    fn pick_upload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.mode != AvatarMode::Upload {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择店铺头像".into()),
        });
        let generation = self.begin(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = match picker.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => {
                    let path = paths[0].clone();
                    cx.background_executor()
                        .spawn(async move { rv_business::avatar::prepare(&path).map(Some) })
                        .await
                }
                Ok(Ok(_)) => Ok(None),
                _ => Err("无法打开图片选择器".into()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish(generation, AvatarMode::Upload, result, window, cx)
            });
        })
        .detach();
    }
    fn drop_upload(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.mode != AvatarMode::Upload {
            return;
        }
        if paths.len() != 1 {
            self.error = Some("请选择一张图片".into());
            cx.notify();
            window.refresh();
            return;
        }
        let path = paths[0].clone();
        let generation = self.begin(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rv_business::avatar::prepare(&path).map(Some) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish(generation, AvatarMode::Upload, result, window, cx)
            });
        })
        .detach();
    }
}

impl AddressBookApp {
    pub(super) fn render_set_avatar_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(app) = self.home.editing.as_ref() else {
            return div().into_any_element();
        };
        let id = app.id.clone();
        Button::new("shop-set-avatar")
            .debug_selector(|| "shop-set-avatar".into())
            .ghost()
            .icon(crate::assets::AppActionIcon::Camera)
            .tooltip("设置头像")
            .accessibility_label("设置头像")
            .loading(self.home.avatar_setting.contains(&id))
            .disabled(self.read_only || app.archived || self.home.avatar_setting.contains(&id))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.generate_shop_avatar(id.clone(), window, cx)
            }))
            .into_any_element()
    }
    fn avatar_target_is_open(&self, id: &AppId) -> bool {
        matches!(self.modal, Modal::Shop)
            && self
                .home
                .editing
                .as_ref()
                .is_some_and(|app| app.id == *id && !app.archived)
    }
    fn generate_shop_avatar(&mut self, id: AppId, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only
            || !self.avatar_target_is_open(&id)
            || self.home.avatar_setting.contains(&id)
        {
            return;
        }
        let candidate = cx.new(|_| AvatarCandidate {
            paths: self.book.paths().clone(),
            id: id.clone(),
            mode: AvatarMode::Automatic,
            gender: AvatarGender::Random,
            images: [None, None],
            loading: false,
            generation: 0,
            error: None,
        });
        let owner = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let state = candidate.read(cx);
            let (mode, loading) = (state.mode, state.loading);
            let ready = state.current().is_some() && !loading;
            let preview = state.current().map(|image| image.preview.clone());
            let error = state.error.clone();
            let gender_index = match state.gender {
                AvatarGender::Random => 0,
                AvatarGender::Female => 1,
                AvatarGender::Male => 2,
            };
            let gender_target = candidate.clone();
            let tabs = candidate.clone();
            let regenerate = candidate.clone();
            let upload = candidate.clone();
            let dropped = candidate.clone();
            let selected = candidate.clone();
            let owner = owner.clone();
            let id = id.clone();
            let confirm = Rc::new(move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                let state = selected.read(cx);
                if state.loading {
                    return false;
                }
                let Some(image) = state.current().map(|image| image.image.clone()) else {
                    return false;
                };
                owner.update(cx, |this, cx| {
                    if this.read_only
                        || !this.avatar_target_is_open(&id)
                        || this.home.avatar_setting.contains(&id)
                    {
                        return true;
                    }
                    this.set_shop_avatar(id.clone(), image, cx);
                    true
                })
            });
            let button_confirm = confirm.clone();
            alert
                .title("设置店铺头像")
                .width(px(340.))
                .child(
                    v_flex()
                        .gap_4()
                        .child(
                            TabBar::new("shop-avatar-mode")
                                .underline()
                                .selected_index(mode.index())
                                .children([Tab::new().label("自动"), Tab::new().label("上传")])
                                .on_click(move |index: &usize, window, cx| {
                                    tabs.update(cx, |candidate, cx| {
                                        candidate.switch_mode(
                                            if *index == 0 {
                                                AvatarMode::Automatic
                                            } else {
                                                AvatarMode::Upload
                                            },
                                            window,
                                            cx,
                                        )
                                    });
                                }),
                        )
                        .child(
                            v_flex()
                                .id("shop-avatar-drop-target")
                                .gap_3()
                                .items_center()
                                .on_drop(move |paths: &ExternalPaths, window, cx| {
                                    dropped.update(cx, |candidate, cx| {
                                        candidate.drop_upload(&paths.0, window, cx)
                                    })
                                })
                                .child(
                                    h_flex()
                                        .justify_center()
                                        .items_center()
                                        .size(px(128.))
                                        .child(if let Some(preview) = preview {
                                            Avatar::new()
                                                .src(preview)
                                                .with_size(px(128.))
                                                .into_any_element()
                                        } else if loading {
                                            gpui_component::spinner::Spinner::new()
                                                .into_any_element()
                                        } else if mode == AvatarMode::Upload {
                                            Button::new("shop-avatar-pick-empty")
                                                .outline()
                                                .icon(IconName::Folder)
                                                .label("选择图片")
                                                .debug_selector(|| "shop-avatar-pick-empty".into())
                                                .on_click({
                                                    let upload = upload.clone();
                                                    move |_, window, cx| {
                                                        upload.update(cx, |candidate, cx| {
                                                            candidate.pick_upload(window, cx)
                                                        })
                                                    }
                                                })
                                                .into_any_element()
                                        } else {
                                            Avatar::new().with_size(px(128.)).into_any_element()
                                        }),
                                )
                                .when(mode == AvatarMode::Automatic, |content| {
                                    content.child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(crate::typography::label("性别", cx))
                                            .child(
                                                RadioGroup::horizontal("shop-avatar-gender")
                                                    .selected_index(Some(gender_index))
                                                    .disabled(loading)
                                                    .children([
                                                        Radio::new("shop-avatar-gender-random")
                                                            .label("随机"),
                                                        Radio::new("shop-avatar-gender-female")
                                                            .label("女"),
                                                        Radio::new("shop-avatar-gender-male")
                                                            .label("男"),
                                                    ])
                                                    .on_click(move |index: &usize, window, cx| {
                                                        gender_target.update(
                                                            cx,
                                                            |candidate, cx| {
                                                                let gender = match *index {
                                                                    1 => AvatarGender::Female,
                                                                    2 => AvatarGender::Male,
                                                                    _ => AvatarGender::Random,
                                                                };
                                                                candidate.select_gender(
                                                                    gender, window, cx,
                                                                );
                                                            },
                                                        );
                                                    }),
                                            )
                                            .child(
                                                Button::new("shop-avatar-reroll")
                                                    .debug_selector(|| "shop-avatar-reroll".into())
                                                    .icon(crate::assets::FunctionIcon::Refresh)
                                                    .label("换一张")
                                                    .loading(loading)
                                                    .disabled(loading)
                                                    .on_click(move |_, window, cx| {
                                                        regenerate.update(cx, |candidate, cx| {
                                                            candidate.regenerate(window, cx)
                                                        })
                                                    }),
                                            ),
                                    )
                                })
                                .when(mode == AvatarMode::Upload, |content| {
                                    content.child(if ready {
                                        Button::new("shop-avatar-pick")
                                            .debug_selector(|| "shop-avatar-pick".into())
                                            .label("更换图片")
                                            .disabled(loading)
                                            .on_click(move |_, window, cx| {
                                                upload.update(cx, |candidate, cx| {
                                                    candidate.pick_upload(window, cx)
                                                })
                                            })
                                            .into_any_element()
                                    } else {
                                        crate::typography::caption("也可拖入图片", cx)
                                            .into_any_element()
                                    })
                                }),
                        )
                        .when_some(error, |content, error| {
                            content.child(Alert::error("shop-avatar-error", error))
                        }),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("shop-avatar-cancel")
                                .label("取消")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("shop-avatar-confirm")
                                .debug_selector(|| "shop-avatar-confirm".into())
                                .primary()
                                .label("设置头像")
                                .disabled(!ready)
                                .on_click(move |event, window, cx| {
                                    if button_confirm(event, window, cx) {
                                        window.close_dialog(cx);
                                    }
                                }),
                        ),
                )
                .on_ok(move |event, window, cx| confirm(event, window, cx))
                .close_button(true)
        });
    }
    fn set_shop_avatar(
        &mut self,
        id: AppId,
        image: rv_business::avatar::PreparedAvatar,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || !self.home.avatar_setting.insert(id.clone()) {
            return;
        }
        self.home.jobs.insert(id.clone());
        let paths = self.book.paths().clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = rv_business::avatar::set(paths, id.clone(), image).await;
            let _ = this.update(cx, |this, cx| {
                this.home.avatar_setting.remove(&id);
                if !this.home.manual_syncs.iter().any(|(app, _)| app == &id) {
                    this.home.jobs.remove(&id);
                }
                match result {
                    Ok(()) => this.set_status("店铺头像已更新", cx),
                    Err(error) => {
                        tracing::error!(app_id=%id.as_str(),%error,"Avatar update failed");
                        this.set_error_status(error, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI emits #[test]; avoid resolving it back to the glob-imported GPUI macro.
    use std::prelude::v1::test;

    #[gpui::test]
    fn switching_to_upload_ignores_old_automatic_completion(cx: &mut gpui::TestAppContext) {
        let (_app, cx, dir) = crate::app::ui_tests::setup(cx, vec![]);
        cx.update(|window, cx| {
            let candidate = cx.new(|_| AvatarCandidate {
                paths: rv_core::StorePaths::in_dir(dir.path().into()),
                id: AppId::from_idfv("C9EB7804-2062-4519-AC8D-6F68972574F3").unwrap(),
                mode: AvatarMode::Upload,
                gender: AvatarGender::Random,
                images: [None, None],
                loading: true,
                generation: 2,
                error: None,
            });
            candidate.update(cx, |candidate, cx| {
                candidate.finish(
                    1,
                    AvatarMode::Automatic,
                    Err("late automatic error".into()),
                    window,
                    cx,
                );
                assert!(candidate.loading);
                assert!(candidate.error.is_none());
                candidate.finish(
                    2,
                    AvatarMode::Automatic,
                    Err("wrong mode".into()),
                    window,
                    cx,
                );
                assert!(candidate.loading);
                assert!(candidate.error.is_none());
                candidate.finish(2, AvatarMode::Upload, Ok(None), window, cx);
                assert!(!candidate.loading);
                assert!(candidate.error.is_none());
                candidate.switch_mode(AvatarMode::Automatic, window, cx);
                assert!(
                    !candidate.loading,
                    "entering automatic mode must not generate"
                );
                candidate.select_gender(AvatarGender::Male, window, cx);
                assert!(!candidate.loading, "choosing gender must not generate");
                assert_eq!(candidate.gender, AvatarGender::Male);
                assert!(candidate.current().is_none());
            });
        });
    }
}
